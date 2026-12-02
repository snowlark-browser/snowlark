// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Server-sent events (HTML §9.2): the `EventSource` interface over the engine's script fetches,
//! and the `text/event-stream` parser (§9.2.6), which interprets the body line by line as its
//! bytes arrive.
//!
//! A connection is one fetch ([`JobOwner::EventSource`]); [`Engine::poll_api_fetches`] hands its
//! head, body chunks and end here. Announcing the connection, each event and each error are tasks
//! on the networking task source, in the order the stream gave them, and each does nothing once the
//! object is closed. When a connection ends without failing, the object reconnects after its
//! reconnection time, with the last event ID in a `Last-Event-ID` request header.

use snowlark_bindings::generated::{EventSourceImpl, EventSourceInit};
use snowlark_bindings::rt::{self, Cx, DomStr, ExceptionName, Handle, JsValue};
use snowlark_bindings::InterfaceId;
use snowlark_dom::NodeId;
use snowlark_net::{NetErrorKind, ResponseHead};

use super::events::EventExt;
use super::fetch::JobOwner;
use super::{exception, Engine, Object};
use crate::event_loop::{TaskSource, TimerHandler};

pub const CONNECTING: u16 = 0;
pub const OPEN: u16 = 1;
pub const CLOSED: u16 = 2;

/// The reconnection time a new `EventSource` starts with, in milliseconds (§9.2.2: "implementation-
/// defined, probably in the region of a few seconds").
const DEFAULT_RECONNECTION_TIME: u64 = 3000;

/// An `EventSource`.
pub struct EventSourceData {
    pub url: url::Url,
    pub with_credentials: bool,
    pub ready_state: u16,
    /// The relevant global object and the document whose environment is the request's client.
    pub global: Handle,
    pub doc: NodeId,
    /// The connection's fetch, while one is in flight.
    pub job: Option<u32>,
    /// The timer of a reconnection that waits for the reconnection time.
    pub timer: Option<i32>,
    /// The reconnection time, in milliseconds.
    pub reconnection_time: u64,
    /// The last event ID string.
    pub last_event_id: String,
    /// The serialized origin of the event stream's final URL (the `origin` of its events).
    pub origin: String,
    /// The connection's stream, once it was announced.
    pub parser: Option<EventStreamParser>,
}

// ----- the event stream (§9.2.6) -----------------------------------------------------------------

/// What interpreting the stream asks of its `EventSource`, in stream order.
#[derive(Debug, PartialEq)]
pub enum StreamItem {
    /// A `retry` field: the new reconnection time, in milliseconds.
    Retry(u64),
    /// "Dispatch the event": the last event ID buffer, and the event's type and data when the
    /// data buffer was not empty.
    Dispatch {
        last_event_id: String,
        event: Option<(String, String)>,
    },
}

/// The `text/event-stream` interpreter of one connection: UTF-8 decoding (a leading BOM is
/// dropped), lines ended by CRLF, LF or CR, and the buffers. A line is interpreted once its end
/// arrived; what is left when the stream ends is dropped.
pub struct EventStreamParser {
    decoder: encoding_rs::Decoder,
    line: String,
    /// The last character was a CR: a LF right after it ends no further line.
    after_cr: bool,
    data: String,
    event_type: String,
    last_event_id: String,
}

impl EventStreamParser {
    /// A parser whose last event ID buffer starts as the object's last event ID string, so an
    /// event after a reconnection keeps the ID until the stream sets another.
    pub fn new(last_event_id: &str) -> Self {
        EventStreamParser {
            decoder: encoding_rs::UTF_8.new_decoder_with_bom_removal(),
            line: String::new(),
            after_cr: false,
            data: String::new(),
            event_type: String::new(),
            last_event_id: last_event_id.to_owned(),
        }
    }

    /// Interprets the next bytes of the body.
    pub fn feed(&mut self, bytes: &[u8], out: &mut Vec<StreamItem>) {
        let mut text = String::with_capacity(
            self.decoder
                .max_utf8_buffer_length(bytes.len())
                .unwrap_or(bytes.len() * 3 + 4),
        );
        let _ = self.decoder.decode_to_string(bytes, &mut text, false);
        for ch in text.chars() {
            if std::mem::take(&mut self.after_cr) && ch == '\n' {
                continue;
            }
            match ch {
                '\r' => {
                    self.after_cr = true;
                    self.end_line(out);
                }
                '\n' => self.end_line(out),
                c => self.line.push(c),
            }
        }
    }

