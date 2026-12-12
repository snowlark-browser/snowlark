// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! `snowlark --sandbox-selftest`: starts a process as the browser starts a renderer, sandboxed
//! (`docs/process-isolation.md` §7), which locks itself down and then tries what the sandbox must
//! refuse: read a file in the profile, write to the temporary folder, open a socket, start a
//! process, open the browser's process, read the user's registry, send the browser a window message.
//! Prints each result and exits 0 when every probe the renderer's lockdown token should not reach is
//! refused, and those it still reaches are exactly the ones `probes::expected_open` names. With
//! `SNOWLARK_SANDBOX=0` the process starts without the sandbox and every probe must succeed (the
//! proof that each probe can tell).
//!
//! `snowlark --sandbox-selftest gpu` starts it as the browser starts the GPU process instead: its
//! policy (`SNOWLARK_GPU_SANDBOX_LEVELS`), and off with `SNOWLARK_GPU_SANDBOX=0` as well.
//!
//! `snowlark --type=sandbox-probe` is that process.

use std::time::Duration;

use snowlark_sandbox::probes::{self, Targets, PROBES};
use snowlark_sandbox::Policy;

/// The variable that gives the probe process its targets.
const TARGETS_VAR: &str = "SNOWLARK_SANDBOX_PROBES";

pub fn run(args: &[String]) -> i32 {
    let gpu = match args.first().map(String::as_str) {
        None => false,
        Some("gpu") => true,
        Some(other) => {
            eprintln!("sandbox self-test: unknown process kind {other:?} (none, or gpu)");
            return 2;
        }
    };
    let (sandbox, policy) = if gpu {
        (
            snowlark_shell::gpu_process::sandboxed(),
            Policy::gpu_from_env(),
        )
    } else {
        (
            std::env::var_os("SNOWLARK_SANDBOX").is_none_or(|v| v != "0"),
            Policy::renderer_from_env(),
        )
    };
    let Some(profile) = std::env::var_os("SNOWLARK_PROFILE_DIR")
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::var_os("LOCALAPPDATA").map(|d| std::path::PathBuf::from(d).join("Snowlark"))
        })
    else {
        eprintln!("sandbox self-test: no profile folder (SNOWLARK_PROFILE_DIR, LOCALAPPDATA)");
        return 2;
    };
    // (labelled as the browser labels its profile, so the probe meets what a renderer would)
    let labelled =
        std::fs::create_dir_all(&profile).and_then(|()| snowlark_sandbox::protect_folder(&profile));
    if let Err(e) = labelled {
        eprintln!("sandbox self-test: the profile cannot be labelled: {e}");
        return 2;
    }
    let folder = profile.join(format!("sandbox-selftest-{}", std::process::id()));
    let targets = match Targets::prepare(folder) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("sandbox self-test: the targets cannot be made: {e}");
            return 2;
        }
    };
    let joined = targets
        .args()
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("|");
    let exe = std::env::current_exe().unwrap_or_default();
    let launch = snowlark_ipc::Launch::new(exe)
        .arg("--type=sandbox-probe")
        .env(TARGETS_VAR, joined)
        .sandbox_policy(sandbox.then_some(policy));
    let spawned = match launch.spawn() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("sandbox self-test: the probe process does not start: {e}");
            return 2;
        }
    };
    let Some(bits) = spawned.process().wait(Duration::from_secs(60)) else {
        spawned.process().kill();
        eprintln!("sandbox self-test: the probe process did not finish");
        return 2;
    };
    let expected = if sandbox {
        probes::expected_open(policy.lockdown)
    } else {
        (1 << PROBES.len()) - 1
    };
    let mut wrong = 0;
    if sandbox {
        println!(
            "sandbox ({}): lockdown token {}, integrity {} then {}",
            if gpu { "GPU process" } else { "renderer" },
            policy.lockdown.name(),
            policy.integrity.name(),
            policy.delayed.name()
        );
    } else {
        println!("sandbox: off");
    }
    if bits >> PROBES.len() != 0 {
        println!("the probe process failed: exit code {bits:#x}");
        return 1;
    }
    for (i, name) in PROBES.iter().enumerate() {
        let got = bits & (1 << i) != 0;
        let want = expected & (1 << i) != 0;
        let verdict = match (got, want) {
            (false, false) => "refused",
            (true, true) if sandbox => "succeeded (open at this level)",
            (true, true) => "succeeded",
            (true, false) => "SUCCEEDED, must be refused",
            (false, true) => "REFUSED, must succeed",
        };
        if got != want {
            wrong += 1;
        }
        println!("  {name}: {verdict}");
    }
    let heard = targets.messages();
    if !sandbox && heard == 0 {
        println!("  the window heard no message");
        wrong += 1;
    }
    if sandbox && heard != 0 {
        println!("  the window heard {heard} messages");
        wrong += 1;
    }
    if wrong == 0 {
        println!("sandbox self-test passed");
        0
    } else {
        println!("sandbox self-test FAILED: {wrong} wrong");
        1
    }
}

/// The probe process: locks down as a renderer does, runs the probes, exits with their bits.
pub fn probe() -> i32 {
    snowlark_sandbox::stop_impersonating();
    if let Err(e) = snowlark_sandbox::lock_down() {
        eprintln!("[sandbox probe] lock-down failed: {e}");
        return 1 << 16;
    }
    let args: Vec<std::ffi::OsString> = std::env::var(TARGETS_VAR)
        .unwrap_or_default()
        .split('|')
        .map(Into::into)
        .collect();
    let (bits, lines) = probes::run(&args);
    for line in lines {
        eprintln!("[sandbox probe] {line}");
    }
    bits as i32
}
