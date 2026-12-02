// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The Cookie Store API (cookiestore.spec.whatwg.org): `cookieStore` on Window and the service
//! worker's global, and `CookieChangeEvent`.
//!
//! Every call goes to the network's cookie jar through the [`snowlark_net::NetClient`]: a query is
//! the cookie-list `document.cookie` builds, a set or a delete is a cookie stored as from a script
//! (the non-HTTP API). The checks of "set a cookie" run here first, so a call that fails them
//! rejects; the network checks them again. Each promise settles in a task, so calls settle in the
//! order they were made. A Window's store watches the jar for the cookies its document can read;
//! the jar's changes (from HTTP, `document.cookie` or this API) come back through an inbox the
//! event loop reads ([`Engine::poll_cookie_changes`]) and fire `change` events.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, Weak};

use snowlark_bindings::generated::{
    CookieChangeEventImpl, CookieChangeEventInit, CookieInit, CookieListItem, CookieSameSite,
    CookieStoreDeleteOptions, CookieStoreGetOptions, CookieStoreImpl,
};
use snowlark_bindings::rt::{self, Cx, Error, ExceptionName, Handle, JsPromise};
use snowlark_bindings::InterfaceId;
use snowlark_net::cookies::{normalize_script_cookie_part, CookieChange, SameSite, ScriptCookie};

use super::events::EventExt;
use super::window::script_cookie_context;
use super::{Engine, Object};
use crate::event_loop::TaskSource;

/// A `CookieStore`.
pub struct StoreData {
    pub global: Handle,
    /// The relevant settings object's creation URL (the document's URL when the store was made),
    /// or `None` for an opaque origin, whose calls reject.
    pub url: Option<url::Url>,
    /// This event loop's key of the store's watch of the jar, and the jar's id of it.
    pub watch: Option<(u64, u64)>,
}

/// The changes the jar's watches saw, for the event loop to take.
pub struct CookieInbox {
    queue: Mutex<VecDeque<(u64, Vec<CookieChange>)>>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

fn type_error(message: &str) -> Error {
    Error::Type(message.to_owned().into())
}

fn same_site(s: CookieSameSite) -> SameSite {
    match s {
        CookieSameSite::Strict => SameSite::Strict,
        CookieSameSite::Lax => SameSite::Lax,
        CookieSameSite::None => SameSite::None,
    }
}

/// `url` without its fragment ("equals with exclude fragments").
fn without_fragment(url: &url::Url) -> url::Url {
    let mut u = url.clone();
    u.set_fragment(None);
    u
}

impl Engine {
    /// `[SameObject] cookieStore`: one CookieStore per global.
    pub(crate) fn cookie_store_of(&self, global: Handle) -> Handle {
        let mut made = false;
        let h = self.window_singleton(global, "cookieStore", || {
            made = true;
            let url = self.associated_document(global).and_then(|doc| {
                let origin = self.origin_of_document(doc);
                if origin == "null" || origin.starts_with("opaque:") {
                    return None;
                }
                self.cookie_url(doc)
            });
            Object::CookieStore(Box::new(StoreData {
                global,
                url,
                watch: None,
            }))
        });
        if made && matches!(&*self.obj(global), Object::Window) {
            self.watch_cookies(h);
        }
        h
    }

    fn cookie_store(&self, h: Handle) -> Option<(Handle, Option<url::Url>)> {
        match &*self.obj(h) {
            Object::CookieStore(s) => Some((s.global, s.url.clone())),
            _ => None,
        }
    }

    /// The store's creation URL, or the SecurityError an opaque origin's calls reject with.
    fn cookie_store_url(&self, h: Handle) -> Result<(Handle, url::Url), Error> {
        match self.cookie_store(h) {
            Some((global, Some(url))) => Ok((global, url)),
            _ => Err(Error::Dom(
                ExceptionName::SecurityError,
                "The Cookie Store API is not available in an opaque origin".into(),
            )),
        }
    }

    /// Starts the watch of a Window's store: the jar's changes to the cookies its document can
    /// read reach this event loop's inbox.
    fn watch_cookies(&self, h: Handle) {
        let Some((_, Some(url))) = self.cookie_store(h) else {
            return;
        };
        let net = self.hooks.borrow().net.clone();
        let Some(net) = net else {
            return;
        };
        let inbox = {
            let mut slot = self.cookie_inbox.borrow_mut();
            slot.get_or_insert_with(|| {
                let waker = self.waker();
                Arc::new(CookieInbox {
                    queue: Mutex::new(VecDeque::new()),
                    wake: Arc::new(move || waker.wake()),
                })
            })
            .clone()
        };
        let key = {
            let mut next = self.cookie_watch_key.borrow_mut();
            *next += 1;
            *next
        };
        let weak: Weak<CookieInbox> = Arc::downgrade(&inbox);
        let id = net.watch_cookies(
            &script_cookie_context(url),
            Arc::new(move |changes| {
                let Some(inbox) = weak.upgrade() else {
                    return false;
                };
                inbox
                    .queue
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push_back((key, changes));
                (inbox.wake)();
                true
            }),
        );
        if let Object::CookieStore(s) = &mut *self.obj_mut(h) {
            s.watch = Some((key, id));
        }
        self.cookie_stores.borrow_mut().push((key, h));
    }

