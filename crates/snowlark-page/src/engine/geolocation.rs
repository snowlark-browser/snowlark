// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The Geolocation API (w3c.github.io/geolocation/): `navigator.geolocation`'s
//! `getCurrentPosition()`, `watchPosition()` and `clearWatch()`, and the position and error
//! objects they call back with.
//!
//! The device's position is the embedder's ([`GeolocationSource`]): the engine sends it
//! [`GeolocationAsk`]s, each with an id, and hears back [`GeolocationNews`] through its
//! [`GeolocationInbox`] (or [`Engine::geolocation_news`]), so the asks can cross to another process
//! and a permission prompt can take as long as the user does. A page without a source (the
//! headless modes) is in the state the Permissions registry reports for "geolocation": "denied", so
//! every request calls the error callback back with `PERMISSION_DENIED`, in a task.
//!
//! Permission is the top-level origin's: a frame the permissions policy lets use the feature asks
//! with its top-level document's origin, one it does not is denied without asking.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};
use snowlark_bindings::generated::{
    GeolocationCoordinatesImpl, GeolocationImpl, GeolocationPositionErrorImpl,
    GeolocationPositionImpl, HTMLGeolocationElementImpl, PermissionState, PositionCallback,
    PositionErrorCallback, PositionOptions, WindowOrWorkerGlobalScopeImpl,
};
use snowlark_bindings::rt::{self, Cx, DomStr, Handle, JsPromise};
use snowlark_dom::NodeId;

use super::policy::Feature;
use super::{Engine, Object};
use crate::event_loop::{TaskSource, TimerHandler};

/// `GeolocationPositionError`'s codes (§6.5).
const PERMISSION_DENIED: u16 = 1;
const POSITION_UNAVAILABLE: u16 = 2;
const TIMEOUT: u16 = 3;

/// `PositionOptions.timeout`'s default: no timeout.
const NO_TIMEOUT: u32 = u32::MAX;

/// A position, as the embedder's location service reports it (§5 `GeolocationCoordinates`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Fix {
    pub latitude: f64,
    pub longitude: f64,
    pub accuracy: f64,
    pub altitude: Option<f64>,
    pub altitude_accuracy: Option<f64>,
    pub heading: Option<f64>,
    pub speed: Option<f64>,
    /// Milliseconds since the epoch.
    pub timestamp: u64,
}

impl Fix {
    /// Whether the values are ones `GeolocationCoordinates` can hold (§5: latitude and longitude
    /// in degrees, a non-negative accuracy, a heading in [0, 360), a non-negative speed).
    pub fn is_valid(&self) -> bool {
        let finite = |v: Option<f64>| v.is_none_or(f64::is_finite);
        (-90.0..=90.0).contains(&self.latitude)
            && (-180.0..=180.0).contains(&self.longitude)
            && self.accuracy.is_finite()
            && self.accuracy >= 0.0
            && finite(self.altitude)
            && self
                .altitude_accuracy
                .is_none_or(|a| a.is_finite() && a >= 0.0)
            && self.heading.is_none_or(|h| (0.0..360.0).contains(&h))
            && self.speed.is_none_or(|s| s.is_finite() && s >= 0.0)
    }
}

/// Why a source gives no position.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum GeolocationFailure {
    /// The user refused, or the system's location permission is off.
    PermissionDenied,
    /// The location service could not determine a position.
    PositionUnavailable,
    /// No position within the options' timeout.
    Timeout,
}

/// The "geolocation" permission's state for an origin (Permissions §"permission state").
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum GeolocationPermission {
    Granted,
    Denied,
    Prompt,
}

impl GeolocationPermission {
    fn state(self) -> PermissionState {
        match self {
            GeolocationPermission::Granted => PermissionState::Granted,
            GeolocationPermission::Denied => PermissionState::Denied,
            GeolocationPermission::Prompt => PermissionState::Prompt,
        }
    }
}

