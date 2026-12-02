// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The Cookie Store API: `cookieStore` against a loopback server (a potentially trustworthy URL, so
//! a secure context) whose responses set cookies over HTTP.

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

/// A server on a loopback port; returns its origin.
///
/// - `/page`: an empty HTML page.
/// - `/set?<header>`: a response with the percent-decoded `<header>` as its `Set-Cookie`.
/// - `/echo`: the request's `Cookie` header as the body.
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
                let mut cookie = Vec::new();
                loop {
                    let mut h = Vec::new();
                    if reader.read_until(b'\n', &mut h).is_err() || h == b"\r\n" || h.is_empty() {
                        break;
                    }
                    if h.to_ascii_lowercase().starts_with(b"cookie:") {
                        cookie = h[b"cookie:".len()..].trim_ascii().to_vec();
                    }
                }
                let target = first.split(' ').nth(1).unwrap_or("/").to_owned();
                let (path, query) = target.split_once('?').unwrap_or((&target, ""));
                let mut head =
                    b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\n".to_vec();
                let body: Vec<u8> = match path {
                    "/page" => b"<!doctype html><title>t</title>".to_vec(),
                    "/set" => {
                        let header: Vec<u8> = url::form_urlencoded::parse(query.as_bytes())
                            .next()
                            .map(|(k, _)| k.into_owned().into_bytes())
                            .unwrap_or_default();
                        head.extend_from_slice(b"Set-Cookie: ");
                        head.extend_from_slice(&header);
                        head.extend_from_slice(b"\r\n");
                        Vec::new()
                    }
                    "/echo" => cookie,
                    _ => Vec::new(),
                };
                head.extend_from_slice(
                    format!("Content-Length: {}\r\n\r\n", body.len()).as_bytes(),
                );
                let _ = stream.write_all(&head);
                let _ = stream.write_all(&body);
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
    wait_for(page, "window.done !== undefined");
    eval(page, "window.done")
}

#[test]
fn set_get_and_delete() {
    let base = serve();
    let (mut page, _net) = page_at(&base);
    assert_eq!(
        run_async(
            &mut page,
            "const log = [];
             await cookieStore.set('a', '1');
             await cookieStore.set({name: ' b ', value: 'x=y', path: '/'});
             // (not awaited: a later call sees it)
             cookieStore.set('c', 'v=w');
             log.push(JSON.stringify(await cookieStore.getAll()));
             log.push(document.cookie);
             log.push(JSON.stringify(await cookieStore.get({name: 'b'})));
             await cookieStore.delete('a');
             log.push(String(await cookieStore.get('a')));
             await cookieStore.set({name: 'p', value: '1', expires: new Date(Date.now() - 1e9)});
             log.push(String(await cookieStore.get('p')));
             await cookieStore.set({name: 'm', value: '1', maxAge: 60});
             log.push((await cookieStore.get('m')).value);
             return log.join('|');"
        ),
        "[{\"name\":\"a\",\"value\":\"1\"},{\"name\":\"b\",\"value\":\"x=y\"},{\"name\":\"c\",\"value\":\"v=w\"}]\
         |a=1; b=x=y; c=v=w|{\"name\":\"b\",\"value\":\"x=y\"}|null|null|1"
    );
}

/// Cookies are UTF-8 text on the wire both ways: a `Set-Cookie` header's bytes, and the `Cookie`
/// header a request sends.
#[test]
fn non_ascii_cookies_cross_http_as_utf8() {
    let base = serve();
    let (mut page, _net) = page_at(&base);
    assert_eq!(
        run_async(
            &mut page,
            "await fetch('/set?' + encodeURIComponent('\u{1F36A}=\u{1F535}; Path=/'));
             const got = (await cookieStore.get('\u{1F36A}')).value;
             await cookieStore.delete('\u{1F36A}');
             await cookieStore.set('\u{fc}', '\u{e9}');
             const sent = await (await fetch('/echo')).text();
             return [got, document.cookie, sent].join('|');"
        ),
        "\u{1F535}|\u{fc}=\u{e9}|\u{fc}=\u{e9}"
    );
}

/// An `about:blank` frame has its creator's cookies, for `document.cookie` and `cookieStore`.
#[test]
fn an_about_blank_frame_has_its_creators_cookies() {
    let base = serve();
    let (mut page, _net) = page_at(&base);
    assert_eq!(
        run_async(
            &mut page,
            "await cookieStore.set('a', '1');
             const f = document.body.appendChild(document.createElement('iframe'));
             const seen = f.contentDocument.cookie;
             f.contentDocument.cookie = 'b=2';
             await f.contentWindow.cookieStore.set('c', '3');
             const all = (await f.contentWindow.cookieStore.getAll()).map(c => c.name).join();
             // (a document with no browsing context is cookie-averse)
             const averse = document.implementation.createHTMLDocument('');
             averse.cookie = 'z=1';
             return [seen, document.cookie, all, averse.cookie].join('|');"
        ),
        "a=1|a=1; b=2; c=3|a,b,c|"
    );
}

#[test]
fn bad_calls_reject() {
    let base = serve();
    let (mut page, _net) = page_at(&base);
    assert_eq!(
        run_async(
            &mut page,
            "const log = [];
             for (const call of [
                 () => cookieStore.get(),
                 () => cookieStore.set('a;b', '1'),
                 () => cookieStore.set('', ''),
                 () => cookieStore.set({name: 'a', value: '1', domain: '.127.0.0.1'}),
                 () => cookieStore.set({name: 'a', value: '1', path: 'x'}),
                 () => cookieStore.set({name: 'a', value: '1', expires: 1, maxAge: 1}),
                 () => cookieStore.get({url: 'https://elsewhere.example/'}),
             ]) {
                 try { await call(); log.push('ok'); } catch (e) { log.push(e.name); }
             }
             return log.join(' ');"
        ),
        "TypeError TypeError TypeError TypeError TypeError TypeError TypeError"
    );
}

#[test]
fn http_and_document_cookie_changes_fire_change_events() {
    let base = serve();
    let (mut page, _net) = page_at(&base);
    assert_eq!(
        run_async(
            &mut page,
            "const events = [];
             cookieStore.onchange = e => events.push(
                 e.constructor.name + ' ' + JSON.stringify([e.changed, e.deleted]));
             const next = () => new Promise(r => cookieStore.addEventListener('change', r, {once: true}));
             let seen = next();
             await fetch('/set?' + encodeURIComponent('h=1; Path=/'));
             await seen;
             seen = next();
             document.cookie = 'd=2';
             await seen;
             // (a Secure, SameSite=Strict cookie replaces the HTTP one: a change; the same again
             // is none)
             await cookieStore.set('h', '1');
             await cookieStore.set('h', '1');
             await cookieStore.delete('h');
             while (events.length < 4) await next();
             await new Promise(r => setTimeout(r, 50));
             return events.join('|');"
        ),
        "CookieChangeEvent [[{\"name\":\"h\",\"value\":\"1\"}],[]]\
         |CookieChangeEvent [[{\"name\":\"d\",\"value\":\"2\"}],[]]\
         |CookieChangeEvent [[{\"name\":\"h\",\"value\":\"1\"}],[]]\
         |CookieChangeEvent [[],[{\"name\":\"h\"}]]"
    );
}
