// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! `snowlark --sandbox-selftest` (`docs/process-isolation.md` §7): a renderer, sandboxed by default,
//! is refused what its lockdown token must not reach, and without the sandbox
//! (`SNOWLARK_SANDBOX=0`) every probe succeeds.

#![cfg(windows)]

use std::process::Command;

/// Runs the self-test with `SNOWLARK_SANDBOX` set to `sandbox`, or unset (the default) for `None`.
fn selftest(sandbox: Option<&str>) -> (bool, String) {
    let profile = std::env::temp_dir().join(format!(
        "snowlark-selftest-{}-{}",
        std::process::id(),
        sandbox.unwrap_or("default")
    ));
    let mut command = Command::new(env!("CARGO_BIN_EXE_snowlark"));
    command
        .arg("--sandbox-selftest")
        .env("SNOWLARK_PROFILE_DIR", &profile)
        .env_remove("SNOWLARK_SANDBOX_LEVELS");
    match sandbox {
        Some(v) => command.env("SNOWLARK_SANDBOX", v),
        None => command.env_remove("SNOWLARK_SANDBOX"),
    };
    let out = command.output().unwrap();
    let _ = std::fs::remove_dir_all(&profile);
    let text =
        String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
    (out.status.success(), text)
}

#[test]
fn the_sandbox_refuses_each_probe_its_token_must_not_reach() {
    let (passed, text) = selftest(None);
    assert!(text.contains("sandbox: lockdown token"), "{text}");
    assert!(passed, "{text}");
    for refused in [
        "read a file in the profile: refused",
        "write to the temporary folder: refused",
        "start a process: refused",
        "open the browser's process: refused",
        "send the browser a window message: refused",
    ] {
        assert!(text.contains(refused), "{refused}\n{text}");
    }
}

#[test]
fn without_the_sandbox_every_probe_succeeds() {
    let (passed, text) = selftest(Some("0"));
    assert!(passed, "{text}");
    assert!(!text.contains("refused"), "{text}");
}
