// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use std::cell::Cell;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::apply::{self, Applied, System};
use super::*;

const OWN: &str = "snowlark-preview-2026-11-22-c1cb0259";
const NEXT: &str = "snowlark-preview-2026-11-24-0123abcd";

/// A folder of its own under the temporary folder, removed when dropped.
struct Temp(PathBuf);

impl Temp {
    fn new(what: &str) -> Temp {
        let dir =
            std::env::temp_dir().join(format!("snowlark-update-{what}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Temp(dir)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn release_zip() -> Vec<u8> {
    zip::tests::make(&[
        (&format!("{NEXT}/snowlark.exe"), b"MZ the new program"),
        (&format!("{NEXT}/README.txt"), b"the new read me"),
    ])
}

fn feed_json(base: &str) -> String {
    format!(
        r#"[{{"tag_name":"preview-2026-11-24","html_url":"{base}/page","draft":false,"prerelease":true,"published_at":"2026-11-24T09:00:00Z","assets":[{{"name":"{NEXT}.zip","size":1,"browser_download_url":"{base}/{NEXT}.zip"}},{{"name":"{NEXT}.zip.sha256","size":1,"browser_download_url":"{base}/{NEXT}.zip.sha256"}}]}},{{"tag_name":"preview-2026-11-22","html_url":"{base}/old","draft":false,"prerelease":true,"published_at":"2026-11-22T08:09:31Z","assets":[{{"name":"{OWN}.zip","size":1,"browser_download_url":"{base}/{OWN}.zip"}},{{"name":"{OWN}.zip.sha256","size":1,"browser_download_url":"{base}/{OWN}.zip.sha256"}}]}}]"#
    )
}

/// A [`Fetch`] from a table of URL endings, counting its requests.
struct Table {
    entries: Vec<(String, Vec<u8>)>,
    requests: Cell<usize>,
}

impl Table {
    fn release(sha: &str) -> Table {
        let base = "https://example.test";
        Table {
            entries: vec![
                ("/releases".into(), feed_json(base).into_bytes()),
                (
                    format!("{NEXT}.zip.sha256"),
                    format!("{sha}  {NEXT}.zip\n").into_bytes(),
                ),
                (format!("{NEXT}.zip"), release_zip()),
            ],
            requests: Cell::new(0),
        }
    }
}

impl Fetch for Table {
    fn get(
        &self,
        url: &str,
        _accept: &str,
        max: u64,
        sink: &mut dyn FnMut(&[u8]) -> Result<(), String>,
    ) -> Result<(), String> {
        self.requests.set(self.requests.get() + 1);
        let (_, body) = self
            .entries
            .iter()
            .find(|(end, _)| url.ends_with(end.as_str()))
            .ok_or("HTTP 404")?;
        if body.len() as u64 > max {
            return Err("too long".into());
        }
        sink(body)
    }
}

struct Setup {
    _root: Temp,
    paths: Paths,
    install: PathBuf,
}

fn setup(what: &str) -> Setup {
    let root = Temp::new(what);
    let paths = Paths::in_profile(&root.0.join("profile"));
    let install = root.0.join("install");
    std::fs::create_dir_all(&install).unwrap();
    std::fs::write(install.join("snowlark.exe"), b"MZ the old program").unwrap();
    std::fs::write(install.join("README.txt"), b"the old read me").unwrap();
    Setup {
        _root: root,
        paths,
        install,
    }
}

fn accept(_: &Path) -> Result<(), String> {
    Ok(())
}

fn check<'a>(
    s: &'a Setup,
    fetch: &'a dyn Fetch,
    verify: &'a dyn Fn(&Path) -> Result<(), String>,
) -> Check<'a> {
    Check {
        paths: &s.paths,
        own: OWN,
        install_dir: &s.install,
        feed: "https://example.test/releases",
        fetch,
        verify,
        wanted: &|| true,
        forced: false,
    }
}

#[test]
fn a_check_is_due_once_a_day() {
    let day = CHECK_EVERY.as_secs();
    let mut state = State::default();
    assert!(state.due(1_000_000, OWN));
    state.last_check = Some(1_000_000);
    state.checked_by = Some(OWN.into());
    assert!(!state.due(1_000_000, OWN));
    assert!(!state.due(1_000_000 + day - 1, OWN));
    assert!(state.due(1_000_000 + day, OWN));
    // (the clock went back)
    assert!(state.due(999_999, OWN));

    // A check that found nothing is not made again the same day.
    let s = setup("daily");
    let fetch = Table::release(&sha256_hex(&release_zip()));
    let mut c = check(&s, &fetch, &accept);
    c.own = NEXT;
    assert_eq!(c.run(5_000_000), Outcome::Nothing);
    assert_eq!(fetch.requests.get(), 1);
    assert_eq!(c.run(5_000_000 + day - 60), Outcome::Nothing);
    assert_eq!(fetch.requests.get(), 1);
    assert_eq!(c.run(5_000_000 + day), Outcome::Nothing);
    assert_eq!(fetch.requests.get(), 2);
}

#[test]
fn nothing_is_requested_before_the_user_said_yes() {
    let s = setup("consent");
    let fetch = Table::release(&sha256_hex(&release_zip()));
    let mut c = check(&s, &fetch, &accept);
    c.wanted = &|| false;
    assert_eq!(c.run(5_000_000), Outcome::Nothing);
    assert_eq!(fetch.requests.get(), 0);
    // The window's side starts no thread for "no" (nor for a build that does not update).
    let updates = Updates::default();
    updates.set_wanted(false, &s.paths.dir);
    assert!(!updates.started.get());
    // The setting is off until it is answered.
    assert_eq!(crate::settings::Settings::default().update_check, None);
}

#[test]
fn a_newer_release_is_downloaded_checked_and_staged() {
    let s = setup("stage");
    let fetch = Table::release(&sha256_hex(&release_zip()));
    let verified = Cell::new(0);
    let verify = |exe: &Path| {
        verified.set(verified.get() + 1);
        assert_eq!(std::fs::read(exe).unwrap(), b"MZ the new program");
        Ok(())
    };
    let outcome = check(&s, &fetch, &verify).run(5_000_000);
    let Outcome::Staged(staged) = outcome else {
        panic!("{outcome:?}");
    };
    assert_eq!(staged.name, NEXT);
    assert_eq!(staged.files, ["snowlark.exe", "README.txt"]);
    assert_eq!(verified.get(), 1);
    let dir = s.paths.staged_dir(NEXT);
    assert_eq!(
        std::fs::read(dir.join("README.txt")).unwrap(),
        b"the new read me"
    );
    // (the zip is gone; the state says what is staged)
    assert!(!s.paths.dir.join("download").exists());
    assert_eq!(State::load(&s.paths).staged, Some(staged.clone()));
    // A later check reports it again without asking anything.
    let before = fetch.requests.get();
    assert_eq!(
        check(&s, &fetch, &verify).run(5_000_001),
        Outcome::Staged(staged)
    );
    assert_eq!(fetch.requests.get(), before);
}

const LATER: &str = "snowlark-preview-2026-11-25-4567cdef";

/// A list of `releases` (name, publication time), each with its zip and checksum under `base`.
fn list_of(base: &str, releases: &[(&str, &str)]) -> String {
    let items: Vec<String> = releases
        .iter()
        .map(|(name, published)| {
            format!(
                r#"{{"tag_name":"{name}","html_url":"{base}/{name}/page","draft":false,"prerelease":true,"published_at":"{published}","assets":[{{"name":"{name}.zip","size":1,"browser_download_url":"{base}/{name}.zip"}},{{"name":"{name}.zip.sha256","size":1,"browser_download_url":"{base}/{name}.zip.sha256"}}]}}"#
            )
        })
        .collect();
    format!("[{}]", items.join(","))
}

/// A [`Table`] with the list of `releases` and each one's zip and checksum.
fn table_of(releases: &[(&str, &str)]) -> Table {
    let base = "https://example.test";
    let mut entries = vec![("/releases".to_owned(), list_of(base, releases).into_bytes())];
    for (name, _) in releases {
        let program = format!("MZ {name}");
        let zip = zip::tests::make(&[(&format!("{name}/snowlark.exe"), program.as_bytes())]);
        let sum = format!("{}  {name}.zip\n", sha256_hex(&zip));
        entries.push((format!("{name}.zip.sha256"), sum.into_bytes()));
        entries.push((format!("{name}.zip"), zip));
    }
    Table {
        entries,
        requests: Cell::new(0),
    }
}

#[test]
fn a_release_published_after_the_staged_one_replaces_it_at_the_next_check() {
    let day = CHECK_EVERY.as_secs();
    let s = setup("restage");
    // The check reads a list made before the newest release was in it, and stages the one before.
    let early = table_of(&[
        (NEXT, "2026-11-24T09:00:00Z"),
        (OWN, "2026-11-22T08:09:31Z"),
    ]);
    let outcome = check(&s, &early, &accept).run(5_000_000);
    assert!(
        matches!(&outcome, Outcome::Staged(st) if st.name == NEXT),
        "{outcome:?}"
    );
    // Before a restart moved it in, the newest release is in the list.
    let now = table_of(&[
        (LATER, "2026-11-25T10:00:00Z"),
        (NEXT, "2026-11-24T09:00:00Z"),
        (OWN, "2026-11-22T08:09:31Z"),
    ]);
    // (not due yet: what is staged stays, nothing is asked)
    let outcome = check(&s, &now, &accept).run(5_000_000 + 60);
    assert!(
        matches!(&outcome, Outcome::Staged(st) if st.name == NEXT),
        "{outcome:?}"
    );
    assert_eq!(now.requests.get(), 0);
    // The next check that is due stages the newest one in its place.
    let outcome = check(&s, &now, &accept).run(5_000_000 + day);
    let Outcome::Staged(staged) = outcome else {
        panic!("{outcome:?}");
    };
    assert_eq!(staged.name, LATER);
    assert_eq!(State::load(&s.paths).staged, Some(staged));
    assert_eq!(
        std::fs::read(s.paths.staged_dir(LATER).join("snowlark.exe")).unwrap(),
        format!("MZ {LATER}").as_bytes()
    );
    assert!(!s.paths.staged_dir(NEXT).exists());
    // A due check that finds nothing newer than the staged release keeps it.
    let outcome = check(&s, &now, &accept).run(5_000_000 + 2 * day);
    assert!(
        matches!(&outcome, Outcome::Staged(st) if st.name == LATER),
        "{outcome:?}"
    );
    assert!(s.paths.staged_dir(LATER).is_dir());
}

#[test]
fn a_build_just_updated_into_checks_on_its_first_start() {
    let s = setup("updated-into");
    let now = table_of(&[
        (LATER, "2026-11-25T10:00:00Z"),
        (NEXT, "2026-11-24T09:00:00Z"),
        (OWN, "2026-11-22T08:09:31Z"),
    ]);
    // The build it was updated from checked a minute ago (and chose NEXT from an older list).
    State {
        last_check: Some(5_000_000),
        checked_by: Some(OWN.into()),
        ..State::default()
    }
    .save(&s.paths)
    .unwrap();
    let mut c = check(&s, &now, &accept);
    c.own = NEXT;
    let outcome = c.run(5_000_060);
    assert!(
        matches!(&outcome, Outcome::Staged(st) if st.name == LATER),
        "{outcome:?}"
    );
    let state = State::load(&s.paths);
    assert_eq!(state.last_check, Some(5_000_060));
    assert_eq!(state.checked_by.as_deref(), Some(NEXT));
    // A state written by a build that did not keep who checked is another build's too.
    let s = setup("updated-into-old-state");
    std::fs::create_dir_all(&s.paths.dir).unwrap();
    std::fs::write(
        s.paths.state_file(),
        br#"{ "lastCheck": 5000000, "staged": null, "lastError": null }"#,
    )
    .unwrap();
    let mut c = check(&s, &now, &accept);
    c.own = NEXT;
    assert!(matches!(c.run(5_000_060), Outcome::Staged(st) if st.name == LATER));
    // Its own check is not made again the same day.
    let requests = now.requests.get();
    c.run(5_000_120);
    assert_eq!(now.requests.get(), requests);
}

#[test]
fn a_download_whose_checksum_differs_is_deleted() {
    let s = setup("checksum");
    let fetch = Table::release(&"0".repeat(64));
    let outcome = check(&s, &fetch, &accept).run(5_000_000);
    assert!(
        matches!(&outcome, Outcome::Failed(e) if e.contains("SHA-256")),
        "{outcome:?}"
    );
    assert!(!s.paths.dir.join("download").exists());
    assert!(!s.paths.staged_dir(NEXT).exists());
    assert_eq!(State::load(&s.paths).staged, None);
}

#[test]
fn a_failed_check_is_kept_in_the_state_and_shown_until_one_goes_through() {
    let s = setup("failed");
    let bad = Table::release(&"0".repeat(64));
    let outcome = check(&s, &bad, &accept).run(5_000_000);
    let reason = match &outcome {
        Outcome::Failed(e) => e.clone(),
        other => panic!("{other:?}"),
    };
    // (shown to the user, and kept in state.json for the next start)
    assert_eq!(outcome.shown(), Some(reason.as_str()));
    assert_eq!(State::load(&s.paths).last_error, Some(reason.clone()));
    let json = std::fs::read_to_string(s.paths.state_file()).unwrap();
    assert!(json.contains("\"lastError\""), "{json}");
    // A start the same day is not due: nothing runs, the reason stays.
    assert_eq!(check(&s, &bad, &accept).run(5_000_100), Outcome::Nothing);
    assert_eq!(State::load(&s.paths).last_error, Some(reason));
    // The next day's check goes through: the reason is gone.
    let good = Table::release(&sha256_hex(&release_zip()));
    let day = CHECK_EVERY.as_secs();
    assert!(matches!(
        check(&s, &good, &accept).run(5_000_000 + day + 1),
        Outcome::Staged(_)
    ));
    assert_eq!(State::load(&s.paths).last_error, None);
}

#[test]
fn a_list_that_could_not_be_asked_for_is_recorded_but_not_shown() {
    let s = setup("offline");
    // (no entries: every URL is an HTTP 404, as a refusal or no network is)
    let nothing = Table {
        entries: Vec::new(),
        requests: Cell::new(0),
    };
    let outcome = check(&s, &nothing, &accept).run(5_000_000);
    assert!(matches!(&outcome, Outcome::Failed(_)), "{outcome:?}");
    assert_eq!(outcome.shown(), None);
    assert!(State::load(&s.paths).last_error.is_some());
    // A list that came but is not one is shown.
    let junk = Table {
        entries: vec![("/releases".into(), b"<html>".to_vec())],
        requests: Cell::new(0),
    };
    let outcome = check(&s, &junk, &accept).run(5_000_000 + CHECK_EVERY.as_secs());
    assert!(
        outcome.shown().is_some_and(|e| e.contains("not a list")),
        "{outcome:?}"
    );
}

#[test]
fn a_zip_with_backslash_names_fails_and_says_why() {
    let s = setup("backslash");
    let bad_zip = zip::tests::make(&[(&format!(r"{NEXT}\snowlark.exe"), b"MZ")]);
    let mut fetch = Table::release(&sha256_hex(&bad_zip));
    fetch.entries.retain(|(e, _)| e != &format!("{NEXT}.zip"));
    fetch.entries.push((format!("{NEXT}.zip"), bad_zip));
    let outcome = check(&s, &fetch, &accept).run(5_000_000);
    assert!(
        outcome.shown().is_some_and(|e| e.starts_with("the zip")),
        "{outcome:?}"
    );
    assert!(!s.paths.staged_dir(NEXT).exists());
    assert!(State::load(&s.paths).last_error.is_some());
}

#[test]
fn an_update_by_another_signer_is_deleted() {
    let s = setup("signer");
    let fetch = Table::release(&sha256_hex(&release_zip()));
    let other = |_: &Path| Err("the update is signed by another signer".to_owned());
    let outcome = check(&s, &fetch, &other).run(5_000_000);
    assert!(
        matches!(&outcome, Outcome::Failed(e) if e.contains("another signer")),
        "{outcome:?}"
    );
    assert!(!s.paths.staged_dir(NEXT).exists());
    assert!(!s
        .paths
        .staged_dir(NEXT)
        .with_extension("unpacking")
        .exists());
    assert_eq!(State::load(&s.paths).staged, None);
    // The real check refuses an unsigned executable (a test binary is never signed).
    assert!(verify_signer(&std::env::current_exe().unwrap()).is_err());
}

#[test]
fn an_install_that_cannot_be_written_points_at_the_release_page() {
    let mut s = setup("readonly");
    s.install = s.install.join("not there");
    let fetch = Table::release(&sha256_hex(&release_zip()));
    assert_eq!(
        check(&s, &fetch, &accept).run(5_000_000),
        Outcome::CannotWrite {
            name: NEXT.into(),
            page: "https://example.test/page".into()
        }
    );
    // (only the list was asked for)
    assert_eq!(fetch.requests.get(), 1);
}

fn staged(s: &Setup) -> Staged {
    let fetch = Table::release(&sha256_hex(&release_zip()));
    match check(s, &fetch, &accept).run(5_000_000) {
        Outcome::Staged(st) => st,
        o => panic!("{o:?}"),
    }
}

fn system<'a>(
    s: &'a Setup,
    exe: &'a Path,
    launch: &'a dyn Fn(&Path) -> std::io::Result<()>,
) -> System<'a> {
    System {
        paths: &s.paths,
        exe,
        verify: &accept,
        others_running: &|| false,
        launch,
        wait: Duration::from_millis(300),
    }
}

