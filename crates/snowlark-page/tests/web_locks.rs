// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The Web Locks API: `navigator.locks` on a page from a loopback server (a potentially trustworthy
//! URL, so a secure context).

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

/// A server on a loopback port that answers every request with an empty HTML page; returns its
/// origin.
fn serve() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                loop {
                    let mut h = Vec::new();
                    if reader.read_until(b'\n', &mut h).is_err() || h == b"\r\n" || h.is_empty() {
                        break;
                    }
                }
                let body = b"<!doctype html><title>t</title>";
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\n\
                     Content-Length: {}\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(body);
            });
        }
    });
    format!("http://{addr}")
}

fn page() -> (Page, snowlark_net::NetThread) {
    let base = serve();
    let net = snowlark_net::NetThread::start(snowlark_net::NetConfig::default()).unwrap();
    let mut page = Page::new(PageOptions {
        net: Some(net.client()),
        ..Default::default()
    });
    page.navigate(url::Url::parse(&format!("{base}/page")).unwrap());
    page.run_until_settled(Duration::from_secs(60));
    (page, net)
}

/// Runs `body` (an async function's body) and returns what it resolved with, or "threw <e>".
fn run_async(page: &mut Page, body: &str) -> String {
    eval(
        page,
        &format!(
            "window.done = undefined;
             (async () => {{ {body} }})().then(
                 v => window.done = String(v),
                 e => window.done = 'threw ' + e.name + ': ' + e.message);"
        ),
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    let js = "String(window.done !== undefined)";
    while !page.run_until(deadline, |p| p.eval(js, "t").is_ok_and(|v| v == "true"))
        && std::time::Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(5));
    }
    eval(page, "window.done")
}

/// Exclusive and shared requests are granted in request order; a request's promise resolves with
/// what its callback's promise does once the lock is released; `query()` reports both lists.
#[test]
fn locks_are_granted_in_order_and_released_when_the_callback_settles() {
    let (mut page, _net) = page();
    assert_eq!(
        run_async(
            &mut page,
            "const log = [];
             let release;
             const held = new Promise(r => release = r);
             const a = navigator.locks.request('r', lock => {
                 log.push('a ' + lock.name + ' ' + lock.mode);
                 return held;
             });
             const b = navigator.locks.request('r', {mode: 'shared'}, lock => {
                 log.push('b ' + lock.mode);
                 return 'b done';
             });
             const c = navigator.locks.request('r', {mode: 'shared'}, () => { log.push('c'); });
             const s = await navigator.locks.query();
             log.push(s.held.map(l => l.name + ':' + l.mode).join() + ' / ' +
                      s.pending.map(l => l.mode).join() + ' ' +
                      (typeof s.held[0].clientId));
             release('a done');
             log.push((await Promise.all([a, b, c])).join());
             const after = await navigator.locks.query();
             log.push(after.held.length + after.pending.length);
             return log.join('|');"
        ),
        "a r exclusive|r:exclusive / shared,shared string|b shared|c|a done,b done,|0"
    );
}

/// A callback that throws rejects the request; `ifAvailable` calls the callback with null when the
/// lock is held; `steal` takes it, and the holder's request rejects with an AbortError.
#[test]
fn if_available_steal_and_a_throwing_callback() {
    let (mut page, _net) = page();
    assert_eq!(
        run_async(
            &mut page,
            "const log = [];
             try {
                 await navigator.locks.request('t', () => { throw new RangeError('x'); });
             } catch (e) { log.push(e.name); }
             let release;
             const holder = navigator.locks.request('r', () => new Promise(r => release = r));
             log.push(await navigator.locks.request('r', {ifAvailable: true}, l => String(l)));
             const thief = navigator.locks.request('r', {steal: true}, l => 'stolen ' + l.name);
             try { await holder; } catch (e) { log.push(e.name); }
             log.push(await thief);
             release();
             return log.join('|');"
        ),
        "RangeError|null|AbortError|stolen r"
    );
}

/// The checks of `request()`, and a signal that aborts a request still queued.
#[test]
fn bad_requests_and_an_aborted_one_reject() {
    let (mut page, _net) = page();
    assert_eq!(
        run_async(
            &mut page,
            "const log = [];
             const noop = () => {};
             for (const call of [
                 () => navigator.locks.request('-x', noop),
                 () => navigator.locks.request('x', {steal: true, ifAvailable: true}, noop),
                 () => navigator.locks.request('x', {steal: true, mode: 'shared'}, noop),
                 () => navigator.locks.request('x', {ifAvailable: true,
                                                     signal: new AbortController().signal}, noop),
                 () => navigator.locks.request('x', {signal: AbortSignal.abort('why')}, noop),
             ]) {
                 try { await call(); log.push('ok'); } catch (e) { log.push(e.name || e); }
             }
             let release, started;
             const running = new Promise(r => started = r);
             const holder = navigator.locks.request('r', () => {
                 started();
                 return new Promise(r => release = r);
             });
             await running;
             const c = new AbortController();
             let called = false;
             const waiting = navigator.locks.request('r', {signal: c.signal}, () => called = true);
             c.abort();
             try { await waiting; } catch (e) { log.push(e.name); }
             release();
             await holder;
             log.push(called, (await navigator.locks.query()).pending.length);
             return log.join(' ');"
        ),
        "NotSupportedError NotSupportedError NotSupportedError NotSupportedError why AbortError \
         false 0"
    );
}

/// A frame's locks and requests go with it: what waited for them is granted.
#[test]
fn a_removed_frame_s_locks_are_released() {
    let (mut page, _net) = page();
    assert_eq!(
        run_async(
            &mut page,
            "const f = document.body.appendChild(document.createElement('iframe'));
             let granted;
             const held = new Promise(r => granted = r);
             f.contentWindow.navigator.locks.request('r', () => { granted(); return new Promise(() => {}); });
             f.contentWindow.navigator.locks.request('q', () => {});
             await held;
             const mine = navigator.locks.request('r', () => 'mine');
             f.remove();
             return await mine;"
        ),
        "mine"
    );
}
