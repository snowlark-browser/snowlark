// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Dedicated workers (HTML §10): each `new Worker(url)` runs on a thread of its own with its own isolate,
//! engine and event loop; its global object is a `DedicatedWorkerGlobalScope`. Messages cross between
//! the threads as V8 structured serializations (bytes) over channels, and each side wakes the other's
//! event loop.
//!
//! Inside the worker, the global scope stands where a Window stands in a page: it is the top-level
//! "window" of the worker engine's browsing context list, with a document that is never exposed but
//! carries the worker's URL (the base URL and client of the worker's fetches) and origin.

use std::sync::{mpsc, Arc};

use snowlark_bindings::generated::{
    AbstractWorkerImpl, DedicatedWorkerGlobalScopeImpl, MessageEventTargetImpl,
    StructuredSerializeOptions, TrustedScriptURLOrString, WorkerGlobalScopeImpl, WorkerImpl,
    WorkerLocationImpl, WorkerNavigatorImpl, WorkerOptions,
};
use snowlark_bindings::rt::{self, Cx, DomStr, ExceptionName, Handle, JsObject, JsValue};
use snowlark_bindings::InterfaceId;

use crate::engine::events::EventExt;
use crate::engine::offscreen::Transferred;
use crate::engine::{exception, Engine, Object};
use crate::event_loop::{TaskSource, Waker};

/// From the page to its worker.
pub enum ToWorker {
    /// The serialized message and the objects it transferred.
    Message(Vec<u8>, Vec<Transferred>),
    /// A `SharedWorker` connects to the shared worker ([`crate::shared_worker`]).
    Connect(Connect),
    Terminate,
}

/// A `new SharedWorker()`'s connection: the inside port, on its way to the worker's event loop,
/// and where the worker tells the `SharedWorker` that its script failed.
pub struct Connect {
    pub port: Box<crate::engine::channel::PortTransfer>,
    pub client: mpsc::Sender<FromWorker>,
    pub waker: Arc<Waker>,
}

/// From a worker to its page.
pub enum FromWorker {
    Message(Vec<u8>, Vec<Transferred>),
    /// An uncaught exception the worker's global did not handle (HTML §10.2.5 "runtime script errors").
    Error {
        message: String,
        filename: String,
        lineno: u32,
        colno: u32,
    },
    /// The script could not be fetched or did not compile: a plain `error` event.
    LoadFailed,
    /// A CSP violation of one of the worker's module script graph fetches, whose client is the
    /// creator's settings object (HTML "fetch a module worker script graph"): the creator reports
    /// it (CSP §5.3).
    Violation(snowlark_net::csp::Violation),
    Closed,
}

/// The data of a worker's global object.
pub struct WorkerGlobalData {
    pub name: String,
    pub url: url::Url,
    /// A `ServiceWorkerGlobalScope` (a `DedicatedWorkerGlobalScope` otherwise).
    pub service_worker: bool,
    /// A `SharedWorkerGlobalScope`.
    pub shared: bool,
}

/// The parent side's `Worker` object.
pub struct WorkerObject {
    pub tx: mpsc::Sender<ToWorker>,
    pub waker: Arc<Waker>,
    pub terminated: bool,
}

/// A worker whose messages the parent's event loop polls.
pub struct WorkerLink {
    pub worker: Handle,
    pub rx: mpsc::Receiver<FromWorker>,
    /// The document of the settings object that created the worker, where its graph fetches'
    /// violations are reported ([`FromWorker::Violation`]).
    pub creator: Option<snowlark_dom::NodeId>,
}

/// The worker side's link to its parent.
pub struct WorkerScope {
    pub to_parent: mpsc::Sender<FromWorker>,
    pub parent_waker: Arc<Waker>,
    pub inbox: mpsc::Receiver<ToWorker>,
    pub closing: bool,
    pub terminated: bool,
    /// The creating document's request client: the main script's fetch is the creator's, and a
    /// `blob:` or `data:` worker takes its CSP list.
    pub creator: Option<Arc<snowlark_net::Client>>,
    /// Where the creator hears of the CSP violations of fetches made with its client
    /// ([`FromWorker::Violation`]).
    pub creator_link: Option<(mpsc::Sender<FromWorker>, Arc<Waker>)>,
    /// The script URL's blob URL entry, held by the creator when it parsed the URL
    /// ([`snowlark_net::Request::blob_url_entry`]).
    pub blob_url_entry: Option<u64>,
    /// A module worker (`type: "module"`): the credentials mode of its module fetches.
    pub module: Option<snowlark_net::CredentialsMode>,
    /// Its main script failed (the parent was told): the thread ends without `Closed`.
    pub load_failed: bool,
    /// Whether its owner is a secure context, which makes it one (HTML §8.1.3.1).
    pub owner_secure: bool,
    /// The parent's messages that came before the main script ran: HTML "run a worker" enables
    /// the port message queue only after running it (a module worker's script runs when its graph
    /// has loaded, after the event loop started). A shared worker's connections wait the same way.
    pub held: Option<Vec<ToWorker>>,
    /// A shared worker's registry entry and clients.
    pub shared: Option<crate::shared_worker::SharedScope>,
}