#[test]
fn the_next_start_moves_the_release_in_and_starts_it() {
    let s = setup("apply");
    staged(&s);
    let exe = s.install.join("snowlark.exe");
    let launched = Cell::new(None);
    let launch = |p: &Path| {
        launched.set(Some(p.to_owned()));
        Ok(())
    };
    assert_eq!(
        apply::at_start(&system(&s, &exe, &launch)),
        Applied::Started
    );
    assert_eq!(launched.take(), Some(exe.clone()));
    assert_eq!(std::fs::read(&exe).unwrap(), b"MZ the new program");
    assert_eq!(
        std::fs::read(s.install.join("README.txt")).unwrap(),
        b"the new read me"
    );
    // The old files are set aside until a later start removes them.
    assert_eq!(
        std::fs::read(s.install.join("snowlark.exe.update-old")).unwrap(),
        b"MZ the old program"
    );
    assert_eq!(State::load(&s.paths).staged, None);
    assert!(!s.paths.staged_dir(NEXT).exists());
    apply::remove_old_copies(&s.install);
    let mut left: Vec<String> = std::fs::read_dir(&s.install)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    left.sort();
    assert_eq!(left, ["README.txt", "snowlark.exe"]);
    // Nothing staged: the start goes on.
    assert_eq!(apply::at_start(&system(&s, &exe, &launch)), Applied::No);
}

