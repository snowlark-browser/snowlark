// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The Reporting API's observers (w3c.github.io/reporting/ §3.6 and §4.3): `ReportingObserver`
//! gets the reports a global generates, from the types it asked for, in a task. The engine's
//! reports are the Content Security Policy's violations (`csp-violation`).
//!
//! A report is a plain object (`Report` is a dictionary in the IDL) with `type`, `url` and `body`.
//! `takeRecords()` returns the dictionary's members only, which for `body` is an empty object:
//! the generated `ReportBody` has no members, so the callback gets the body as the engine built
//! it and `takeRecords()` does not.

use snowlark_bindings::generated::{
    Report, ReportBody, ReportingObserverCallback, ReportingObserverImpl, ReportingObserverOptions,
};
use snowlark_bindings::rt::{self, Cx, Error, Handle};

use super::{Engine, Object};
use crate::event_loop::TaskSource;

/// §3.2 "report buffer": reports of one type kept for observers made later (`buffered`).
const BUFFER_LIMIT: usize = 100;

/// A report (§3.1): its type, the URL it is about, and its body as JSON.
#[derive(Clone, Debug)]
pub struct ReportData {
    pub type_: String,
    pub url: String,
    pub body: serde_json::Value,
}

/// A `ReportingObserver` (§4.3).
pub struct ReportingObserverData {
    pub global: Handle,
    pub callback: ReportingObserverCallback,
    /// The report types it takes; `None` for all.
    pub types: Option<Vec<String>>,
    /// Whether `observe()` hands it the buffered reports (once).
    pub buffered: bool,
    pub observing: bool,
    /// "report queue".
    pub queue: Vec<ReportData>,
}

impl ReportingObserverData {
    fn takes(&self, type_: &str) -> bool {
        self.types
            .as_ref()
            .is_none_or(|t| t.iter().any(|t| t == type_))
    }
}

/// The reports of the engine's globals.
#[derive(Default)]
pub struct ReportingState {
    /// The observers that are observing.
    observers: Vec<Handle>,
    /// "report buffer" of each global.
    buffer: Vec<(Handle, ReportData)>,
    /// A task that notifies the observers is queued.
    notify_queued: bool,
}

impl Engine {
    /// §3.4 "queue a report": the report goes to the global's buffer and to its observers that
    /// take its type, which a task then notifies.
    pub(crate) fn queue_report(&self, global: Handle, report: ReportData) {
        {
            let mut state = self.reporting.borrow_mut();
            let kept = state
                .buffer
                .iter()
                .filter(|(g, r)| *g == global && r.type_ == report.type_)
                .count();
            if kept < BUFFER_LIMIT {
                state.buffer.push((global, report.clone()));
            }
        }
        let observers = self.reporting.borrow().observers.clone();
        let mut any = false;
        for h in observers {
            if let Object::ReportingObserver(o) = &mut *self.obj_mut(h) {
                if o.global == global && o.takes(&report.type_) {
                    o.queue.push(report.clone());
                    any = true;
                }
            }
        }
        if any {
            self.notify_reporting_observers_soon();
        }
    }

    /// Queues the task of §4.3 "notify reporting observers" unless one is.
    fn notify_reporting_observers_soon(&self) {
        {
            let mut state = self.reporting.borrow_mut();
            if state.notify_queued {
                return;
            }
            state.notify_queued = true;
        }
        self.queue_task(TaskSource::DomManipulation, |e, cx| {
            e.reporting.borrow_mut().notify_queued = false;
            e.notify_reporting_observers(cx);
        });
    }

    /// §4.3 "notify reporting observers": each observer with reports gets them in a call of its
    /// callback.
    fn notify_reporting_observers(&self, cx: &mut Cx) {
        let observers = self.reporting.borrow().observers.clone();
        for h in observers {
            let (callback, reports) = match &mut *self.obj_mut(h) {
                Object::ReportingObserver(o) if o.observing && !o.queue.is_empty() => {
                    (o.callback.clone(), std::mem::take(&mut o.queue))
                }
                _ => continue,
            };
            let args = {
                let scope = cx.scope();
                let list = v8::Array::new(scope, reports.len() as i32);
                for (i, r) in reports.iter().enumerate() {
                    if let Some(o) = report_object(scope, r) {
                        list.set_index(scope, i as u32, o.into());
                    }
                }
                let observer = rt::wrap(scope, h);
                observer.map(|o| {
                    [
                        v8::Global::new(scope, v8::Local::<v8::Value>::from(list)),
                        v8::Global::new(scope, v8::Local::<v8::Value>::from(o)),
                    ]
                })
            };
            if let Some(args) = args {
                self.call_reporting(cx, &callback.0, Some(h), &args);
            }
        }
    }
}