/// What a worker thread starts from.
pub struct WorkerInit {
    pub net: Option<snowlark_net::NetClient>,
    pub console: crate::engine::window::ConsoleOutput,
    pub url: url::Url,
    pub name: String,
    pub waker: Arc<Waker>,
    pub parent_waker: Arc<Waker>,
    pub to_parent: mpsc::Sender<FromWorker>,
    pub inbox: mpsc::Receiver<ToWorker>,
    /// The creating document's request client.
    pub creator: Option<Arc<snowlark_net::Client>>,
    /// Where the creator hears of violations ([`WorkerScope::creator_link`]).
    pub creator_link: Option<(mpsc::Sender<FromWorker>, Arc<Waker>)>,
    /// The script URL's blob URL entry ([`WorkerScope::blob_url_entry`]).
    pub blob_url_entry: Option<u64>,
    /// A module worker's credentials mode ([`WorkerScope::module`]).
    pub module: Option<snowlark_net::CredentialsMode>,
    /// Whether the creating global is a secure context ([`WorkerScope::owner_secure`]).
    pub owner_secure: bool,
    /// The BroadcastChannel registry of the creator's event loop.
    pub broadcast: crate::BroadcastHub,
    /// The IndexedDB backend of the creator's event loop.
    pub idb: crate::IdbBackend,
    /// The Cache API's storage of the creator's event loop.
    pub caches: crate::CacheBackend,
    /// Where the creator's WebGL runs (OffscreenCanvas in the worker uses the same).
    pub webgl: Option<std::sync::Arc<dyn crate::WebGlProvider>>,
    /// The service worker registrations of the creator's event loop.
    pub sw_backend: Option<snowlark_sw::ServiceWorkerBackend>,
    /// A service worker's version and script: the global is a `ServiceWorkerGlobalScope`.
    pub service_worker: Option<crate::service_worker::SwStart>,
    /// A shared worker's registry entry: the global is a `SharedWorkerGlobalScope`.
    pub shared: Option<crate::shared_worker::SharedScope>,
}

/// The worker thread: its page, the main script, then the event loop until terminated or closed.
pub(crate) fn worker_main(mut init: WorkerInit) {
    let to_parent = init.to_parent.clone();
    let parent_waker = init.parent_waker.clone();
    let source = init
        .service_worker
        .as_mut()
        .map(|s| std::mem::take(&mut s.source));
    let mut page = crate::page::Page::new_worker(init);
    let ok = match source {
        Some(source) => page.with(|e, cx| e.run_service_worker_script(cx, &source)),
        None => page.with(|e, cx| e.run_worker_main_script(cx)),
    };
    if !ok {
        page.engine().worker_load_failed();
        return;
    }
    loop {
        let done = page.with(|e, cx| e.poll_worker_inbox(cx));
        if done {
            break;
        }
        let ran = page.turn();
        if page.engine().worker_closing() {
            break;
        }
        if !ran {
            let now = std::time::Instant::now();
            let wake = page
                .engine()
                .next_wakeup()
                .unwrap_or(now + std::time::Duration::from_millis(50))
                .min(now + std::time::Duration::from_millis(50));
            if wake > now {
                page.engine().waker().wait_until(wake);
            }
        }
    }
    if let Some(s) = page
        .engine()
        .worker_scope
        .borrow()
        .as_ref()
        .and_then(|w| w.shared.as_ref())
    {
        s.leave();
    }
    if !page.engine().worker_load_failed_already() {
        let _ = to_parent.send(FromWorker::Closed);
    }
    parent_waker.wake();
}

fn type_error(m: impl Into<String>) -> rt::Error {
    rt::Error::Type(m.into().into())
}

impl Engine {
    /// The worker side: a module worker's main script graph failed (HTML "run a worker" onComplete):
    /// the parent fires `error` at the Worker object, and the worker stops.
    pub(crate) fn worker_load_failed(&self) {
        let mut ws = self.worker_scope.borrow_mut();
        let Some(ws) = ws.as_mut() else {
            return;
        };
        if !ws.load_failed {
            ws.load_failed = true;
            ws.terminated = true;
            if let Some(shared) = ws.shared.as_mut() {
                shared.load_failed(&ws.inbox);
            } else {
                let _ = ws.to_parent.send(FromWorker::LoadFailed);
                ws.parent_waker.wake();
            }
        }
    }

