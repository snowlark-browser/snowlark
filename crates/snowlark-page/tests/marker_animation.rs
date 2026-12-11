// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! CSS Animations 1 §3 and CSS Transitions 1 §3 on `::marker` (CSS Lists 3 §3, CSS Pseudo 4 §3.3):
//! a list item's marker runs the animations and transitions its style gives it, as `::before` and
//! `::after` do, and they are canceled when the element is no longer a list item.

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

/// A `::marker` animation is a `CSSAnimation` targeting the marker, sorted after its element's
/// own and before `::before` (CSS Animations 2 §4.1, Web Animations 1 §5.4.1 composite order), and
/// it applies to the marker's computed style.
#[test]
fn marker_animations_run_and_apply() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = rendered(
        &net,
        "<!doctype html><style>
         @keyframes c { from { color: rgb(0, 0, 0) } to { color: rgb(200, 0, 0) } }
         @keyframes o { to { opacity: 0 } }
         #a { display: list-item; animation: o 100s }
         #a::marker { animation: c 100s -50s linear }
         #a::before { content: ''; animation: o 100s }
         </style><div id=a>x</div>",
    );
    let r = eval(
        &mut page,
        "const a = document.getElementById('a');
         const anims = document.getAnimations();
         [anims.map(x => (x.effect.pseudoElement || '') + ':' + x.animationName).join(','),
          getComputedStyle(a, '::marker').color].join('|')",
    );
    assert_eq!(r, ":o,::marker:c,::before:o|rgb(100, 0, 0)");
}

/// A change of a marker's style starts the transition its style gives it, from its previous
/// style; the element stopping being a list item cancels it (it has no marker any more).
#[test]
fn marker_transitions_start_and_cancel() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = rendered(
        &net,
        "<!doctype html><style>
         #a { display: list-item }
         #a::marker { color: rgb(0, 0, 0); transition: color 100s steps(2, start) }
         #a.change::marker { color: rgb(200, 0, 0) }
         </style><div id=a>x</div>",
    );
    let r = eval(
        &mut page,
        "const a = document.getElementById('a');
         getComputedStyle(a).color;
         a.classList.add('change');
         getComputedStyle(a).color;
         const out = [document.getAnimations().map(x => x.effect.pseudoElement + ':'
             + x.transitionProperty).join(','), getComputedStyle(a, '::marker').color];
         a.style.display = 'block';
         getComputedStyle(a).color;
         out.push(document.getAnimations().length);
         out.join('|')",
    );
    assert_eq!(r, "::marker:color|rgb(100, 0, 0)|0");
}

/// Without a rule for `::marker` other than the user agent's, no marker has animations, and a
/// marker animation ends when its rule is removed.
#[test]
fn marker_animations_end_with_their_rule() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = rendered(
        &net,
        "<!doctype html><style id=s>
         @keyframes c { to { color: rgb(200, 0, 0) } }
         li::marker { animation: c 100s }
         </style><ul><li>x</li><li>y</li></ul>",
    );
    let r = eval(
        &mut page,
        "const out = [document.getAnimations().length];
         document.getElementById('s').remove();
         getComputedStyle(document.querySelector('li')).color;
         out.push(document.getAnimations().length);
         out.join('|')",
    );
    assert_eq!(r, "2|0");
}

/// A marker that neither animates nor transitions is resolved when it is needed: its `attr()`
/// follows an attribute change that does not restyle its element (CSS Values 5 §7.7).
#[test]
fn a_still_markers_attr_follows_its_attribute() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = rendered(
        &net,
        "<!doctype html><style>
         li::marker { content: attr(icon, '* ') }
         </style><ul><li id=a icon='$ '>x</li></ul>",
    );
    let r = eval(
        &mut page,
        "const a = document.getElementById('a');
         const out = [getComputedStyle(a, '::marker').content];
         a.setAttribute('icon', '@ ');
         out.push(getComputedStyle(a, '::marker').content);
         out.join('|')",
    );
    assert_eq!(r, "\"$ \"|\"@ \"");
}
