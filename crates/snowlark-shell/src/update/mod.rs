// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Updates: with the user's consent (the `updateCheck` setting, asked on the first start of the
//! window), a background check of the project's list of releases at most once a day (and on the
//! first start of a build that has not checked yet, such as one just updated into), the download
//! of a newer release into the profile, and its switch on the next start.
//!
//! - Nothing is sent before the user said yes. The check is one request for the list of releases
//!   ([`FEED`]) with a generic User-Agent, no cookies and no other identifier; a refusal (the
//!   site's rate limit, or no network) is quietly left until the next day.
//! - Any other failure (a download that does not match its checksum, a zip with unsafe names, an
//!   unsigned executable, an unwritable profile) is kept in `state.json` (`lastError`, until a check
//!   goes through) and shown once in the window ([`Outcome::shown`]), with the releases' page.
//! - The check runs on a thread of its own at background priority, a few seconds after the first
//!   window shows ([`FIRST_CHECK_AFTER`]), and again whenever one is due while the window stays
//!   open ([`RECHECK_AFTER`]); the window never waits for it.
//! - A newer release ([`feed::newer`]) is downloaded, and kept only when the zip's SHA-256 is the
//!   one published beside it and the `snowlark.exe` in it is validly signed by the signer of the
//!   running executable ([`verify_signer`]). It is unpacked into the profile's `update` folder
//!   ([`Paths`]) and the window says it is ready ([`Outcome::Staged`]). A check that is due while
//!   a release waits to be moved in looks for one published after it, and stages that instead.
//! - The next start moves it in ([`apply`]).
//! - A build knows its own release from the build (`SNOWLARK_RELEASE`, set by the release script);
//!   a build without one never checks. Only the window checks: the headless modes, and a run that
//!   opens only an Incognito window, never do.
//!
//! `SNOWLARK_UPDATE_FEED=<url>` points the check at another list (a test's local server), and with
//! it `SNOWLARK_UPDATE_RELEASE=<name>` stands for the build's release.

pub mod apply;
pub mod feed;
mod zip;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// This build's release name (`snowlark-preview-<date>-<commit>`), empty for a build that is not a
/// release's.
pub const RELEASE: &str = env!("SNOWLARK_RELEASE");
/// The list of releases.
pub const FEED: &str = "https://api.github.com/repos/snowlark-browser/snowlark/releases";
/// The releases' page, for a user who updates by hand.
pub const RELEASES_PAGE: &str = "https://github.com/snowlark-browser/snowlark/releases";
/// The User-Agent of the check and the downloads: the product, nothing about this copy.
pub const USER_AGENT: &str = "Snowlark-Update-Check";
/// How long after the first window shows the check starts.
pub const FIRST_CHECK_AFTER: Duration = Duration::from_secs(5);
/// At most one check in this time.
pub const CHECK_EVERY: Duration = Duration::from_secs(24 * 60 * 60);
/// While the window stays open, how often the check's thread looks whether one is due.
pub const RECHECK_AFTER: Duration = Duration::from_secs(60 * 60);
/// The largest list of releases read.
const MAX_FEED: u64 = 4 << 20;
/// The largest release zip downloaded.
const MAX_ZIP: u64 = 1 << 30;

/// The release this build is, when it checks for updates at all: [`RELEASE`], or with
/// `SNOWLARK_UPDATE_FEED` set, `SNOWLARK_UPDATE_RELEASE`. Never on Linux: releases there are not
/// signed yet, so a build cannot check that an update comes from its own signer.
pub fn own_release() -> Option<String> {
    if cfg!(not(windows)) {
        return None;
    }
    if std::env::var_os("SNOWLARK_UPDATE_FEED").is_some() {
        return std::env::var("SNOWLARK_UPDATE_RELEASE")
            .ok()
            .filter(|r| feed::release_date(r).is_some());
    }
    (feed::release_date(RELEASE).is_some()).then(|| RELEASE.to_owned())
}