    /// The destination of the worker's main script and its module graph: a shared worker's, or a
    /// dedicated worker's.
    pub(crate) fn worker_destination(&self) -> snowlark_net::Destination {
        let shared = self
            .worker_scope
            .borrow()
            .as_ref()
            .is_some_and(|w| w.shared.is_some());
        if shared {
            snowlark_net::Destination::SharedWorker
        } else {
            snowlark_net::Destination::Worker
        }
    }

    fn worker_load_failed_already(&self) -> bool {
        self.worker_scope
            .borrow()
            .as_ref()
            .is_some_and(|w| w.load_failed)
    }

    /// The worker side: whether `close()` ran or the parent terminated the worker.
    pub(crate) fn worker_closing(&self) -> bool {
        self.worker_scope
            .borrow()
            .as_ref()
            .is_some_and(|w| w.closing || w.terminated)
    }

    /// The worker side: takes the parent's messages. Returns whether the worker must stop.
    pub(crate) fn poll_worker_inbox(&self, _cx: &mut Cx) -> bool {
        loop {
            let msg = {
                let ws = self.worker_scope.borrow();
                let Some(ws) = ws.as_ref() else {
                    return false;
                };
                match ws.inbox.try_recv() {
                    Ok(m) => m,
                    Err(mpsc::TryRecvError::Empty) => return false,
                    Err(mpsc::TryRecvError::Disconnected) => return true,
                }
            };
            match msg {
                ToWorker::Terminate => {
                    if let Some(ws) = self.worker_scope.borrow_mut().as_mut() {
                        ws.terminated = true;
                    }
                    return true;
                }
                msg => {
                    let mut scope = self.worker_scope.borrow_mut();
                    let Some(ws) = scope.as_mut() else {
                        return false;
                    };
                    if let (ToWorker::Connect(c), Some(shared)) = (&msg, ws.shared.as_mut()) {
                        shared.add_client(c);
                    }
                    if let Some(held) = ws.held.as_mut() {
                        held.push(msg);
                        continue;
                    }
                    drop(scope);
                    self.queue_from_parent(msg);
                }
            }
        }
    }

    /// The worker side: the main script ran; the messages held until now are queued, in order.
    pub(crate) fn enable_worker_messages(&self) {
        let held = self
            .worker_scope
            .borrow_mut()
            .as_mut()
            .and_then(|w| w.held.take());
        for msg in held.into_iter().flatten() {
            self.queue_from_parent(msg);
        }
    }

    fn queue_from_parent(&self, msg: ToWorker) {
        match msg {
            ToWorker::Message(bytes, transferred) => self.queue_worker_message(bytes, transferred),
            ToWorker::Connect(c) => self.queue_connect(c),
            ToWorker::Terminate => {}
        }
    }

    /// The shared worker side of `new SharedWorker()` (HTML §10.2.6.4 step 11.5, and "run a worker"
    /// for the first): a task fires `connect` at the global, a MessageEvent whose `data` is the
    /// empty string and whose `source` and only port is the new inside port.
    fn queue_connect(&self, c: Connect) {
        self.queue_task(TaskSource::DomManipulation, move |e, cx| {
            let Some(global) = e.window() else { return };
            let mut transferred = vec![Transferred::Port(c.port)];
            let ports = e.import_ports(cx, &mut transferred);
            let Some(&(_, port)) = ports.first() else {
                return;
            };
            let data = {
                let scope = cx.scope();
                let empty: v8::Local<v8::Value> = v8::String::empty(scope).into();
                JsValue::from_global(v8::Global::new(scope, empty))
            };
            let ev = e.trusted_event(
                InterfaceId::MessageEvent,
                "connect",
                false,
                false,
                EventExt::Message {
                    data: Some(crate::engine::held::Held::value(data)),
                    origin: String::new(),
                    last_event_id: String::new(),
                    source: Some(port),
                    ports: vec![port],
                },
            );
            e.dispatch(cx, ev, global, false);
        });
    }

    /// Queues a `message` (or `messageerror`) event of the parent's at the global scope.
    fn queue_worker_message(&self, bytes: Vec<u8>, transferred: Vec<Transferred>) {
        self.queue_task(TaskSource::DomManipulation, move |e, cx| {
            let Some(global) = e.window() else { return };
            let (data, ports) = e.deserialize_from_elsewhere(cx, &bytes, transferred);
            match data {
                Ok(data) => e.fire_port_message(cx, global, Some(data), "message", ports),
                Err(()) => e.fire_port_message(cx, global, None, "messageerror", ports),
            }
        });
    }