/// What the engine asks of its [`GeolocationSource`]. `origin` is the top-level origin the
/// permission is asked for; an embedder that knows the page's top-level origin itself checks it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum GeolocationAsk {
    /// §6.1 "request permission to use" geolocation, then positions: one, or each significant
    /// change of position until [`GeolocationAsk::Stop`] (`watch`). The news, under `id`: the
    /// permission first, then positions or failures.
    Start {
        id: u64,
        origin: String,
        high_accuracy: bool,
        watch: bool,
    },
    /// The request `id` is over: no more positions.
    Stop { id: u64 },
    /// The permission's state for `origin` (`navigator.permissions.query()`), answered as
    /// [`GeolocationNews::Permission`] under `id`. Later changes of it come under id 0.
    Query { id: u64, origin: String },
}

/// What a [`GeolocationSource`] tells the engine of an ask.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum GeolocationNews {
    /// The permission state: the answer to a query or a request's permission; under id 0, the
    /// state changed (the user changed it in the browser's settings, or a prompt was answered).
    Permission(GeolocationPermission),
    Position(Fix),
    Failure(GeolocationFailure),
}

/// One engine's inbox of geolocation news, and how to wake its thread.
pub struct GeolocationInbox {
    queue: Mutex<VecDeque<(u64, GeolocationNews)>>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl GeolocationInbox {
    pub fn new(wake: Arc<dyn Fn() + Send + Sync>) -> GeolocationInbox {
        GeolocationInbox {
            queue: Mutex::new(VecDeque::new()),
            wake,
        }
    }

    /// Queues news of the ask `id` and wakes the engine's thread.
    pub fn deliver(&self, id: u64, news: GeolocationNews) {
        self.queue
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push_back((id, news));
        (self.wake)();
    }

    fn take(&self) -> Vec<(u64, GeolocationNews)> {
        self.queue
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain(..)
            .collect()
    }
}

/// The user's position as the embedder lends it to pages: the browser asks the user for
/// permission and reads the system's location service. Message-shaped: every ask is answered
/// later, through the inbox.
pub trait GeolocationSource: Send + Sync {
    fn ask(&self, ask: GeolocationAsk, inbox: &Arc<GeolocationInbox>);
}

/// A page's `navigator.geolocation`: the window it belongs to, the watches that are running and
/// its cached position (§6 [[cachedPosition]], with whether it was acquired with high accuracy).
pub struct GeolocationData {
    pub window: Handle,
    pub next_watch: i32,
    pub watches: Vec<i32>,
    pub cached: Option<(Fix, bool)>,
}

/// A request waiting on the source.
struct Request {
    geolocation: Handle,
    doc: NodeId,
    success: PositionCallback,
    error: Option<PositionErrorCallback>,
    options: PositionOptions,
    watch: Option<i32>,
    /// The timeout's timer, while one runs.
    timer: Option<i32>,
    granted: bool,
}

/// The engine's geolocation state ([`crate::embedder::EmbedderHooks::geolocation`]).
#[derive(Default)]
pub struct GeolocationState {
    source: Option<Arc<dyn GeolocationSource>>,
    inbox: Option<Arc<GeolocationInbox>>,
    next_id: u64,
    requests: FxHashMap<u64, Request>,
    /// `permissions.query()` promises waiting on the source, with their document.
    queries: FxHashMap<u64, (JsPromise, NodeId)>,
    /// The "geolocation" `PermissionStatus` objects whose state follows the source's, with their
    /// document (each lives as long as its document: [`Object::PermissionStatus`]).
    statuses: Vec<(Handle, NodeId)>,
}

fn code_of(failure: GeolocationFailure) -> u16 {
    match failure {
        GeolocationFailure::PermissionDenied => PERMISSION_DENIED,
        GeolocationFailure::PositionUnavailable => POSITION_UNAVAILABLE,
        GeolocationFailure::Timeout => TIMEOUT,
    }
}

fn message_of(code: u16) -> &'static str {
    match code {
        PERMISSION_DENIED => "User denied Geolocation",
        POSITION_UNAVAILABLE => "Position unavailable",
        _ => "Timeout expired",
    }
}

fn epoch_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

impl Engine {
    /// `navigator.geolocation`: one Geolocation per window.
    pub(super) fn navigator_geolocation(&self, navigator: Handle) -> Handle {
        let window = self.navigator_window(navigator);
        self.window_singleton(window, "geolocation", || {
            Object::Geolocation(GeolocationData {
                window,
                next_watch: 0,
                watches: Vec::new(),
                cached: None,
            })
        })
    }

