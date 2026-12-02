// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The Web Locks API (w3c.github.io/web-locks): `navigator.locks` on Window and workers, and
//! `Lock`.
//!
//! The lock managers (one per storage key) are in a [`LockBackend`] that every event loop of a
//! browser shares, carried by its [`super::broadcast::BroadcastHub`]: a [`LocalLocks`], or, in a
//! renderer, the same calls as messages to the browser's. The backend is the "lock task queue": it
//! keeps the held locks and the queued requests, grants what is grantable, and tells each event loop
//! what became of its requests through an inbox the event loop reads
//! ([`Engine::poll_lock_news`]), which turns the news into tasks that call the callbacks and settle
//! the promises. A request's id is the backend's; the event loop keeps its promise, callback and
//! signal by that id until the lock is released.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, Weak};

use snowlark_bindings::generated::{
    LockGrantedCallback, LockImpl, LockInfo as LockInfoDict, LockManagerImpl, LockManagerSnapshot,
    LockMode, LockOptions, NavigatorLocksImpl,
};
use snowlark_bindings::rt::{self, Cx, DomStr, Error, ExceptionName, Handle, JsPromise, JsValue};

use super::{Engine, Object};
use crate::event_loop::TaskSource;

/// What became of a request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LockNews {
    /// It is granted: the lock is held.
    Granted,
    /// It asked `ifAvailable` and was not grantable: it was never queued.
    NotAvailable,
    /// Its held lock was released by another request's `steal`.
    Stolen,
}

/// One event loop's inbox of news of its requests, and how to wake its thread.
pub struct LockInbox {
    queue: Mutex<VecDeque<(u64, LockNews)>>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl LockInbox {
    /// An inbox whose thread `wake` wakes: an event loop's, or the browser's end of a renderer's
    /// requests, which forwards what arrives over the renderer's pipe.
    pub fn new(wake: Arc<dyn Fn() + Send + Sync>) -> LockInbox {
        LockInbox {
            queue: Mutex::new(VecDeque::new()),
            wake,
        }
    }

    /// Takes everything queued, in order.
    pub fn take(&self) -> Vec<(u64, LockNews)> {
        self.queue
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain(..)
            .collect()
    }

    /// Queues news of the request `id`. The caller wakes the thread with [`LockInbox::wake`], once
    /// for all it delivers.
    pub fn deliver(&self, id: u64, news: LockNews) {
        self.queue
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push_back((id, news));
    }

    /// Wakes the event loop's thread.
    pub fn wake(&self) {
        (self.wake)();
    }
}

/// A lock request as the lock manager sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LockRequest {
    pub name: String,
    pub exclusive: bool,
    pub if_available: bool,
    pub steal: bool,
    /// The requesting environment's id (`LockInfo.clientId`).
    pub client: String,
}

/// A held lock or a pending request, as `query()` reports it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LockInfo {
    pub name: String,
    pub exclusive: bool,
    pub client: String,
}

/// The lock managers of a browser (`docs/process-isolation.md`, M2): a [`LocalLocks`], or, in a
/// renderer, the same calls as messages to the browser's.
pub trait LockBackend: Send + Sync {
    /// "Request a lock" in the lock manager of storage key `key`: news of it arrives in `inbox`.
    /// Returns the request's id.
    fn request(&self, key: &str, request: LockRequest, inbox: &Arc<LockInbox>) -> u64;

    /// "Release the lock" `id`, or "abort the request" `id` while it is queued; nothing once it is
    /// neither.
    fn release(&self, id: u64);

    /// "Snapshot the lock state" of the manager of `key`: its held locks, then its pending requests
    /// (each resource's in request order).
    fn query(&self, key: &str) -> (Vec<LockInfo>, Vec<LockInfo>);
}

struct Entry {
    id: u64,
    key: String,
    info: LockInfo,
    inbox: Weak<LockInbox>,
}

/// News to deliver once the managers' lock is released.
type Notes = Vec<(Weak<LockInbox>, u64, LockNews)>;

#[derive(Default)]
struct Managers {
    next_id: u64,
    /// Every manager's held lock set.
    held: Vec<Entry>,
    /// Every manager's lock request queues, as one list in request order: a resource's queue is
    /// the entries of its key and name.
    pending: Vec<Entry>,
}