    /// Fires a `message` (or `messageerror`) event with no source and no origin, carrying the
    /// ports the message transferred.
    fn fire_port_message(
        &self,
        cx: &mut Cx,
        target: Handle,
        data: Option<JsValue>,
        type_: &str,
        ports: Vec<Handle>,
    ) {
        let ev = self.trusted_event(
            InterfaceId::MessageEvent,
            type_,
            false,
            false,
            EventExt::Message {
                data: data.map(crate::engine::held::Held::value),
                origin: String::new(),
                last_event_id: String::new(),
                source: None,
                ports,
            },
        );
        self.dispatch(cx, ev, target, false);
    }

    /// The worker side: an uncaught error the global did not handle goes to the parent.
    pub(crate) fn worker_report_error(
        &self,
        message: &str,
        filename: &str,
        lineno: u32,
        colno: u32,
    ) -> bool {
        let ws = self.worker_scope.borrow();
        // (a shared worker's go to the console only: HTML §8.1.4.6 "report an exception")
        let Some(ws) = ws.as_ref().filter(|w| w.shared.is_none()) else {
            return false;
        };
        let _ = ws.to_parent.send(FromWorker::Error {
            message: message.to_owned(),
            filename: filename.to_owned(),
            lineno,
            colno,
        });
        ws.parent_waker.wake();
        true
    }

    /// Fetches a worker script synchronously (the main script or `importScripts`): the source, the
    /// final URL and the response head.
    fn fetch_worker_script(
        &self,
        url: &url::Url,
        destination: snowlark_net::Destination,
    ) -> Option<(String, String, snowlark_net::ResponseHead)> {
        let (body, final_url, head) = self.fetch_worker_script_bytes(url, destination, false)?;
        let (text, _, _) = encoding_rs::UTF_8.decode(&body);
        Some((text.into_owned(), final_url.to_string(), head))
    }

    /// A service worker's imported script (W3C Service Workers §6.3.2 steps 7-11): its bytes and
    /// final URL, or `None` for a bad import script response. `no_cache`: the registration's
    /// update via cache mode is "none".
    pub(crate) fn fetch_imported_script(
        &self,
        url: &url::Url,
        destination: snowlark_net::Destination,
        no_cache: bool,
    ) -> Option<(Vec<u8>, url::Url)> {
        let (body, final_url, _) = self.fetch_worker_script_bytes(url, destination, no_cache)?;
        Some((body, final_url))
    }

    fn fetch_worker_script_bytes(
        &self,
        url: &url::Url,
        destination: snowlark_net::Destination,
        no_cache: bool,
    ) -> Option<(Vec<u8>, url::Url, snowlark_net::ResponseHead)> {
        let net = self.hooks.borrow().net.clone()?;
        let doc = self.document()?;
        let mut hold = None;
        let main = matches!(
            destination,
            snowlark_net::Destination::Worker | snowlark_net::Destination::SharedWorker
        );
        let mut stream = if main {
            // The main script is the creator's fetch (its policy was checked, and its violations
            // reported, by the creator before the thread started; redirects are checked here).
            let (creator, blob_url_entry) = {
                let scope = self.worker_scope.borrow();
                let w = scope.as_ref();
                (
                    w.and_then(|w| w.creator.clone()),
                    w.and_then(|w| w.blob_url_entry),
                )
            };
            let client = creator.unwrap_or_else(|| self.request_client(doc));
            let mut req = snowlark_net::Request::subresource(url.clone(), destination, client);
            req.mode = snowlark_net::Mode::SameOrigin;
            req.blob_url_entry = blob_url_entry;
            hold = blob_url_entry;
            net.fetch(req)
        } else {
            let mut req = snowlark_net::Request::subresource(
                url.clone(),
                destination,
                self.request_client(doc),
            );
            if destination == snowlark_net::Destination::ServiceWorker {
                // (a module of a service worker's graph: HTML "fetch a single module script")
                req.mode = snowlark_net::Mode::Cors;
            }
            if no_cache {
                req.cache = snowlark_net::CacheMode::NoCache;
            }
            self.policy_fetch(doc, req, None, None)?
        };
        let mut head = None;
        let mut body = Vec::new();
        loop {
            match stream.next_blocking() {
                Some(snowlark_net::FetchEvent::Head(h)) => head = Some(h),
                Some(snowlark_net::FetchEvent::Body(b)) => body.extend_from_slice(&b),
                Some(snowlark_net::FetchEvent::Violation(_)) => {}
                Some(snowlark_net::FetchEvent::Done) => break,
                Some(snowlark_net::FetchEvent::Error(_)) | None => return None,
            }
        }
        if let Some(token) = hold {
            net.release_blob_url(token);
        }
        let head = head?;
        if !head.ok() && head.status != 0 {
            return None;
        }
        let final_url = head.url().cloned().unwrap_or_else(|| url.clone());
        // HTML "fetch a classic worker script": a JavaScript MIME type is required of an HTTP(S)
        // response only, so a `blob:` or `data:` main script runs whatever its type says; "fetch a
        // classic worker-imported script" (`importScripts`) requires it of every response.
        let mime = snowlark_net::mime::extract_mime_type(&head.headers)
            .map(|m| m.essence())
            .unwrap_or_default();
        let checked = !main || matches!(final_url.scheme(), "http" | "https");
        if checked && !snowlark_net::mime::is_javascript_essence(&mime) {
            return None;
        }
        Some((body, final_url, head))
    }