    /// Lends the page the user's position (`None`: no location service, as in the headless modes).
    pub fn set_geolocation(&self, source: Option<Arc<dyn GeolocationSource>>) {
        self.embedder.borrow_mut().geolocation.source = source;
    }

    /// News of an ask, from an embedder on the engine's thread (its own messages carry it).
    pub fn geolocation_news(&self, id: u64, news: GeolocationNews) {
        self.geolocation_inbox().deliver(id, news);
    }

    fn geolocation_inbox(&self) -> Arc<GeolocationInbox> {
        if let Some(i) = &self.embedder.borrow().geolocation.inbox {
            return i.clone();
        }
        let waker = self.waker();
        let inbox = Arc::new(GeolocationInbox::new(Arc::new(move || waker.wake())));
        self.embedder.borrow_mut().geolocation.inbox = Some(inbox.clone());
        inbox
    }

    fn geolocation_source(&self) -> Option<Arc<dyn GeolocationSource>> {
        self.embedder.borrow().geolocation.source.clone()
    }

    /// Sends `ask` to the source (none: nothing to tell).
    fn geolocation_ask(&self, ask: GeolocationAsk) {
        if let Some(source) = self.geolocation_source() {
            let inbox = self.geolocation_inbox();
            source.ask(ask, &inbox);
        }
    }

    fn geolocation_next_id(&self) -> u64 {
        let mut e = self.embedder.borrow_mut();
        e.geolocation.next_id += 1;
        e.geolocation.next_id
    }

    /// The origin `doc` asks permission with: its top-level document's.
    fn geolocation_origin(&self, doc: NodeId) -> String {
        self.origin_of_document(self.top_level_document(doc))
    }

    /// The permission state `doc` sees without asking the source: "denied" where the permissions
    /// policy or a non-secure context rules it out, or where no source is lent.
    fn geolocation_ruled_out(&self, doc: NodeId) -> bool {
        let secure = self
            .window_of_document(doc)
            .is_some_and(|w| WindowOrWorkerGlobalScopeImpl::is_secure_context(self, w));
        !secure
            || !self.allowed_to_use(doc, Feature::Geolocation)
            || self.geolocation_source().is_none()
    }

    /// Whether news arrived that no task has taken yet.
    pub(crate) fn geolocation_news_pending(&self) -> bool {
        self.embedder.try_borrow().is_ok_and(|e| {
            e.geolocation
                .inbox
                .as_ref()
                .is_some_and(|i| !i.queue.lock().unwrap_or_else(|e| e.into_inner()).is_empty())
        })
    }

    /// Turns the news in the inbox into tasks. Returns whether there was any.
    pub(crate) fn poll_geolocation_news(&self) -> bool {
        let inbox = self.embedder.borrow().geolocation.inbox.clone();
        let Some(inbox) = inbox else {
            return false;
        };
        let news = inbox.take();
        if news.is_empty() {
            return false;
        }
        for (id, news) in news {
            self.queue_task(TaskSource::DomManipulation, move |e, cx| {
                e.geolocation_hear(cx, id, news)
            });
        }
        true
    }

    fn geolocation_window(&self, geolocation: Handle) -> Option<Handle> {
        match &*self.obj(geolocation) {
            Object::Geolocation(g) => Some(g.window),
            _ => None,
        }
    }

    fn fix_of(&self, h: Handle) -> Option<Fix> {
        match &*self.obj(h) {
            Object::GeolocationCoordinates(f) => Some(**f),
            Object::GeolocationPosition(f) => Some(**f),
            _ => None,
        }
    }

    /// §6.1 "call back with error": the error callback (if any) is invoked with a new error, in a
    /// task.
    fn geolocation_call_back_with_error(
        &self,
        error_callback: Option<PositionErrorCallback>,
        code: u16,
    ) {
        let Some(callback) = error_callback else {
            return;
        };
        self.queue_task(TaskSource::DomManipulation, move |e, cx| {
            let error = e.alloc(Object::GeolocationPositionError(code));
            e.call_geolocation_callback(cx, &callback.0, error);
        });
    }

