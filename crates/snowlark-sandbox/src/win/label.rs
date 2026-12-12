// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! A mandatory label that keeps low-integrity processes out of a folder of the browser's.
//!
//! Windows lets a process read what is above its integrity level unless the object's label says
//! "no read up". A renderer runs at low integrity on a token that still names the user (the system's
//! media player needs it: [super::TokenLevel::Media]), so without such a label it could read the
//! profile: the cookies, saved passwords and history. [`protect_folder`] labels a folder medium,
//! with no read up and no write up, inherited by every file and folder in it. The browser, at medium
//! integrity, reads and writes it as before; renderers touch no files, so they lose nothing.

use std::io::Error;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{LocalFree, ERROR_SUCCESS, HLOCAL};
use windows::Win32::Security::Authorization::{
    GetNamedSecurityInfoW, SetNamedSecurityInfoW, SE_FILE_OBJECT,
};
use windows::Win32::Security::*;
use windows::Win32::System::SystemServices::{
    SECURITY_MANDATORY_MEDIUM_RID, SYSTEM_MANDATORY_LABEL_ACE_TYPE,
    SYSTEM_MANDATORY_LABEL_NO_READ_UP, SYSTEM_MANDATORY_LABEL_NO_WRITE_UP,
};

use super::token::Sid;
use super::Integrity;

/// The label's policy: no read up and no write up.
const POLICY: u32 = SYSTEM_MANDATORY_LABEL_NO_READ_UP | SYSTEM_MANDATORY_LABEL_NO_WRITE_UP;
/// Inherited by the files and folders in it.
const INHERIT: ACE_FLAGS = ACE_FLAGS(OBJECT_INHERIT_ACE.0 | CONTAINER_INHERIT_ACE.0);

/// Labels `dir` medium integrity, no read up and no write up, inherited by everything in it, the
/// files and folders already there included. Returns `false` when it already had that label (then
/// nothing is changed: the walk over what is already in it happens once).
pub fn protect_folder(dir: &Path) -> Result<bool, Error> {
    let name: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
    let name = PCWSTR(name.as_ptr());
    if labelled(name)? {
        return Ok(false);
    }
    let medium = Sid::known(Integrity::Medium.sid())?;
    // An ACL with one mandatory label ACE: the header, the ACE without its SidStart placeholder,
    // the SID; rounded up to a whole number of DWORDs.
    let size = std::mem::size_of::<ACL>() + std::mem::size_of::<SYSTEM_MANDATORY_LABEL_ACE>()
        - std::mem::size_of::<u32>()
        + medium.byte_len();
    let mut buf = vec![0u32; size.div_ceil(4)];
    let acl = buf.as_mut_ptr().cast::<ACL>();
    // SAFETY: `buf` is DWORD-aligned and holds `size` bytes, enough for the header and the one ACE
    // added; the SID outlives the calls; SetNamedSecurityInfoW copies the ACL and applies the
    // inheritable label to what is in the folder too.
    unsafe {
        InitializeAcl(acl, (buf.len() * 4) as u32, ACL_REVISION)?;
        AddMandatoryAce(acl, ACL_REVISION, INHERIT, POLICY, medium.psid())?;
        let status = SetNamedSecurityInfoW(
            name,
            SE_FILE_OBJECT,
            LABEL_SECURITY_INFORMATION,
            None,
            None,
            None,
            Some(acl),
        );
        if status != ERROR_SUCCESS {
            return Err(Error::from_raw_os_error(status.0 as i32));
        }
    }
    Ok(true)
}

/// Whether the object `name` carries the label [`protect_folder`] gives, inherited by its contents.
fn labelled(name: PCWSTR) -> Result<bool, Error> {
    let mut sacl: *mut ACL = std::ptr::null_mut();
    let mut sd = PSECURITY_DESCRIPTOR::default();
    // SAFETY: `name` is a NUL-terminated path; the descriptor the call allocates holds the SACL it
    // points `sacl` at, and is freed with LocalFree below, after the last read of the ACL.
    unsafe {
        let status = GetNamedSecurityInfoW(
            name,
            SE_FILE_OBJECT,
            LABEL_SECURITY_INFORMATION,
            None,
            None,
            None,
            Some(&mut sacl),
            &mut sd,
        );
        if status != ERROR_SUCCESS {
            return Err(Error::from_raw_os_error(status.0 as i32));
        }
        let mut found = false;
        if !sacl.is_null() {
            for i in 0..u32::from((*sacl).AceCount) {
                let mut ace: *mut core::ffi::c_void = std::ptr::null_mut();
                if GetAce(sacl, i, &mut ace).is_err() {
                    continue;
                }
                let header = &*ace.cast::<ACE_HEADER>();
                if u32::from(header.AceType) != SYSTEM_MANDATORY_LABEL_ACE_TYPE {
                    continue;
                }
                let label = &*ace.cast::<SYSTEM_MANDATORY_LABEL_ACE>();
                let sid = PSID(std::ptr::addr_of!(label.SidStart).cast_mut().cast());
                let count = *GetSidSubAuthorityCount(sid);
                let rid = *GetSidSubAuthority(sid, u32::from(count) - 1);
                found = rid >= SECURITY_MANDATORY_MEDIUM_RID as u32
                    && label.Mask & POLICY == POLICY
                    && u32::from(header.AceFlags) & INHERIT.0 == INHERIT.0;
            }
        }
        LocalFree(Some(HLOCAL(sd.0)));
        Ok(found)
    }
}