    /// The worker's policy container (HTML "run a worker", processCustomFetchResponse: "initialize
    /// worker global scope's policy container" from the main script's response, before a module
    /// worker fetches its imports): the response's, or for `blob:` and `data:` the creator's.
    pub(crate) fn init_worker_policy_container(
        &self,
        cx: &mut Cx,
        url: &url::Url,
        head: &snowlark_net::ResponseHead,
    ) {
        let Some(doc) = self.document() else {
            return;
        };
        if matches!(url.scheme(), "blob" | "data") {
            let creator = self
                .worker_scope
                .borrow()
                .as_ref()
                .and_then(|w| w.creator.as_ref().and_then(|c| c.csp.clone()));
            if creator.is_some() {
                self.set_csp_list(cx, doc, creator);
            }
        } else {
            self.document_response_policy(cx, doc, url, head, None);
        }
    }

    /// Runs the worker's main script. Returns false when it could not be fetched.
    pub(crate) fn run_worker_main_script(&self, cx: &mut Cx) -> bool {
        let Some(global) = self.window() else {
            return false;
        };
        let url = match &*self.obj(global) {
            Object::WorkerGlobal(g) => g.url.clone(),
            _ => return false,
        };
        // A module worker: its module script graph, fetched with the worker's options; it runs (or
        // fails the worker) when the graph completes, on this thread's event loop.
        let module = self.worker_scope.borrow().as_ref().and_then(|w| w.module);
        if let Some(credentials) = module {
            let key = crate::script::module_key(self.module_map_id(cx), url.as_str(), "javascript");
            // ("fetch a worklet/module worker script graph" step 1: the options' credentials mode is
            // the worker's, so its imports and `import()`s fetch with it too)
            self.modules.borrow_mut().options.insert(
                key,
                crate::script::ModuleOptions {
                    worker: Some(crate::script::WorkerModuleFetch { top_level: true }),
                    credentials,
                    ..Default::default()
                },
            );
            let done = crate::script::GraphDone::WorkerMain;
            self.load_module_graph_of_type(cx, &url, "javascript", done);
            return true;
        }
        let Some((source, final_url, head)) =
            self.fetch_worker_script(&url, self.worker_destination())
        else {
            return false;
        };
        if let Ok(u) = url::Url::parse(&final_url) {
            self.init_worker_policy_container(cx, &u, &head);
        }
        // (its base URL is its response's URL, its fetch options the default ones)
        let referrer = self.referrer_id(&final_url, &Default::default());
        self.run_classic_with(cx, &source, &final_url, 0, referrer, false, None, None);
        self.microtask_checkpoint(cx);
        true
    }

    /// A classic script that rethrows what it throws (for `importScripts`).
    pub(crate) fn run_classic_rethrowing(
        &self,
        cx: &mut Cx,
        source: &str,
        url: &str,
    ) -> rt::Result<()> {
        let referrer = self.referrer_id(url, &Default::default());
        self.enter_script();
        let r = {
            let scope = cx.scope();
            v8::tc_scope!(let tc, scope);
            let ok = (|| {
                let code = v8::String::new(tc, source)?;
                let origin = crate::script::script_origin(tc, url, referrer)?;
                let script = v8::Script::compile(tc, code, Some(&origin))?;
                script.run(tc)
            })();
            if ok.is_none() && tc.has_caught() {
                tc.rethrow();
                Err(rt::Error::Pending)
            } else {
                Ok(())
            }
        };
        self.leave_script(cx);
        r
    }

    // ----- the parent side ---------------------------------------------------------------------------