    /// Calls a position or error callback with `argument`, reporting an exception it throws.
    fn call_geolocation_callback(&self, cx: &mut Cx, callback: &rt::JsObject, argument: Handle) {
        let arg = {
            let scope = cx.scope();
            rt::wrap(scope, argument)
                .map(|o| v8::Global::new(scope, v8::Local::<v8::Value>::from(o)))
        };
        if let Some(arg) = arg {
            self.call_reporting(cx, callback, None, &[arg]);
        }
    }

    /// Whether the watch `watch` (if any) of `geolocation` still runs.
    fn geolocation_watching(&self, geolocation: Handle, watch: Option<i32>) -> bool {
        watch.is_none_or(|id| {
            matches!(&*self.obj(geolocation), Object::Geolocation(g) if g.watches.contains(&id))
        })
    }

    fn geolocation_unwatch(&self, geolocation: Handle, watch: Option<i32>) {
        if let (Some(id), Object::Geolocation(g)) = (watch, &mut *self.obj_mut(geolocation)) {
            g.watches.retain(|&w| w != id);
        }
    }

    /// The request `id` is over: its timer stops and the source hears no more of it.
    fn geolocation_finish(&self, id: u64) {
        let request = self.embedder.borrow_mut().geolocation.requests.remove(&id);
        if let Some(r) = request {
            if let Some(t) = r.timer {
                self.clear_timer(t);
            }
            self.geolocation_ask(GeolocationAsk::Stop { id });
        }
    }

    /// §6.1 "request a position", steps 1-7: the checks, then the source's permission (asked in
    /// a task, so the callbacks are never called before the call returns).
    fn geolocation_request(
        &self,
        geolocation: Handle,
        doc: NodeId,
        success: PositionCallback,
        error: Option<PositionErrorCallback>,
        options: PositionOptions,
        watch: Option<i32>,
    ) {
        self.queue_task(TaskSource::DomManipulation, move |e, _cx| {
            if !e.geolocation_watching(geolocation, watch) {
                return;
            }
            let window = e.geolocation_window(geolocation);
            let secure =
                window.is_some_and(|w| WindowOrWorkerGlobalScopeImpl::is_secure_context(e, w));
            let failure = if !secure || !e.allowed_to_use(doc, Feature::Geolocation) {
                Some(PERMISSION_DENIED)
            } else if !e.is_fully_active(doc) {
                Some(POSITION_UNAVAILABLE)
            } else if e.geolocation_source().is_none() {
                Some(PERMISSION_DENIED)
            } else {
                None
            };
            if let Some(code) = failure {
                if code == PERMISSION_DENIED {
                    e.geolocation_unwatch(geolocation, watch);
                }
                e.geolocation_call_back_with_error(error, code);
                return;
            }
            let id = e.geolocation_next_id();
            let high_accuracy = options.enable_high_accuracy;
            e.embedder.borrow_mut().geolocation.requests.insert(
                id,
                Request {
                    geolocation,
                    doc,
                    success,
                    error,
                    options,
                    watch,
                    timer: None,
                    granted: false,
                },
            );
            let origin = e.geolocation_origin(doc);
            e.geolocation_ask(GeolocationAsk::Start {
                id,
                origin,
                high_accuracy,
                watch: watch.is_some(),
            });
        });
    }