    fn end_line(&mut self, out: &mut Vec<StreamItem>) {
        let line = std::mem::take(&mut self.line);
        if line.is_empty() {
            self.dispatch(out);
            return;
        }
        if line.starts_with(':') {
            return;
        }
        let (field, value) = match line.split_once(':') {
            Some((f, v)) => (f, v.strip_prefix(' ').unwrap_or(v)),
            None => (line.as_str(), ""),
        };
        match field {
            "event" => self.event_type = value.to_owned(),
            "data" => {
                self.data.push_str(value);
                self.data.push('\n');
            }
            "id" if !value.contains('\0') => self.last_event_id = value.to_owned(),
            "retry" if !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) => {
                let ms = value.bytes().fold(0u64, |n, b| {
                    n.saturating_mul(10).saturating_add(u64::from(b - b'0'))
                });
                out.push(StreamItem::Retry(ms));
            }
            _ => {}
        }
    }

    /// "Dispatch the event" (§9.2.6), up to the task that fires it.
    fn dispatch(&mut self, out: &mut Vec<StreamItem>) {
        let last_event_id = self.last_event_id.clone();
        if self.data.is_empty() {
            self.event_type.clear();
            out.push(StreamItem::Dispatch {
                last_event_id,
                event: None,
            });
            return;
        }
        let mut data = std::mem::take(&mut self.data);
        if data.ends_with('\n') {
            data.pop();
        }
        let mut type_ = std::mem::take(&mut self.event_type);
        if type_.is_empty() {
            type_.push_str("message");
        }
        out.push(StreamItem::Dispatch {
            last_event_id,
            event: Some((type_, data)),
        });
    }
}

// ----- the object ----------------------------------------------------------------------------------

/// Whether a network error ends the connection for good ("fail the connection") rather than
/// letting it be reestablished: an aborted fetch, and the errors reconnecting cannot fix (the
/// request was refused before it reached the network, or the CORS protocol or a redirect failed).
fn error_is_final(kind: &NetErrorKind) -> bool {
    !matches!(
        kind,
        NetErrorKind::Dns
            | NetErrorKind::Connect
            | NetErrorKind::Tls
            | NetErrorKind::Timeout
            | NetErrorKind::Protocol
            | NetErrorKind::Io
    )
}

impl Engine {
    fn event_source<R>(&self, h: Handle, f: impl FnOnce(&mut EventSourceData) -> R) -> Option<R> {
        match &mut *self.obj_mut(h) {
            Object::EventSource(s) => Some(f(s)),
            _ => None,
        }
    }

    /// The realm of an `EventSource`'s relevant global, while its document is not destroyed.
    fn event_source_realm(&self, h: Handle) -> Option<v8::Global<v8::Context>> {
        let (global, doc) = self.event_source(h, |s| (s.global, s.doc))?;
        if self.document_destroyed(doc) {
            self.forcibly_close_event_source(h);
            return None;
        }
        self.context_of_window(global)
            .and_then(|id| self.realm_of_context(id))
    }

    /// "Forcibly close": the fetch and a pending reconnection end and the object is closed, with
    /// no event.
    fn forcibly_close_event_source(&self, h: Handle) {
        let Some((job, timer)) = self.event_source(h, |s| {
            s.ready_state = CLOSED;
            s.parser = None;
            (s.job.take(), s.timer.take())
        }) else {
            return;
        };
        if let Some(id) = job {
            self.api_jobs.borrow_mut().retain(|j| j.id != id);
        }
        if let Some(t) = timer {
            self.clear_timer(t);
        }
    }

    /// Starts a connection's fetch (the constructor's, or a reconnection's).
    fn event_source_connect(&self, h: Handle) {
        let Some((url, with_credentials, last_event_id, doc)) = self.event_source(h, |s| {
            (
                s.url.clone(),
                s.with_credentials,
                s.last_event_id.clone(),
                s.doc,
            )
        }) else {
            return;
        };
        // "Create a potential-CORS request" (CORS settings Anonymous, or Use Credentials).
        let mut request = snowlark_net::Request::new(url);
        request.mode = snowlark_net::Mode::Cors;
        request.credentials = if with_credentials {
            snowlark_net::CredentialsMode::Include
        } else {
            snowlark_net::CredentialsMode::SameOrigin
        };
        request.headers.set("Accept", "text/event-stream");
        request.cache = snowlark_net::CacheMode::NoStore;
        request.initiator_type = "other".into();
        if !last_event_id.is_empty() {
            // (the ID encoded as UTF-8; a header list keeps its values a char per byte)
            let value = snowlark_net::headers::isomorphic_decode(last_event_id.as_bytes());
            request.headers.set("Last-Event-ID", &value);
        }
        request.client = Some(self.request_client(doc));
        match self.start_api_fetch(doc, request, JobOwner::EventSource(h)) {
            Some(id) => {
                self.event_source(h, |s| s.job = Some(id));
            }
            // (blocked before it reached the network)
            None => self.fail_event_source(h),
        }
    }

