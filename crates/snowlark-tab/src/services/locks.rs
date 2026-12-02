// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Web Locks across processes. The browser's lock managers hold every lock and request; a
//! renderer's requests are there under one inbox of the renderer's, whose news goes over its pipe.
//!
//! A renderer names its requests with ids of its own, which its event loops keep, and the browser
//! keeps the managers' id for each. An id the renderer never made, or one it makes twice, is a
//! broken renderer.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};

use serde::{Deserialize, Serialize};
use snowlark_ipc::{Error, Replier};
use snowlark_page::{LockBackend, LockInbox, LockInfo, LockNews, LockRequest};

use super::{BrowserPort, RendererPort};

/// A held lock or a pending request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Info {
    pub name: String,
    pub exclusive: bool,
    pub client: String,
}

/// What became of a request ([`LockNews`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum News {
    Granted,
    NotAvailable,
    Stolen,
}

impl From<LockNews> for News {
    fn from(n: LockNews) -> News {
        match n {
            LockNews::Granted => News::Granted,
            LockNews::NotAvailable => News::NotAvailable,
            LockNews::Stolen => News::Stolen,
        }
    }
}

impl From<News> for LockNews {
    fn from(n: News) -> LockNews {
        match n {
            News::Granted => LockNews::Granted,
            News::NotAvailable => LockNews::NotAvailable,
            News::Stolen => LockNews::Stolen,
        }
    }
}

/// Renderer to browser: the calls of [`LockBackend`].
#[derive(Debug, Serialize, Deserialize)]
pub enum Up {
    Request {
        id: u64,
        key: String,
        name: String,
        exclusive: bool,
        if_available: bool,
        steal: bool,
        client: String,
    },
    Release {
        id: u64,
    },
    /// Answered with the key's held locks and pending requests.
    Query {
        key: String,
    },
}

/// Browser to renderer.
#[derive(Debug, Serialize, Deserialize)]
pub enum Down {
    News { id: u64, news: News },
}

/// The renderer's [`LockBackend`].
pub struct RemoteLocks {
    port: RendererPort,
    next: AtomicU64,
    requests: Mutex<HashMap<u64, Weak<LockInbox>>>,
}

impl RemoteLocks {
    pub fn new(port: RendererPort) -> RemoteLocks {
        RemoteLocks {
            port,
            next: AtomicU64::new(0),
            requests: Mutex::new(HashMap::new()),
        }
    }

    fn send(&self, message: Up) {
        // (a browser that is gone ends this process soon; nothing here can do better)
        let _ = self.port.send(&super::Up::Locks(message));
    }

    pub(super) fn dispatch(&self, message: Down) {
        let Down::News { id, news } = message;
        let inbox = {
            let mut requests = self.requests.lock().unwrap_or_else(|e| e.into_inner());
            let inbox = requests.get(&id).and_then(Weak::upgrade);
            // (a request that was not available is over)
            if news == News::NotAvailable {
                requests.remove(&id);
            }
            inbox
        };
        if let Some(inbox) = inbox {
            inbox.deliver(id, news.into());
            inbox.wake();
        }
    }
}

impl LockBackend for RemoteLocks {
    fn request(&self, key: &str, request: LockRequest, inbox: &Arc<LockInbox>) -> u64 {
        let id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        self.requests
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, Arc::downgrade(inbox));
        self.send(Up::Request {
            id,
            key: key.to_owned(),
            name: request.name,
            exclusive: request.exclusive,
            if_available: request.if_available,
            steal: request.steal,
            client: request.client,
        });
        id
    }

    fn release(&self, id: u64) {
        let known = self
            .requests
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id)
            .is_some();
        if known {
            self.send(Up::Release { id });
        }
    }

    fn query(&self, key: &str) -> (Vec<LockInfo>, Vec<LockInfo>) {
        let answer: Option<(Vec<Info>, Vec<Info>)> = super::ask(
            &self.port,
            &super::Up::Locks(Up::Query {
                key: key.to_owned(),
            }),
        );
        let (held, pending) = answer.unwrap_or_default();
        let infos = |list: Vec<Info>| {
            list.into_iter()
                .map(|i| LockInfo {
                    name: i.name,
                    exclusive: i.exclusive,
                    client: i.client,
                })
                .collect()
        };
        (infos(held), infos(pending))
    }
}

#[derive(Default)]
struct Ids {
    /// The renderer's id of a request to the managers'.
    hub: HashMap<u64, u64>,
    /// The managers' id of a request to the renderer's.
    renderer: HashMap<u64, u64>,
    /// News that came while a request was being made, before its id was known here.
    early: Vec<(u64, LockNews)>,
}