    /// News of the ask `id`, in a task.
    fn geolocation_hear(&self, cx: &mut Cx, id: u64, news: GeolocationNews) {
        if id == 0 {
            if let GeolocationNews::Permission(state) = news {
                self.geolocation_permission_changed(cx, state);
            }
            return;
        }
        let query = self.embedder.borrow_mut().geolocation.queries.remove(&id);
        if let Some((promise, doc)) = query {
            let state = match news {
                GeolocationNews::Permission(p) => p,
                _ => GeolocationPermission::Denied,
            };
            let status = self.geolocation_status(doc, state.state());
            promise.resolve(cx, status);
            return;
        }
        let (geolocation, watch, granted) = {
            let e = self.embedder.borrow();
            let Some(r) = e.geolocation.requests.get(&id) else {
                return;
            };
            (r.geolocation, r.watch, r.granted)
        };
        if !self.geolocation_watching(geolocation, watch) {
            self.geolocation_finish(id);
            return;
        }
        match news {
            GeolocationNews::Permission(GeolocationPermission::Granted) if !granted => {
                if let Some(r) = self.embedder.borrow_mut().geolocation.requests.get_mut(&id) {
                    r.granted = true;
                }
                self.geolocation_acquire(cx, id);
            }
            GeolocationNews::Permission(GeolocationPermission::Granted) => {}
            // §6.1 step 8: "denied" (a prompt dismissed counts as one)
            GeolocationNews::Permission(_) => {
                self.geolocation_unwatch(geolocation, watch);
                self.geolocation_fail(id, PERMISSION_DENIED);
            }
            GeolocationNews::Position(fix) if granted && fix.is_valid() => {
                self.geolocation_deliver(cx, id, fix, false);
            }
            GeolocationNews::Position(_) => {}
            GeolocationNews::Failure(f) if granted || f == GeolocationFailure::PermissionDenied => {
                if f == GeolocationFailure::PermissionDenied {
                    self.geolocation_unwatch(geolocation, watch);
                }
                self.geolocation_fail(id, code_of(f));
            }
            GeolocationNews::Failure(_) => {}
        }
    }

    /// §6.6 "acquire a position", once permission is granted: a cached position young enough
    /// (and acquired with the same accuracy), else the source's next one within the timeout.
    fn geolocation_acquire(&self, cx: &mut Cx, id: u64) {
        let (geolocation, options) = {
            let e = self.embedder.borrow();
            let Some(r) = e.geolocation.requests.get(&id) else {
                return;
            };
            (r.geolocation, r.options.clone())
        };
        let cached = match &*self.obj(geolocation) {
            Object::Geolocation(g) => g.cached,
            _ => None,
        };
        if let Some((fix, high)) = cached {
            let age = epoch_ms().saturating_sub(fix.timestamp);
            if options.maximum_age > 0
                && age <= u64::from(options.maximum_age)
                && high == options.enable_high_accuracy
            {
                self.geolocation_deliver(cx, id, fix, true);
                return;
            }
        }
        // (no time at all to acquire one: the timeout has elapsed already)
        if options.timeout == 0 {
            self.geolocation_timed_out(id);
            return;
        }
        self.geolocation_start_timeout(id, options.timeout);
    }

    /// The timeout of the request `id`'s next position (none for the default).
    fn geolocation_start_timeout(&self, id: u64, timeout: u32) {
        if timeout == NO_TIMEOUT {
            return;
        }
        let steps: crate::event_loop::TaskFn =
            Box::new(move |e: &Engine, _cx: &mut Cx| e.geolocation_timed_out(id));
        let timer = self.start_timer(
            TimerHandler::Internal(Some(steps)),
            f64::from(timeout),
            false,
            None,
        );
        let old = {
            let mut e = self.embedder.borrow_mut();
            e.geolocation
                .requests
                .get_mut(&id)
                .and_then(|r| r.timer.replace(timer))
        };
        if let Some(old) = old {
            self.clear_timer(old);
        }
    }

    /// The timeout elapsed with no position: `TIMEOUT`. A watch goes on (with no timeout after
    /// it); a single request is over.
    fn geolocation_timed_out(&self, id: u64) {
        let (error, watching) = {
            let mut e = self.embedder.borrow_mut();
            let Some(r) = e.geolocation.requests.get_mut(&id) else {
                return;
            };
            r.timer = None;
            (r.error.clone(), r.watch.is_some())
        };
        if !watching {
            self.geolocation_finish(id);
        }
        self.geolocation_call_back_with_error(error, TIMEOUT);
    }

    /// Calls back with error `code`; a single request is over, as is a watch whose permission
    /// was denied.
    fn geolocation_fail(&self, id: u64, code: u16) {
        let (error, over) = {
            let mut e = self.embedder.borrow_mut();
            let Some(r) = e.geolocation.requests.get_mut(&id) else {
                return;
            };
            if let Some(t) = r.timer.take() {
                self.clear_timer(t);
            }
            (
                r.error.clone(),
                r.watch.is_none() || code == PERMISSION_DENIED,
            )
        };
        if over {
            self.geolocation_finish(id);
        }
        self.geolocation_call_back_with_error(error, code);
    }