    /// "Fail the connection".
    fn fail_event_source(&self, h: Handle) {
        self.queue_task(TaskSource::Networking, move |e, cx| {
            let Some(realm) = e.event_source_realm(h) else {
                return;
            };
            let closed = e.event_source(h, |s| {
                let was = s.ready_state;
                s.ready_state = CLOSED;
                was == CLOSED
            });
            if closed == Some(false) {
                e.in_realm(cx, Some(realm), |cx| {
                    e.fire_event(cx, h, "error", false, false);
                });
            }
        });
    }

    /// "Reestablish the connection".
    fn reestablish_event_source(&self, h: Handle) {
        self.queue_task(TaskSource::Networking, move |e, cx| {
            let Some(realm) = e.event_source_realm(h) else {
                return;
            };
            let open = e.event_source(h, |s| {
                if s.ready_state == CLOSED {
                    return false;
                }
                s.ready_state = CONNECTING;
                true
            });
            if open != Some(true) {
                return;
            }
            e.in_realm(cx, Some(realm), |cx| {
                e.fire_event(cx, h, "error", false, false);
            });
            // Wait the reconnection time, then fetch again if still connecting.
            let Some(delay) = e.event_source(h, |s| s.reconnection_time) else {
                return;
            };
            let steps: crate::event_loop::TaskFn = Box::new(move |e: &Engine, _cx: &mut Cx| {
                e.event_source(h, |s| s.timer = None);
                if e.event_source_realm(h).is_none() {
                    return;
                }
                if e.event_source(h, |s| s.ready_state) == Some(CONNECTING) {
                    e.event_source_connect(h);
                }
            });
            let t = e.start_timer(
                TimerHandler::Internal(Some(steps)),
                delay as f64,
                false,
                None,
            );
            e.event_source(h, |s| s.timer = Some(t));
        });
    }

    /// The response of a connection's fetch (§9.2.2 "processResponse"): a 200 `text/event-stream`
    /// response is announced and its body interpreted; any other fails the connection. Returns
    /// whether the job goes on.
    pub(crate) fn event_source_head(&self, h: Handle, job: u32, head: &ResponseHead) -> bool {
        if self.event_source(h, |s| s.job) != Some(Some(job)) {
            return false;
        }
        // (a network error: its end comes as the fetch's error)
        if head.response_type == snowlark_net::ResponseType::Error {
            return true;
        }
        let is_stream = snowlark_net::mime::extract_mime_type(&head.headers)
            .is_some_and(|m| m.essence() == "text/event-stream");
        if head.status != 200 || !is_stream {
            self.event_source(h, |s| s.job = None);
            self.fail_event_source(h);
            return false;
        }
        let origin = head
            .url()
            .map(|u| u.origin().ascii_serialization())
            .unwrap_or_default();
        self.event_source(h, |s| {
            s.origin = origin;
            s.parser = Some(EventStreamParser::new(&s.last_event_id));
        });
        // "Announce the connection".
        self.queue_task(TaskSource::Networking, move |e, cx| {
            let Some(realm) = e.event_source_realm(h) else {
                return;
            };
            let opened = e.event_source(h, |s| {
                if s.ready_state == CLOSED {
                    return false;
                }
                s.ready_state = OPEN;
                true
            });
            if opened == Some(true) {
                e.in_realm(cx, Some(realm), |cx| {
                    e.fire_event(cx, h, "open", false, false);
                });
            }
        });
        true
    }