#[test]
fn a_failed_move_puts_every_file_back() {
    let s = setup("rollback");
    staged(&s);
    let exe = s.install.join("snowlark.exe");
    // (the second file cannot be copied in: a folder is where its copy goes)
    std::fs::create_dir_all(s.install.join("README.txt.update-new").join("x")).unwrap();
    let launch = |_: &Path| -> std::io::Result<()> { panic!("started after a failed move") };
    assert_eq!(apply::at_start(&system(&s, &exe, &launch)), Applied::No);
    assert_eq!(std::fs::read(&exe).unwrap(), b"MZ the old program");
    assert_eq!(
        std::fs::read(s.install.join("README.txt")).unwrap(),
        b"the old read me"
    );
    assert!(!s.install.join("snowlark.exe.update-old").exists());
    assert!(!s.install.join("snowlark.exe.update-new").exists());
    // The release stays staged for the next start.
    assert_eq!(
        State::load(&s.paths).staged.map(|st| st.name),
        Some(NEXT.into())
    );
    assert!(s.paths.staged_dir(NEXT).is_dir());
}

#[test]
fn a_new_executable_that_does_not_start_is_moved_out_again() {
    let s = setup("nolaunch");
    staged(&s);
    let exe = s.install.join("snowlark.exe");
    let launch = |_: &Path| Err(std::io::Error::other("cannot start"));
    assert_eq!(apply::at_start(&system(&s, &exe, &launch)), Applied::No);
    assert_eq!(std::fs::read(&exe).unwrap(), b"MZ the old program");
    assert_eq!(
        std::fs::read(s.install.join("README.txt")).unwrap(),
        b"the old read me"
    );
    assert!(State::load(&s.paths).staged.is_some());
}