    /// A position for the request `id`: it becomes the cached position (unless it came from the
    /// cache) and the success callback is called with it. A single request is over; a watch waits
    /// for the next one.
    fn geolocation_deliver(&self, cx: &mut Cx, id: u64, fix: Fix, from_cache: bool) {
        let (geolocation, doc, success, watch, options) = {
            let mut e = self.embedder.borrow_mut();
            let Some(r) = e.geolocation.requests.get_mut(&id) else {
                return;
            };
            if let Some(t) = r.timer.take() {
                self.clear_timer(t);
            }
            (
                r.geolocation,
                r.doc,
                r.success.clone(),
                r.watch,
                r.options.clone(),
            )
        };
        if !from_cache {
            if let Object::Geolocation(g) = &mut *self.obj_mut(geolocation) {
                g.cached = Some((fix, options.enable_high_accuracy));
            }
        }
        // (a watch's next acquisition begins when the position changes, which is when the source
        // has a new one: no timeout runs meanwhile)
        if watch.is_none() {
            self.geolocation_finish(id);
        }
        if !self.is_fully_active(doc) {
            return;
        }
        let position = self.alloc(Object::GeolocationPosition(Box::new(fix)));
        self.call_geolocation_callback(cx, &success.0, position);
    }

    /// The steps `getCurrentPosition()` and `watchPosition()` share (§6.3, §6.4): a document that
    /// is not fully active has no position to give.
    fn geolocation_start(
        &self,
        this: Handle,
        success: PositionCallback,
        error: Option<PositionErrorCallback>,
        options: PositionOptions,
        watching: bool,
    ) -> i32 {
        let doc = self
            .geolocation_window(this)
            .and_then(|w| self.associated_document(w));
        let Some(doc) = doc.filter(|&d| self.is_fully_active(d)) else {
            self.geolocation_call_back_with_error(error, POSITION_UNAVAILABLE);
            return 0;
        };
        let watch = watching.then(|| {
            let mut o = self.obj_mut(this);
            let Object::Geolocation(g) = &mut *o else {
                return 0;
            };
            g.next_watch = g.next_watch.saturating_add(1);
            g.watches.push(g.next_watch);
            g.next_watch
        });
        self.geolocation_request(this, doc, success, error, options, watch);
        watch.unwrap_or(0)
    }

    /// A "geolocation" `PermissionStatus` of `doc` in `state`, kept so its state follows the
    /// source's.
    fn geolocation_status(&self, doc: NodeId, state: PermissionState) -> Handle {
        let h = self.alloc(Object::PermissionStatus(Box::new(
            super::platform::Status {
                name: "geolocation".into(),
                state,
                doc: Some(doc),
            },
        )));
        let mut e = self.embedder.borrow_mut();
        let statuses = &mut e.geolocation.statuses;
        statuses.retain(|&(_, d)| !self.document_destroyed(d));
        statuses.push((h, doc));
        h
    }

    /// Permissions §? `query({name: "geolocation"})` for `doc`: "denied" where it is ruled out,
    /// else the source's answer, in a task.
    pub(crate) fn geolocation_query(&self, cx: &mut Cx, doc: NodeId, promise: JsPromise) {
        if self.geolocation_ruled_out(doc) {
            let status = self.geolocation_status(doc, PermissionState::Denied);
            promise.resolve(cx, status);
            return;
        }
        let id = self.geolocation_next_id();
        self.embedder
            .borrow_mut()
            .geolocation
            .queries
            .insert(id, (promise, doc));
        let origin = self.geolocation_origin(doc);
        self.geolocation_ask(GeolocationAsk::Query { id, origin });
    }

