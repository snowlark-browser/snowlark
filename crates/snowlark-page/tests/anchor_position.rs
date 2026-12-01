// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! CSS Anchor Positioning 1 in layout: `anchor()` and `anchor-size()` against the target anchor
//! element, their fallbacks, `position-area`, `anchor-center`, and a popover's implicit anchor
//! (its invoker).

use std::time::Duration;

use snowlark_net::{NetConfig, NetThread};
use snowlark_page::{Page, PageOptions, RenderSetup};

fn page_with(html: &str) -> (NetThread, Page) {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = Page::new(PageOptions {
        net: Some(net.client()),
        viewport: (400, 300),
        render: Some(RenderSetup::new().unwrap()),
        ..Default::default()
    });
    page.load_html(html, &url::Url::parse("http://example.test/").unwrap());
    assert!(page.run_until_settled(Duration::from_secs(60)), "settles");
    (net, page)
}

fn eval(page: &mut Page, js: &str) -> String {
    match page.eval(js, "test.js") {
        Ok(v) => v,
        Err(e) => panic!("{js}: threw {e}"),
    }
}

/// `x y w h` of an element's border box.
const RECT: &str =
    "const rect = id => { const r = document.getElementById(id).getBoundingClientRect(); \
                    return [r.x, r.y, r.width, r.height].join(' '); };";

const STYLE: &str = "<!doctype html><style>
    body { margin: 0 }
    #cb { position: relative; width: 300px; height: 200px }
    #a { position: absolute; left: 50px; top: 40px; width: 60px; height: 20px; anchor-name: --a }
    .t { position: absolute; width: 10px; height: 10px }
</style>";

#[test]
fn anchor_functions_place_and_size_the_box() {
    let (_net, mut page) = page_with(&format!(
        "{STYLE}<div id=cb><div id=a></div>
         <div id=t1 class=t style='left: anchor(--a right); top: anchor(--a bottom)'></div>
         <div id=t2 class=t style='right: anchor(--a left); bottom: anchor(--a top)'></div>
         <div id=t3 class=t style='left: anchor(--a 50%); top: 0; width: anchor-size(--a width)'></div>
         <div id=t4 class=t style='left: calc(anchor(--a left) + 5px); top: anchor(--nope top, 7px)'></div>
         </div>"
    ));
    let r = eval(
        &mut page,
        &format!("{RECT} ['t1', 't2', 't3', 't4'].map(rect).join(', ')"),
    );
    assert_eq!(
        r, "110 60 10 10, 40 30 10 10, 80 0 60 10, 55 7 10 10",
        "anchor() insets, anchor-size(), a percentage, calc() and a fallback"
    );
}

#[test]
fn position_area_is_the_containing_block() {
    let (_net, mut page) = page_with(&format!(
        "{STYLE}<div id=cb><div id=a></div>
         <div id=t1 class=t style='position-anchor: --a; position-area: bottom'></div>
         <div id=t2 class=t style='position-anchor: --a; position-area: top left'></div>
         <div id=t3 class=t style='position-anchor: --a; position-area: span-right center'></div>
         </div>"
    ));
    let r = eval(
        &mut page,
        &format!("{RECT} ['t1', 't2', 't3'].map(rect).join(', ')"),
    );
    // below and centered on the anchor; above-left, against it; from the anchor's left edge
    // rightward, vertically centered on it
    assert_eq!(r, "75 60 10 10, 40 30 10 10, 50 45 10 10");
}

#[test]
fn anchor_center_centers_on_the_anchor() {
    let (_net, mut page) = page_with(&format!(
        "{STYLE}<div id=cb><div id=a></div>
         <div id=t1 class=t style='position-anchor: --a; justify-self: anchor-center;
              top: anchor(bottom)'></div>
         </div>"
    ));
    let r = eval(&mut page, &format!("{RECT} rect('t1')"));
    assert_eq!(r, "75 60 10 10");
}

#[test]
fn an_anchor_later_in_tree_order_and_positioned_is_not_acceptable() {
    // §2.3: an absolutely positioned anchor after the box in tree order is laid out after it.
    let (_net, mut page) = page_with(&format!(
        "{STYLE}<div id=cb>
         <div id=t1 class=t style='left: anchor(--b left, 3px); top: 0'></div>
         <div id=b style='position: absolute; left: 90px; top: 0; width: 5px; height: 5px;
              anchor-name: --b'></div>
         <div id=t2 class=t style='left: anchor(--b left, 3px); top: 0'></div>
         </div>"
    ));
    let r = eval(
        &mut page,
        &format!("{RECT} ['t1', 't2'].map(rect).join(', ')"),
    );
    assert_eq!(r, "3 0 10 10, 90 0 10 10");
}

