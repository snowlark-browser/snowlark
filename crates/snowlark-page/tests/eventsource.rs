// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Server-sent events (HTML §9.2): `EventSource` against a loopback server whose streams stay open,
//! end, or fail.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::time::Duration;

use snowlark_page::{Page, PageOptions};

fn eval(page: &mut Page, js: &str) -> String {
    match page.eval(js, "test.js") {
        Ok(v) => v,
        Err(e) => panic!("{js}: threw {e}"),
    }
}

/// A server of event streams on a loopback port; returns its origin.
///
/// - `/page`: an empty HTML page.
/// - `/open`: an event, then the stream stays open (for 30 s).
/// - `/reconnect`: without a `Last-Event-ID` header, `retry`, an `id` and an event, then the end;
///   with one, an event whose data is that header's bytes.
/// - anything else: 404.
fn serve() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut first = Vec::new();
                if reader.read_until(b'\n', &mut first).is_err() {
                    return;
                }
                let first = String::from_utf8_lossy(&first).into_owned();
                let mut last_event_id: Option<Vec<u8>> = None;
                loop {
                    let mut h = Vec::new();
                    if reader.read_until(b'\n', &mut h).is_err() || h == b"\r\n" || h.is_empty() {
                        break;
                    }
                    let lower = h.to_ascii_lowercase();
                    if lower.starts_with(b"last-event-id:") {
                        let v = &h[b"last-event-id:".len()..];
                        let v = v.trim_ascii();
                        last_event_id = Some(v.to_vec());
                    }
                }
                let path = first.split(' ').nth(1).unwrap_or("/").to_owned();
                let stream_head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n";
                match path.as_str() {
                    "/page" => {
                        let body = "<!doctype html><title>t</title>";
                        let _ = write!(
                            stream,
                            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                    }
                    "/open" => {
                        let _ = stream.write_all(stream_head.as_bytes());
                        let _ = stream.write_all(b"data: one\n\n");
                        let _ = stream.flush();
                        std::thread::sleep(Duration::from_secs(30));
                    }
                    "/reconnect" => {
                        let _ = stream.write_all(stream_head.as_bytes());
                        match last_event_id {
                            None => {
                                let _ = stream
                                    .write_all("retry: 10\nid: \u{e9}1\ndata: a\n\n".as_bytes());
                            }
                            Some(id) => {
                                let _ = stream.write_all(b"data: ");
                                let _ = stream.write_all(&id);
                                let _ = stream.write_all(b"\n\n");
                                std::thread::sleep(Duration::from_secs(30));
                            }
                        }
                    }
                    _ => {
                        let _ = stream.write_all(
                            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                    }
                }
            });
        }
    });
    format!("http://{addr}")
}

fn page_at(base: &str) -> (Page, snowlark_net::NetThread) {
    let net = snowlark_net::NetThread::start(snowlark_net::NetConfig::default()).unwrap();
    let mut page = Page::new(PageOptions {
        net: Some(net.client()),
        ..Default::default()
    });
    page.navigate(url::Url::parse(&format!("{base}/page")).unwrap());
    page.run_until_settled(Duration::from_secs(60));
    (page, net)
}

fn wait_for(page: &mut Page, condition: &str) {
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    let js = format!("String(!!({condition}))");
    while !page.run_until(deadline, |p| p.eval(&js, "t").is_ok_and(|v| v == "true"))
        && std::time::Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn events_arrive_while_the_stream_is_open() {
    let base = serve();
    let (mut page, _net) = page_at(&base);
    eval(
        &mut page,
        "window.log = [];
         window.es = new EventSource('/open');
         es.onopen = () => log.push('open ' + es.readyState);
         es.onmessage = e => log.push(e.type + ' ' + e.data + ' ' + (e.origin === location.origin) + ' ' + es.readyState);
         es.onerror = () => log.push('error ' + es.readyState);",
    );
    wait_for(&mut page, "log.length >= 2");
    // The server has not ended the body: the event came as its bytes arrived.
    assert_eq!(
        eval(&mut page, "log.join('|')"),
        "open 1|message one true 1"
    );
    eval(&mut page, "es.close()");
    assert_eq!(eval(&mut page, "String(es.readyState)"), "2");
}

#[test]
fn a_reconnection_sends_the_last_event_id() {
    let base = serve();
    let (mut page, _net) = page_at(&base);
    eval(
        &mut page,
        "window.log = [];
         window.es = new EventSource('/reconnect');
         es.onmessage = e => log.push(e.data + ':' + e.lastEventId);
         es.onerror = () => log.push('error ' + es.readyState);",
    );
    wait_for(&mut page, "log.length >= 3");
    // The ID goes back as its UTF-8 bytes, and the event after the reconnection keeps it.
    assert_eq!(
        eval(&mut page, "log.slice(0, 3).join('|')"),
        "a:\u{e9}1|error 0|\u{e9}1:\u{e9}1"
    );
    eval(&mut page, "es.close()");
}

#[test]
fn a_failed_response_closes_without_reconnecting() {
    let base = serve();
    let (mut page, _net) = page_at(&base);
    assert_eq!(
        eval(
            &mut page,
            "typeof EventSource + ' ' + EventSource.CONNECTING + EventSource.OPEN + EventSource.CLOSED"
        ),
        "function 012"
    );
    assert_eq!(
        eval(
            &mut page,
            "try { new EventSource('http://a b/'); 'no' } catch (e) { e.name }"
        ),
        "SyntaxError"
    );
    eval(
        &mut page,
        "window.log = [];
         window.es = new EventSource('/missing', { withCredentials: true });
         log.push(es.withCredentials + ' ' + es.url.endsWith('/missing') + ' ' + es.readyState);
         es.onopen = () => log.push('open');
         es.onerror = () => log.push('error ' + es.readyState);",
    );
    wait_for(&mut page, "log.length >= 2");
    std::thread::sleep(Duration::from_millis(100));
    page.run_until_settled(Duration::from_secs(5));
    assert_eq!(eval(&mut page, "log.join('|')"), "true true 0|error 2");
}

#[test]
fn window_stop_fails_the_connection() {
    let base = serve();
    let (mut page, _net) = page_at(&base);
    eval(
        &mut page,
        "window.log = [];
         window.es = new EventSource('/open');
         es.onmessage = () => { log.push('message'); window.stop(); };
         es.onerror = () => log.push('error ' + es.readyState);",
    );
    wait_for(&mut page, "log.length >= 2");
    assert_eq!(eval(&mut page, "log.join('|')"), "message|error 2");
}