impl Managers {
    /// Whether a lock of `key` and `name` in `mode` would conflict with a held one.
    fn conflicts(&self, key: &str, name: &str, exclusive: bool) -> bool {
        self.held
            .iter()
            .any(|h| h.key == key && h.info.name == name && (exclusive || h.info.exclusive))
    }

    fn queued(&self, key: &str, name: &str) -> bool {
        self.pending
            .iter()
            .any(|p| p.key == key && p.info.name == name)
    }

    /// "Process the lock request queue" of `key` and `name`: its requests are granted in order
    /// while the first is grantable.
    fn process(&mut self, key: &str, name: &str, notes: &mut Notes) {
        while let Some(i) = self
            .pending
            .iter()
            .position(|p| p.key == key && p.info.name == name)
        {
            if self.conflicts(key, name, self.pending[i].info.exclusive) {
                return;
            }
            let e = self.pending.remove(i);
            notes.push((e.inbox.clone(), e.id, LockNews::Granted));
            self.held.push(e);
        }
    }

    /// The locks and requests of event loops that are gone go (as when their agent terminates).
    fn prune(&mut self, notes: &mut Notes) {
        let mut touched: Vec<(String, String)> = Vec::new();
        for list in [&mut self.held, &mut self.pending] {
            list.retain(|e| {
                let alive = e.inbox.strong_count() > 0;
                if !alive {
                    touched.push((e.key.clone(), e.info.name.clone()));
                }
                alive
            });
        }
        for (key, name) in touched {
            self.process(&key, &name, notes);
        }
    }
}

/// Delivers news, waking each inbox once.
fn send(notes: Notes) {
    let mut wake: Vec<Arc<LockInbox>> = Vec::new();
    for (inbox, id, news) in notes {
        let Some(inbox) = inbox.upgrade() else {
            continue;
        };
        inbox.deliver(id, news);
        if !wake.iter().any(|w| Arc::ptr_eq(w, &inbox)) {
            wake.push(inbox);
        }
    }
    for inbox in wake {
        inbox.wake();
    }
}

/// The lock managers of the event loops of this process.
#[derive(Default)]
pub struct LocalLocks(Mutex<Managers>);

impl LockBackend for LocalLocks {
    /// "Request a lock", the steps on the lock task queue.
    fn request(&self, key: &str, request: LockRequest, inbox: &Arc<LockInbox>) -> u64 {
        let mut notes = Notes::new();
        let id = {
            let mut m = self.0.lock().unwrap_or_else(|e| e.into_inner());
            m.prune(&mut notes);
            m.next_id += 1;
            let id = m.next_id;
            let entry = Entry {
                id,
                key: key.to_owned(),
                info: LockInfo {
                    name: request.name.clone(),
                    exclusive: request.exclusive,
                    client: request.client,
                },
                inbox: Arc::downgrade(inbox),
            };
            let name = &request.name;
            if request.steal {
                // 4. The resource's held locks are released (their requests' promises reject), and
                // the request goes first.
                m.held.retain(|h| {
                    let stolen = h.key == key && h.info.name == *name;
                    if stolen {
                        notes.push((h.inbox.clone(), h.id, LockNews::Stolen));
                    }
                    !stolen
                });
                let at = m
                    .pending
                    .iter()
                    .position(|p| p.key == key && p.info.name == *name)
                    .unwrap_or(m.pending.len());
                m.pending.insert(at, entry);
            } else if request.if_available
                && (m.queued(key, name) || m.conflicts(key, name, request.exclusive))
            {
                // 5.1. Not grantable: the callback is called with null, and nothing is queued.
                notes.push((entry.inbox, id, LockNews::NotAvailable));
                drop(m);
                send(notes);
                return id;
            } else {
                m.pending.push(entry);
            }
            m.process(key, name, &mut notes);
            id
        };
        send(notes);
        id
    }

    fn release(&self, id: u64) {
        let mut notes = Notes::new();
        {
            let mut m = self.0.lock().unwrap_or_else(|e| e.into_inner());
            let gone = match m.held.iter().position(|h| h.id == id) {
                Some(i) => Some(m.held.remove(i)),
                None => m
                    .pending
                    .iter()
                    .position(|p| p.id == id)
                    .map(|i| m.pending.remove(i)),
            };
            if let Some(e) = gone {
                m.process(&e.key, &e.info.name, &mut notes);
            }
        }
        send(notes);
    }

