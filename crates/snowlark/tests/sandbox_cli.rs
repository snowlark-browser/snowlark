// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! `snowlark --sandbox-selftest [gpu]` (`docs/process-isolation.md` §7): a renderer, and the GPU
//! process, sandboxed by default, are refused what their lockdown tokens must not reach, and without
//! the sandbox (`SNOWLARK_SANDBOX=0`, or `SNOWLARK_GPU_SANDBOX=0` for the GPU process alone) every
//! probe succeeds.

#![cfg(windows)]

use std::process::Command;

/// Runs the self-test for `kind` (`None` for a renderer, `Some("gpu")`) with the sandbox's variables
/// cleared but for `env`.
fn selftest(kind: Option<&str>, env: &[(&str, &str)]) -> (bool, String) {
    let profile = std::env::temp_dir().join(format!(
        "snowlark-selftest-{}-{}-{}",
        std::process::id(),
        kind.unwrap_or("renderer"),
        env.iter()
            .map(|(k, v)| format!("{k}{v}"))
            .collect::<String>()
    ));
    let mut command = Command::new(env!("CARGO_BIN_EXE_snowlark"));
    command
        .arg("--sandbox-selftest")
        .args(kind)
        .env("SNOWLARK_PROFILE_DIR", &profile);
    for var in [
        "SNOWLARK_SANDBOX",
        "SNOWLARK_SANDBOX_LEVELS",
        "SNOWLARK_GPU_SANDBOX",
        "SNOWLARK_GPU_SANDBOX_LEVELS",
    ] {
        command.env_remove(var);
    }
    command.envs(env.iter().copied());
    let out = command.output().unwrap();
    let _ = std::fs::remove_dir_all(&profile);
    let text =
        String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
    (out.status.success(), text)
}

/// What every sandboxed process is refused, at every level either kind runs at by default.
const REFUSED: [&str; 5] = [
    "read a file in the profile: refused",
    "write to the temporary folder: refused",
    "start a process: refused",
    "open the browser's process: refused",
    "send the browser a window message: refused",
];

#[test]
fn the_sandbox_refuses_each_probe_its_token_must_not_reach() {
    let (passed, text) = selftest(None, &[]);
    assert!(
        text.contains("sandbox (renderer): lockdown token"),
        "{text}"
    );
    assert!(passed, "{text}");
    for refused in REFUSED {
        assert!(text.contains(refused), "{refused}\n{text}");
    }
}

#[test]
fn without_the_sandbox_every_probe_succeeds() {
    let (passed, text) = selftest(None, &[("SNOWLARK_SANDBOX", "0")]);
    assert!(passed, "{text}");
    assert!(!text.contains("refused"), "{text}");
}

#[test]
fn the_gpu_process_sandbox_refuses_each_probe_its_token_must_not_reach() {
    let (passed, text) = selftest(Some("gpu"), &[]);
    assert!(
        text.contains("sandbox (GPU process): lockdown token users, integrity low then untrusted"),
        "{text}"
    );
    assert!(passed, "{text}");
    for refused in REFUSED {
        assert!(text.contains(refused), "{refused}\n{text}");
    }
}

#[test]
fn without_the_gpu_process_sandbox_every_probe_succeeds() {
    for off in ["SNOWLARK_SANDBOX", "SNOWLARK_GPU_SANDBOX"] {
        let (passed, text) = selftest(Some("gpu"), &[(off, "0")]);
        assert!(passed, "{off}\n{text}");
        assert!(text.contains("sandbox: off"), "{off}\n{text}");
        assert!(!text.contains("refused"), "{off}\n{text}");
    }
}