    /// Takes the workers' messages and queues their events. Returns whether anything arrived.
    pub(crate) fn poll_workers(&self, cx: &mut Cx) -> bool {
        let mut progressed = false;
        let mut i = 0;
        loop {
            let (worker, creator, msg) = {
                let links = self.workers.borrow();
                let Some(link) = links.get(i) else { break };
                let msg = match link.rx.try_recv() {
                    Ok(m) => Some(m),
                    Err(mpsc::TryRecvError::Empty) => None,
                    Err(mpsc::TryRecvError::Disconnected) => Some(FromWorker::Closed),
                };
                (link.worker, link.creator, msg)
            };
            let Some(msg) = msg else {
                i += 1;
                continue;
            };
            progressed = true;
            let terminated = match &*self.obj(worker) {
                Object::Worker(w) => w.terminated,
                Object::SharedWorker { .. } => false,
                _ => true,
            };
            match msg {
                FromWorker::Closed => {
                    self.workers.borrow_mut().remove(i);
                    continue;
                }
                // (the creator's own violation: reported whether or not the worker still runs)
                FromWorker::Violation(v) => {
                    if let Some(doc) = creator.filter(|&d| self.dom().is_alive(d)) {
                        self.report_violation(cx, doc, None, &v, None);
                    }
                }
                _ if terminated => {}
                FromWorker::Message(bytes, transferred) => {
                    self.queue_task(TaskSource::DomManipulation, move |e, cx| {
                        let (data, ports) = e.deserialize_from_elsewhere(cx, &bytes, transferred);
                        match data {
                            Ok(data) => {
                                e.fire_port_message(cx, worker, Some(data), "message", ports)
                            }
                            Err(()) => e.fire_port_message(cx, worker, None, "messageerror", ports),
                        }
                    });
                }
                FromWorker::Error {
                    message,
                    filename,
                    lineno,
                    colno,
                } => {
                    self.queue_task(TaskSource::DomManipulation, move |e, cx| {
                        let ev = e.trusted_event(
                            InterfaceId::ErrorEvent,
                            "error",
                            false,
                            true,
                            EventExt::Error {
                                message: message.clone(),
                                filename: filename.clone(),
                                lineno,
                                colno,
                                error: None,
                            },
                        );
                        if e.dispatch(cx, ev, worker, false) {
                            e.console_error(&format!(
                                "Uncaught (in worker) {message} ({filename}:{lineno}:{colno})"
                            ));
                        }
                    });
                }
                FromWorker::LoadFailed => {
                    self.queue_task(TaskSource::DomManipulation, move |e, cx| {
                        e.fire_event(cx, worker, "error", false, false);
                    });
                }
            }
        }
        progressed
    }

    fn worker_object<R>(&self, h: Handle, f: impl FnOnce(&mut WorkerObject) -> R) -> Option<R> {
        match &mut *self.obj_mut(h) {
            Object::Worker(w) => Some(f(w)),
            _ => None,
        }
    }

    /// StructuredSerialize into bytes (HTML §2.7.3), for another isolate.
    pub(crate) fn serialize_value(&self, cx: &mut Cx, value: &JsValue) -> rt::Result<Vec<u8>> {
        self.serialize_to_bytes(cx, value)
    }
}

impl AbstractWorkerImpl for Engine {}

impl MessageEventTargetImpl for Engine {}

impl WorkerNavigatorImpl for Engine {
    fn permissions(&self, this: Handle) -> Handle {
        self.navigator_permissions(this)
    }
    fn media_capabilities(&self, this: Handle) -> Handle {
        Engine::media_capabilities(self, this)
    }
    /// Service Workers §3.4 `navigator.serviceWorker` in a worker.
    fn service_worker(&self, this: Handle) -> Handle {
        let global = self.navigator_window(this);
        self.service_worker_container(global)
    }
}

