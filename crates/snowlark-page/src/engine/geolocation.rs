// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The Geolocation API (w3c.github.io/geolocation/): `navigator.geolocation`'s
//! `getCurrentPosition()`, `watchPosition()` and `clearWatch()`, and the position and error
//! objects they call back with.
//!
//! The device's position is the embedder's ([`GeolocationSource`]: the browser asks the user and
//! the system's location service). A page without one (the headless modes, a window that lends
//! none) is in the state the Permissions registry reports for "geolocation": "denied", so every
//! request calls the error callback back with `PERMISSION_DENIED`, in a task, as a denied prompt
//! does. A watch keeps its id until `clearWatch()`; the source answers once per request.

use std::sync::Arc;

use snowlark_bindings::generated::{
    GeolocationCoordinatesImpl, GeolocationImpl, GeolocationPositionErrorImpl,
    GeolocationPositionImpl, HTMLGeolocationElementImpl, PositionCallback, PositionErrorCallback,
    PositionOptions, WindowOrWorkerGlobalScopeImpl,
};
use snowlark_bindings::rt::{self, Cx, DomStr, Handle};
use snowlark_dom::NodeId;

use super::policy::Feature;
use super::{Engine, Object};
use crate::event_loop::TaskSource;

/// `GeolocationPositionError`'s codes (§6.5).
const PERMISSION_DENIED: u16 = 1;
const POSITION_UNAVAILABLE: u16 = 2;
const TIMEOUT: u16 = 3;

/// A position, as the embedder's location service reports it (§5 `GeolocationCoordinates`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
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

/// Why a source gives no position.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GeolocationFailure {
    /// The user refused, or the system's location permission is off.
    PermissionDenied,
    /// The location service could not determine a position.
    PositionUnavailable,
    /// No position within the options' timeout.
    Timeout,
}

/// The user's position as the embedder lends it to pages: asks for permission if need be.
pub trait GeolocationSource: Send + Sync {
    fn position(&self, high_accuracy: bool) -> Result<Fix, GeolocationFailure>;
}

/// A page's `navigator.geolocation`: the window it belongs to and the watches that are running.
pub struct GeolocationData {
    pub window: Handle,
    pub next_watch: i32,
    pub watches: Vec<i32>,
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

impl Engine {
    /// `navigator.geolocation`: one Geolocation per window.
    pub(super) fn navigator_geolocation(&self, navigator: Handle) -> Handle {
        let window = self.navigator_window(navigator);
        self.window_singleton(window, "geolocation", || {
            Object::Geolocation(GeolocationData {
                window,
                next_watch: 0,
                watches: Vec::new(),
            })
        })
    }

    /// Lends the page the user's position (`None`: no location service, as in the headless modes).
    pub fn set_geolocation(&self, source: Option<Arc<dyn GeolocationSource>>) {
        self.embedder.borrow_mut().geolocation = source;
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

    /// §6.1 "request a position": the outcome, in a task: the policy and secure context checks,
    /// then the embedder's position (`PERMISSION_DENIED` where it lends none).
    fn geolocation_request(
        &self,
        geolocation: Handle,
        doc: NodeId,
        success: PositionCallback,
        error: Option<PositionErrorCallback>,
        options: PositionOptions,
        watch: Option<i32>,
    ) {
        self.queue_task(TaskSource::DomManipulation, move |e, cx| {
            // "If watchId was passed and watchIDs does not contain watchId, terminate."
            if let Some(id) = watch {
                let running = matches!(&*e.obj(geolocation),
                    Object::Geolocation(g) if g.watches.contains(&id));
                if !running {
                    return;
                }
            }
            let window = e.geolocation_window(geolocation);
            let secure =
                window.is_some_and(|w| WindowOrWorkerGlobalScopeImpl::is_secure_context(e, w));
            let source = e.embedder.borrow().geolocation.clone();
            let outcome = if !secure || !e.allowed_to_use(doc, Feature::Geolocation) {
                Err(GeolocationFailure::PermissionDenied)
            } else if !e.is_fully_active(doc) {
                Err(GeolocationFailure::PositionUnavailable)
            } else {
                match source {
                    None => Err(GeolocationFailure::PermissionDenied),
                    // (a position needs time to be acquired: none within no time at all)
                    Some(_) if options.timeout == 0 && options.maximum_age == 0 => {
                        Err(GeolocationFailure::Timeout)
                    }
                    Some(source) => source.position(options.enable_high_accuracy),
                }
            };
            match outcome {
                Ok(fix) => {
                    let position = e.alloc(Object::GeolocationPosition(Box::new(fix)));
                    e.call_geolocation_callback(cx, &success.0, position);
                }
                Err(failure) => {
                    if let Some(callback) = error {
                        let h = e.alloc(Object::GeolocationPositionError(code_of(failure)));
                        e.call_geolocation_callback(cx, &callback.0, h);
                    }
                }
            }
        });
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

    /// §6.4 `clearWatch()`: an id that is not running does nothing.
    fn clear_watch(&self, _cx: &mut Cx, this: Handle, watch_id: i32) -> rt::Result<()> {
        if let Object::Geolocation(g) = &mut *self.obj_mut(this) {
            g.watches.retain(|&w| w != watch_id);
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
