// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! CSS Masking 1 §7.4 `mask-origin` and §7.5 `mask-clip`: the SVG boxes (for a CSS box
//! `fill-box` is the content box, `stroke-box` and `view-box` the border box), `no-clip` (the layer
//! masks the element's overflow too), and the legacy `border`, `padding` and `content` of the
//! `-webkit-` spellings.

use std::time::Duration;

use snowlark_net::{NetConfig, NetThread};
use snowlark_page::{Page, PageOptions, RenderSetup};
use snowlark_paint::{Color, Point, Size};

fn rendered(net: &NetThread, html: &str) -> Page {
    let mut page = Page::new(PageOptions {
        net: Some(net.client()),
        viewport: (400, 200),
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

fn pixels(page: &mut Page, points: &[(u32, u32)]) -> Vec<Color> {
    page.engine()
        .with_renderer(|r, _| {
            let pm = r
                .rasterize(Size::new(400.0, 200.0), Point::ZERO, 1.0)
                .unwrap();
            points.iter().map(|&(x, y)| pm.pixel(x, y)).collect()
        })
        .unwrap()
}

fn close(a: Color, b: Color) -> bool {
    (a.r as i32 - b.r as i32).abs() <= 2
        && (a.g as i32 - b.g as i32).abs() <= 2
        && (a.b as i32 - b.b as i32).abs() <= 2
}

#[test]
fn the_mask_boxes_parse_and_serialize() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = rendered(
        &net,
        "<!doctype html><div id=a style='-webkit-mask-clip: border, padding, text-not;\
         -webkit-mask-clip: border, padding; -webkit-mask-origin: content'></div>\
         <div id=b style='mask: none border-box no-clip'></div>",
    );
    assert_eq!(
        eval(
            &mut page,
            "[CSS.supports('mask-clip', 'no-clip'), CSS.supports('mask-clip', 'fill-box'), \
              CSS.supports('mask-clip', 'stroke-box, view-box'), \
              CSS.supports('mask-origin', 'view-box'), \
              CSS.supports('background-clip', 'no-clip'), \
              CSS.supports('background-origin', 'fill-box'), \
              CSS.supports('-webkit-mask-clip', 'padding'), \
              CSS.supports('-webkit-mask-origin', 'content'), \
              CSS.supports('-webkit-mask-origin', 'no-clip'), \
              CSS.supports('mask-clip', 'padding'), \
              CSS.supports('mask', 'no-clip')].join()"
        ),
        "true,true,true,true,false,false,true,true,false,false,true"
    );
    assert_eq!(
        eval(
            &mut page,
            "[getComputedStyle(a).maskClip, getComputedStyle(a).maskOrigin, b.style.mask, \
              getComputedStyle(b).maskClip].join('|')"
        ),
        "border-box, padding-box|content-box|no-clip|no-clip"
    );
}

/// A 20 px box masked by an opaque layer, with a child 60 px wide that overflows it. With
/// `no-clip` the overflow shows; with the initial `border-box` it does not; `fill-box` clips to the
/// content box (the padding is masked away) and `stroke-box` to the border box.
#[test]
fn no_clip_masks_the_overflow_and_the_svg_boxes_name_css_boxes() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = rendered(
        &net,
        "<!doctype html><style>body { margin: 0; background: white }\
         div.m { position: absolute; top: 40px; width: 20px; height: 20px; padding: 10px;\
                 background: red; mask-image: linear-gradient(#000 0 0) }\
         div.m > div { width: 80px; height: 10px; background: red }\
         #a { left: 0; mask-clip: no-clip }\
         #b { left: 100px }\
         #c { left: 200px; mask-clip: fill-box }\
         #d { left: 300px; mask-clip: stroke-box }</style>\
         <div class=m id=a><div></div></div><div class=m id=b><div></div></div>\
         <div class=m id=c></div><div class=m id=d></div>",
    );
    let red = Color::rgb(255, 0, 0);
    let white = Color::rgb(255, 255, 255);
    // (the children's overflow at x + 70, y 55; then #c and #d: their padding at y 45, their
    // content at y 60)
    let px = pixels(
        &mut page,
        &[(70, 55), (170, 55), (205, 45), (220, 60), (305, 45)],
    );
    let want = [red, white, white, red, red];
    for (i, (got, want)) in px.iter().zip(want).enumerate() {
        assert!(close(*got, want), "point {i}: {got:?}, want {want:?}");
    }
}