    /// The next bytes of a connection's body.
    pub(crate) fn event_source_body(&self, h: Handle, job: u32, bytes: &[u8]) {
        let mut items = Vec::new();
        let ours = self.event_source(h, |s| {
            if s.job != Some(job) {
                return false;
            }
            if let Some(p) = s.parser.as_mut() {
                p.feed(bytes, &mut items);
            }
            true
        });
        if ours != Some(true) {
            return;
        }
        for item in items {
            match item {
                StreamItem::Retry(ms) => {
                    self.event_source(h, |s| s.reconnection_time = ms);
                }
                StreamItem::Dispatch {
                    last_event_id,
                    event,
                } => {
                    self.event_source(h, |s| s.last_event_id = last_event_id.clone());
                    if let Some((type_, data)) = event {
                        self.queue_event_source_message(h, type_, data, last_event_id);
                    }
                }
            }
        }
    }

    /// Queues the task that fires an event the stream dispatched.
    fn queue_event_source_message(
        &self,
        h: Handle,
        type_: String,
        data: String,
        last_event_id: String,
    ) {
        self.queue_task(TaskSource::Networking, move |e, cx| {
            let Some(realm) = e.event_source_realm(h) else {
                return;
            };
            let Some((state, origin)) = e.event_source(h, |s| (s.ready_state, s.origin.clone()))
            else {
                return;
            };
            if state == CLOSED {
                return;
            }
            e.in_realm(cx, Some(realm), |cx| {
                let data = {
                    let scope = cx.scope();
                    let Some(v) = v8::String::new(scope, &data) else {
                        return;
                    };
                    JsValue::new(scope, v.into())
                };
                let ev = e.trusted_event(
                    InterfaceId::MessageEvent,
                    &type_,
                    false,
                    false,
                    EventExt::Message {
                        data: Some(super::held::Held::value(data)),
                        origin,
                        last_event_id,
                        source: None,
                        ports: Vec::new(),
                    },
                );
                e.dispatch(cx, ev, h, false);
            });
        });
    }

    /// A connection's fetch ended: its body ended (§9.2.2 "processEventSourceEndOfBody"), which
    /// reestablishes the connection, or it failed with a network error.
    pub(crate) fn event_source_end(
        &self,
        h: Handle,
        job: u32,
        error: Option<&snowlark_net::NetError>,
    ) {
        let Some(announced) = self.event_source(h, |s| {
            if s.job != Some(job) {
                return None;
            }
            s.job = None;
            Some(s.parser.take().is_some())
        }) else {
            return;
        };
        let Some(announced) = announced else { return };
        match error {
            Some(e) if error_is_final(&e.kind) => self.fail_event_source(h),
            Some(_) => self.reestablish_event_source(h),
            // (a body that ended without an announced response: the response never came)
            None if !announced => self.fail_event_source(h),
            None => self.reestablish_event_source(h),
        }
    }

    /// HTML "abort a document" (`window.stop()`): the fetches of the window's `EventSource`s are
    /// aborted, which fails their connections.
    pub(crate) fn abort_event_sources(&self, window: Handle) {
        let aborted: Vec<Handle> = {
            let mut jobs = self.api_jobs.borrow_mut();
            let mut aborted = Vec::new();
            jobs.retain(|j| match j.owner {
                JobOwner::EventSource(h) if self.event_source(h, |s| s.global) == Some(window) => {
                    aborted.push(h);
                    false
                }
                _ => true,
            });
            aborted
        };
        for h in aborted {
            self.event_source(h, |s| {
                s.job = None;
                s.parser = None;
            });
            self.fail_event_source(h);
        }
    }

    /// The unloading document cleanup steps for the `EventSource`s of `windows`, whose fetches the
    /// caller dropped: each is forcibly closed.
    pub(crate) fn close_event_sources_of(&self, sources: &[Handle]) {
        for &h in sources {
            self.forcibly_close_event_source(h);
        }
    }

    /// An `EventSource` whose connection is open waits for its server, which is not work the page
    /// has pending (as an open WebSocket).
    pub(crate) fn event_source_waits(&self, owner: &JobOwner) -> bool {
        match owner {
            JobOwner::EventSource(h) => self
                .event_source(*h, |s| s.parser.is_some())
                .unwrap_or(false),
            _ => false,
        }
    }
}