    fn query(&self, key: &str) -> (Vec<LockInfo>, Vec<LockInfo>) {
        let mut notes = Notes::new();
        let snapshot = {
            let mut m = self.0.lock().unwrap_or_else(|e| e.into_inner());
            m.prune(&mut notes);
            let of = |list: &[Entry]| -> Vec<LockInfo> {
                list.iter()
                    .filter(|e| e.key == key)
                    .map(|e| e.info.clone())
                    .collect()
            };
            (of(&m.held), of(&m.pending))
        };
        send(notes);
        snapshot
    }
}

/// A request of this event loop, from `request()` until its lock is released.
struct Pending {
    promise: JsPromise,
    callback: v8::Global<v8::Function>,
    signal: Option<Handle>,
    global: Handle,
    name: String,
    exclusive: bool,
}

/// This event loop's side of the lock managers.
#[derive(Default)]
pub struct LockState {
    backend: Option<Arc<dyn LockBackend>>,
    inbox: Option<Arc<LockInbox>>,
    requests: HashMap<u64, Pending>,
    /// Each global's environment id (`clientId`).
    clients: HashMap<Handle, String>,
}

impl Drop for LockState {
    /// The event loop ends (its agent terminates): its locks are released and its requests
    /// aborted.
    fn drop(&mut self) {
        if let Some(backend) = &self.backend {
            for &id in self.requests.keys() {
                backend.release(id);
            }
        }
    }
}

/// A `Lock`.
pub struct LockData {
    pub name: String,
    pub exclusive: bool,
}

fn not_supported(message: &str) -> Error {
    Error::Dom(ExceptionName::NotSupportedError, message.to_owned().into())
}

impl Engine {
    /// The backend this event loop's requests go to, and its inbox there (made on first use).
    fn lock_backend(&self) -> (Arc<dyn LockBackend>, Arc<LockInbox>) {
        let backend = self.locks.borrow().backend.clone();
        let backend = match backend {
            Some(b) => b,
            None => {
                let b = self.broadcast_hub().locks().clone();
                self.locks.borrow_mut().backend = Some(b.clone());
                b
            }
        };
        let mut l = self.locks.borrow_mut();
        let inbox = match &l.inbox {
            Some(i) => i.clone(),
            None => {
                let waker = self.waker();
                let i = Arc::new(LockInbox::new(Arc::new(move || waker.wake())));
                l.inbox = Some(i.clone());
                i
            }
        };
        (backend, inbox)
    }

    /// The global a LockManager belongs to.
    fn lock_manager_global(&self, manager: Handle) -> Handle {
        match &*self.obj(manager) {
            Object::LockManager { global } => *global,
            _ => manager,
        }
    }

    /// The checks `request()` and `query()` share: steps 3 and 4 ("obtain a lock manager"). Returns
    /// the manager's storage key.
    fn lock_manager_key(&self, global: Handle) -> Result<String, Error> {
        if matches!(&*self.obj(global), Object::Window)
            && !self
                .document_of_window(global)
                .is_some_and(|d| self.is_fully_active(d))
        {
            return Err(Error::Dom(
                ExceptionName::InvalidStateError,
                "The document is not fully active".into(),
            ));
        }
        self.storage_key(global)
            .filter(|k| k != "file://")
            .ok_or_else(|| {
                Error::Dom(
                    ExceptionName::SecurityError,
                    "Web Locks are not available in an opaque origin".into(),
                )
            })
    }

    /// A global's environment id.
    fn lock_client_id(&self, global: Handle) -> String {
        self.locks
            .borrow_mut()
            .clients
            .entry(global)
            .or_insert_with(super::crypto::random_uuid)
            .clone()
    }

