// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use std::os::windows::io::AsRawHandle;

use windows::Win32::Foundation::HANDLE;

use super::*;

/// Each level makes a restricted token at the integrity asked for, primary or for a thread.
#[test]
fn each_level_makes_a_restricted_token_at_its_integrity() {
    let unique = UniqueSid::new().unwrap();
    for level in [
        TokenLevel::SameAccess,
        TokenLevel::Interactive,
        TokenLevel::Media,
        TokenLevel::Limited,
        TokenLevel::Users,
        TokenLevel::Lockdown,
    ] {
        for (integrity, rid) in [(Integrity::Low, 0x1000), (Integrity::Untrusted, 0)] {
            for kind in [TokenKind::Primary, TokenKind::Impersonation] {
                let token = restricted_token(level, integrity, kind, Some(&unique)).unwrap();
                let raw = HANDLE(token.as_raw_handle());
                assert!(is_restricted(raw), "{level:?}");
                assert_eq!(integrity_rid(raw).unwrap(), rid, "{level:?} {integrity:?}");
            }
        }
    }
}

#[test]
fn the_levels_variable_names_lockdown_and_delayed_integrity() {
    assert_eq!(Policy::RENDERER.variable(), "media,low");
    for level in [
        "same",
        "interactive",
        "media",
        "limited",
        "users",
        "lockdown",
    ] {
        assert_eq!(TokenLevel::parse(level).unwrap().name(), level);
    }
}

/// Reads `path` on a thread that impersonates a renderer's lockdown token (`media`, low integrity).
fn read_as_renderer(path: &std::path::Path) -> std::io::Result<Vec<u8>> {
    let token = restricted_token(
        TokenLevel::Media,
        Integrity::Low,
        TokenKind::Impersonation,
        Some(&UniqueSid::new().unwrap()),
    )
    .unwrap();
    let raw = token.as_raw_handle() as usize;
    let path = path.to_owned();
    std::thread::spawn(move || {
        // SAFETY: an impersonation token this test owns, open until the thread ends; `None` names
        // the calling thread, which ends after the read.
        unsafe {
            windows::Win32::System::Threading::SetThreadToken(None, Some(HANDLE(raw as _)))
                .unwrap();
        }
        let read = std::fs::read(&path);
        stop_impersonating();
        read
    })
    .join()
    .unwrap()
}

/// A folder labelled no-read-up keeps a low-integrity renderer out of the files already in it and
/// of those made later, while the same token reads a file in a folder without the label.
#[test]
fn a_protected_folder_is_closed_to_a_low_integrity_renderer() {
    let root = std::env::temp_dir().join(format!("snowlark-label-{}", std::process::id()));
    let (closed, open) = (root.join("profile"), root.join("open"));
    std::fs::create_dir_all(closed.join("sub")).unwrap();
    std::fs::create_dir_all(&open).unwrap();
    let before = closed.join("sub").join("cookies");
    std::fs::write(&before, b"secret").unwrap();
    std::fs::write(open.join("plain"), b"plain").unwrap();
    assert_eq!(read_as_renderer(&before).unwrap(), b"secret");

    assert!(protect_folder(&closed).unwrap());
    assert!(!protect_folder(&closed).unwrap(), "labelled once");
    let after = closed.join("passwords");
    std::fs::write(&after, b"secret").unwrap();
    // (the browser, at medium integrity, still reads and writes them)
    assert_eq!(std::fs::read(&before).unwrap(), b"secret");
    for file in [&before, &after] {
        let refused = read_as_renderer(file).unwrap_err();
        assert_eq!(
            refused.kind(),
            std::io::ErrorKind::PermissionDenied,
            "{file:?}"
        );
    }
    assert_eq!(read_as_renderer(&open.join("plain")).unwrap(), b"plain");
    std::fs::remove_dir_all(&root).unwrap();
}
