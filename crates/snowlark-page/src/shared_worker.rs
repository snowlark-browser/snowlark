// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Shared workers (HTML §10.2.6.4 `SharedWorker`, §10.2.1.3 `SharedWorkerGlobalScope`). A shared
//! worker runs on a thread of its own, as a dedicated worker does ([`crate::worker`]), and every
//! `new SharedWorker(url, name)` of the same storage key, URL and name connects to the one running:
//! the constructor's outside port is entangled with a new port inside the worker, which receives it
//! in a `connect` event.
//!
//! The registry of running shared workers is the event loop's own, so a page's documents (its
//! frames) share them. A worker leaves it when it closes, when its script fails, or when the last
//! document of its owner set is unloaded, which terminates it.

use std::collections::HashMap;
use std::sync::{mpsc, Arc, Mutex, Weak};

use snowlark_bindings::generated::{
    SharedWorkerGlobalScopeImpl, SharedWorkerImpl, StringOrSharedWorkerOptions,
    TrustedScriptURLOrString, WorkerType,
};
use snowlark_bindings::rt::{self, Cx, DomStr, ExceptionName, Handle};
use snowlark_dom::NodeId;

use crate::engine::{exception, Engine, Object};
use crate::event_loop::{TaskSource, Waker};
use crate::worker::{Connect, FromWorker, ToWorker, WorkerInit, WorkerLink};

/// What a shared worker is found by (HTML "SharedWorker constructor" step 11.2): its constructor's
/// storage key, its constructor URL and its name.
type Key = (String, String, String);

/// The running shared workers of an event loop.
#[derive(Default)]
pub(crate) struct Registry {
    next_id: u64,
    entries: HashMap<Key, Entry>,
}

/// A running shared worker.
struct Entry {
    id: u64,
    tx: mpsc::Sender<ToWorker>,
    waker: Arc<Waker>,
    /// Its type, credentials mode and extended lifetime, which every later constructor must ask
    /// for too (step 11.4).
    options: (bool, snowlark_net::CredentialsMode, bool),
}

impl Registry {
    fn remove(&mut self, id: u64) -> Option<Entry> {
        let key = self
            .entries
            .iter()
            .find(|(_, e)| e.id == id)
            .map(|(k, _)| k.clone())?;
        self.entries.remove(&key)
    }
}

/// An event loop's side of its shared workers: the registry, and the owner sets its documents
/// are in.
#[derive(Default)]
pub(crate) struct SharedWorkers {
    registry: Option<Arc<Mutex<Registry>>>,
    /// (document, worker id) for each document in a worker's owner set.
    owners: Vec<(NodeId, u64)>,
}

impl SharedWorkers {
    fn registry(&mut self) -> Arc<Mutex<Registry>> {
        self.registry.get_or_insert_with(Default::default).clone()
    }
}

impl Drop for SharedWorkers {
    /// The event loop is gone, and with it every owner: its workers are terminated.
    fn drop(&mut self) {
        let Some(registry) = self.registry.take() else {
            return;
        };
        let entries = std::mem::take(&mut lock(&registry).entries);
        for (_, e) in entries {
            terminate(&e);
        }
    }
}

fn lock(r: &Mutex<Registry>) -> std::sync::MutexGuard<'_, Registry> {
    r.lock().unwrap_or_else(|e| e.into_inner())
}

fn terminate(e: &Entry) {
    let _ = e.tx.send(ToWorker::Terminate);
    e.waker.wake();
}

/// The worker side of a shared worker: its registry entry, and the `SharedWorker` objects that
/// connected to it (told when its script fails to load).
pub(crate) struct SharedScope {
    registry: Weak<Mutex<Registry>>,
    id: u64,
    clients: Vec<(mpsc::Sender<FromWorker>, Arc<Waker>)>,
}

impl SharedScope {
    /// The worker leaves the registry: no constructor connects to it from now on (it closed, or
    /// its event loop ended).
    pub(crate) fn leave(&self) {
        if let Some(r) = self.registry.upgrade() {
            lock(&r).remove(self.id);
        }
    }

    pub(crate) fn add_client(&mut self, c: &Connect) {
        self.clients.push((c.client.clone(), c.waker.clone()));
    }