#[test]
fn nothing_moves_while_another_process_of_the_install_runs() {
    let s = setup("others");
    staged(&s);
    let exe = s.install.join("snowlark.exe");
    let launch = |_: &Path| -> std::io::Result<()> { panic!("started while another runs") };
    let mut sys = system(&s, &exe, &launch);
    sys.others_running = &|| true;
    assert_eq!(apply::at_start(&sys), Applied::No);
    assert_eq!(std::fs::read(&exe).unwrap(), b"MZ the old program");
    assert!(State::load(&s.paths).staged.is_some());
    // A staged release whose executable no longer verifies is dropped.
    let mut sys = system(&s, &exe, &launch);
    sys.verify = &|_| Err("changed".into());
    assert_eq!(apply::at_start(&sys), Applied::No);
    assert_eq!(State::load(&s.paths).staged, None);
    assert!(!s.paths.staged_dir(NEXT).exists());
}

/// Serves the routes `routes` makes from the server's origin (path, body) over HTTP on this
/// machine, one connection at a time, until the test process ends; gives the origin. A body
/// `REDIRECT <url>` is a 302 to that URL.
fn serve(routes: impl FnOnce(&str) -> Vec<(String, Vec<u8>)>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let routes = routes(&origin);
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let Ok(mut conn) = conn else { continue };
            let mut reader = BufReader::new(conn.try_clone().unwrap());
            let mut line = String::new();
            if reader.read_line(&mut line).is_err() {
                continue;
            }
            let path = line.split_whitespace().nth(1).unwrap_or("").to_owned();
            // (the rest of the request's head)
            loop {
                let mut h = String::new();
                if reader.read_line(&mut h).is_err() || h.trim().is_empty() {
                    break;
                }
            }
            let (status, body) = match routes.iter().find(|(p, _)| *p == path) {
                Some((_, b)) => ("200 OK", b.clone()),
                None => ("404 Not Found", b"no".to_vec()),
            };
            if let Some(to) = body.strip_prefix(b"REDIRECT ") {
                let to = String::from_utf8_lossy(to);
                let _ = write!(
                    conn,
                    "HTTP/1.1 302 Found\r\nLocation: {to}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                continue;
            }
            let _ = write!(
                conn,
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nContent-Type: application/octet-stream\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = conn.write_all(&body);
        }
    });
    origin
}