/// The list of releases the check reads.
pub fn feed_url() -> String {
    std::env::var("SNOWLARK_UPDATE_FEED").unwrap_or_else(|_| FEED.to_owned())
}

/// `SNOWLARK_TRACE=1`: the updates' steps go to stderr (`[update]` lines).
pub fn trace() -> bool {
    std::env::var_os("SNOWLARK_TRACE").is_some_and(|v| v == "1")
}

/// Seconds since the Unix epoch.
pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The profile's `update` folder: `state.json`, the download in progress, the staged release.
#[derive(Clone, Debug)]
pub struct Paths {
    pub dir: PathBuf,
}

impl Paths {
    pub fn in_profile(profile_dir: &Path) -> Paths {
        Paths {
            dir: profile_dir.join("update"),
        }
    }

    pub fn state_file(&self) -> PathBuf {
        self.dir.join("state.json")
    }

    fn download_dir(&self) -> PathBuf {
        self.dir.join("download")
    }

    /// Where release `name` is unpacked.
    pub fn staged_dir(&self, name: &str) -> PathBuf {
        self.dir.join("staged").join(name)
    }
}

/// What the profile keeps of the updates.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct State {
    /// When the list was last asked for (seconds since the Unix epoch).
    pub last_check: Option<u64>,
    /// The release of the build that made the last check.
    pub checked_by: Option<String>,
    /// A release downloaded, checked and unpacked, waiting for the next start.
    pub staged: Option<Staged>,
    /// Why the last check failed, until a later check goes through.
    pub last_error: Option<String>,
}

/// A staged release.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Staged {
    /// Its release name (its folder's name too).
    pub name: String,
    /// Its page.
    pub page: String,
    /// The files it has, all of which replace the install's.
    pub files: Vec<String>,
}

impl State {
    pub fn load(paths: &Paths) -> State {
        std::fs::read(paths.state_file())
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, paths: &Paths) -> std::io::Result<()> {
        std::fs::create_dir_all(&paths.dir)?;
        let json = serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?;
        crate::restore::write_atomic(&paths.state_file(), &json)
    }

    /// Whether a check by the build of release `own` is due at `now`: never checked, a day or more
    /// since the last one, the clock went back past it, or the last one was another build's (the
    /// one this build was updated from: what it chose may already have been superseded).
    pub fn due(&self, now: u64, own: &str) -> bool {
        if self.checked_by.as_deref() != Some(own) {
            return true;
        }
        match self.last_check {
            None => true,
            Some(t) => now < t || now - t >= CHECK_EVERY.as_secs(),
        }
    }
}

/// How the check gets a URL's body (the network, or a test's).
pub trait Fetch {
    /// GETs `url` and gives its body to `sink` in parts; an error for a status other than 200, a
    /// body longer than `max`, or a network error.
    fn get(
        &self,
        url: &str,
        accept: &str,
        max: u64,
        sink: &mut dyn FnMut(&[u8]) -> Result<(), String>,
    ) -> Result<(), String>;

    fn get_all(&self, url: &str, accept: &str, max: u64) -> Result<Vec<u8>, String> {
        let mut out = Vec::new();
        self.get(url, accept, max, &mut |b| {
            out.extend_from_slice(b);
            Ok(())
        })?;
        Ok(out)
    }
}

/// [`Fetch`] over a network stack of its own: in memory only (no cookies, no cache, nothing of the
/// profile), with [`USER_AGENT`].
pub struct NetFetch {
    net: snowlark_net::NetThread,
}

impl NetFetch {
    pub fn start() -> Result<NetFetch, String> {
        let config = snowlark_net::NetConfig {
            profile_dir: None,
            user_agent: USER_AGENT.to_owned(),
            http_cache: false,
            ..snowlark_net::NetConfig::default()
        };
        let net = snowlark_net::NetThread::start(config).map_err(|e| e.message)?;
        Ok(NetFetch { net })
    }
}