    /// The request steps of `request()`, from step 2.
    fn lock_request(
        &self,
        cx: &mut Cx,
        manager: Handle,
        name: &str,
        options: LockOptions,
        callback: LockGrantedCallback,
    ) -> rt::Result<JsPromise> {
        let promise = JsPromise::new(cx).ok_or(Error::Pending)?;
        let global = self.lock_manager_global(manager);
        let check = || -> Result<String, Error> {
            // 3-4.
            let key = self.lock_manager_key(global)?;
            // 5.
            if name.starts_with('-') {
                return Err(not_supported("Lock names starting with '-' are reserved"));
            }
            // 6.
            if options.steal && options.if_available {
                return Err(not_supported(
                    "'steal' and 'ifAvailable' cannot both be true",
                ));
            }
            // 7.
            if options.steal && options.mode != LockMode::Exclusive {
                return Err(not_supported("'steal' needs the 'exclusive' mode"));
            }
            // 8.
            if options.signal.is_some() && (options.steal || options.if_available) {
                return Err(not_supported(
                    "'signal' cannot be used with 'steal' or 'ifAvailable'",
                ));
            }
            Ok(key)
        };
        let key = match check() {
            Ok(key) => key,
            Err(e) => {
                promise.reject(cx, e);
                return Ok(promise);
            }
        };
        // 9.
        if let Some(s) = options.signal.filter(|&s| self.signal_aborted(s)) {
            if let Some(reason) = self.signal_reason(cx, s) {
                promise.reject_value(cx, &reason);
            }
            return Ok(promise);
        }
        let callback = {
            let scope = cx.scope();
            let f = v8::Local::new(scope, callback.0.global());
            match v8::Local::<v8::Function>::try_from(f) {
                Ok(f) => v8::Global::new(scope, f),
                Err(_) => return Err(Error::Type("The callback is not a function".into())),
            }
        };
        // 10-11. "Request a lock".
        let exclusive = options.mode == LockMode::Exclusive;
        let client = self.lock_client_id(global);
        let (backend, inbox) = self.lock_backend();
        let id = backend.request(
            &key,
            LockRequest {
                name: name.to_owned(),
                exclusive,
                if_available: options.if_available,
                steal: options.steal,
                client,
            },
            &inbox,
        );
        // (the signal's abort algorithm: "signal to abort the request")
        if let Some(s) = options.signal {
            if let Object::AbortSignal(sig) = &mut *self.obj_mut(s) {
                sig.locks.push(id);
            }
        }
        self.locks.borrow_mut().requests.insert(
            id,
            Pending {
                promise: promise.clone(),
                callback,
                signal: options.signal,
                global,
                name: name.to_owned(),
                exclusive,
            },
        );
        Ok(promise)
    }

    /// "Signal to abort the request" for the requests `ids` (a signal's abort algorithms): each is
    /// aborted, and its promise rejects with the reason.
    pub(crate) fn abort_lock_requests(&self, cx: &mut Cx, ids: Vec<u64>, reason: Option<JsValue>) {
        let backend = self.locks.borrow().backend.clone();
        for id in ids {
            let pending = self.locks.borrow_mut().requests.remove(&id);
            if let Some(b) = &backend {
                b.release(id);
            }
            if let (Some(p), Some(r)) = (pending, &reason) {
                p.promise.reject_value(cx, r);
            }
        }
    }

    /// The lock `id` is released: the backend may grant what waits for it.
    fn release_lock(&self, id: u64) {
        let backend = {
            let mut l = self.locks.borrow_mut();
            l.requests.remove(&id);
            l.backend.clone()
        };
        if let Some(b) = backend {
            b.release(id);
        }
    }

    /// Turns the news in this event loop's inbox into tasks. Returns whether there was any.
    pub(crate) fn poll_lock_news(&self) -> bool {
        let inbox = self.locks.borrow().inbox.clone();
        let Some(inbox) = inbox else {
            return false;
        };
        let news = inbox.take();
        if news.is_empty() {
            return false;
        }
        for (id, news) in news {
            self.queue_task(TaskSource::WebLocks, move |e, cx| match news {
                LockNews::Granted => e.lock_granted(cx, id),
                LockNews::NotAvailable => e.lock_not_available(cx, id),
                LockNews::Stolen => e.lock_stolen(cx, id),
            });
        }
        true
    }