/// The object a report is to a callback: `{ type, url, body }`.
fn report_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    report: &ReportData,
) -> Option<v8::Local<'s, v8::Object>> {
    let o = v8::Object::new(scope);
    let put = |scope: &mut v8::PinScope<'s, '_>, name: &str, v: v8::Local<'s, v8::Value>| {
        let k = v8::String::new(scope, name)?;
        o.create_data_property(scope, k.into(), v)
    };
    let type_ = v8::String::new(scope, &report.type_)?;
    put(scope, "type", type_.into())?;
    let url = v8::String::new(scope, &report.url)?;
    put(scope, "url", url.into())?;
    let json = v8::String::new(scope, &report.body.to_string())?;
    let body = v8::json::parse(scope, json)?;
    put(scope, "body", body)?;
    Some(o)
}

impl ReportingObserverImpl for Engine {
    /// §4.3 `new ReportingObserver(callback, options)`.
    fn constructor(
        &self,
        cx: &mut Cx,
        callback: ReportingObserverCallback,
        options: ReportingObserverOptions,
    ) -> rt::Result<Handle> {
        let global = self.current_global(cx).ok_or(Error::Pending)?;
        Ok(
            self.alloc(Object::ReportingObserver(Box::new(ReportingObserverData {
                global,
                callback,
                types: options.types,
                buffered: options.buffered,
                observing: false,
                queue: Vec::new(),
            }))),
        )
    }

    /// §4.3 `observe()`: registers the observer (once); the first time, with `buffered`, the
    /// buffered reports of its types join its queue.
    fn observe(&self, _cx: &mut Cx, this: Handle) -> rt::Result<()> {
        let (global, types, buffered, observing) = match &*self.obj(this) {
            Object::ReportingObserver(o) => (o.global, o.types.clone(), o.buffered, o.observing),
            _ => return Ok(()),
        };
        if !observing {
            self.reporting.borrow_mut().observers.push(this);
        }
        let mut any = false;
        let backlog: Vec<ReportData> = if buffered {
            self.reporting
                .borrow()
                .buffer
                .iter()
                .filter(|(g, r)| {
                    *g == global && types.as_ref().is_none_or(|t| t.contains(&r.type_))
                })
                .map(|(_, r)| r.clone())
                .collect()
        } else {
            Vec::new()
        };
        if let Object::ReportingObserver(o) = &mut *self.obj_mut(this) {
            o.observing = true;
            o.buffered = false;
            any = !backlog.is_empty();
            o.queue.extend(backlog);
        }
        if any {
            self.notify_reporting_observers_soon();
        }
        Ok(())
    }

    /// §4.3 `disconnect()`: it takes no more reports; what it has queued is not delivered.
    fn disconnect(&self, _cx: &mut Cx, this: Handle) -> rt::Result<()> {
        if let Object::ReportingObserver(o) = &mut *self.obj_mut(this) {
            o.observing = false;
        }
        self.reporting.borrow_mut().observers.retain(|&h| h != this);
        Ok(())
    }

    /// §4.3 `takeRecords()`: the queued reports, which then are not delivered.
    fn take_records(&self, _cx: &mut Cx, this: Handle) -> rt::Result<Vec<Report>> {
        let queued = match &mut *self.obj_mut(this) {
            Object::ReportingObserver(o) => std::mem::take(&mut o.queue),
            _ => Vec::new(),
        };
        Ok(queued
            .into_iter()
            .map(|r| Report {
                body: Some(ReportBody {}),
                type_: Some(r.type_),
                url: Some(r.url),
            })
            .collect())
    }
}