impl Fetch for NetFetch {
    fn get(
        &self,
        url: &str,
        accept: &str,
        max: u64,
        sink: &mut dyn FnMut(&[u8]) -> Result<(), String>,
    ) -> Result<(), String> {
        use snowlark_net::{CredentialsMode, FetchEvent, Referrer, Request, Url};
        let url = Url::parse(url).map_err(|e| e.to_string())?;
        let mut request = Request::new(url);
        request.credentials = CredentialsMode::Omit;
        request.referrer = Referrer::NoReferrer;
        request.initiator_type = "update-check".into();
        request.headers.append("Accept", accept);
        request.headers.append("User-Agent", USER_AGENT);
        let mut stream = self.net.client().fetch(request);
        let mut length = 0u64;
        while let Some(event) = stream.next_blocking() {
            match event {
                FetchEvent::Head(head) if head.status != 200 => {
                    return Err(format!("HTTP {}", head.status));
                }
                FetchEvent::Head(_) | FetchEvent::Violation(_) => {}
                FetchEvent::Body(chunk) => {
                    length += chunk.len() as u64;
                    if length > max {
                        return Err(format!("more than {max} bytes"));
                    }
                    sink(&chunk)?;
                }
                FetchEvent::Done => return Ok(()),
                FetchEvent::Error(e) => return Err(e.message),
            }
        }
        Err("the response ended early".into())
    }
}

/// Checks that `exe` is validly signed by the signer of the running executable.
#[cfg(not(windows))]
pub fn verify_signer(_exe: &Path) -> Result<(), String> {
    Err("updates are not signed on this system".into())
}

/// Checks that `exe` is validly signed by the signer of the running executable.
#[cfg(windows)]
pub fn verify_signer(exe: &Path) -> Result<(), String> {
    use snowlark_ipc::win::signing::signer_of;
    let own = std::env::current_exe().map_err(|e| e.to_string())?;
    let mine = signer_of(&own).map_err(|e| format!("this build: {e}"))?;
    let theirs = signer_of(exe).map_err(|e| format!("the update: {e}"))?;
    if mine.same_as(&theirs) {
        Ok(())
    } else {
        Err("the update is signed by another signer".into())
    }
}

/// What a check found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Nothing newer (or not due yet).
    Nothing,
    /// A newer release is staged for the next start.
    Staged(Staged),
    /// A newer release exists, but the folder the browser runs from cannot be written: it is
    /// updated by hand from `page`.
    CannotWrite { name: String, page: String },
    /// The check or the download failed (it is tried again the next day).
    Failed(String),
}

impl Outcome {
    /// The reason to show the user, for a failure that is not the network's: a list of releases
    /// that could not be asked for (no network, the site's rate limit) is left quietly, the rest is
    /// not.
    pub fn shown(&self) -> Option<&str> {
        match self {
            Outcome::Failed(e) if !e.starts_with(LIST_UNREACHED) => Some(e),
            _ => None,
        }
    }
}

/// How a failure to get the list of releases begins.
pub const LIST_UNREACHED: &str = "the list of releases could not be asked for: ";

/// What the About page says of the updates: where a check asked for by hand stands.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Status {
    /// No check has been asked for in this run.
    #[default]
    Idle,
    /// A check is running.
    Checking,
    /// The list was read and nothing in it is newer than this build.
    UpToDate,
    /// A newer release is staged for the next start.
    Staged { name: String },
    /// A newer release exists, but this install cannot be written: it is updated by hand.
    CannotWrite { name: String, page: String },
    /// The check or the download failed (the reason, as [`Outcome::Failed`] has it).
    Failed(String),
}

impl Status {
    /// What `outcome` says, or `None` for one that did not reach the list of releases (a check that
    /// was not due, or not wanted): it says nothing of whether this build is up to date.
    fn of(outcome: &Outcome, checked: bool) -> Option<Status> {
        match outcome {
            Outcome::Nothing => checked.then_some(Status::UpToDate),
            Outcome::Staged(s) => Some(Status::Staged {
                name: s.name.clone(),
            }),
            Outcome::CannotWrite { name, page } => Some(Status::CannotWrite {
                name: name.clone(),
                page: page.clone(),
            }),
            Outcome::Failed(e) => Some(Status::Failed(e.clone())),
        }
    }
}

