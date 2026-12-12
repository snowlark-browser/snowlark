// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Restricted tokens: what a sandboxed process may reach, made from the browser's own token.
//!
//! A restricted token passes two access checks: the usual one over its enabled groups (a group made
//! deny-only matches only deny entries), and a second over its restricting groups. An object is
//! opened only when both grant the access asked for. On top of both, the integrity level: a process
//! below an object's label may not write to it (nor read a process above it).

use std::io::Error;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};

use windows::Win32::Foundation::{LocalFree, ERROR_SUCCESS, HANDLE, HLOCAL};
use windows::Win32::Security::Authorization::{
    SetEntriesInAclW, EXPLICIT_ACCESS_W, GRANT_ACCESS, NO_MULTIPLE_TRUSTEE, REVOKE_ACCESS,
    TRUSTEE_IS_SID, TRUSTEE_IS_UNKNOWN, TRUSTEE_W,
};
use windows::Win32::Security::*;
use windows::Win32::System::SystemServices::{SE_GROUP_INTEGRITY, SE_GROUP_LOGON_ID};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

/// What a token may reach, from most to least (the levels of the published Windows sandbox design).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenLevel {
    /// Every group of the browser's token is also a restricting group: the same access, but a
    /// restricted token (which a process on a restricted token may impersonate).
    SameAccess,
    /// Users, Everyone, Interactive and Authenticated Users stay enabled, the rest deny-only;
    /// restricting: Users, Everyone, Restricted, the user and the logon session.
    Interactive,
    /// [TokenLevel::Interactive] with Interactive and Authenticated Users restricting too: what
    /// the system's media player (`Windows.Media.Playback`) needs to be made at all. The user's
    /// files and registry stay readable; writing them is what the integrity level stops.
    Media,
    /// Users, Everyone and Interactive stay enabled, the rest deny-only; restricting: Users,
    /// Everyone, Restricted and the logon session. What the system grants every user (its own
    /// files, programs and fonts) stays readable; what only this user may open does not.
    Limited,
    /// Users and Everyone stay enabled, every other group deny-only; restricting: Users, Everyone
    /// and the logon session. What the system grants every user (its programs, fonts and settings,
    /// the session's desktop) stays readable; what it grants only this user or restricted code (the
    /// user's files and registry) does not. A process needs Everyone to start on the session's
    /// desktop, and the user enabled for the shell's folder lookups (which a graphics driver makes
    /// as its device is created).
    Users,
    /// Every group deny-only, the user too; restricting: the NULL SID alone. Hardly anything opens.
    Lockdown,
}

impl TokenLevel {
    pub fn parse(s: &str) -> Option<TokenLevel> {
        Some(match s {
            "same" => TokenLevel::SameAccess,
            "interactive" => TokenLevel::Interactive,
            "media" => TokenLevel::Media,
            "limited" => TokenLevel::Limited,
            "users" => TokenLevel::Users,
            "lockdown" => TokenLevel::Lockdown,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            TokenLevel::SameAccess => "same",
            TokenLevel::Interactive => "interactive",
            TokenLevel::Media => "media",
            TokenLevel::Limited => "limited",
            TokenLevel::Users => "users",
            TokenLevel::Lockdown => "lockdown",
        }
    }
}

/// An integrity level.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Integrity {
    Medium,
    Low,
    /// Below low: nothing labelled low or above can be written, not even the low folders.
    Untrusted,
}

impl Integrity {
    pub fn parse(s: &str) -> Option<Integrity> {
        Some(match s {
            "medium" => Integrity::Medium,
            "low" => Integrity::Low,
            "untrusted" => Integrity::Untrusted,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Integrity::Medium => "medium",
            Integrity::Low => "low",
            Integrity::Untrusted => "untrusted",
        }
    }

    pub(crate) fn sid(self) -> WELL_KNOWN_SID_TYPE {
        match self {
            Integrity::Medium => WinMediumLabelSid,
            Integrity::Low => WinLowLabelSid,
            Integrity::Untrusted => WinUntrustedLabelSid,
        }
    }
}

/// A primary token (to start a process on) or an impersonation token (for a thread).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenKind {
    Primary,
    Impersonation,
}