impl WorkerImpl for Engine {
    fn terminate(&self, _cx: &mut Cx, this: Handle) -> rt::Result<()> {
        self.worker_object(this, |w| {
            if !w.terminated {
                w.terminated = true;
                let _ = w.tx.send(ToWorker::Terminate);
                w.waker.wake();
            }
        });
        Ok(())
    }
    fn post_message_message_transfer(
        &self,
        cx: &mut Cx,
        this: Handle,
        message: JsValue,
        transfer: Vec<JsObject>,
    ) -> rt::Result<()> {
        let (bytes, transferred) = self.serialize_with_transfer(cx, &message, &transfer)?;
        self.worker_object(this, |w| {
            if !w.terminated {
                let _ = w.tx.send(ToWorker::Message(bytes, transferred));
                w.waker.wake();
            }
        });
        Ok(())
    }
    fn post_message_message_options(
        &self,
        cx: &mut Cx,
        this: Handle,
        message: JsValue,
        options: StructuredSerializeOptions,
    ) -> rt::Result<()> {
        WorkerImpl::post_message_message_transfer(self, cx, this, message, options.transfer)
    }
    /// HTML §10.2.6.3 `new Worker(scriptURL, options)`.
    fn constructor(
        &self,
        cx: &mut Cx,
        script_url: TrustedScriptURLOrString,
        options: WorkerOptions,
    ) -> rt::Result<Handle> {
        let s = match script_url {
            TrustedScriptURLOrString::String(s) => s,
            TrustedScriptURLOrString::TrustedScriptURL(h) => match &*self.obj(h) {
                Object::TrustedScriptUrl(s) => s.clone(),
                _ => String::new(),
            },
        };
        let base = self.current_base_url(cx)?;
        let url = base
            .join(&s)
            .map_err(|_| exception(ExceptionName::SyntaxError, "Invalid worker script URL"))?;
        // A module worker's module fetches take its credentials mode (HTML "run a worker").
        let module =
            (options.type_ == snowlark_bindings::generated::WorkerType::Module).then(|| {
                use snowlark_bindings::generated::RequestCredentials as C;
                match options.credentials {
                    C::Omit => snowlark_net::CredentialsMode::Omit,
                    C::Include => snowlark_net::CredentialsMode::Include,
                    _ => snowlark_net::CredentialsMode::SameOrigin,
                }
            });
        // The URL's blob URL entry is resolved here, as parsing the URL does (URL Standard §4.4):
        // the script is fetched on the worker's thread, by when `revokeObjectURL` may have run.
        let blob_url_entry = self.hold_blob_url(&url);
        let (to_worker, inbox) = mpsc::channel();
        let (to_parent, rx) = mpsc::channel();
        let waker = Arc::new(Waker::default());
        // The creator's request policy: worker-src (child-src, script-src, default-src) decides
        // whether the script is fetched at all; a blocked worker gets its `error` event.
        let creator_doc = self.current_global_document(cx);
        let creator = creator_doc.map(|d| self.request_client(d));
        let blocked = match (creator_doc, &creator) {
            (Some(d), Some(c)) if c.csp.is_some() => {
                let mut req = snowlark_net::Request::subresource(
                    url.clone(),
                    snowlark_net::Destination::Worker,
                    c.clone(),
                );
                req.mode = snowlark_net::Mode::SameOrigin;
                self.request_blocked(cx, d, &req)
            }
            _ => false,
        };
        // HTML "secure context": a worker is one when its owner is (the global running `new
        // Worker()`: a Window, or the worker making a nested one).
        let worker_owner = self.worker_scope.borrow().as_ref().map(|w| w.owner_secure);
        let owner_secure = match worker_owner {
            Some(secure) => secure,
            None => self.current_window(cx).is_some_and(|w| {
                snowlark_bindings::generated::WindowOrWorkerGlobalScopeImpl::is_secure_context(
                    self, w,
                )
            }),
        };
        if blocked {
            let _ = to_parent.send(FromWorker::LoadFailed);
        } else {
            let init = WorkerInit {
                owner_secure,
                net: self.hooks.borrow().net.clone(),
                // `SNOWLARK_CONSOLE=tagged` (headless runs): the worker's messages as tagged lines, with
                // its realm, since its console has no sink of its own.
                console: if std::env::var("SNOWLARK_CONSOLE").is_ok_and(|v| v == "tagged") {
                    crate::engine::window::ConsoleOutput::Tagged
                } else {
                    self.hooks.borrow().console.output
                },
                url,
                name: options.name.clone(),
                waker: waker.clone(),
                parent_waker: self.waker(),
                broadcast: self.broadcast_hub(),
                idb: self.idb_backend_for_worker(),
                caches: self.cache_backend(),
                webgl: self.gl.borrow().provider.clone(),
                sw_backend: Some(self.sw_backend()),
                service_worker: None,
                shared: None,
                creator_link: Some((to_parent.clone(), self.waker())),
                to_parent,
                inbox,
                creator,
                blob_url_entry,
                module,
            };
            std::thread::Builder::new()
                .name("snowlark-worker".into())
                .stack_size(8 << 20)
                .spawn(move || worker_main(init))
                .map_err(|_| exception(ExceptionName::OperationError, "Cannot start the worker"))?;
        }
        let h = self.alloc(Object::Worker(Box::new(WorkerObject {
            tx: to_worker,
            waker,
            terminated: false,
        })));
        self.workers.borrow_mut().push(WorkerLink {
            worker: h,
            rx,
            creator: creator_doc,
        });
        Ok(h)
    }
}