/// One check, as the background thread runs it.
pub struct Check<'a> {
    pub paths: &'a Paths,
    /// This build's release.
    pub own: &'a str,
    /// The folder the browser runs from.
    pub install_dir: &'a Path,
    pub feed: &'a str,
    pub fetch: &'a dyn Fetch,
    /// Checks the unpacked executable ([`verify_signer`]).
    pub verify: &'a dyn Fn(&Path) -> Result<(), String>,
    /// Still wanted (the setting can be turned off while the check runs).
    pub wanted: &'a dyn Fn() -> bool,
    /// Asked for by the user: made whether or not one is due (it sets the time of the last check
    /// as any other, so the next automatic one is a day after it).
    pub forced: bool,
}

impl Check<'_> {
    /// Runs the check at `now`; a failure is kept in the state, and a check that went through
    /// clears the one before it.
    pub fn run(&self, now: u64) -> Outcome {
        self.run_checked(now).0
    }

    /// [`Check::run`], and whether the list of releases was asked for (a check that was not due,
    /// or not wanted, is no answer to "is this build up to date").
    pub fn run_checked(&self, now: u64) -> (Outcome, bool) {
        let outcome = self.attempt(now);
        let mut state = State::load(self.paths);
        let checked = state.last_check == Some(now);
        let error = match &outcome {
            Outcome::Failed(e) => Some(Some(e.clone())),
            // (not due, or not wanted: the last failure stays)
            Outcome::Nothing if state.last_check != Some(now) => None,
            _ => Some(None),
        };
        if let Some(error) = error {
            if state.last_error != error {
                state.last_error = error;
                let _ = state.save(self.paths);
            }
        }
        (outcome, checked)
    }

    fn attempt(&self, now: u64) -> Outcome {
        let mut state = State::load(self.paths);
        if state
            .staged
            .as_ref()
            .is_some_and(|s| !self.paths.staged_dir(&s.name).is_dir())
        {
            state.staged = None;
        }
        // (what is staged waits for the next start, whatever this check finds)
        let unchanged = |state: &State| {
            state
                .staged
                .clone()
                .map_or(Outcome::Nothing, Outcome::Staged)
        };
        // (a check by hand is the user's yes, and is due whenever it is asked for)
        if !self.forced && (!state.due(now, self.own) || !(self.wanted)()) {
            return unchanged(&state);
        }
        // (the time is kept first: a check that fails or hangs is not repeated the same day)
        state.last_check = Some(now);
        state.checked_by = Some(self.own.to_owned());
        if let Err(e) = state.save(self.paths) {
            return Outcome::Failed(format!("the profile: {e}"));
        }
        let list = match self
            .fetch
            .get_all(self.feed, "application/vnd.github+json", MAX_FEED)
            .and_then(|b| feed::parse(&b))
        {
            Ok(l) => l,
            Err(e) if e.starts_with("not a list") => {
                return Outcome::Failed(format!("the list of releases: {e}"))
            }
            Err(e) => return Outcome::Failed(format!("{LIST_UNREACHED}{e}")),
        };
        // (a release staged by an earlier check gives way to one published after it: the list that
        // check read may have been made before the newest release was in it)
        let from = state.staged.as_ref().map_or(self.own, |s| s.name.as_str());
        let Some(release) = feed::newer(&list, from) else {
            return unchanged(&state);
        };
        if !writable(self.install_dir) {
            return Outcome::CannotWrite {
                name: release.name.clone(),
                page: release.page.clone(),
            };
        }
        if !self.forced && !(self.wanted)() {
            return unchanged(&state);
        }
        match self.stage(release) {
            Ok(staged) => {
                let before = state.staged.replace(staged.clone());
                match state.save(self.paths) {
                    Ok(()) => {
                        if let Some(before) = before.filter(|b| b.name != staged.name) {
                            let _ = std::fs::remove_dir_all(self.paths.staged_dir(&before.name));
                        }
                        Outcome::Staged(staged)
                    }
                    Err(e) => Outcome::Failed(format!("the profile: {e}")),
                }
            }
            Err(e) => Outcome::Failed(e),
        }
    }

    /// Downloads `release`, checks it and unpacks it into its staged folder.
    fn stage(&self, release: &feed::Release) -> Result<Staged, String> {
        let sums = self
            .fetch
            .get_all(&release.sha256_url, "*/*", 4096)
            .map_err(|e| format!("the checksum: {e}"))?;
        let want = feed::checksum(&sums).ok_or("the checksum file has no SHA-256")?;
        let dl = self.paths.download_dir();
        let _ = std::fs::remove_dir_all(&dl);
        std::fs::create_dir_all(&dl).map_err(|e| e.to_string())?;
        let zip_file = dl.join(format!("{}.zip", release.name));
        let result = self.download_and_unpack(release, &zip_file, &want);
        let _ = std::fs::remove_dir_all(&dl);
        result
    }

    fn download_and_unpack(
        &self,
        release: &feed::Release,
        zip_file: &Path,
        want: &str,
    ) -> Result<Staged, String> {
        use std::io::Write;
        let mut out = std::fs::File::create(zip_file).map_err(|e| e.to_string())?;
        let mut hash = Sha256::new();
        self.fetch
            .get(
                &release.zip_url,
                "application/octet-stream",
                MAX_ZIP,
                &mut |b| {
                    hash.update(b);
                    out.write_all(b).map_err(|e| e.to_string())
                },
            )
            .map_err(|e| format!("the download: {e}"))?;
        out.sync_all().map_err(|e| e.to_string())?;
        drop(out);
        let got: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
        if got != want {
            return Err(format!("the download's SHA-256 is {got}, not {want}"));
        }
        let bytes = std::fs::read(zip_file).map_err(|e| e.to_string())?;
        let files = zip::files(&bytes).map_err(|e| format!("the zip: {e}"))?;
        drop(bytes);
        if !files
            .iter()
            .any(|(n, _)| n.eq_ignore_ascii_case("snowlark.exe"))
        {
            return Err("the zip has no snowlark.exe".into());
        }
        let dir = self.paths.staged_dir(&release.name);
        let tmp = dir.with_extension("unpacking");
        let _ = std::fs::remove_dir_all(&tmp);
        let _ = std::fs::remove_dir_all(&dir);
        let unpacked = (|| -> Result<Vec<String>, String> {
            std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
            let mut names = Vec::new();
            for (name, content) in &files {
                std::fs::write(tmp.join(name), content).map_err(|e| format!("{name}: {e}"))?;
                names.push(name.clone());
            }
            (self.verify)(&tmp.join("snowlark.exe"))?;
            std::fs::rename(&tmp, &dir).map_err(|e| e.to_string())?;
            Ok(names)
        })();
        match unpacked {
            Ok(files) => Ok(Staged {
                name: release.name.clone(),
                page: release.page.clone(),
                files,
            }),
            Err(e) => {
                let _ = std::fs::remove_dir_all(&tmp);
                Err(e)
            }
        }
    }
}