#[test]
fn a_check_over_a_local_feed_stages_the_release() {
    let zip = release_zip();
    // (the zip's address redirects to another origin, as the site's downloads do)
    let files = serve(|_| vec![(format!("/{NEXT}.zip"), zip.clone())]);
    let origin = serve(|origin| {
        let feed = feed_json(origin).replace(
            &format!("{origin}/{NEXT}.zip\""),
            &format!("{origin}/go/{NEXT}.zip\""),
        );
        vec![
            ("/releases".to_owned(), feed.into_bytes()),
            (
                format!("/{NEXT}.zip.sha256"),
                format!("{}  {NEXT}.zip\n", sha256_hex(&zip)).into_bytes(),
            ),
            (
                format!("/go/{NEXT}.zip"),
                format!("REDIRECT {files}/{NEXT}.zip").into_bytes(),
            ),
        ]
    });
    let s = setup("local");
    let fetch = NetFetch::start().unwrap();
    let feed = format!("{origin}/releases");
    let c = Check {
        feed: &feed,
        fetch: &fetch,
        ..check(&s, &fetch, &accept)
    };
    let outcome = c.run(now());
    assert!(
        matches!(&outcome, Outcome::Staged(st) if st.name == NEXT),
        "{outcome:?}"
    );
    assert_eq!(
        std::fs::read(s.paths.staged_dir(NEXT).join("snowlark.exe")).unwrap(),
        b"MZ the new program"
    );
}

