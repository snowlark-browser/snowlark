// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The Reporting API's `ReportingObserver` through the page: the `csp-violation` reports a
//! policy's violations make, delivered in a task to the observers that take the type, kept in
//! the buffer for `buffered` ones, and taken back by `takeRecords()`.

use std::time::Duration;

use snowlark_page::{Page, PageOptions};

/// A page whose policy (a `<meta>`) lets only the nonce'd script run: the second script is a
/// violation, and the first has watched for it.
fn page(observer_js: &str) -> Page {
    let mut page = Page::new(PageOptions::default());
    page.load_html(
        &format!(
            "<!doctype html><meta http-equiv=Content-Security-Policy content=\"script-src 'nonce-a'\">\
             <script nonce=a>window.out = []; {observer_js}</script>\
             <script>window.ran = true</script>"
        ),
        &url::Url::parse("https://example.test/dir/page.html").unwrap(),
    );
    assert!(page.run_until_settled(Duration::from_secs(60)), "settles");
    page
}

fn eval(page: &mut Page, js: &str) -> String {
    match page.eval(js, "test.js") {
        Ok(v) => v,
        Err(e) => panic!("{js}: threw {e}"),
    }
}

fn settle(page: &mut Page) {
    assert!(page.run_until_settled(Duration::from_secs(60)), "settles");
}

#[test]
fn an_observer_gets_a_csp_violation_in_a_task() {
    let mut p = page(
        "const o = new ReportingObserver((reports, observer) => {\
           for (const r of reports) out.push([r.type, r.url, r.body.effectiveDirective, r.body.disposition,\
             r.body.documentURL, r.body.blockedURL, r.body.sample === '', observer === o, typeof r.body.statusCode].join());\
         }); o.observe(); window.sync = out.length;",
    );
    assert_eq!(eval(&mut p, "typeof ran"), "undefined");
    assert_eq!(eval(&mut p, "String(sync)"), "0");
    assert_eq!(
        eval(&mut p, "out.join('|')"),
        "csp-violation,https://example.test/dir/page.html,script-src-elem,enforce,\
         https://example.test/dir/page.html,inline,true,true,number"
    );
}

#[test]
fn an_observer_takes_the_types_it_asked_for() {
    let mut p = page(
        "new ReportingObserver(rs => out.push('deprecation:' + rs.length), { types: ['deprecation'] }).observe();\
         new ReportingObserver(rs => out.push('csp:' + rs.length), { types: ['csp-violation', 'x'] }).observe();\
         new ReportingObserver(rs => out.push('empty:' + rs.length), { types: [] }).observe();\
         new ReportingObserver(rs => out.push('all:' + rs.length)).observe();",
    );
    assert_eq!(eval(&mut p, "out.join()"), "csp:1,all:1");
}

#[test]
fn a_buffered_observer_made_later_gets_the_buffer_once() {
    let mut p = page("");
    eval(
        &mut p,
        "window.late = []; window.plain = [];\
         const b = new ReportingObserver(rs => late.push(rs.map(r => r.type).join()), { buffered: true });\
         b.observe(); b.observe();\
         new ReportingObserver(rs => plain.push(rs.length)).observe(); 0",
    );
    settle(&mut p);
    assert_eq!(eval(&mut p, "late.join('|')"), "csp-violation");
    assert_eq!(eval(&mut p, "plain.join('|')"), "");
}

#[test]
fn take_records_hands_the_queue_over_and_disconnect_ends_it() {
    let mut p = page("");
    let r = eval(
        &mut p,
        "window.called = []; const o = new ReportingObserver(rs => called.push(rs.length), { buffered: true });\
         o.observe(); const taken = o.takeRecords(); const again = o.takeRecords();\
         [taken.length, taken[0].type, taken[0].url, again.length].join()",
    );
    assert_eq!(r, "1,csp-violation,https://example.test/dir/page.html,0");
    settle(&mut p);
    assert_eq!(
        eval(&mut p, "called.length"),
        "0",
        "taken, so not delivered"
    );
    // A disconnected observer gets nothing more.
    eval(
        &mut p,
        "window.after = []; const d = new ReportingObserver(rs => after.push(rs.length), { buffered: true });\
         d.observe(); d.disconnect(); 0",
    );
    settle(&mut p);
    assert_eq!(eval(&mut p, "after.length"), "0");
}

#[test]
fn the_interface_checks_its_arguments() {
    let mut p = page("");
    let r = eval(
        &mut p,
        "const name = f => { try { f(); return 'no throw' } catch (e) { return e.name } };\
         [typeof ReportingObserver, name(() => new ReportingObserver()), name(() => new ReportingObserver(5)),\
          name(() => ReportingObserver()), name(() => new ReportingObserver(() => {}, 5)),\
          name(() => new ReportingObserver(() => {}, { types: 5 }))].join()",
    );
    assert_eq!(
        r,
        "function,TypeError,TypeError,TypeError,TypeError,TypeError"
    );
}