/// Whether files can be made and removed in `dir`.
pub fn writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".snowlark-update-probe-{}", std::process::id()));
    let ok = std::fs::write(&probe, b"").is_ok();
    let _ = std::fs::remove_file(&probe);
    ok
}

/// What a check runs: the check itself (`true` when the user asked for it), giving its outcome and
/// whether it asked for the list of releases.
type Run = dyn Fn(bool) -> (Outcome, bool);

/// The check's single flight: at most one check runs at a time, whoever asked for it.
#[derive(Default)]
struct Flight {
    /// A check is running.
    running: bool,
    /// The running check was asked for by the user.
    forced: bool,
    /// The user asked while the automatic check ran: one by hand follows it.
    pending: bool,
}

/// What the check's threads and the windows share.
#[derive(Default)]
struct Shared {
    /// The setting says yes (read by the check's thread).
    wanted: AtomicBool,
    flight: Mutex<Flight>,
    reported: Mutex<Reported>,
    /// Counts the changes of [`Reported::status`], for a window to see that the page is stale.
    generation: AtomicU64,
}

#[derive(Default)]
struct Reported {
    /// What the last check found, once it has finished.
    outcome: Option<Outcome>,
    status: Status,
}

impl Shared {
    fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
        m.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Takes the right to run a check; `false` while one runs. A request by hand
    /// (`forced`) that finds the automatic check running waits for it (and then runs); one that
    /// finds another by hand running is that one's.
    fn claim(&self, forced: bool) -> bool {
        let mut f = Self::lock(&self.flight);
        if f.running {
            f.pending |= forced && !f.forced;
            return false;
        }
        *f = Flight {
            running: true,
            forced,
            pending: false,
        };
        true
    }