// The check by hand ("Check for updates" on the About page): the same `Check`, asked for now.

use std::sync::atomic::AtomicUsize;
use std::sync::mpsc;

/// Waits (up to 10 s) until `done`.
fn wait_for(what: &str, done: impl Fn() -> bool) {
    for _ in 0..2000 {
        if done() {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("timed out waiting for {what}");
}

fn a_staged_release() -> Staged {
    Staged {
        name: NEXT.into(),
        page: "https://example.test/page".into(),
        files: vec!["snowlark.exe".into()],
    }
}

#[test]
fn a_check_by_hand_says_checking_and_then_what_it_found() {
    let cases = [
        (Outcome::Nothing, true, Status::UpToDate),
        (
            Outcome::Staged(a_staged_release()),
            false,
            Status::Staged { name: NEXT.into() },
        ),
        (
            Outcome::CannotWrite {
                name: NEXT.into(),
                page: "https://example.test/page".into(),
            },
            true,
            Status::CannotWrite {
                name: NEXT.into(),
                page: "https://example.test/page".into(),
            },
        ),
        (
            Outcome::Failed("the checksum: HTTP 404".into()),
            true,
            Status::Failed("the checksum: HTTP 404".into()),
        ),
        (
            Outcome::Failed(format!("{LIST_UNREACHED}offline")),
            true,
            Status::Failed(format!("{LIST_UNREACHED}offline")),
        ),
    ];
    for (outcome, checked, status) in cases {
        let updates = Updates::default();
        assert_eq!(updates.status(), Status::Idle);
        let (release, wait) = mpsc::channel::<()>();
        let result = outcome.clone();
        updates.check_with(move |forced| {
            assert!(forced, "a check by hand is forced");
            wait.recv().unwrap();
            (result.clone(), checked)
        });
        // (at once, before the check has an answer)
        assert_eq!(updates.status(), Status::Checking);
        assert_eq!(updates.outcome(), None);
        assert!(updates.by_hand.get());
        let generation = updates.generation();
        release.send(()).unwrap();
        wait_for("the answer", || updates.status() != Status::Checking);
        assert_eq!(updates.status(), status, "{outcome:?}");
        assert_eq!(updates.outcome(), Some(outcome));
        assert_ne!(updates.generation(), generation);
    }
}

#[test]
fn pressing_the_button_while_a_check_runs_starts_no_second_one() {
    let updates = Updates::default();
    let runs = Arc::new(AtomicUsize::new(0));
    let (release, wait) = mpsc::channel::<()>();
    let counted = runs.clone();
    updates.check_with(move |_| {
        counted.fetch_add(1, Ordering::SeqCst);
        wait.recv().unwrap();
        (Outcome::Nothing, true)
    });
    wait_for("the first check", || runs.load(Ordering::SeqCst) == 1);
    for _ in 0..3 {
        let counted = runs.clone();
        updates.check_with(move |_| {
            counted.fetch_add(10, Ordering::SeqCst);
            (Outcome::Failed("a second check".into()), true)
        });
    }
    assert_eq!(updates.status(), Status::Checking);
    release.send(()).unwrap();
    wait_for("the answer", || updates.status() != Status::Checking);
    // (the answer is the first one's, and nobody ran the others)
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(updates.status(), Status::UpToDate);
    assert_eq!(runs.load(Ordering::SeqCst), 1);
    // A press after it has finished is a new check.
    updates.check_with(|_| (Outcome::Failed("again".into()), true));
    wait_for("the next one", || {
        updates.status() == Status::Failed("again".into())
    });
}

#[test]
fn a_press_while_the_automatic_check_runs_is_answered_by_one_by_hand_after_it() {
    let updates = Updates::default();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let (release, wait) = mpsc::channel::<()>();
    let seen = calls.clone();
    // (the automatic check, as `set_wanted` starts it)
    updates.spawn(false, Duration::ZERO, None, move |forced| {
        seen.lock().unwrap().push(forced);
        wait.recv().unwrap();
        (Outcome::Nothing, forced)
    });
    wait_for("the automatic check", || calls.lock().unwrap().len() == 1);
    updates.check_with(|_| unreachable!("the running check's runner follows it"));
    updates.check_with(|_| unreachable!("once"));
    assert_eq!(updates.status(), Status::Checking);
    // The automatic one ends (it was not due: no answer), and the one by hand follows it.
    release.send(()).unwrap();
    wait_for("the one by hand", || calls.lock().unwrap().len() == 2);
    assert_eq!(*calls.lock().unwrap(), [false, true]);
    assert_eq!(updates.status(), Status::Checking);
    assert_eq!(updates.outcome(), None);
    release.send(()).unwrap();
    wait_for("its answer", || updates.status() == Status::UpToDate);
    assert_eq!(calls.lock().unwrap().len(), 2);
}

#[test]
fn an_automatic_check_that_was_not_due_says_nothing_on_the_page() {
    let updates = Updates::default();
    let done = Arc::new(AtomicBool::new(false));
    let flag = done.clone();
    updates.spawn(false, Duration::ZERO, None, move |_| {
        flag.store(true, Ordering::SeqCst);
        (Outcome::Nothing, false)
    });
    wait_for("the check", || updates.outcome().is_some());
    assert!(done.load(Ordering::SeqCst));
    assert_eq!(updates.status(), Status::Idle);
    assert_eq!(updates.generation(), 0);
    // One that did ask for the list says so (a newer release is shown from the first check on).
    updates.spawn(false, Duration::ZERO, None, |_| {
        (Outcome::Staged(a_staged_release()), false)
    });
    wait_for("the next check", || updates.status() != Status::Idle);
    assert_eq!(updates.status(), Status::Staged { name: NEXT.into() });
}

#[test]
fn the_automatic_check_looks_again_while_the_window_stays_open() {
    let updates = Updates::default();
    let runs = Arc::new(AtomicUsize::new(0));
    let by_hand = Arc::new(AtomicUsize::new(0));
    let (counted, pressed) = (runs.clone(), by_hand.clone());
    updates.spawn(
        false,
        Duration::ZERO,
        Some(Duration::from_millis(10)),
        move |forced| {
            // (a press while this one runs is made by this runner, after it)
            if forced {
                pressed.fetch_add(1, Ordering::SeqCst);
                return (Outcome::Nothing, true);
            }
            counted.fetch_add(1, Ordering::SeqCst);
            (Outcome::Nothing, false)
        },
    );
    wait_for("three checks", || runs.load(Ordering::SeqCst) >= 3);
    // (one by hand is made once, not again)
    let pressed = by_hand.clone();
    updates.check_with(move |_| {
        pressed.fetch_add(1, Ordering::SeqCst);
        (Outcome::Nothing, true)
    });
    wait_for("the one by hand", || by_hand.load(Ordering::SeqCst) == 1);
    let seen = runs.load(Ordering::SeqCst);
    wait_for("the automatic ones going on", || {
        runs.load(Ordering::SeqCst) >= seen + 2
    });
    assert_eq!(by_hand.load(Ordering::SeqCst), 1);
    // The window's side gone, the thread ends.
    drop(updates);
    std::thread::sleep(Duration::from_millis(50));
    let last = runs.load(Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(runs.load(Ordering::SeqCst), last);
}

#[test]
fn a_check_by_hand_is_made_when_none_is_due_and_moves_the_next_automatic_one() {
    let day = CHECK_EVERY.as_secs();
    let s = setup("by-hand");
    let fetch = Table::release(&sha256_hex(&release_zip()));
    let mut c = check(&s, &fetch, &accept);
    c.own = NEXT;
    // The setting is off (or not answered): the automatic check asks nothing...
    c.wanted = &|| false;
    assert_eq!(c.run_checked(5_000_000), (Outcome::Nothing, false));
    assert_eq!(fetch.requests.get(), 0);
    // ...the user's press does (and the answer is "up to date").
    c.forced = true;
    assert_eq!(c.run_checked(5_000_000), (Outcome::Nothing, true));
    assert_eq!(fetch.requests.get(), 1);
    // Not due again the same day, by hand or not, until a press...
    c.forced = false;
    c.wanted = &|| true;
    assert_eq!(c.run_checked(5_000_000 + 60), (Outcome::Nothing, false));
    assert_eq!(fetch.requests.get(), 1);
    c.forced = true;
    assert_eq!(c.run_checked(5_000_000 + 3600), (Outcome::Nothing, true));
    assert_eq!(fetch.requests.get(), 2);
    // ...which is the time the next automatic check counts from.
    assert_eq!(State::load(&s.paths).last_check, Some(5_000_000 + 3600));
    c.forced = false;
    assert_eq!(c.run_checked(5_000_000 + day), (Outcome::Nothing, false));
    assert_eq!(fetch.requests.get(), 2);
    assert_eq!(
        c.run_checked(5_000_000 + 3600 + day),
        (Outcome::Nothing, true)
    );
    assert_eq!(fetch.requests.get(), 3);
}

#[test]
fn a_check_by_hand_downloads_through_the_same_checks_and_reports_what_fails() {
    // The release's checksum does not match: the same refusal as the automatic check.
    let s = setup("by-hand-stage");
    let bad = Table::release(&"0".repeat(64));
    let mut c = check(&s, &bad, &accept);
    c.forced = true;
    let (outcome, checked) = c.run_checked(5_000_000);
    assert!(checked);
    assert!(
        matches!(&outcome, Outcome::Failed(e) if e.contains("SHA-256")),
        "{outcome:?}"
    );
    assert!(!s.paths.staged_dir(NEXT).exists());
    // A release without a checksum file is the answer "no checksum file" (not a stale one).
    let mut table = Table::release("x");
    table.entries.retain(|(end, _)| !end.ends_with(".sha256"));
    let mut c = check(&s, &table, &accept);
    c.forced = true;
    let (outcome, _) = c.run_checked(5_000_001);
    assert!(
        matches!(&outcome, Outcome::Failed(e) if e.starts_with("the checksum")),
        "{outcome:?}"
    );
    // The signature check runs on a check by hand as on the automatic one.
    let good = Table::release(&sha256_hex(&release_zip()));
    let refuse = |_: &Path| Err("the update is signed by another signer".to_owned());
    let mut c = check(&s, &good, &refuse);
    c.forced = true;
    let (outcome, _) = c.run_checked(5_000_002);
    assert!(
        matches!(&outcome, Outcome::Failed(e) if e.contains("another signer")),
        "{outcome:?}"
    );
    assert!(!s.paths.staged_dir(NEXT).exists());
    // And one that passes is staged; a later press asks the list again (for a release published
    // since) and, finding none, reports the staged one without downloading it again.
    let mut c = check(&s, &good, &accept);
    c.forced = true;
    let (outcome, _) = c.run_checked(5_000_003);
    assert!(matches!(outcome, Outcome::Staged(_)), "{outcome:?}");
    let before = good.requests.get();
    assert!(matches!(c.run_checked(5_000_004).0, Outcome::Staged(_)));
    assert_eq!(good.requests.get(), before + 1);
}

#[test]
fn this_build_checks_by_hand_only_where_it_checks_at_all() {
    // (the test build is not a release)
    assert!(!Updates::available());
    let updates = Updates::default();
    assert!(!updates.check_now(Path::new("unused")));
    assert_eq!(updates.status(), Status::Idle);
    assert!(!updates.by_hand.get());
}

/// One real read of the list of releases: it answers, and it is a list (run by hand, never in a
/// normal test run).
#[test]
#[ignore = "reads the real list of releases on the network"]
fn the_real_list_of_releases_reads() {
    let fetch = NetFetch::start().unwrap();
    let body = fetch
        .get_all(FEED, "application/vnd.github+json", 4 << 20)
        .unwrap();
    let list = feed::parse(&body).unwrap();
    eprintln!(
        "{} bytes, {} release(s) with a checksum",
        body.len(),
        list.len()
    );
    let all: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(all.as_array().is_some_and(|a| !a.is_empty()));
}