/// A SID in a buffer of its own.
pub(crate) struct Sid(Vec<u8>);

impl Sid {
    pub(crate) fn known(kind: WELL_KNOWN_SID_TYPE) -> Result<Sid, Error> {
        let mut buf = vec![0u8; SECURITY_MAX_SID_SIZE as usize];
        let mut size = buf.len() as u32;
        // SAFETY: `buf` holds `size` bytes, the most any SID takes; no domain is needed for the
        // well-known SIDs asked for here.
        unsafe { CreateWellKnownSid(kind, None, Some(PSID(buf.as_mut_ptr().cast())), &mut size)? };
        buf.truncate(size as usize);
        Ok(Sid(buf))
    }

    /// A copy of the SID at `sid`.
    ///
    /// # Safety
    /// `sid` points at a valid SID.
    unsafe fn copy(sid: PSID) -> Sid {
        // SAFETY: as the caller says; its length is read from the SID itself.
        unsafe {
            let len = GetLengthSid(sid) as usize;
            Sid(std::slice::from_raw_parts(sid.0.cast::<u8>(), len).to_vec())
        }
    }

    /// Its size in bytes.
    pub(crate) fn byte_len(&self) -> usize {
        self.0.len()
    }

    pub(crate) fn psid(&self) -> PSID {
        PSID(self.0.as_ptr().cast_mut().cast())
    }
}

/// One `GetTokenInformation` class into an 8-aligned buffer.
fn info(token: HANDLE, class: TOKEN_INFORMATION_CLASS) -> Result<Vec<u64>, Error> {
    let mut size = 0;
    // SAFETY: the first call only reports the size (and fails for doing so); the second writes
    // into a buffer of that size, 8-aligned for the structures the classes start with.
    unsafe {
        let _ = GetTokenInformation(token, class, None, 0, &mut size);
        let mut buf = vec![0u64; (size as usize).div_ceil(8)];
        GetTokenInformation(token, class, Some(buf.as_mut_ptr().cast()), size, &mut size)?;
        Ok(buf)
    }
}

/// The groups of `token`, each with its attributes.
fn groups(token: HANDLE) -> Result<Vec<(Sid, u32)>, Error> {
    let buf = info(token, TokenGroups)?;
    // SAFETY: the buffer holds a TOKEN_GROUPS with `GroupCount` entries, whose SIDs point into the
    // same buffer; each is copied out before it goes.
    unsafe {
        let groups = &*buf.as_ptr().cast::<TOKEN_GROUPS>();
        let list = std::slice::from_raw_parts(groups.Groups.as_ptr(), groups.GroupCount as usize);
        Ok(list
            .iter()
            .map(|g| (Sid::copy(g.Sid), g.Attributes))
            .collect())
    }
}

