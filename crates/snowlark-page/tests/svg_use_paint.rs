// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! `use` elements in inline SVG painted as paint operations (SVG 2 §5.6): the instance in the
//! element's shadow tree, which the page builds, drawn where the `use` element places it and styled
//! as it inherits from it.

use std::time::Duration;

use snowlark_net::{NetConfig, NetThread};
use snowlark_page::{Page, PageOptions, RenderSetup};

fn rendered(net: &NetThread, body: &str) -> Page {
    let mut page = Page::new(PageOptions {
        net: Some(net.client()),
        viewport: (800, 600),
        render: Some(RenderSetup::new().unwrap()),
        ..Default::default()
    });
    let html = format!(
        "<!doctype html><style>body {{ margin: 0 }} svg {{ display: block }}</style>{body}"
    );
    page.load_html(&html, &url::Url::parse("http://example.test/").unwrap());
    assert!(page.run_until_settled(Duration::from_secs(60)), "settles");
    page
}

/// The svgs drawn as images instead of being recorded (their reasons), and the colors at `points`.
fn paint(page: &mut Page, points: &[(u32, u32)]) -> (Vec<&'static str>, Vec<(u8, u8, u8)>) {
    page.update_the_rendering();
    page.engine()
        .with_renderer(|r, _| {
            let px = r
                .rasterize(
                    snowlark_paint::Size::new(200.0, 100.0),
                    snowlark_paint::Point::ZERO,
                    1.0,
                )
                .unwrap();
            let colors = points
                .iter()
                .map(|&(x, y)| {
                    let c = px.pixel(x, y);
                    (c.r, c.g, c.b)
                })
                .collect();
            (r.inline_svg_fallbacks(), colors)
        })
        .unwrap()
}

const RED: (u8, u8, u8) = (255, 0, 0);
const GREEN: (u8, u8, u8) = (0, 128, 0);
const BLUE: (u8, u8, u8) = (0, 0, 255);
const WHITE: (u8, u8, u8) = (255, 255, 255);

#[test]
fn uses_are_recorded_where_they_place_their_instance() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = rendered(
        &net,
        "<svg width=200 height=100>
           <defs>
             <rect id=r width=20 height=20 />
             <symbol id=s viewBox='0 0 10 10'><rect width=10 height=10 fill=blue /></symbol>
             <svg id=v viewBox='0 0 2 1'><rect width=1 height=1 fill=green /><rect x=1 width=1 height=1 fill=red /></svg>
           </defs>
           <use href='#r' x=5 y=5 fill=green />
           <use href='#s' x=40 y=5 width=30 height=30 />
           <use href='#v' x=80 y=5 width=60 height=30 />
           <use href='#r' x=10 y=40 transform='translate(150 0)' fill=blue />
         </svg>",
    );
    let (fallbacks, colors) = paint(
        &mut page,
        &[
            // the rect, its fill inherited from the `use`
            (15, 15),
            (27, 15),
            // the symbol, sized 30 by 30 by the `use`
            (42, 7),
            (68, 33),
            (72, 20),
            // the svg, sized 60 by 30: green then red halves
            (95, 20),
            (125, 20),
            // under the `use` element's transform, after its x and y
            (165, 50),
            (155, 50),
        ],
    );
    assert_eq!(fallbacks, Vec::<&str>::new());
    assert_eq!(
        colors,
        [GREEN, WHITE, BLUE, BLUE, WHITE, GREEN, RED, BLUE, WHITE]
    );
}

/// `context-fill` and `context-stroke` in a `use` element's instance are its fill and stroke
/// (SVG 2 §13.3).
#[test]
fn context_paint_in_a_use_is_the_use_elements_paint() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = rendered(
        &net,
        "<svg width=200 height=100>
           <defs><rect id=r width=30 height=30 style='fill: context-stroke; stroke: context-fill; stroke-width: 10px' /></defs>
           <g style='fill: blue; stroke: green'><use href='#r' x=10 y=10 /></g>
           <use href='#r' x=70 y=10 style='fill: red; stroke: none' />
         </svg>",
    );
    let (fallbacks, colors) = paint(&mut page, &[(25, 25), (11, 25), (85, 25), (71, 25)]);
    assert_eq!(fallbacks, Vec::<&str>::new());
    // (the fill is the `use` element's stroke and the stroke its fill; a stroke of none makes a
    // fill of none)
    assert_eq!(colors, [GREEN, BLUE, WHITE, RED]);
}