    /// Permissions §? "permission state changes": each kept status whose state is now different
    /// takes the new one and fires `change` at itself.
    fn geolocation_permission_changed(&self, cx: &mut Cx, state: GeolocationPermission) {
        let statuses: Vec<(Handle, NodeId)> = {
            let mut e = self.embedder.borrow_mut();
            e.geolocation
                .statuses
                .retain(|&(_, d)| !self.document_destroyed(d));
            e.geolocation.statuses.clone()
        };
        for (h, doc) in statuses {
            if !self.is_fully_active(doc) || self.geolocation_ruled_out(doc) {
                continue;
            }
            let changed = match &mut *self.obj_mut(h) {
                Object::PermissionStatus(s) if s.state != state.state() => {
                    s.state = state.state();
                    true
                }
                _ => false,
            };
            if changed {
                self.fire_event(cx, h, "change", false, false);
            }
        }
    }
}

impl GeolocationImpl for Engine {
    fn get_current_position(
        &self,
        _cx: &mut Cx,
        this: Handle,
        success_callback: PositionCallback,
        error_callback: Option<PositionErrorCallback>,
        options: PositionOptions,
    ) -> rt::Result<()> {
        self.geolocation_start(this, success_callback, error_callback, options, false);
        Ok(())
    }

    fn watch_position(
        &self,
        _cx: &mut Cx,
        this: Handle,
        success_callback: PositionCallback,
        error_callback: Option<PositionErrorCallback>,
        options: PositionOptions,
    ) -> rt::Result<i32> {
        Ok(self.geolocation_start(this, success_callback, error_callback, options, true))
    }

    /// §6.4 `clearWatch()`: an id that is not running does nothing. The watch's request ends.
    fn clear_watch(&self, _cx: &mut Cx, this: Handle, watch_id: i32) -> rt::Result<()> {
        if let Object::Geolocation(g) = &mut *self.obj_mut(this) {
            g.watches.retain(|&w| w != watch_id);
        }
        let ended: Vec<u64> = self
            .embedder
            .borrow()
            .geolocation
            .requests
            .iter()
            .filter(|(_, r)| r.geolocation == this && r.watch == Some(watch_id))
            .map(|(&id, _)| id)
            .collect();
        for id in ended {
            self.geolocation_finish(id);
        }
        Ok(())
    }
}

impl GeolocationPositionImpl for Engine {
    fn coords(&self, this: Handle) -> Handle {
        let fix = self.fix_of(this).unwrap_or_default();
        self.alloc(Object::GeolocationCoordinates(Box::new(fix)))
    }

    fn timestamp(&self, this: Handle) -> u64 {
        self.fix_of(this).map_or(0, |f| f.timestamp)
    }
}

impl GeolocationCoordinatesImpl for Engine {
    fn accuracy(&self, this: Handle) -> f64 {
        self.fix_of(this).map_or(0.0, |f| f.accuracy)
    }
    fn latitude(&self, this: Handle) -> f64 {
        self.fix_of(this).map_or(0.0, |f| f.latitude)
    }
    fn longitude(&self, this: Handle) -> f64 {
        self.fix_of(this).map_or(0.0, |f| f.longitude)
    }
    fn altitude(&self, this: Handle) -> Option<f64> {
        self.fix_of(this).and_then(|f| f.altitude)
    }
    fn altitude_accuracy(&self, this: Handle) -> Option<f64> {
        self.fix_of(this).and_then(|f| f.altitude_accuracy)
    }
    fn heading(&self, this: Handle) -> Option<f64> {
        self.fix_of(this).and_then(|f| f.heading)
    }
    fn speed(&self, this: Handle) -> Option<f64> {
        self.fix_of(this).and_then(|f| f.speed)
    }
}

impl GeolocationPositionErrorImpl for Engine {
    fn code(&self, this: Handle) -> u16 {
        match &*self.obj(this) {
            Object::GeolocationPositionError(c) => *c,
            _ => 0,
        }
    }

    fn message(&self, this: Handle) -> DomStr<'_> {
        DomStr::Borrowed(message_of(self.code(this)))
    }
}

impl HTMLGeolocationElementImpl for Engine {
    /// The `<geolocation>` element's last position: it never asks, so there is none.
    fn position(&self, _this: Handle) -> Option<Handle> {
        None
    }

    fn error(&self, _this: Handle) -> Option<Handle> {
        None
    }
}