/// The user of `token`.
fn user(token: HANDLE) -> Result<Sid, Error> {
    let buf = info(token, TokenUser)?;
    // SAFETY: the buffer holds a TOKEN_USER whose SID points into it.
    Ok(unsafe { Sid::copy((*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid) })
}

fn equal(a: &Sid, b: &Sid) -> bool {
    a.0 == b.0
}

/// This process's own token, opened for making restricted copies of it (which take the access of the handle).
fn own_token() -> Result<OwnedHandle, Error> {
    let mut token = HANDLE::default();
    // SAFETY: the pseudo handle of this process; the token handle is owned at once.
    unsafe {
        OpenProcessToken(GetCurrentProcess(), TOKEN_ALL_ACCESS, &mut token)?;
        Ok(OwnedHandle::from_raw_handle(token.0))
    }
}

/// A SID made up for one sandboxed process: a restricting SID of its tokens that the default DACL
/// grants, so the process may open what it made (its own token, threads and sections) and nothing
/// else made under another such SID.
pub struct UniqueSid(Sid);

impl UniqueSid {
    /// `S-1-5-21-<random>-<random>-<random>-<random>`, from the system's random generator.
    pub fn new() -> Result<UniqueSid, Error> {
        use windows::Win32::Security::Cryptography::{
            BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        };
        let mut random = [0u8; 16];
        // SAFETY: fills the local buffer from the system's preferred generator.
        unsafe { BCryptGenRandom(None, &mut random, BCRYPT_USE_SYSTEM_PREFERRED_RNG) }.ok()?;
        let part =
            |i: usize| u32::from_le_bytes([random[i], random[i + 1], random[i + 2], random[i + 3]]);
        let authority = SID_IDENTIFIER_AUTHORITY {
            Value: [0, 0, 0, 0, 0, 5],
        };
        let mut sid = PSID::default();
        // SAFETY: a SID of five sub-authorities, allocated by the system, copied, then freed.
        unsafe {
            AllocateAndInitializeSid(
                &authority,
                5,
                21,
                part(0),
                part(4),
                part(8),
                part(12),
                0,
                0,
                0,
                &mut sid,
            )?;
            let copy = Sid::copy(sid);
            FreeSid(sid);
            Ok(UniqueSid(copy))
        }
    }
}

/// A restricted copy of this process's token at `level` and `integrity`. With `unique`, what the
/// process makes (its threads, sections, pipes) is opened neither by others of the logon session
/// nor by restricted code (the default DACL keeps the user, SYSTEM and the unique SID only), and the
/// unique SID is a restricting one of the token (but at `SameAccess`, which has every SID already).
pub fn restricted_token(
    level: TokenLevel,
    integrity: Integrity,
    kind: TokenKind,
    unique: Option<&UniqueSid>,
) -> Result<OwnedHandle, Error> {
    let own = own_token()?;
    let own_raw = HANDLE(own.as_raw_handle());
    let groups = groups(own_raw)?;
    let me = user(own_raw)?;
    let logon = groups
        .iter()
        .find(|(_, a)| a & SE_GROUP_LOGON_ID as u32 != 0)
        .map(|(s, _)| Sid(s.0.clone()));
    let is_integrity = |a: u32| a & SE_GROUP_INTEGRITY as u32 != 0;

    let mut deny: Vec<Sid> = Vec::new();
    let mut restrict: Vec<Sid> = Vec::new();
    let mut exceptions: Vec<Sid> = Vec::new();
    let (deny_all, remove_privileges, remove_traverse) = match level {
        TokenLevel::SameAccess => {
            restrict.push(Sid(me.0.clone()));
            for (s, a) in &groups {
                if !is_integrity(*a) {
                    restrict.push(Sid(s.0.clone()));
                }
            }
            (false, false, false)
        }
        TokenLevel::Interactive | TokenLevel::Media => {
            for k in [
                WinBuiltinUsersSid,
                WinWorldSid,
                WinInteractiveSid,
                WinAuthenticatedUserSid,
            ] {
                exceptions.push(Sid::known(k)?);
            }
            for k in [WinBuiltinUsersSid, WinWorldSid, WinRestrictedCodeSid] {
                restrict.push(Sid::known(k)?);
            }
            if level == TokenLevel::Media {
                for k in [WinInteractiveSid, WinAuthenticatedUserSid] {
                    restrict.push(Sid::known(k)?);
                }
            }
            restrict.push(Sid(me.0.clone()));
            restrict.extend(logon.iter().map(|s| Sid(s.0.clone())));
            (true, true, false)
        }
        TokenLevel::Limited => {
            for k in [WinBuiltinUsersSid, WinWorldSid, WinInteractiveSid] {
                exceptions.push(Sid::known(k)?);
            }
            for k in [WinBuiltinUsersSid, WinWorldSid, WinRestrictedCodeSid] {
                restrict.push(Sid::known(k)?);
            }
            // (objects in the session's namespace are made under the logon session's SID)
            restrict.extend(logon.iter().map(|s| Sid(s.0.clone())));
            (true, true, false)
        }
        TokenLevel::Users => {
            for k in [WinBuiltinUsersSid, WinWorldSid] {
                exceptions.push(Sid::known(k)?);
                restrict.push(Sid::known(k)?);
            }
            restrict.extend(logon.iter().map(|s| Sid(s.0.clone())));
            (true, true, false)
        }
        TokenLevel::Lockdown => {
            deny.push(Sid(me.0.clone()));
            restrict.push(Sid::known(WinNullSid)?);
            (true, true, true)
        }
    };
    if let Some(u) = unique {
        if level != TokenLevel::SameAccess {
            restrict.push(Sid(u.0 .0.clone()));
        }
    }
    if deny_all {
        for (s, a) in &groups {
            if is_integrity(*a) || a & SE_GROUP_LOGON_ID as u32 != 0 {
                continue;
            }
            if !exceptions.iter().any(|e| equal(e, s)) {
                deny.push(Sid(s.0.clone()));
            }
        }
    }
    let to_entries = |sids: &[Sid]| -> Vec<SID_AND_ATTRIBUTES> {
        sids.iter()
            .map(|s| SID_AND_ATTRIBUTES {
                Sid: s.psid(),
                Attributes: 0,
            })
            .collect()
    };
    let deny_entries = to_entries(&deny);
    let restrict_entries = to_entries(&restrict);
    let mut new = HANDLE::default();
    // SAFETY: `own` is open with duplicate access; the SID lists point into `deny` and `restrict`,
    // which outlive the call; the new handle is owned at once.
    let token = unsafe {
        CreateRestrictedToken(
            own_raw,
            if remove_privileges {
                DISABLE_MAX_PRIVILEGE
            } else {
                CREATE_RESTRICTED_TOKEN_FLAGS(0)
            },
            (!deny_entries.is_empty()).then_some(&deny_entries[..]),
            None,
            (!restrict_entries.is_empty()).then_some(&restrict_entries[..]),
            &mut new,
        )?;
        OwnedHandle::from_raw_handle(new.0)
    };
    let raw = HANDLE(token.as_raw_handle());
    if remove_traverse {
        remove_all_privileges(raw)?;
    }
    set_default_dacl(raw, &me, logon.as_ref(), unique)?;
    set_integrity(raw, integrity)?;
    match kind {
        TokenKind::Primary => Ok(token),
        TokenKind::Impersonation => {
            let mut dup = HANDLE::default();
            // SAFETY: `raw` is open with all access; the copy is owned at once.
            unsafe {
                DuplicateTokenEx(
                    raw,
                    TOKEN_ALL_ACCESS,
                    None,
                    SecurityImpersonation,
                    TokenImpersonation,
                    &mut dup,
                )?;
                Ok(OwnedHandle::from_raw_handle(dup.0))
            }
        }
    }
}

/// Removes every privilege the token still has, even the right to traverse folders.
fn remove_all_privileges(token: HANDLE) -> Result<(), Error> {
    let buf = info(token, TokenPrivileges)?;
    // SAFETY: the buffer holds a TOKEN_PRIVILEGES with `PrivilegeCount` entries; the copy written
    // back is the same structure with each marked removed, of the size it was read at.
    unsafe {
        let privileges = &*buf.as_ptr().cast::<TOKEN_PRIVILEGES>();
        let count = privileges.PrivilegeCount as usize;
        if count == 0 {
            return Ok(());
        }
        let mut copy = buf.clone();
        let out = &mut *copy.as_mut_ptr().cast::<TOKEN_PRIVILEGES>();
        let list = std::slice::from_raw_parts_mut(out.Privileges.as_mut_ptr(), count);
        for p in list.iter_mut() {
            p.Attributes = SE_PRIVILEGE_REMOVED;
        }
        AdjustTokenPrivileges(
            token,
            false,
            Some(copy.as_ptr().cast()),
            (copy.len() * 8) as u32,
            None,
            None,
        )?;
    }
    Ok(())
}

/// The default DACL of what the process makes: the user and SYSTEM keep it, and the Restricted SID
/// is granted it too (so a process on the token can open what it made); with `unique`, the logon
/// session loses it and the unique SID is granted it in place of the Restricted SID (with the owner
/// left only reading the security descriptor).
fn set_default_dacl(
    token: HANDLE,
    me: &Sid,
    logon: Option<&Sid>,
    unique: Option<&UniqueSid>,
) -> Result<(), Error> {
    let buf = info(token, TokenDefaultDacl)?;
    // SAFETY: the buffer holds a TOKEN_DEFAULT_DACL whose ACL (possibly null) points into it.
    let old = unsafe { (*buf.as_ptr().cast::<TOKEN_DEFAULT_DACL>()).DefaultDacl };
    let restricted = Sid::known(WinRestrictedCodeSid)?;
    let entry = |sid: &Sid, mode, access: u32| EXPLICIT_ACCESS_W {
        grfAccessPermissions: access,
        grfAccessMode: mode,
        grfInheritance: windows::Win32::Security::ACE_FLAGS(0),
        Trustee: TRUSTEE_W {
            pMultipleTrustee: std::ptr::null_mut(),
            MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_UNKNOWN,
            ptstrName: windows::core::PWSTR(sid.psid().0.cast()),
        },
    };
    const GENERIC_ALL: u32 = 0x1000_0000;
    const READ_CONTROL: u32 = 0x0002_0000;
    let owner_rights = Sid::known(WinCreatorOwnerRightsSid)?;
    let mut entries = Vec::new();
    if let Some(unique) = unique {
        if let Some(logon) = logon {
            entries.push(entry(logon, REVOKE_ACCESS, 0));
        }
        entries.push(entry(&unique.0, GRANT_ACCESS, GENERIC_ALL));
        entries.push(entry(&owner_rights, GRANT_ACCESS, READ_CONTROL));
    } else {
        entries.push(entry(&restricted, GRANT_ACCESS, GENERIC_ALL));
    }
    entries.push(entry(me, GRANT_ACCESS, GENERIC_ALL));
    let mut new: *mut ACL = std::ptr::null_mut();
    // SAFETY: the entries point at SIDs that outlive the call; `old` is the token's ACL or null;
    // the new ACL is freed with LocalFree after it was set.
    unsafe {
        let status = SetEntriesInAclW(Some(&entries), (!old.is_null()).then_some(old), &mut new);
        if status != ERROR_SUCCESS {
            return Err(Error::from_raw_os_error(status.0 as i32));
        }
        let dacl = TOKEN_DEFAULT_DACL { DefaultDacl: new };
        let set = SetTokenInformation(
            token,
            TokenDefaultDacl,
            std::ptr::from_ref(&dacl).cast(),
            std::mem::size_of::<TOKEN_DEFAULT_DACL>() as u32,
        );
        LocalFree(Some(HLOCAL(new.cast())));
        set?;
    }
    Ok(())
}

/// Sets the integrity level of `token` (a process may lower its own, never raise it).
pub fn set_integrity(token: HANDLE, integrity: Integrity) -> Result<(), Error> {
    let sid = Sid::known(integrity.sid())?;
    let label = TOKEN_MANDATORY_LABEL {
        Label: SID_AND_ATTRIBUTES {
            Sid: sid.psid(),
            Attributes: SE_GROUP_INTEGRITY as u32,
        },
    };
    // SAFETY: the label points at `sid`, which outlives the call; the length counts the SID.
    unsafe {
        SetTokenInformation(
            token,
            TokenIntegrityLevel,
            std::ptr::from_ref(&label).cast(),
            (std::mem::size_of::<TOKEN_MANDATORY_LABEL>() + sid.0.len()) as u32,
        )?;
    }
    Ok(())
}

/// The integrity level of `token`, as its RID (0x1000 low, 0x2000 medium, 0 untrusted).
pub fn integrity_rid(token: HANDLE) -> Result<u32, Error> {
    let buf = info(token, TokenIntegrityLevel)?;
    // SAFETY: the buffer holds a TOKEN_MANDATORY_LABEL whose SID points into it; its last
    // sub-authority is the level.
    unsafe {
        let sid = (*buf.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid;
        let count = *GetSidSubAuthorityCount(sid);
        Ok(*GetSidSubAuthority(sid, u32::from(count) - 1))
    }
}

/// Whether `token` is restricted (has restricting SIDs).
pub fn is_restricted(token: HANDLE) -> bool {
    // SAFETY: a query of an open token.
    unsafe { IsTokenRestricted(token).is_ok() }
}
