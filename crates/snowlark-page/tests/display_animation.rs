// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! CSS Display 4 §2.9 and CSS Transitions 2 §3 (`transition-behavior: allow-discrete`): animating
//! and transitioning `display`; CSS Contain 3 §4.5: interpolating `content-visibility`; CSS
//! Animations 2 §4.2: a `CSSAnimation`'s state follows its owning element's style and its
//! `animation-*` values; CSS Animations 1 §3: one animation per name in `animation-name`.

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

/// An element that transitions `display` to `none` keeps its old `display` (and its other
/// transitions run) until that transition ends; without `allow-discrete` it is `display: none` at
/// once and its transitions are canceled.
#[test]
fn display_transitions_to_none_with_allow_discrete() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = rendered(
        &net,
        "<!doctype html><style>
         div { opacity: 1 }
         #a { transition: display 100s allow-discrete, opacity 100s steps(2, start) }
         #b { transition: display 100s, opacity 100s steps(2, start) }
         .hide { display: none; opacity: 0 }
         </style><div id=a></div><div id=b></div>",
    );
    let r = eval(
        &mut page,
        "const out = [];
         for (const id of ['a', 'b']) {
             const d = document.getElementById(id);
             getComputedStyle(d).opacity;
             d.className = 'hide';
             const c = getComputedStyle(d);
             out.push(c.display + ' ' + c.opacity);
         }
         out.join('|')",
    );
    assert_eq!(r, "block 0.5|none 0");
}

/// `display` in `@keyframes` animates: a value interpolated with `none` takes the other one between
/// the ends, and an animation whose own value is `display: none` keeps running.
#[test]
fn keyframes_animate_display() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = rendered(
        &net,
        "<!doctype html><style>
         @keyframes hide { from, to { display: none } }
         @keyframes show { from { display: none } to { display: inline } }
         #a { animation: hide 100s }
         #b { animation: show 100s -50s linear }
         </style><div id=a></div><div id=b></div>",
    );
    let r = eval(
        &mut page,
        "const a = document.getElementById('a'), b = document.getElementById('b');
         [getComputedStyle(a).display, a.getAnimations().length,
          a.getAnimations()[0].playState, getComputedStyle(b).display].join('|')",
    );
    assert_eq!(r, "none|1|running|inline");
}

/// A script animation of `display` applies it.
#[test]
fn script_animations_animate_display() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = rendered(&net, "<!doctype html><div id=a></div>");
    let r = eval(
        &mut page,
        "const a = document.getElementById('a');
         a.animate([{ display: 'none' }, { display: 'none' }], 100000);
         getComputedStyle(a).display",
    );
    assert_eq!(r, "none");
}

/// `content-visibility` between `visible` and `hidden` is `visible` for the whole interval.
#[test]
fn content_visibility_keeps_its_visible_end() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = rendered(
        &net,
        "<!doctype html><style>
         @keyframes cv { from { content-visibility: visible } to { content-visibility: hidden } }
         #a { animation: cv 100s -90s linear }
         </style><div id=a></div>",
    );
    let r = eval(
        &mut page,
        "getComputedStyle(document.getElementById('a')).contentVisibility",
    );
    assert_eq!(r, "visible");
}

/// A `CSSAnimation`'s effect composites as its `animation-composition` says.
#[test]
fn a_css_animations_effect_has_its_animation_composition() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = rendered(
        &net,
        "<!doctype html><style>
         @keyframes m { to { margin-left: 100px } }
         @keyframes n { to { margin-top: 100px } }
         #a { animation: m 100s, n 100s; animation-composition: replace, accumulate }
         </style><div id=a></div>",
    );
    let r = eval(
        &mut page,
        "document.getElementById('a').getAnimations().map(a => a.effect.composite).join('|')",
    );
    assert_eq!(r, "replace|accumulate");
}

/// CSS Animations 1 §3: a name listed twice in `animation-name` runs two animations, and listing it
/// once again cancels the second.
#[test]
fn a_name_listed_twice_runs_two_animations() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = rendered(
        &net,
        "<!doctype html><style>
         @keyframes m { to { margin-left: 100px } }
         #a { animation: m 100s, m 50s }
         </style><div id=a></div>",
    );
    let r = eval(
        &mut page,
        "const a = document.getElementById('a');
         const two = a.getAnimations().map(x => x.effect.getTiming().duration).join(' ');
         a.style.animation = 'm 100s';
         [two, a.getAnimations().length].join('|')",
    );
    assert_eq!(r, "100000 50000|1");
}

/// Reading a `CSSAnimation`'s `playState` updates style first: removing its name, or making its
/// element `display: none`, cancels it at once.
#[test]
fn play_state_follows_the_owning_elements_style() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = rendered(
        &net,
        "<!doctype html><style>
         @keyframes m { to { margin-left: 100px } }
         .m { animation: m 100s }
         </style><div id=a class=m></div><div id=b class=m></div>",
    );
    let r = eval(
        &mut page,
        "const a = document.getElementById('a'), b = document.getElementById('b');
         const x = a.getAnimations()[0], y = b.getAnimations()[0];
         const before = x.playState + ' ' + y.playState;
         a.style.animationName = 'none';
         b.style.display = 'none';
         [before, x.playState, y.playState].join('|')",
    );
    assert_eq!(r, "running running|idle|idle");
}

/// CSS Animations 1 §3: an element in a `display: none` subtree is not rendered, so its
/// animations are canceled at once, as an element's own `display: none` cancels them.
#[test]
fn animations_in_a_display_none_subtree_are_canceled() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = rendered(
        &net,
        "<!doctype html><style>
         @keyframes m { to { margin-left: 200px } }
         #child { animation: m 100s }
         </style><div id=c><div><div id=child></div></div></div>",
    );
    let r = eval(
        &mut page,
        "const c = document.getElementById('c');
         const n = () => c.getAnimations({ subtree: true }).length;
         const out = [n()];
         c.style.display = 'none';
         out.push(n());
         c.firstElementChild.style.marginLeft = '100px';
         out.push(n());
         out.join('|')",
    );
    assert_eq!(r, "1|0|0");
}

/// CSS Animations 2 §4.2: an element's CSS animations sort by their place in its
/// `animation-name`, also after the list changed (an animation keeps its object).
#[test]
fn css_animations_sort_by_animation_name_after_changes() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = rendered(
        &net,
        "<!doctype html><style>
         @keyframes a1 { to { left: 1px } } @keyframes a2 { to { top: 1px } }
         @keyframes a3 { to { right: 1px } }
         </style><div id=d style='animation: a1 100s'></div>",
    );
    let r = eval(
        &mut page,
        "const d = document.getElementById('d');
         const first = d.getAnimations()[0];
         d.style.animationName = 'a2, a1';
         const names = () => d.getAnimations().map(a => a.animationName).join(',');
         const out = [names(), d.getAnimations()[1] === first];
         d.style.animationName = 'a1, a3, a2';
         out.push(names());
         out.join('|')",
    );
    assert_eq!(r, "a2,a1|true|a1,a3,a2");
}