/// A location source under automation (WebDriver): Permissions' "set permission" and WebDriver
/// BiDi's `emulation.setGeolocationOverride`, for the WPT runner. A permission never set is
/// "prompt", and a request then is denied (no user to answer); with no override set, no position
/// is acquired (a request waits until its timeout).
#[derive(Default)]
pub struct AutomationGeolocation {
    state: Mutex<AutomationState>,
}

#[derive(Default)]
struct AutomationState {
    permissions: FxHashMap<String, GeolocationPermission>,
    position: Option<Result<Fix, GeolocationFailure>>,
    /// Watches running, with the inbox their positions go to.
    watches: Vec<(u64, Arc<GeolocationInbox>)>,
    /// Requests waiting for a position.
    waiting: Vec<(u64, Arc<GeolocationInbox>)>,
    /// Inboxes that queried a permission, which hear of its changes.
    observers: Vec<std::sync::Weak<GeolocationInbox>>,
}

impl AutomationGeolocation {
    fn permission_of(s: &AutomationState, origin: &str) -> GeolocationPermission {
        s.permissions
            .get(origin)
            .copied()
            .unwrap_or(GeolocationPermission::Prompt)
    }

    /// Permissions §"set permission" for `origin` (a serialized origin).
    pub fn set_permission(&self, origin: &str, state: GeolocationPermission) {
        let observers = {
            let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if Self::permission_of(&s, origin) == state {
                return;
            }
            s.permissions.insert(origin.to_owned(), state);
            s.observers.retain(|o| o.strong_count() > 0);
            s.observers.clone()
        };
        for inbox in observers.iter().filter_map(std::sync::Weak::upgrade) {
            inbox.deliver(0, GeolocationNews::Permission(state));
        }
    }

    /// `emulation.setGeolocationOverride`: a position (`Ok`), an error, or none (`None`). Waiting
    /// requests and running watches hear it.
    pub fn set_override(&self, position: Option<Result<Fix, GeolocationFailure>>) {
        let to = {
            let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
            s.position = position;
            if position.is_none() {
                return;
            }
            let mut to = std::mem::take(&mut s.waiting);
            to.extend(s.watches.iter().cloned());
            to
        };
        for (id, inbox) in to {
            inbox.deliver(id, Self::news_of(position));
        }
    }

    fn news_of(position: Option<Result<Fix, GeolocationFailure>>) -> GeolocationNews {
        match position {
            Some(Ok(mut fix)) => {
                fix.timestamp = epoch_ms();
                GeolocationNews::Position(fix)
            }
            Some(Err(f)) => GeolocationNews::Failure(f),
            None => GeolocationNews::Failure(GeolocationFailure::PositionUnavailable),
        }
    }
}

impl GeolocationSource for AutomationGeolocation {
    fn ask(&self, ask: GeolocationAsk, inbox: &Arc<GeolocationInbox>) {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        match ask {
            GeolocationAsk::Start {
                id, origin, watch, ..
            } => {
                let permission = Self::permission_of(&s, &origin);
                if permission != GeolocationPermission::Granted {
                    drop(s);
                    inbox.deliver(
                        id,
                        GeolocationNews::Permission(GeolocationPermission::Denied),
                    );
                    return;
                }
                let position = s.position;
                if watch {
                    s.watches.push((id, inbox.clone()));
                } else if position.is_none() {
                    s.waiting.push((id, inbox.clone()));
                }
                drop(s);
                inbox.deliver(id, GeolocationNews::Permission(permission));
                if position.is_some() {
                    inbox.deliver(id, Self::news_of(position));
                }
            }
            GeolocationAsk::Stop { id } => {
                s.watches.retain(|(w, _)| *w != id);
                s.waiting.retain(|(w, _)| *w != id);
            }
            GeolocationAsk::Query { id, origin } => {
                let permission = Self::permission_of(&s, &origin);
                if !s.observers.iter().any(|o| o.as_ptr() == Arc::as_ptr(inbox)) {
                    s.observers.push(Arc::downgrade(inbox));
                }
                drop(s);
                inbox.deliver(id, GeolocationNews::Permission(permission));
            }
        }
    }
}