impl EventSourceImpl for Engine {
    /// §9.2.2 `new EventSource(url, eventSourceInitDict)`.
    fn constructor(
        &self,
        cx: &mut Cx,
        url: &str,
        event_source_init_dict: EventSourceInit,
    ) -> rt::Result<Handle> {
        // 2-5.
        let doc = self.current_document(cx)?;
        let Some(record) = self.encoding_parse_url(doc, url) else {
            return Err(exception(
                ExceptionName::SyntaxError,
                "The URL is not valid",
            ));
        };
        let global = self
            .current_global(cx)
            .ok_or_else(|| exception(ExceptionName::InvalidStateError, "No global object"))?;
        // 6-7.
        let h = self.alloc(Object::EventSource(Box::new(EventSourceData {
            url: record,
            with_credentials: event_source_init_dict.with_credentials,
            ready_state: CONNECTING,
            global,
            doc,
            job: None,
            timer: None,
            reconnection_time: DEFAULT_RECONNECTION_TIME,
            last_event_id: String::new(),
            origin: String::new(),
            parser: None,
        })));
        // 8-15.
        self.event_source_connect(h);
        Ok(h)
    }

    fn url(&self, this: Handle) -> DomStr<'_> {
        DomStr::Owned(
            self.event_source(this, |s| s.url.to_string())
                .unwrap_or_default(),
        )
    }

    fn with_credentials(&self, this: Handle) -> bool {
        self.event_source(this, |s| s.with_credentials)
            .unwrap_or(false)
    }

    fn ready_state(&self, this: Handle) -> u16 {
        self.event_source(this, |s| s.ready_state).unwrap_or(CLOSED)
    }

    /// `close()`: abort the fetch and set the state to CLOSED.
    fn close(&self, _cx: &mut Cx, this: Handle) -> rt::Result<()> {
        self.forcibly_close_event_source(this);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{EventStreamParser, StreamItem};

    fn parse(chunks: &[&[u8]]) -> Vec<StreamItem> {
        let mut p = EventStreamParser::new("");
        let mut out = Vec::new();
        for c in chunks {
            p.feed(c, &mut out);
        }
        out
    }

    fn event(id: &str, type_: &str, data: &str) -> StreamItem {
        StreamItem::Dispatch {
            last_event_id: id.into(),
            event: Some((type_.into(), data.into())),
        }
    }

    #[test]
    fn data_lines_join_with_newlines() {
        assert_eq!(
            parse(&[b"data: a\ndata:b\ndata\n\n"]),
            vec![event("", "message", "a\nb\n")]
        );
    }

    #[test]
    fn lines_end_with_cr_lf_or_crlf_across_chunks() {
        assert_eq!(
            parse(&[b"data: a\r", b"\ndata: b\rdata: c\n\r", b"\n"]),
            vec![event("", "message", "a\nb\nc")]
        );
    }

    #[test]
    fn only_a_utf8_bom_is_dropped_and_only_the_first() {
        assert_eq!(
            parse(&[b"\xEF\xBB", b"\xBFdata: x\n\n"]),
            vec![event("", "message", "x")]
        );
        // A second BOM is part of the field name, which is then unknown.
        assert_eq!(
            parse(&[b"\xEF\xBB\xBF\xEF\xBB\xBFdata: x\n\ndata: y\n\n"]),
            vec![
                StreamItem::Dispatch {
                    last_event_id: String::new(),
                    event: None
                },
                event("", "message", "y"),
            ]
        );
    }

    #[test]
    fn event_id_and_retry_fields() {
        assert_eq!(
            parse(&[b"event: tick\nid: 7\nretry: 0300\ndata: x\n\nretry: 1x\nretry\nid: a\0b\ndata: y\n\n"]),
            vec![
                StreamItem::Retry(300),
                event("7", "tick", "x"),
                event("7", "message", "y"),
            ]
        );
    }

    #[test]
    fn an_unended_event_is_not_dispatched() {
        assert_eq!(parse(&[b": comment\ndata: x\n"]), vec![]);
        assert_eq!(parse(&[b"data: x"]), vec![]);
    }

    #[test]
    fn the_last_event_id_carries_over_to_a_new_connection() {
        let mut p = EventStreamParser::new("5");
        let mut out = Vec::new();
        p.feed(b"data: x\n\nid\ndata: y\n\n", &mut out);
        assert_eq!(
            out,
            vec![event("5", "message", "x"), event("", "message", "y")]
        );
    }

    #[test]
    fn invalid_utf8_becomes_replacement_characters() {
        assert_eq!(
            parse(&[b"data: \xFF\xC3", b"\xA9\n\n"]),
            vec![event("", "message", "\u{FFFD}\u{E9}")]
        );
    }
}