    /// Runs checks as long as there are some to run (the claim is held): the one claimed, and the
    /// one by hand that asked while the automatic one ran.
    fn drive(&self, forced: bool, run: &Run) {
        let mut forced = forced;
        loop {
            let (outcome, checked) = run(forced);
            if trace() {
                eprintln!("[update] check (by hand: {forced}): {outcome:?}");
            }
            self.finish(outcome, checked);
            let again = {
                let mut f = Self::lock(&self.flight);
                let again = f.pending;
                *f = Flight {
                    running: again,
                    forced: again,
                    pending: false,
                };
                again
            };
            if !again {
                return;
            }
            forced = true;
            self.begin_by_hand();
        }
    }

    fn finish(&self, outcome: Outcome, checked: bool) {
        let mut r = Self::lock(&self.reported);
        // (the check by hand that follows this one is the answer)
        if Self::lock(&self.flight).pending {
            return;
        }
        let status = match Status::of(&outcome, checked) {
            Some(status) => status,
            // (an automatic check that was not due says nothing of whether this build is up to date)
            None if r.status == Status::Checking => Status::Idle,
            None => r.status.clone(),
        };
        if status != r.status {
            r.status = status;
            self.generation.fetch_add(1, Ordering::Release);
        }
        r.outcome = Some(outcome);
    }

    /// The user asked: the page says so until the check has an answer.
    fn begin_by_hand(&self) {
        let mut r = Self::lock(&self.reported);
        r.outcome = None;
        if r.status != Status::Checking {
            r.status = Status::Checking;
            self.generation.fetch_add(1, Ordering::Release);
        }
    }
}

/// The window's side of the updates: one per process, shared by its windows.
#[derive(Default)]
pub struct Updates {
    /// The consent prompt was shown in this run.
    pub asked: std::cell::Cell<bool>,
    /// The check's thread was started in this run.
    started: std::cell::Cell<bool>,
    shared: Arc<Shared>,
    /// The window has shown the outcome.
    pub told: std::cell::Cell<bool>,
    /// A check was asked for by hand and its outcome is not shown yet (as the prompt: the
    /// restart, or the page to update from).
    pub by_hand: std::cell::Cell<bool>,
    /// The user chose to restart into the update.
    pub restart: std::cell::Cell<bool>,
}

impl Updates {
    /// Whether this build checks for updates at all.
    pub fn available() -> bool {
        own_release().is_some()
    }

    /// The setting changed (or is read for the first time): `yes` starts the check's thread once,
    /// which checks after [`FIRST_CHECK_AFTER`] and then every [`RECHECK_AFTER`] (each time only
    /// when one is due).
    pub fn set_wanted(&self, yes: bool, profile_dir: &Path) {
        self.shared.wanted.store(yes, Ordering::Relaxed);
        if !yes || self.started.get() {
            return;
        }
        let Some(job) = Job::new(profile_dir) else {
            return;
        };
        self.started.set(true);
        let shared = self.shared.clone();
        self.spawn(
            false,
            FIRST_CHECK_AFTER,
            Some(RECHECK_AFTER),
            move |forced| {
                if !forced {
                    apply::remove_old_copies(&job.install_dir);
                }
                job.run(&shared, forced)
            },
        );
    }

