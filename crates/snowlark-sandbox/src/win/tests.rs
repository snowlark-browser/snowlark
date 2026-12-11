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