/// The browser's end of one renderer's lock requests.
pub struct LockHost {
    port: BrowserPort,
    backend: Arc<dyn LockBackend>,
    site_lock: super::site_lock::Mode,
    /// Where the managers put news of the renderer's requests.
    pub(super) inbox: Arc<LockInbox>,
    /// Held while forwarding too, so news leaves in the order the managers queued it.
    ids: Mutex<Ids>,
    /// While a request is made: its news may come before its id is known.
    requesting: AtomicBool,
}

impl LockHost {
    pub fn new(
        port: BrowserPort,
        backend: Arc<dyn LockBackend>,
        site_lock: super::site_lock::Mode,
    ) -> Arc<LockHost> {
        Arc::new_cyclic(|host: &Weak<LockHost>| {
            let host = host.clone();
            LockHost {
                port,
                backend,
                site_lock,
                inbox: Arc::new(LockInbox::new(Arc::new(move || {
                    if let Some(host) = host.upgrade() {
                        host.forward();
                    }
                }))),
                ids: Mutex::new(Ids::default()),
                requesting: AtomicBool::new(false),
            }
        })
    }

    /// Sends what the managers queued for the renderer.
    fn forward(&self) {
        let mut ids = self.ids.lock().unwrap_or_else(|e| e.into_inner());
        let mut items = std::mem::take(&mut ids.early);
        items.extend(self.inbox.take());
        let requesting = self.requesting.load(Ordering::Acquire);
        for (hub, news) in items {
            let Some(id) = ids.renderer.get(&hub).copied() else {
                if requesting {
                    ids.early.push((hub, news));
                }
                continue;
            };
            if news == LockNews::NotAvailable {
                ids.renderer.remove(&hub);
                ids.hub.remove(&id);
            }
            let _ = self.port.send(&super::Down::Locks(Down::News {
                id,
                news: news.into(),
            }));
        }
    }

    fn bad(&self, why: String) -> Error {
        self.port.bad_message(&why);
        Error::BadMessage(why)
    }

    /// Acts on a site-lock check ([`super::site_lock::check`] in this host's mode).
    fn check(&self, violation: Option<String>) -> Result<(), Error> {
        super::site_lock::check(&self.port, self.site_lock, violation)
    }

    fn check_key(&self, key: &str) -> Result<(), Error> {
        self.check(super::site_lock::storage_key_violation(
            self.port.policy(),
            "the lock manager's storage key",
            key,
        ))
    }

    pub(super) fn serve(&self, message: Up, replier: Option<Replier>) -> Result<(), Error> {
        match message {
            Up::Request {
                id,
                key,
                name,
                exclusive,
                if_available,
                steal,
                client,
            } => {
                self.check_key(&key)?;
                if self
                    .ids
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .hub
                    .contains_key(&id)
                {
                    return Err(self.bad(format!("lock request {id} made twice")));
                }
                // (with no lock held: the managers may grant it at once, which forwards on this
                // thread; that news waits until the id is known)
                self.requesting.store(true, Ordering::Release);
                let hub = self.backend.request(
                    &key,
                    LockRequest {
                        name,
                        exclusive,
                        if_available,
                        steal,
                        client,
                    },
                    &self.inbox,
                );
                {
                    let mut ids = self.ids.lock().unwrap_or_else(|e| e.into_inner());
                    ids.hub.insert(id, hub);
                    ids.renderer.insert(hub, id);
                }
                self.requesting.store(false, Ordering::Release);
                self.forward();
            }
            Up::Release { id } => {
                let hub = {
                    let mut ids = self.ids.lock().unwrap_or_else(|e| e.into_inner());
                    let hub = ids.hub.remove(&id);
                    if let Some(hub) = hub {
                        ids.renderer.remove(&hub);
                    }
                    hub
                };
                // (a request that was not available is over here already: its release may cross
                // that news on the pipe)
                if let Some(hub) = hub {
                    self.backend.release(hub);
                }
            }
            Up::Query { key } => {
                self.check_key(&key)?;
                let (held, pending) = self.backend.query(&key);
                let infos = |list: Vec<LockInfo>| -> Vec<Info> {
                    list.into_iter()
                        .map(|i| Info {
                            name: i.name,
                            exclusive: i.exclusive,
                            client: i.client,
                        })
                        .collect()
                };
                super::answer(&self.port, replier, &(infos(held), infos(pending)))?;
            }
        }
        Ok(())
    }

    /// How many of the renderer's requests the managers have (held or queued).
    pub fn requests(&self) -> usize {
        self.ids.lock().unwrap_or_else(|e| e.into_inner()).hub.len()
    }
}

impl Drop for LockHost {
    /// The renderer is gone: its locks are released and its requests aborted.
    fn drop(&mut self) {
        let ids = std::mem::take(&mut *self.ids.lock().unwrap_or_else(|e| e.into_inner()));
        for hub in ids.hub.into_values() {
            self.backend.release(hub);
        }
    }
}