    /// The user asked for a check now ("Check for updates" on the About page): the same check as
    /// the automatic one, made whether or not one is due and whether or not the setting is on,
    /// and it moves the next automatic one to a day after. While a check runs, none is started
    /// (one that follows the automatic one is, if it is not yet over). Returns whether this build
    /// checks at all.
    pub fn check_now(&self, profile_dir: &Path) -> bool {
        let Some(job) = Job::new(profile_dir) else {
            return false;
        };
        let shared = self.shared.clone();
        self.check_with(move |forced| job.run(&shared, forced));
        true
    }

    /// [`Updates::check_now`] with the check `run` made: the tests', which touch no network.
    fn check_with(&self, run: impl Fn(bool) -> (Outcome, bool) + Send + 'static) {
        self.by_hand.set(true);
        self.told.set(false);
        self.shared.begin_by_hand();
        self.spawn(true, Duration::ZERO, None, run);
    }

    /// Starts the thread that runs `run` after `delay`, when no check is running; an automatic
    /// one runs it again after each `every`.
    fn spawn(
        &self,
        forced: bool,
        delay: Duration,
        every: Option<Duration>,
        run: impl Fn(bool) -> (Outcome, bool) + Send + 'static,
    ) {
        let shared = self.shared.clone();
        // (by hand: the page says "checking" from here, and a second press finds the flight taken)
        if forced && !shared.claim(true) {
            return;
        }
        let _ = std::thread::Builder::new()
            .name("snowlark update check".into())
            .spawn(move || {
                #[cfg(windows)]
                snowlark_ipc::win::processes::background_thread();
                let mut delay = delay;
                loop {
                    std::thread::sleep(delay);
                    // (nobody is left to tell)
                    if !forced && Arc::strong_count(&shared) == 1 {
                        return;
                    }
                    // (an automatic check that finds one by hand running leaves this turn to it)
                    if forced || shared.claim(false) {
                        shared.drive(forced, &run);
                    }
                    match every {
                        Some(every) if !forced => delay = every,
                        _ => return,
                    }
                }
            });
    }

    /// What the last check found, when it has finished.
    pub fn outcome(&self) -> Option<Outcome> {
        Shared::lock(&self.shared.reported).outcome.clone()
    }

    /// Where a check asked for by hand stands, for the About page.
    pub fn status(&self) -> Status {
        Shared::lock(&self.shared.reported).status.clone()
    }

    /// Changes whenever [`Updates::status`] does.
    pub fn generation(&self) -> u64 {
        self.shared.generation.load(Ordering::Acquire)
    }
}

/// What a check on the network needs besides the state of the window.
struct Job {
    paths: Paths,
    own: String,
    install_dir: PathBuf,
}

impl Job {
    fn new(profile_dir: &Path) -> Option<Job> {
        let own = own_release()?;
        let install_dir = std::env::current_exe().ok()?.parent()?.to_owned();
        Some(Job {
            paths: Paths::in_profile(profile_dir),
            own,
            install_dir,
        })
    }

    /// One check on the network, as [`Check::run_checked`] makes it.
    fn run(&self, shared: &Shared, forced: bool) -> (Outcome, bool) {
        let fetch = match NetFetch::start() {
            Ok(fetch) => fetch,
            Err(e) => return (Outcome::Failed(e), true),
        };
        let feed = feed_url();
        Check {
            paths: &self.paths,
            own: &self.own,
            install_dir: &self.install_dir,
            feed: &feed,
            fetch: &fetch,
            verify: &verify_signer,
            wanted: &|| shared.wanted.load(Ordering::Relaxed),
            forced,
        }
        .run_checked(now())
    }
}

#[cfg(test)]
mod tests;