    /// The windows went away (their documents were unloaded or destroyed): their stores' watches
    /// end.
    pub(crate) fn unwatch_cookie_stores_of(&self, windows: &[Handle]) {
        let gone: Vec<(u64, Handle)> = {
            let mut stores = self.cookie_stores.borrow_mut();
            let (gone, keep) = stores.drain(..).partition(|(_, h)| {
                matches!(&*self.obj(*h), Object::CookieStore(s) if windows.contains(&s.global))
            });
            *stores = keep;
            gone
        };
        let net = self.hooks.borrow().net.clone();
        for (_, h) in gone {
            let watch = match &mut *self.obj_mut(h) {
                Object::CookieStore(s) => s.watch.take(),
                _ => None,
            };
            if let (Some((_, id)), Some(net)) = (watch, &net) {
                net.unwatch_cookies(id);
            }
        }
    }

    /// Turns the changes in this event loop's inbox into tasks that fire `change` events. Returns
    /// whether there were any.
    pub(crate) fn poll_cookie_changes(&self) -> bool {
        let inbox = self.cookie_inbox.borrow().clone();
        let Some(inbox) = inbox else {
            return false;
        };
        let items: Vec<(u64, Vec<CookieChange>)> = inbox
            .queue
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain(..)
            .collect();
        if items.is_empty() {
            return false;
        }
        for (key, changes) in items {
            let target = self
                .cookie_stores
                .borrow()
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, h)| *h);
            if let Some(target) = target {
                self.queue_task(TaskSource::DomManipulation, move |e, cx| {
                    e.fire_cookie_change(cx, target, changes)
                });
            }
        }
        true
    }

    /// "Process cookie changes" for one store: a `CookieChangeEvent` with the changed and deleted
    /// cookies, at a store whose document is fully active.
    fn fire_cookie_change(&self, cx: &mut Cx, target: Handle, changes: Vec<CookieChange>) {
        let Some((global, _)) = self.cookie_store(target) else {
            return;
        };
        let alive = self
            .document_of_window(global)
            .is_some_and(|d| self.is_active_document(d));
        if !alive {
            return;
        }
        let mut changed = Vec::new();
        let mut deleted = Vec::new();
        for c in changes {
            if c.deleted {
                deleted.push(CookieListItem {
                    name: Some(c.name),
                    value: None,
                });
            } else {
                changed.push(CookieListItem {
                    name: Some(c.name),
                    value: Some(c.value),
                });
            }
        }
        let realm = self
            .context_of_window(global)
            .and_then(|id| self.realm_of_context(id));
        self.in_realm(cx, realm, |cx| {
            let ev = self.trusted_event(
                InterfaceId::CookieChangeEvent,
                "change",
                false,
                false,
                EventExt::CookieChange { changed, deleted },
            );
            self.dispatch(cx, ev, target, false);
        });
    }

    /// "Query cookies": the cookies a script of `url` can read, those named `name` when it is
    /// given.
    fn query_cookies(&self, url: url::Url, name: Option<&str>) -> Vec<CookieListItem> {
        let net = self.hooks.borrow().net.clone();
        let Some(net) = net else {
            return Vec::new();
        };
        let name = name.map(normalize_script_cookie_part);
        net.script_cookies(&script_cookie_context(url))
            .into_iter()
            .filter(|(n, _)| name.is_none_or(|name| n == name))
            .map(|(name, value)| CookieListItem {
                name: Some(name),
                value: Some(value),
            })
            .collect()
    }

    /// `get()` and `getAll()` with a name: the cookies, settled in a task.
    fn cookie_get(
        &self,
        cx: &mut Cx,
        this: Handle,
        name: Option<&str>,
        url: Option<&str>,
        all: bool,
    ) -> rt::Result<JsPromise> {
        let p = JsPromise::new(cx).ok_or(rt::Error::Pending)?;
        let (global, mut target) = match self.cookie_store_url(this) {
            Ok(v) => v,
            Err(e) => {
                p.reject(cx, e);
                return Ok(p);
            }
        };
        if let Some(given) = url {
            let base = match self.associated_document(global) {
                Some(doc) => {
                    let dom = self.dom();
                    self.document_base_url(&dom, doc)
                }
                None => target.clone(),
            };
            let Ok(parsed) = base.join(given) else {
                p.reject(cx, type_error("The URL is not valid"));
                return Ok(p);
            };
            if matches!(&*self.obj(global), Object::Window)
                && without_fragment(&parsed) != without_fragment(&target)
            {
                p.reject(
                    cx,
                    type_error("A document's cookies can only be read for its own URL"),
                );
                return Ok(p);
            }
            if parsed.origin() != target.origin() {
                p.reject(cx, type_error("The URL is not of the same origin"));
                return Ok(p);
            }
            target = parsed;
        }
        let list = self.query_cookies(target, name);
        let p2 = p.clone();
        self.queue_task(TaskSource::DomManipulation, move |_, cx| {
            if all {
                p2.resolve(cx, list);
            } else {
                p2.resolve(cx, list.into_iter().next());
            }
        });
        Ok(p)
    }

    /// `set()` and `delete()`: "set a cookie" or "delete a cookie", settled in a task.
    fn cookie_set(&self, cx: &mut Cx, this: Handle, cookie: ScriptCookie) -> rt::Result<JsPromise> {
        let p = JsPromise::new(cx).ok_or(rt::Error::Pending)?;
        let url = match self.cookie_store_url(this) {
            Ok((_, url)) => url,
            Err(e) => {
                p.reject(cx, e);
                return Ok(p);
            }
        };
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64);
        if let Err(why) = cookie.to_set_cookie(&url, now) {
            p.reject(cx, type_error(why));
            return Ok(p);
        }
        let net = self.hooks.borrow().net.clone();
        if let Some(net) = net {
            net.set_script_cookie(&cookie, &script_cookie_context(url));
        }
        let p2 = p.clone();
        self.queue_task(TaskSource::DomManipulation, move |_, cx| {
            p2.resolve(cx, ());
        });
        Ok(p)
    }
}

