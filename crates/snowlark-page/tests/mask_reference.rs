// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! CSS Masking 1 §7.1: `mask-image: url(#id)` naming an SVG `mask` element masks a CSS box by the
//! mask's content, in a user space whose origin is the border box's corner, by luminance or alpha
//! as the element's `mask-type` or the layer's `mask-mode` says; it follows the `mask` as it
//! changes.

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

fn check(px: &[Color], want: &[Color]) {
    for (i, (got, want)) in px.iter().zip(want).enumerate() {
        assert!(close(*got, *want), "point {i}: {got:?}, want {want:?}");
    }
}

const STYLE: &str = "<style>body { margin: 0; background: white }\
     div { position: absolute; top: 0; width: 100px; height: 100px; background: red }</style>";

/// Three boxes: masked by a white rectangle at 25..75 of its user space (the box's own corner is
/// the origin); by a black one (luminance 0: nothing shows); by the black one with `mask-mode:
/// alpha` (opaque: the rectangle shows).
#[test]
fn a_mask_element_masks_a_css_box_in_its_user_space() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = rendered(
        &net,
        &format!(
            "<!doctype html>{STYLE}\
             <div style='left: 0; mask-image: url(#white)'></div>\
             <div style='left: 120px; mask-image: url(#black)'></div>\
             <div style='left: 240px; mask: url(#black) alpha'></div>\
             <svg width=0 height=0><mask id=white><rect x=25 y=25 width=50 height=50 fill=white />\
             </mask><mask id=black><rect x=25 y=25 width=50 height=50 /></mask></svg>"
        ),
    );
    let red = Color::rgb(255, 0, 0);
    let white = Color::rgb(255, 255, 255);
    let px = pixels(
        &mut page,
        &[(50, 50), (10, 10), (170, 50), (290, 50), (250, 10)],
    );
    check(&px, &[red, white, white, red, white]);
}

/// The mask's own `mask-type: alpha` (from a style sheet) is taken under `mask-mode:
/// match-source`; the mask follows its content when script changes it.
#[test]
fn the_mask_type_counts_and_changes_to_the_mask_are_followed() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = rendered(
        &net,
        &format!(
            "<!doctype html>{STYLE}<style>#black {{ mask-type: alpha }}</style>\
             <div style='left: 0; mask-image: url(#black)'></div>\
             <svg width=0 height=0><mask id=black><rect id=r x=0 y=0 width=50 height=50 />\
             </mask></svg>"
        ),
    );
    let red = Color::rgb(255, 0, 0);
    let white = Color::rgb(255, 255, 255);
    check(&pixels(&mut page, &[(25, 25), (75, 75)]), &[red, white]);
    page.eval(
        "r.setAttribute('x', '50'); r.setAttribute('y', '50')",
        "t.js",
    )
    .unwrap();
    assert!(page.run_until_settled(Duration::from_secs(60)), "settles");
    check(&pixels(&mut page, &[(25, 25), (75, 75)]), &[white, red]);
}
