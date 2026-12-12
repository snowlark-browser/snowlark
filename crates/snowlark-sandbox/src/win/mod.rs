// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Windows: a restricted token at low integrity from the launcher, and a lowering from the process.
//!
//! The launcher (`snowlark_ipc::Launch::sandbox`) starts the process on its lockdown token
//! ([`Policy::lockdown`]) at low integrity, with its main thread impersonating a more capable
//! initial token ([`Policy::initial`]), and gives it a handle to that token ([`TOKEN_VAR`]). Threads
//! that make what needs more (the text engine, the canvas device, the media libraries) impersonate it
//! too ([`impersonate_initial`]). Once that is made, [`lock_down`] lowers the process's integrity to
//! its delayed level, stops impersonating and closes the handle: from then on every thread runs on
//! the lockdown token alone, and nothing in the process can take the initial one back.

mod label;
pub mod probes;
mod token;

use std::io::Error;
use std::os::windows::io::{FromRawHandle, OwnedHandle, RawHandle};

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Security::{RevertToSelf, TOKEN_ADJUST_DEFAULT, TOKEN_QUERY};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken, SetThreadToken};

pub use label::protect_folder;
pub use token::{
    integrity_rid, is_restricted, restricted_token, Integrity, TokenKind, TokenLevel, UniqueSid,
};

/// Set in a process started sandboxed: `<lockdown level>,<delayed integrity>`.
pub const SANDBOX_VAR: &str = "SNOWLARK_SANDBOXED";
/// The handle value of the initial token, inherited by a process started sandboxed.
pub const TOKEN_VAR: &str = "SNOWLARK_SANDBOX_TOKEN";

/// The tokens and integrity levels of a sandboxed process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Policy {
    /// What the process's threads may impersonate until [`lock_down`].
    pub initial: TokenLevel,
    /// The process's own token.
    pub lockdown: TokenLevel,
    /// Its integrity level from the start.
    pub integrity: Integrity,
    /// Its integrity level after [`lock_down`].
    pub delayed: Integrity,
}

impl Policy {
    /// A renderer's (`docs/process-isolation.md` §7). The renderer plays media with the system's
    /// media player, which is made only on a token that names the user, Interactive and
    /// Authenticated Users and at low integrity, not untrusted ([TokenLevel::Media]); until media
    /// leaves the renderer that is its lockdown token. [TokenLevel::Users] at untrusted integrity
    /// is what it can take then.
    pub const RENDERER: Policy = Policy {
        initial: TokenLevel::SameAccess,
        lockdown: TokenLevel::Media,
        integrity: Integrity::Low,
        delayed: Integrity::Low,
    };

    /// [`Policy::RENDERER`] with what `SNOWLARK_SANDBOX_LEVELS` names
    /// (`<lockdown>[,<integrity>[,<delayed>]]`, for example `lockdown,low,untrusted`), for testing
    /// what the levels break.
    pub fn renderer_from_env() -> Policy {
        let mut policy = Policy::RENDERER;
        if let Ok(v) = std::env::var("SNOWLARK_SANDBOX_LEVELS") {
            let mut parts = v.split(',').map(str::trim);
            if let Some(l) = parts.next().and_then(TokenLevel::parse) {
                policy.lockdown = l;
            }
            if let Some(i) = parts.next().and_then(Integrity::parse) {
                policy.integrity = i;
                policy.delayed = i;
            }
            if let Some(d) = parts.next().and_then(Integrity::parse) {
                policy.delayed = d;
            }
        }
        policy
    }

    /// The value of [`SANDBOX_VAR`] for this policy.
    pub fn variable(&self) -> String {
        format!("{},{}", self.lockdown.name(), self.delayed.name())
    }
}

/// Whether this process was started sandboxed and has not locked down yet or has.
pub fn sandboxed() -> bool {
    std::env::var_os(SANDBOX_VAR).is_some()
}

/// The inherited initial token, while the process has not locked down.
fn initial_token() -> Option<HANDLE> {
    let value = std::env::var(TOKEN_VAR).ok()?.parse::<usize>().ok()?;
    Some(HANDLE(value as RawHandle))
}

/// While held, this thread runs on the initial token ([`Policy::initial`]): for making what needs
/// more than the lockdown token before [`lock_down`]. Dropping it reverts the thread.
pub struct Impersonation(());

impl Drop for Impersonation {
    fn drop(&mut self) {
        // SAFETY: stops this thread's impersonation; one that has none is left as it is.
        let _ = unsafe { RevertToSelf() };
    }
}

/// Has this thread impersonate the initial token, in a sandboxed process that has not locked down
/// (otherwise `None`: the thread runs on what it has).
pub fn impersonate_initial() -> Option<Impersonation> {
    let token = initial_token()?;
    // SAFETY: an impersonation token this process inherited, open until `lock_down` closes it;
    // `None` names the calling thread.
    unsafe { SetThreadToken(None, Some(token)) }.ok()?;
    Some(Impersonation(()))
}

/// Ends this thread's impersonation (the main thread's, which the launcher set).
pub fn stop_impersonating() {
    // SAFETY: as in `Impersonation::drop`.
    let _ = unsafe { RevertToSelf() };
}

/// Lowers a sandboxed process for good: its integrity to the delayed level, the calling thread back
/// on the lockdown token, the initial token's handle closed. Threads still impersonating it keep
/// doing so: call it once the warm-up threads are done. Does nothing in a process not started
/// sandboxed.
pub fn lock_down() -> Result<(), Error> {
    let Some(value) = std::env::var(SANDBOX_VAR).ok() else {
        return Ok(());
    };
    let delayed = value
        .split(',')
        .nth(1)
        .and_then(Integrity::parse)
        .unwrap_or(Integrity::Untrusted);
    let token = initial_token();
    // (opening the process's own token to lower it is checked against the initial token: the
    // lockdown token may not open it)
    if let Some(token) = token {
        // SAFETY: as in `impersonate_initial`.
        unsafe { SetThreadToken(None, Some(token))? };
    }
    let lowered = (|| -> Result<(), Error> {
        let mut own = HANDLE::default();
        // SAFETY: the pseudo handle of this process; the token handle is owned at once.
        let own = unsafe {
            OpenProcessToken(
                GetCurrentProcess(),
                TOKEN_ADJUST_DEFAULT | TOKEN_QUERY,
                &mut own,
            )?;
            OwnedHandle::from_raw_handle(own.0)
        };
        token::set_integrity(
            HANDLE(std::os::windows::io::AsRawHandle::as_raw_handle(&own)),
            delayed,
        )
    })();
    stop_impersonating();
    if let Some(token) = token {
        std::env::remove_var(TOKEN_VAR);
        // SAFETY: the inherited handle, ours alone; nothing uses it after this.
        let _ = unsafe { CloseHandle(token) };
    }
    lowered
}

#[cfg(test)]
mod tests;
