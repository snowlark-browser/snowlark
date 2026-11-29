// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! `:hover`, `:active` and `:focus-within` stop at a top layer element (Selectors 4 §hover, CSS
//! Position 4 §top-layer): a modal dialog or a popover matches them for what is inside it, and what
//! it is inside in the tree does not. `:active` is set before the press listeners run and cleared
//! before the release listeners do (HTML §4.16.3).

use std::time::Duration;

use snowlark_net::{NetConfig, NetThread};
use snowlark_page::input::Modifiers;
use snowlark_page::{Page, PageOptions, RenderSetup};
use snowlark_paint::Point;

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

const PAGE: &str = "<!doctype html><style>
  body { margin: 0 }
  dialog, [popover] { margin: 0; padding: 0; border: 0; top: 0; left: 0; width: 200px; height: 100px }
  dialog::backdrop { background: transparent }
  #inner, #popinner, #plain { width: 200px; height: 100px }
</style>
<div id=outer><dialog id=dialog><div id=inner tabindex=0>x</div></dialog></div>
<div id=popouter><div id=pop popover><div id=popinner tabindex=0>x</div></div></div>
<div id=plainouter><div id=plain tabindex=0>x</div></div>";

const MATCHES: &str =
    "(ids) => ids.map(i => document.getElementById(i).matches(':hover') ? 1 : 0).join('')";

#[test]
fn hover_stops_at_a_modal_dialog_and_a_popover() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = rendered(&net, PAGE);
    eval(
        &mut page,
        &format!("window.m = {MATCHES}; dialog.showModal(); 'ok'"),
    );
    let none = Modifiers::default();
    page.pointer_moved(Point::new(100.0, 50.0), none);
    // inner, dialog, outer, body
    assert_eq!(
        eval(
            &mut page,
            "m(['inner', 'dialog', 'outer']) + (document.body.matches(':hover') ? 1 : 0)"
        ),
        "1100"
    );
    eval(&mut page, "dialog.close(); pop.showPopover(); 'ok'");
    page.pointer_moved(Point::new(101.0, 51.0), none);
    assert_eq!(
        eval(
            &mut page,
            "m(['popinner', 'pop', 'popouter']) + (document.body.matches(':hover') ? 1 : 0)"
        ),
        "1100"
    );
    // Not in the top layer: the whole chain.
    eval(&mut page, "pop.hidePopover(); 'ok'");
    page.pointer_moved(Point::new(100.0, 50.0), none);
    assert_eq!(
        eval(
            &mut page,
            "m(['plain', 'plainouter']) + (document.body.matches(':hover') ? 1 : 0)"
        ),
        "111"
    );
}

#[test]
fn active_and_focus_within_stop_at_a_modal_dialog() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = rendered(&net, PAGE);
    eval(&mut page, "dialog.showModal(); inner.focus(); 'ok'");
    assert_eq!(
        eval(
            &mut page,
            "['inner', 'dialog', 'outer'].map(i => document.getElementById(i).matches(':focus-within') ? 1 : 0).join('') \
             + (document.body.matches(':focus-within') ? 1 : 0)"
        ),
        "1100"
    );
    let none = Modifiers::default();
    let at = Point::new(100.0, 50.0);
    page.pointer_moved(at, none);
    page.pointer_pressed(at, 0, none, 1);
    assert_eq!(
        eval(
            &mut page,
            "['inner', 'dialog', 'outer'].map(i => document.getElementById(i).matches(':active') ? 1 : 0).join('') \
             + (document.body.matches(':active') ? 1 : 0)"
        ),
        "1100"
    );
    page.pointer_released(at, 0, none, 1);
}

#[test]
fn active_is_observable_in_the_press_listeners_and_gone_in_the_release_listeners() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = rendered(&net, PAGE);
    eval(
        &mut page,
        "window.seen = [];
         for (const t of ['pointerdown', 'mousedown', 'pointerup', 'mouseup'])
           plain.addEventListener(t, e => { if (t == 'mousedown') e.preventDefault();
             seen.push(t + ':' + plain.matches(':active') + ':' + plainouter.matches(':active')); });
         'ok'",
    );
    let none = Modifiers::default();
    let at = Point::new(100.0, 250.0);
    // (`plain` is the third block: below the first two, which are 0 high without a top layer)
    eval(&mut page, "plain.style.marginTop = '0'; 'ok'");
    let y = eval(&mut page, "String(plain.getBoundingClientRect().top + 10)");
    let at = Point::new(at.x, y.parse().unwrap());
    page.pointer_moved(at, none);
    page.pointer_pressed(at, 0, none, 1);
    page.pointer_released(at, 0, none, 1);
    assert_eq!(
        eval(&mut page, "seen.join(' ') + ' ' + plain.matches(':active')"),
        "pointerdown:true:true mousedown:true:true pointerup:false:false mouseup:false:false false"
    );
}
