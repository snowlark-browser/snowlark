// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! CSS Transitions 2 §3.1: `@starting-style`, the starting style that stands in for a missing
//! before-change style, and its CSSOM interface `CSSStartingStyleRule`.

use std::time::Duration;

use snowlark_net::{NetConfig, NetThread};
use snowlark_page::{Page, PageOptions, RenderSetup};

fn rendered(net: &NetThread, html: &str) -> Page {
    let mut page = Page::new(PageOptions {
        net: Some(net.client()),
        viewport: (800, 600),
        render: Some(RenderSetup::new().unwrap()),
        ..Default::default()
    });
    page.load_html(html, &url::Url::parse("http://example.test/").unwrap());
    assert!(page.run_until_settled(Duration::from_secs(60)), "settles");
    page
}

fn eval(page: &mut Page, js: &str) -> String {
    match page.eval(js, "test.js") {
        Ok(v) => v,
        Err(e) => panic!("{js}: threw {e}"),
    }
}

/// `.t` transitions `background-color` over 100 s with `steps(2, start)`, so a transition that
/// starts shows the midpoint at once: gray between a black start and a white end.
const STYLE: &str = "<!doctype html><style>
    .t { transition: background-color 100s steps(2, start), color 100s steps(2, start);
         background-color: white; color: green }
    @starting-style { .t { background-color: black } }
    .p::before { content: 'x'; transition: background-color 100s steps(2, start);
                 background-color: white }
    @starting-style { .p::before { background-color: black } }
    </style>";

const GRAY: &str = "rgb(128, 128, 128)";

#[test]
fn the_first_style_transitions_from_the_starting_style() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = rendered(&net, &format!("{STYLE}<div id=t class=t></div>"));
    let r = eval(
        &mut page,
        "const c = getComputedStyle(document.getElementById('t'));
         [c.backgroundColor, c.color].join('|')",
    );
    assert_eq!(r, format!("{GRAY}|rgb(0, 128, 0)"));
}

#[test]
fn an_inserted_element_transitions_from_the_starting_style() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = rendered(&net, STYLE);
    let r = eval(
        &mut page,
        "const d = document.createElement('div'); d.className = 't';
         document.body.append(d);
         getComputedStyle(d).backgroundColor",
    );
    assert_eq!(r, GRAY);
}

#[test]
fn leaving_display_none_transitions_from_the_starting_style() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = rendered(
        &net,
        &format!("{STYLE}<div id=t class=t style='display:none'></div>"),
    );
    let r = eval(
        &mut page,
        "const t = document.getElementById('t');
         const before = getComputedStyle(t).backgroundColor;
         t.style.display = 'block';
         [before, getComputedStyle(t).backgroundColor].join('|')",
    );
    assert_eq!(r, format!("rgb(255, 255, 255)|{GRAY}"));
}

#[test]
fn a_pseudo_element_transitions_from_its_starting_style() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = rendered(&net, &format!("{STYLE}<div id=p class=p></div>"));
    let r = eval(
        &mut page,
        "getComputedStyle(document.getElementById('p'), '::before').backgroundColor",
    );
    assert_eq!(r, GRAY);
}

/// CSS Transitions 1 §3: an element that becomes `display: none` cancels its pseudo-elements'
/// transitions, so their computed values are the base values at once.
#[test]
fn display_none_cancels_a_pseudo_elements_transition() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = rendered(&net, &format!("{STYLE}<div id=p class=p></div>"));
    let r = eval(
        &mut page,
        "const p = document.getElementById('p');
         const running = getComputedStyle(p, '::before').backgroundColor;
         p.style.display = 'none';
         p.style.setProperty('--x', '1');
         const none = getComputedStyle(p, '::before').backgroundColor;
         p.style.display = 'block';
         const again = getComputedStyle(p, '::before').backgroundColor;
         [running, none, again].join('|')",
    );
    // Displayed again, it has no before-change style and starts from its starting style.
    assert_eq!(r, format!("{GRAY}|rgb(255, 255, 255)|{GRAY}"));
}

/// Without a `@starting-style` rule, or with one that makes the element `display: none`, there is
/// no starting style and nothing transitions.
#[test]
fn no_transition_without_a_rendered_starting_style() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = rendered(
        &net,
        "<!doctype html><style>
         div { transition: background-color 100s steps(2, start); background-color: white }
         @starting-style { #n { background-color: black; display: none } }
         </style><div id=plain></div><div id=n></div>",
    );
    let r = eval(
        &mut page,
        "['plain', 'n'].map(id => getComputedStyle(document.getElementById(id))
             .backgroundColor).join('|')",
    );
    assert_eq!(r, "rgb(255, 255, 255)|rgb(255, 255, 255)");
}

#[test]
fn css_starting_style_rule_is_a_grouping_rule() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = rendered(&net, "<!doctype html>");
    let r = eval(
        &mut page,
        "const s = new CSSStyleSheet();
         s.replaceSync('@starting-style { div { color: red } }');
         const r = s.cssRules[0];
         r.insertRule('p { color: blue }', 1);
         [String(r), r instanceof CSSGroupingRule, r.type, r.cssRules.length,
          r.cssRules[1].selectorText, r.cssRules[0].parentRule === r,
          Object.getPrototypeOf(CSSStartingStyleRule.prototype) === CSSGroupingRule.prototype]
             .join('|')",
    );
    assert_eq!(r, "[object CSSStartingStyleRule]|true|0|2|p|true|true");
}