impl CookieStoreImpl for Engine {
    fn get_name(&self, cx: &mut Cx, this: Handle, name: &str) -> rt::Result<JsPromise> {
        self.cookie_get(cx, this, Some(name), None, false)
    }

    fn get_options(
        &self,
        cx: &mut Cx,
        this: Handle,
        options: CookieStoreGetOptions,
    ) -> rt::Result<JsPromise> {
        if options.name.is_none() && options.url.is_none() {
            let p = JsPromise::new(cx).ok_or(rt::Error::Pending)?;
            // (an opaque origin's SecurityError comes first)
            match self.cookie_store_url(this) {
                Err(e) => p.reject(cx, e),
                Ok(_) => p.reject(cx, type_error("get() needs a name or a URL")),
            }
            return Ok(p);
        }
        self.cookie_get(
            cx,
            this,
            options.name.as_deref(),
            options.url.as_deref(),
            false,
        )
    }

    fn get_all_name(&self, cx: &mut Cx, this: Handle, name: &str) -> rt::Result<JsPromise> {
        self.cookie_get(cx, this, Some(name), None, true)
    }

    fn get_all_options(
        &self,
        cx: &mut Cx,
        this: Handle,
        options: CookieStoreGetOptions,
    ) -> rt::Result<JsPromise> {
        self.cookie_get(
            cx,
            this,
            options.name.as_deref(),
            options.url.as_deref(),
            true,
        )
    }

    fn set_name_value(
        &self,
        cx: &mut Cx,
        this: Handle,
        name: &str,
        value: &str,
    ) -> rt::Result<JsPromise> {
        let cookie = ScriptCookie {
            name: name.to_owned(),
            value: value.to_owned(),
            expires: None,
            max_age: None,
            domain: None,
            path: "/".to_owned(),
            same_site: SameSite::Strict,
            delete: false,
        };
        self.cookie_set(cx, this, cookie)
    }

    fn set_options(&self, cx: &mut Cx, this: Handle, options: CookieInit) -> rt::Result<JsPromise> {
        // (`partitioned`: a cookie of a top-level document's own partition, which is the jar)
        let cookie = ScriptCookie {
            name: options.name,
            value: options.value,
            expires: options.expires,
            max_age: options.max_age,
            domain: options.domain,
            path: options.path,
            same_site: same_site(options.same_site),
            delete: false,
        };
        self.cookie_set(cx, this, cookie)
    }

    fn delete_name(&self, cx: &mut Cx, this: Handle, name: &str) -> rt::Result<JsPromise> {
        self.cookie_set(cx, this, ScriptCookie::deletion(name, None, "/".to_owned()))
    }

    fn delete_options(
        &self,
        cx: &mut Cx,
        this: Handle,
        options: CookieStoreDeleteOptions,
    ) -> rt::Result<JsPromise> {
        let cookie = ScriptCookie::deletion(&options.name, options.domain, options.path);
        self.cookie_set(cx, this, cookie)
    }
}

impl CookieChangeEventImpl for Engine {
    fn changed(&self, this: Handle) -> Vec<CookieListItem> {
        self.ev(this, |e| match &e.ext {
            EventExt::CookieChange { changed, .. } => changed.clone(),
            _ => Vec::new(),
        })
    }

    fn deleted(&self, this: Handle) -> Vec<CookieListItem> {
        self.ev(this, |e| match &e.ext {
            EventExt::CookieChange { deleted, .. } => deleted.clone(),
            _ => Vec::new(),
        })
    }

    fn constructor(
        &self,
        _cx: &mut Cx,
        type_: &str,
        init: CookieChangeEventInit,
    ) -> rt::Result<Handle> {
        Ok(self.new_event(
            InterfaceId::CookieChangeEvent,
            type_,
            init.bubbles,
            init.cancelable,
            init.composed,
            EventExt::CookieChange {
                changed: init.changed.unwrap_or_default(),
                deleted: init.deleted.unwrap_or_default(),
            },
        ))
    }
}