    /// "Process the lock request queue" step 14, in the requester's event loop: the callback is
    /// called with a new Lock, and the lock is released once what it returned settles.
    fn lock_granted(&self, cx: &mut Cx, id: u64) {
        let parts = self.locks.borrow().requests.get(&id).map(|p| {
            (
                p.signal,
                p.callback.clone(),
                p.name.clone(),
                p.exclusive,
                p.promise.clone(),
            )
        });
        // (a request aborted, or whose global went, since)
        let Some((signal, callback, name, exclusive, promise)) = parts else {
            self.release_lock(id);
            return;
        };
        // 1.
        if let Some(s) = signal {
            if self.signal_aborted(s) {
                self.release_lock(id);
                return;
            }
            if let Object::AbortSignal(sig) = &mut *self.obj_mut(s) {
                sig.locks.retain(|&i| i != id);
            }
        }
        // 2-3.
        let lock = self.alloc(Object::Lock(Box::new(LockData { name, exclusive })));
        let arg = {
            let scope = cx.scope();
            match rt::wrap(scope, lock) {
                Some(w) => JsValue::new(scope, w.into()),
                None => rt::undefined_value(scope),
            }
        };
        let undefined = rt::undefined_value(cx.scope());
        let waiting = self.promise_call(cx, Some(&callback), &undefined, &[arg]);
        // (§2.4: once the waiting promise settles, the lock is released and the request's promise
        // resolves with it)
        self.upon(
            cx,
            &waiting,
            Box::new(move |e: &Engine, cx: &mut Cx, outcome| {
                e.release_lock(id);
                match outcome {
                    Ok(v) => promise.resolve(cx, v),
                    Err(v) => promise.reject_value(cx, &v),
                }
            }),
        );
    }

    /// "Request a lock" step 5.1.1: the callback is called with null, and the request's promise
    /// resolves with what it returned.
    fn lock_not_available(&self, cx: &mut Cx, id: u64) {
        let Some(p) = self.locks.borrow_mut().requests.remove(&id) else {
            return;
        };
        let undefined = rt::undefined_value(cx.scope());
        let null = rt::null_value(cx.scope());
        let r = self.promise_call(cx, Some(&p.callback), &undefined, &[null]);
        p.promise.resolve(cx, r);
    }

    /// "Request a lock" step 4.1: a held lock was stolen; its request's promise rejects. The lock
    /// stays in this event loop's list until its callback's promise settles.
    fn lock_stolen(&self, cx: &mut Cx, id: u64) {
        let promise = self
            .locks
            .borrow()
            .requests
            .get(&id)
            .map(|p| p.promise.clone());
        if let Some(p) = promise {
            let e = self.dom_exception_value(cx, "AbortError", "The lock was stolen");
            p.reject_value(cx, &e);
        }
    }

    /// The unloading document cleanup steps of the documents of `windows` (or their destruction):
    /// "terminate remaining locks and requests" of their agents.
    pub(crate) fn locks_unloaded(&self, windows: &[Handle]) {
        let (ids, backend) = {
            let mut l = self.locks.borrow_mut();
            let ids: Vec<u64> = l
                .requests
                .iter()
                .filter(|(_, p)| windows.contains(&p.global))
                .map(|(&id, _)| id)
                .collect();
            for id in &ids {
                l.requests.remove(id);
            }
            l.clients.retain(|g, _| !windows.contains(g));
            (ids, l.backend.clone())
        };
        if let Some(b) = backend {
            for id in ids {
                b.release(id);
            }
        }
    }
}

impl NavigatorLocksImpl for Engine {
    /// `[SameObject] locks`: one LockManager per global.
    fn locks(&self, this: Handle) -> Handle {
        let global = self.navigator_window(this);
        self.window_singleton(global, "locks", || Object::LockManager { global })
    }
}

impl LockManagerImpl for Engine {
    fn request_name_callback(
        &self,
        cx: &mut Cx,
        this: Handle,
        name: &str,
        callback: LockGrantedCallback,
    ) -> rt::Result<JsPromise> {
        // 1.
        self.lock_request(cx, this, name, LockOptions::default(), callback)
    }

    fn request_name_options_callback(
        &self,
        cx: &mut Cx,
        this: Handle,
        name: &str,
        options: LockOptions,
        callback: LockGrantedCallback,
    ) -> rt::Result<JsPromise> {
        self.lock_request(cx, this, name, options, callback)
    }