    /// The worker's script could not be fetched or did not compile (HTML "run a worker" step
    /// "if the algorithm asynchronously completes with null"): it leaves the registry, and every
    /// `SharedWorker` connected to it, including those whose connections it never took, gets an
    /// `error` event.
    pub(crate) fn load_failed(&mut self, inbox: &mpsc::Receiver<ToWorker>) {
        {
            // (under the registry's lock: a constructor either connected before, its connection
            // in the inbox, or finds no worker)
            let r = self.registry.upgrade();
            let mut guard = r.as_ref().map(|r| lock(r));
            if let Some(g) = guard.as_mut() {
                g.remove(self.id);
            }
            while let Ok(m) = inbox.try_recv() {
                if let ToWorker::Connect(c) = m {
                    self.add_client(&c);
                }
            }
        }
        for (tx, waker) in self.clients.drain(..) {
            let _ = tx.send(FromWorker::LoadFailed);
            waker.wake();
        }
    }
}

fn credentials_mode(
    c: snowlark_bindings::generated::RequestCredentials,
) -> snowlark_net::CredentialsMode {
    use snowlark_bindings::generated::RequestCredentials as C;
    match c {
        C::Omit => snowlark_net::CredentialsMode::Omit,
        C::Include => snowlark_net::CredentialsMode::Include,
        _ => snowlark_net::CredentialsMode::SameOrigin,
    }
}

impl Engine {
    /// The unloading document cleanup steps for shared workers: `doc` leaves the owner sets it is
    /// in, and a worker whose owner set is now empty is terminated (HTML §10.2.3 "the worker's
    /// lifetime": it is no longer a permissible worker).
    pub(crate) fn shared_workers_unloaded(&self, doc: NodeId) {
        let mut sw = self.shared_workers.borrow_mut();
        if !sw.owners.iter().any(|&(d, _)| d == doc) {
            return;
        }
        let (gone, kept): (Vec<_>, Vec<_>) = sw.owners.drain(..).partition(|&(d, _)| d == doc);
        sw.owners = kept;
        let Some(registry) = sw.registry.clone() else {
            return;
        };
        let mut r = lock(&registry);
        for (_, id) in gone {
            if sw.owners.iter().any(|&(_, i)| i == id) {
                continue;
            }
            if let Some(e) = r.remove(id) {
                terminate(&e);
            }
        }
    }

    fn shared_worker_port(&self, this: Handle) -> Handle {
        match &*self.obj(this) {
            Object::SharedWorker { port } => *port,
            _ => panic!("not a SharedWorker"),
        }
    }
}

impl SharedWorkerImpl for Engine {
    fn port(&self, this: Handle) -> Handle {
        self.shared_worker_port(this)
    }