#[test]
fn the_first_position_option_that_fits_is_used() {
    // §6.5.2: the box overflows its containing block to the right; `--left` fits; the option's
    // rule changing (and not the box's own style) changes where it goes.
    let (_net, mut page) = page_with(
        "<!doctype html><style>
            body { margin: 0 }
            #cb { position: relative; width: 300px; height: 200px }
            #a { position: absolute; left: 200px; top: 40px; width: 60px; height: 20px;
                 anchor-name: --a }
            #t { position: absolute; width: 80px; height: 10px; position-anchor: --a;
                 left: anchor(right); top: anchor(top);
                 position-try-fallbacks: --nowhere, --left }
         </style>
         <style id=rules>@position-try --left { left: auto; right: anchor(left) }</style>
         <div id=cb><div id=a></div><div id=t></div></div>",
    );
    let r = eval(
        &mut page,
        &format!(
            "{RECT} const before = rect('t');
             document.getElementById('rules').textContent =
                 '@position-try --left {{ left: auto; right: anchor(left); margin-right: 10px }}';
             [before, rect('t')].join(', ')"
        ),
    );
    assert_eq!(r, "120 40 80 10, 110 40 80 10");
}

#[test]
fn a_popover_is_anchored_to_its_invoker() {
    let (_net, mut page) = page_with(
        "<!doctype html><style>
            body { margin: 0 }
            button { position: absolute; left: 100px; top: 50px; width: 40px; height: 20px;
                     margin: 0; padding: 0; border: 0 }
            [popover] { margin: 0; padding: 0; border: 0; width: 30px; height: 10px;
                        position-anchor: auto; top: anchor(bottom); left: anchor(left) }
         </style>
         <button id=b popovertarget=p>open</button><div id=p popover></div>",
    );
    let r = eval(
        &mut page,
        &format!(
            "{RECT} document.getElementById('p').showPopover({{ source: document.getElementById('b') }});
             rect('p')"
        ),
    );
    assert_eq!(r, "100 70 30 10");
}

/// §3.3: a box anchored to an element in a scroll container it is outside of moves with the anchor
/// as the container scrolls (its default scroll shift), in the axes its insets refer to the anchor
/// in; and position fallback takes the moved box.
#[test]
fn anchored_box_follows_its_anchor_through_scrolling() {
    let (_net, mut page) = page_with(
        "<!doctype html><style>
            body { margin: 0 }
            #cb { position: relative; width: 300px; height: 300px }
            #s { overflow: scroll; width: 200px; height: 100px; scrollbar-width: none }
            #a { margin-top: 50px; margin-left: 20px; width: 30px; height: 20px; anchor-name: --a }
            #pad { width: 400px; height: 400px }
            .t { position: absolute; width: 10px; height: 10px; position-anchor: --a }
            #t1 { top: anchor(bottom); left: anchor(right) }
            #t2 { top: anchor(bottom); left: 5px }
            #t3 { bottom: anchor(top); left: 0; position-try-fallbacks: flip-block }
         </style><div id=cb><div id=s><div id=a></div><div id=pad></div></div>
         <div id=t1 class=t></div><div id=t2 class=t></div><div id=t3 class=t></div></div>",
    );
    let before = eval(
        &mut page,
        &format!("{RECT} [rect('t1'), rect('t2'), rect('t3')].join()"),
    );
    assert_eq!(before, "50 70 10 10,5 70 10 10,0 40 10 10");
    let after = eval(
        &mut page,
        "const s = document.getElementById('s'); s.scrollTop = 45; s.scrollLeft = 15;\
         [rect('a'), rect('t1'), rect('t2'), rect('t3')].join()",
    );
    // (t2 follows only vertically; t3 no longer fits above the anchor at y 5 and flips below it)
    assert_eq!(after, "5 5 30 20,35 25 10 10,5 25 10 10,0 25 10 10");
}

/// §3.3: an `anchor()` inset lets the box compensate for scroll in its axis only when its target
/// has the same nearest scroll container as the default anchor box: the top here refers to the
/// scroller itself, which the scroller's scrolling does not move, so the box stays put vertically.
#[test]
fn an_inset_on_another_scrolling_context_does_not_follow_the_scroll() {
    let (_net, mut page) = page_with(
        "<!doctype html><style>
            body { margin: 0 }
            #s { position: relative; overflow: scroll; width: 150px; height: 150px;
                 scrollbar-width: none; anchor-name: --s }
            #pad { width: 400px; height: 400px }
            #a { position: absolute; top: 50px; left: 50px; width: 50px; height: 50px;
                 anchor-name: --a }
            #t { position: fixed; width: 50px; height: 50px; position-anchor: --a;
                 left: anchor(left); top: anchor(--s bottom) }
         </style><div id=s><div id=pad></div><div id=a></div></div><div id=t></div>",
    );
    let before = eval(&mut page, &format!("{RECT} rect('t')"));
    assert_eq!(before, "50 150 50 50");
    let after = eval(
        &mut page,
        "const s = document.getElementById('s'); s.scrollLeft = 50; s.scrollTop = 50; rect('t')",
    );
    assert_eq!(after, "0 150 50 50");
}