    /// `query()`.
    fn query(&self, cx: &mut Cx, this: Handle) -> rt::Result<JsPromise> {
        let promise = JsPromise::new(cx).ok_or(Error::Pending)?;
        let global = self.lock_manager_global(this);
        let key = match self.lock_manager_key(global) {
            Ok(key) => key,
            Err(e) => {
                promise.reject(cx, e);
                return Ok(promise);
            }
        };
        let (backend, _) = self.lock_backend();
        let (held, pending) = backend.query(&key);
        let infos = |list: Vec<LockInfo>| -> Vec<LockInfoDict> {
            list.into_iter()
                .map(|i| LockInfoDict {
                    name: Some(i.name),
                    mode: Some(if i.exclusive {
                        LockMode::Exclusive
                    } else {
                        LockMode::Shared
                    }),
                    client_id: Some(i.client),
                })
                .collect()
        };
        let snapshot = LockManagerSnapshot {
            held: Some(infos(held)),
            pending: Some(infos(pending)),
        };
        // (news the managers sent before the snapshot was taken is the lock task queue's earlier
        // work: its tasks come first)
        self.poll_lock_news();
        let resolve = promise.clone();
        self.queue_task(TaskSource::WebLocks, move |_, cx| {
            resolve.resolve(cx, snapshot)
        });
        Ok(promise)
    }
}

impl LockImpl for Engine {
    fn name(&self, this: Handle) -> DomStr<'_> {
        DomStr::Owned(match &*self.obj(this) {
            Object::Lock(l) => l.name.clone(),
            _ => String::new(),
        })
    }

    fn mode(&self, this: Handle) -> LockMode {
        match &*self.obj(this) {
            Object::Lock(l) if !l.exclusive => LockMode::Shared,
            _ => LockMode::Exclusive,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(name: &str, exclusive: bool) -> LockRequest {
        LockRequest {
            name: name.into(),
            exclusive,
            if_available: false,
            steal: false,
            client: "c".into(),
        }
    }

    fn inbox() -> Arc<LockInbox> {
        Arc::new(LockInbox::new(Arc::new(|| {})))
    }

    #[test]
    fn requests_are_granted_in_order_by_mode() {
        let locks = LocalLocks::default();
        let i = inbox();
        let a = locks.request("k", request("r", false), &i);
        let b = locks.request("k", request("r", false), &i);
        let c = locks.request("k", request("r", true), &i);
        let d = locks.request("k", request("r", false), &i);
        // (another key's manager, and another resource, are apart)
        let e = locks.request("k2", request("r", true), &i);
        let f = locks.request("k", request("s", true), &i);
        let granted = |i: &LockInbox| -> Vec<u64> {
            i.take()
                .into_iter()
                .filter(|(_, n)| *n == LockNews::Granted)
                .map(|(id, _)| id)
                .collect()
        };
        assert_eq!(granted(&i), [a, b, e, f]);
        locks.release(a);
        assert!(granted(&i).is_empty());
        locks.release(b);
        assert_eq!(granted(&i), [c]);
        let (held, pending) = locks.query("k");
        assert_eq!(
            held.iter().map(|l| l.name.as_str()).collect::<Vec<_>>(),
            ["s", "r"]
        );
        assert_eq!(pending.len(), 1);
        locks.release(c);
        assert_eq!(granted(&i), [d]);
    }

    #[test]
    fn if_available_and_steal() {
        let locks = LocalLocks::default();
        let i = inbox();
        let a = locks.request("k", request("r", true), &i);
        let b = locks.request(
            "k",
            LockRequest {
                if_available: true,
                ..request("r", true)
            },
            &i,
        );
        let waiting = locks.request("k", request("r", true), &i);
        let c = locks.request(
            "k",
            LockRequest {
                steal: true,
                ..request("r", true)
            },
            &i,
        );
        assert_eq!(
            i.take(),
            [
                (a, LockNews::Granted),
                (b, LockNews::NotAvailable),
                (a, LockNews::Stolen),
                (c, LockNews::Granted)
            ]
        );
        // (the stolen lock's release is nothing; the waiting request waits for the thief)
        locks.release(a);
        assert!(i.take().is_empty());
        locks.release(c);
        assert_eq!(i.take(), [(waiting, LockNews::Granted)]);
    }

    /// The locks and requests of an event loop that is gone go, and what waited for them is
    /// granted.
    #[test]
    fn a_gone_event_loop_s_locks_are_released() {
        let locks = LocalLocks::default();
        let gone = inbox();
        let stays = inbox();
        locks.request("k", request("r", true), &gone);
        locks.request("k", request("r", true), &gone);
        let w = locks.request("k", request("r", true), &stays);
        drop(gone);
        assert_eq!(locks.query("k").0.len(), 1);
        assert_eq!(stays.take(), [(w, LockNews::Granted)]);
    }
}