    /// HTML §10.2.6.4 `new SharedWorker(scriptURL, options)`.
    fn constructor(
        &self,
        cx: &mut Cx,
        script_url: TrustedScriptURLOrString,
        options: StringOrSharedWorkerOptions,
    ) -> rt::Result<Handle> {
        // 2: a string is the name.
        let (name, module, credentials, extended_lifetime) = match options {
            StringOrSharedWorkerOptions::String(name) => (
                name,
                false,
                snowlark_net::CredentialsMode::SameOrigin,
                false,
            ),
            StringOrSharedWorkerOptions::SharedWorkerOptions(o) => (
                o.name,
                o.type_ == WorkerType::Module,
                credentials_mode(o.credentials),
                o.extended_lifetime,
            ),
        };
        // 4-6: the URL, parsed against the current settings object's base URL.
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
        let global = self
            .current_global(cx)
            .ok_or_else(|| exception(ExceptionName::InvalidStateError, "No global object"))?;
        let doc = self.current_document(cx)?;
        // 7-9: the SharedWorker and its outside port.
        let (outside, inside) = self.new_entangled_ports(global);
        let h = self.alloc(Object::SharedWorker { port: outside });
        let (client, rx) = mpsc::channel();
        self.workers.borrow_mut().push(WorkerLink {
            worker: h,
            rx,
            creator: Some(doc),
        });
        // The creator's request policy decides whether the script is fetched at all.
        let creator = self.request_client(doc);
        if creator.csp.is_some() {
            let mut req = snowlark_net::Request::subresource(
                url.clone(),
                snowlark_net::Destination::SharedWorker,
                creator.clone(),
            );
            req.mode = snowlark_net::Mode::SameOrigin;
            if self.request_blocked(cx, doc, &req) {
                let _ = client.send(FromWorker::LoadFailed);
                return Ok(h);
            }
        }
        // 11.2: the storage key (an opaque origin's is its document's own).
        let origin = self.origin_of_document(doc);
        let storage_key = if origin == "null" {
            format!("null#{:x}", doc.to_bits())
        } else {
            origin
        };
        let key: Key = (storage_key, url.to_string(), name.clone());
        let wanted = (module, credentials, extended_lifetime);
        // (a worker this constructor starts reports its graph fetches' violations here: they are
        // made with this document's client)
        let creator_link = (client.clone(), self.waker());
        let connect = Connect {
            port: Box::new(self.export_port(inside)),
            client,
            waker: self.waker(),
        };
        let registry = self.shared_workers.borrow_mut().registry();
        let mut r = lock(&registry);
        let id = if let Some(e) = r.entries.get(&key) {
            // 11.4: a worker of that key asked for with other options: an `error` event.
            if e.options != wanted {
                drop(r);
                self.queue_task(TaskSource::DomManipulation, move |e, cx| {
                    e.fire_event(cx, h, "error", false, false);
                });
                return Ok(h);
            }
            // 11.5: the worker takes the connection in a task of its own event loop.
            let _ = e.tx.send(ToWorker::Connect(connect));
            e.waker.wake();
            e.id
        } else {
            // 12: run a worker, the connection first in its inbox (its `connect` event fires
            // once its script ran).
            let (tx, inbox) = mpsc::channel();
            let waker = Arc::new(Waker::default());
            let _ = tx.send(ToWorker::Connect(connect));
            r.next_id += 1;
            let id = r.next_id;
            let blob_url_entry = self.hold_blob_url(&url);
            let owner_secure = self.current_window(cx).is_some_and(|w| {
                snowlark_bindings::generated::WindowOrWorkerGlobalScopeImpl::is_secure_context(
                    self, w,
                )
            });
            // (a shared worker has no parent: what a dedicated worker tells its parent goes
            // nowhere)
            let (to_parent, _) = mpsc::channel();
            let init = WorkerInit {
                owner_secure,
                net: self.hooks.borrow().net.clone(),
                console: if std::env::var("SNOWLARK_CONSOLE").is_ok_and(|v| v == "tagged") {
                    crate::engine::window::ConsoleOutput::Tagged
                } else {
                    self.hooks.borrow().console.output
                },
                url,
                name,
                waker: waker.clone(),
                parent_waker: Arc::new(Waker::default()),
                broadcast: self.broadcast_hub(),
                idb: self.idb_backend_for_worker(),
                caches: self.cache_backend(),
                webgl: self.gl.borrow().provider.clone(),
                sw_backend: Some(self.sw_backend()),
                service_worker: None,
                shared: Some(SharedScope {
                    registry: Arc::downgrade(&registry),
                    id,
                    clients: Vec::new(),
                }),
                to_parent,
                inbox,
                creator: Some(creator),
                creator_link: Some(creator_link),
                blob_url_entry,
                module: module.then_some(credentials),
            };
            std::thread::Builder::new()
                .name("snowlark-shared-worker".into())
                .stack_size(8 << 20)
                .spawn(move || crate::worker::worker_main(init))
                .map_err(|_| exception(ExceptionName::OperationError, "Cannot start the worker"))?;
            r.entries.insert(
                key,
                Entry {
                    id,
                    tx,
                    waker,
                    options: wanted,
                },
            );
            id
        };
        drop(r);
        // 11.5.3 / "run a worker": the outside settings' document joins the worker's owner set.
        let mut sw = self.shared_workers.borrow_mut();
        if !sw.owners.contains(&(doc, id)) {
            sw.owners.push((doc, id));
        }
        Ok(h)
    }
}

impl SharedWorkerGlobalScopeImpl for Engine {
    fn name(&self, this: Handle) -> DomStr<'_> {
        DomStr::Owned(match &*self.obj(this) {
            Object::WorkerGlobal(g) => g.name.clone(),
            _ => String::new(),
        })
    }

    /// HTML §10.2.1.3 `close()`: the closing flag is set, and no constructor finds the worker from
    /// now on (step 11.2 skips a closing scope).
    fn close(&self, _cx: &mut Cx, _this: Handle) -> rt::Result<()> {
        if let Some(ws) = self.worker_scope.borrow_mut().as_mut() {
            ws.closing = true;
            if let Some(s) = ws.shared.as_ref() {
                s.leave();
            }
        }
        Ok(())
    }
}