/// §3.3: the default scroll shift moves the box after layout, like a transform, but is no part of
/// the scrollable overflow of the scroll container the box is in: scrolling the anchor's own
/// scroller leaves the outer one's scroll height alone.
#[test]
fn the_scroll_shift_is_not_scrollable_overflow() {
    let (_net, mut page) = page_with(
        "<!doctype html><style>
            body { margin: 0 }
            #s1 { position: relative; overflow: scroll; width: 200px; height: 200px }
            #s2 { overflow: scroll; width: 100px; height: 100px }
            #a { anchor-name: --a; height: 20px }
            #p { position: absolute; position-anchor: --a; left: anchor(left); top: anchor(bottom);
                 width: 100px; height: 100px }
         </style><div id=s1><div style='height: 100px'></div>
         <div id=s2><div style='height: 230px'></div><div id=a></div><div style='height: 230px'></div></div>
         <div style='height: 100px'></div><div id=p></div></div>",
    );
    let heights = eval(
        &mut page,
        "const s1 = document.getElementById('s1'), s2 = document.getElementById('s2');\
         const h = []; for (const y of [50, 250, 0]) { s2.scrollTop = y; h.push(s1.scrollHeight); }\
         h.join()",
    );
    assert_eq!(heights, "450,450,450");
}

/// §3.3: an element that begins generating boxes takes its anchors where their scroll containers
/// are scrolled to now (its remembered scroll offsets), so `position-area` is sized by the
/// anchor's scrolled position at once; the offsets are remembered at the next anchor
/// recalculation point (once per frame), and the box follows the anchor from there.
#[test]
fn a_box_shown_after_scrolling_takes_the_scroll_offsets_of_then() {
    let (_net, mut page) = page_with(
        "<!doctype html><style>
            body { margin: 0 }
            #e { position: absolute; position-anchor: --a; position-area: top left;
                 width: 50%; height: 50%; display: none }
         </style><div style='position: relative; width: 500px; height: 500px'>
         <div id=s style='overflow: hidden; width: 500px; height: 500px'>
         <div style='width: 1000px; height: 1000px'><div style='height: 200px'></div>
         <div style='anchor-name: --a; margin-left: 200px; width: 100px; height: 100px'></div>
         </div></div><div id=e></div></div>",
    );
    let offsets = "const e = document.getElementById('e'); \
                   const at = () => [e.offsetLeft, e.offsetTop, e.offsetWidth, e.offsetHeight].join(' ');";
    let shown = eval(
        &mut page,
        &format!(
            "{offsets} document.getElementById('s').scrollTo(40, 60); e.style.display = 'block'; at()"
        ),
    );
    // (the area above and left of the anchor at 160,140: 80x70 at 80,70)
    assert_eq!(shown, "80 70 80 70");
    assert!(page.run_until_settled(Duration::from_secs(60)), "settles");
    // Scrolled back after the offsets were remembered: laid out as before, moved by the shift.
    let back = eval(
        &mut page,
        "document.getElementById('s').scrollTo(0, 0); at()",
    );
    assert_eq!(back, "120 130 80 70");
}

/// §2.2 `anchor-scope`: a name an element scopes is found only by boxes in its subtree, so each
/// item's box takes the item's own anchor instead of the last one in tree order; `all` scopes
/// every name, and a box outside every scope finds none.
#[test]
fn anchor_scope_limits_names_to_the_subtree() {
    let (_net, mut page) = page_with(
        "<!doctype html><style>
            body { margin: 0 }
            #cb { position: relative }
            .item { height: 50px }
            .a { width: 20px; height: 10px; anchor-name: --a }
            .t { position: absolute; width: 5px; height: 5px; top: anchor(--a bottom, 999px) }
            #i1 { anchor-scope: --a }
            #i2 { anchor-scope: all }
         </style><div id=cb>
         <div class=item id=i1><div class=a></div><div class=t id=t1></div></div>
         <div class=item id=i2><div class=a></div><div class=t id=t2></div></div>
         <div class=t id=t3></div></div>",
    );
    let r = eval(
        &mut page,
        &format!("{RECT} [rect('t1'), rect('t2'), rect('t3')].join()"),
    );
    assert_eq!(r, "0 10 5 5,0 60 5 5,0 999 5 5");
}