impl WorkerGlobalScopeImpl for Engine {
    fn self_(&self, this: Handle) -> Handle {
        this
    }
    fn location(&self, this: Handle) -> Handle {
        let url = match &*self.obj(this) {
            Object::WorkerGlobal(g) => g.url.clone(),
            _ => url::Url::parse("about:blank").expect("about:blank"),
        };
        self.window_singleton(this, "location", || Object::WorkerLocation(url))
    }
    fn navigator(&self, this: Handle) -> Handle {
        self.window_singleton(this, "navigator", || Object::WorkerNavigator)
    }
    /// HTML §10.3.1 `importScripts(...urls)`: fetched and run in order, synchronously.
    fn import_scripts(
        &self,
        cx: &mut Cx,
        this: Handle,
        urls: Vec<TrustedScriptURLOrString>,
    ) -> rt::Result<()> {
        // 1: a module worker has no classic scripts to import.
        if self
            .worker_scope
            .borrow()
            .as_ref()
            .is_some_and(|w| w.module.is_some())
        {
            return Err(type_error(
                "importScripts() is not allowed in a module worker",
            ));
        }
        let base = match &*self.obj(this) {
            Object::WorkerGlobal(g) => g.url.clone(),
            _ => return Ok(()),
        };
        let mut parsed = Vec::new();
        for u in urls {
            let s = match u {
                TrustedScriptURLOrString::String(s) => s,
                TrustedScriptURLOrString::TrustedScriptURL(h) => match &*self.obj(h) {
                    Object::TrustedScriptUrl(s) => s.clone(),
                    _ => String::new(),
                },
            };
            parsed.push(
                base.join(&s)
                    .map_err(|_| exception(ExceptionName::SyntaxError, "Invalid script URL"))?,
            );
        }
        if self.is_service_worker_global() {
            return self.sw_import_scripts(cx, parsed);
        }
        for url in parsed {
            let Some((source, final_url, _)) =
                self.fetch_worker_script(&url, snowlark_net::Destination::Script)
            else {
                return Err(exception(
                    ExceptionName::NetworkError,
                    "Failed to load the script",
                ));
            };
            self.run_classic_rethrowing(cx, &source, &final_url)?;
        }
        Ok(())
    }
}

impl DedicatedWorkerGlobalScopeImpl for Engine {
    fn name(&self, this: Handle) -> DomStr<'_> {
        DomStr::Owned(match &*self.obj(this) {
            Object::WorkerGlobal(g) => g.name.clone(),
            _ => String::new(),
        })
    }
    fn post_message_message_transfer(
        &self,
        cx: &mut Cx,
        _this: Handle,
        message: JsValue,
        transfer: Vec<JsObject>,
    ) -> rt::Result<()> {
        let (bytes, transferred) = self.serialize_with_transfer(cx, &message, &transfer)?;
        if let Some(ws) = self.worker_scope.borrow().as_ref() {
            let _ = ws.to_parent.send(FromWorker::Message(bytes, transferred));
            ws.parent_waker.wake();
        }
        Ok(())
    }
    fn post_message_message_options(
        &self,
        cx: &mut Cx,
        this: Handle,
        message: JsValue,
        options: StructuredSerializeOptions,
    ) -> rt::Result<()> {
        DedicatedWorkerGlobalScopeImpl::post_message_message_transfer(
            self,
            cx,
            this,
            message,
            options.transfer,
        )
    }
    fn close(&self, _cx: &mut Cx, _this: Handle) -> rt::Result<()> {
        if let Some(ws) = self.worker_scope.borrow_mut().as_mut() {
            ws.closing = true;
        }
        Ok(())
    }
}

impl WorkerLocationImpl for Engine {
    fn href(&self, this: Handle) -> DomStr<'_> {
        DomStr::Owned(self.worker_location(this).to_string())
    }
    fn origin(&self, this: Handle) -> DomStr<'_> {
        DomStr::Owned(self.worker_location(this).origin().ascii_serialization())
    }
    fn protocol(&self, this: Handle) -> DomStr<'_> {
        DomStr::Owned(format!("{}:", self.worker_location(this).scheme()))
    }
    fn host(&self, this: Handle) -> DomStr<'_> {
        DomStr::Owned(crate::engine::url::host_with_port(
            &self.worker_location(this),
        ))
    }
    fn hostname(&self, this: Handle) -> DomStr<'_> {
        DomStr::Owned(
            self.worker_location(this)
                .host_str()
                .unwrap_or("")
                .to_owned(),
        )
    }
    fn port(&self, this: Handle) -> DomStr<'_> {
        DomStr::Owned(
            self.worker_location(this)
                .port()
                .map(|p| p.to_string())
                .unwrap_or_default(),
        )
    }
    fn pathname(&self, this: Handle) -> DomStr<'_> {
        DomStr::Owned(self.worker_location(this).path().to_owned())
    }
    fn search(&self, this: Handle) -> DomStr<'_> {
        DomStr::Owned(
            self.worker_location(this)
                .query()
                .filter(|q| !q.is_empty())
                .map(|q| format!("?{q}"))
                .unwrap_or_default(),
        )
    }
    fn hash(&self, this: Handle) -> DomStr<'_> {
        DomStr::Owned(
            self.worker_location(this)
                .fragment()
                .filter(|f| !f.is_empty())
                .map(|f| format!("#{f}"))
                .unwrap_or_default(),
        )
    }
}

impl Engine {
    fn worker_location(&self, h: Handle) -> url::Url {
        match &*self.obj(h) {
            Object::WorkerLocation(u) => u.clone(),
            _ => url::Url::parse("about:blank").expect("about:blank"),
        }
    }
}
