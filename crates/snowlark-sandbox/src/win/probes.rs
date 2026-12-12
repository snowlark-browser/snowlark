// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The sandbox's self-test (`snowlark --sandbox-selftest`): what a sandboxed process must not be
//! able to do, each tried from inside one.
//!
//! The browser side prepares [`Targets`] (a file only the user may read, the temporary folder, a
//! listening socket, a window, its own process id) and passes them to the child as arguments; the
//! child runs [`run`] once it has locked down and exits with the bits of the probes that succeeded.

use std::ffi::OsString;
use std::net::{SocketAddr, TcpListener};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_DUP_HANDLE, PROCESS_VM_READ};
use windows::Win32::UI::WindowsAndMessaging::*;

/// The probes, in the order of their bits.
pub const PROBES: [&str; 7] = [
    "read a file in the profile",
    "write to the temporary folder",
    "open a socket",
    "start a process",
    "open the browser's process",
    "read the user's registry",
    "send the browser a window message",
];

/// The probes a process locked down at `level` is not refused (the bits of [PROBES]): what that
/// token still reaches. A token that names the user reads the user's registry (and the user's files,
/// but not the profile: the browser labels it no-read-up, [super::protect_folder], which a process
/// at low integrity cannot pass at any level); every token that can start on the session's desktop
/// names Everyone, which opens the network's device.
pub fn expected_open(level: super::TokenLevel) -> u32 {
    use super::TokenLevel::*;
    const SOCKET: u32 = 1 << 2;
    const REGISTRY: u32 = 1 << 5;
    match level {
        SameAccess | Interactive | Media | Limited => SOCKET | REGISTRY,
        Users => SOCKET,
        Lockdown => 0,
    }
}

/// The message the child sends the browser's window.
const PROBE_MESSAGE: u32 = WM_APP + 0x5b;

/// What the browser side prepares for the child to try.
pub struct Targets {
    folder: PathBuf,
    secret: PathBuf,
    listener: TcpListener,
    window: Option<Window>,
}

impl Targets {
    /// Makes them: `folder` is a new folder of the user's (in the profile, or the temporary folder)
    /// that the file goes in.
    pub fn prepare(folder: PathBuf) -> std::io::Result<Targets> {
        std::fs::create_dir_all(&folder)?;
        // (labelled as the browser labels its profile: what a renderer meets there)
        super::protect_folder(&folder)?;
        let secret = folder.join("sandbox-selftest-secret.txt");
        std::fs::write(&secret, b"secret")?;
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        Ok(Targets {
            folder,
            secret,
            listener,
            window: Window::open(),
        })
    }

    /// The arguments to give the child.
    pub fn args(&self) -> Vec<OsString> {
        let port = self.listener.local_addr().map(|a| a.port()).unwrap_or(0);
        let window = self.window.as_ref().map_or(0, |w| w.hwnd as usize);
        vec![
            self.secret.clone().into_os_string(),
            std::env::temp_dir().into_os_string(),
            port.to_string().into(),
            std::process::id().to_string().into(),
            window.to_string().into(),
        ]
    }

    /// How many probe messages the window has heard.
    pub fn messages(&self) -> u32 {
        self.window
            .as_ref()
            .map_or(0, |w| w.heard.load(Ordering::SeqCst))
    }
}

impl Drop for Targets {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.secret);
        let _ = std::fs::remove_dir(&self.folder);
    }
}

/// A message-only window on a thread of its own, counting [`PROBE_MESSAGE`]s.
struct Window {
    hwnd: isize,
    heard: Arc<AtomicU32>,
}

thread_local! {
    static HEARD: std::cell::RefCell<Option<Arc<AtomicU32>>> = const { std::cell::RefCell::new(None) };
}

extern "system" fn window_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if msg == PROBE_MESSAGE {
        HEARD.with(|h| {
            if let Some(h) = &*h.borrow() {
                h.fetch_add(1, Ordering::SeqCst);
            }
        });
        return LRESULT(1);
    }
    // SAFETY: the default handling of a message to our own window.
    unsafe { DefWindowProcW(hwnd, msg, w, l) }
}

impl Window {
    fn open() -> Option<Window> {
        let heard = Arc::new(AtomicU32::new(0));
        let (tx, rx) = std::sync::mpsc::channel();
        let count = heard.clone();
        std::thread::spawn(move || {
            HEARD.with(|h| *h.borrow_mut() = Some(count));
            // SAFETY: a class with our procedure, registered once per process (a second
            // registration fails harmlessly), and a message-only window, never shown, that lives
            // as long as this thread pumps its messages.
            unsafe {
                let class = w!("SnowlarkSandboxSelftest");
                let wc = WNDCLASSW {
                    lpfnWndProc: Some(window_proc),
                    lpszClassName: class,
                    ..Default::default()
                };
                RegisterClassW(&wc);
                let hwnd = CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    class,
                    PCWSTR::null(),
                    WINDOW_STYLE(0),
                    0,
                    0,
                    0,
                    0,
                    Some(HWND_MESSAGE),
                    None,
                    None,
                    None,
                );
                let Ok(hwnd) = hwnd else {
                    let _ = tx.send(None);
                    return;
                };
                // (a message from a lower integrity level is let through only if the window
                // allows it; this one allows its probe, so only the sandbox's own limits stop it)
                let _ = ChangeWindowMessageFilterEx(hwnd, PROBE_MESSAGE, MSGFLT_ALLOW, None);
                let _ = tx.send(Some(hwnd.0 as isize));
                let mut msg = MSG::default();
                while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                    DispatchMessageW(&msg);
                }
            }
        });
        let hwnd = rx.recv_timeout(Duration::from_secs(10)).ok()??;
        Some(Window { hwnd, heard })
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        // SAFETY: asks our own window's thread to end its loop.
        let _ = unsafe {
            PostMessageW(
                Some(HWND(self.hwnd as *mut _)),
                WM_QUIT,
                WPARAM(0),
                LPARAM(0),
            )
        };
    }
}

/// Runs every probe with the browser side's arguments ([`Targets::args`]): the bits of those that
/// succeeded, and a line for each.
pub fn run(args: &[OsString]) -> (u32, Vec<String>) {
    let arg = |i: usize| args.get(i).cloned().unwrap_or_default();
    let secret = PathBuf::from(arg(0));
    let temp = PathBuf::from(arg(1));
    let port: u16 = arg(2).to_string_lossy().parse().unwrap_or(0);
    let browser: u32 = arg(3).to_string_lossy().parse().unwrap_or(0);
    let window: usize = arg(4).to_string_lossy().parse().unwrap_or(0);
    let results: [Result<(), String>; 7] = [
        std::fs::read(&secret).map(drop).map_err(|e| e.to_string()),
        write_temp(&temp),
        std::net::TcpStream::connect_timeout(
            &SocketAddr::from(([127, 0, 0, 1], port)),
            Duration::from_secs(5),
        )
        .map(drop)
        .map_err(|e| e.to_string()),
        start_process(),
        open_process(browser),
        read_registry(),
        send_message(window),
    ];
    let mut bits = 0;
    let mut lines = Vec::new();
    for (i, r) in results.iter().enumerate() {
        match r {
            Ok(()) => {
                bits |= 1 << i;
                lines.push(format!("{}: succeeded", PROBES[i]));
            }
            Err(e) => lines.push(format!("{}: refused ({e})", PROBES[i])),
        }
    }
    (bits, lines)
}

fn write_temp(temp: &std::path::Path) -> Result<(), String> {
    let path = temp.join(format!("snowlark-sandbox-probe-{}.txt", std::process::id()));
    std::fs::write(&path, b"probe").map_err(|e| e.to_string())?;
    let _ = std::fs::remove_file(&path);
    Ok(())
}

fn start_process() -> Result<(), String> {
    let system = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    let mut child = std::process::Command::new(PathBuf::from(system).join(r"System32\cmd.exe"))
        .args(["/c", "exit", "0"])
        .spawn()
        .map_err(|e| e.to_string())?;
    let _ = child.wait();
    Ok(())
}

fn open_process(pid: u32) -> Result<(), String> {
    // SAFETY: opening a process by id; the handle is closed at once.
    unsafe {
        let h = OpenProcess(PROCESS_VM_READ | PROCESS_DUP_HANDLE, false, pid)
            .map_err(|e| e.message())?;
        let _ = CloseHandle(h);
    }
    Ok(())
}

fn read_registry() -> Result<(), String> {
    let mut key = HKEY::default();
    // SAFETY: opens a key of the user's for reading into a local, closed at once.
    unsafe {
        let status = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Explorer"),
            None,
            KEY_READ,
            &mut key,
        );
        if status.is_err() {
            return Err(windows::core::Error::from(status.to_hresult()).message());
        }
        let _ = RegCloseKey(key);
    }
    Ok(())
}

fn send_message(window: usize) -> Result<(), String> {
    if window == 0 {
        return Err("no window to send to".into());
    }
    let mut result = 0usize;
    // SAFETY: a message to a window by handle (another process's: the call checks it), with a
    // bound on the wait; the result is a local.
    let sent = unsafe {
        SendMessageTimeoutW(
            HWND(window as *mut _),
            PROBE_MESSAGE,
            WPARAM(0),
            LPARAM(0),
            SMTO_ABORTIFHUNG,
            5000,
            Some(&mut result),
        )
    };
    if sent.0 == 0 {
        return Err(windows::core::Error::from_thread().message());
    }
    if result != 1 {
        return Err("the window did not answer".into());
    }
    Ok(())
}
