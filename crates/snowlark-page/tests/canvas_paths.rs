// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! HTML §4.12.5.1.14, building paths: `roundRect()` takes one to four radii, each a number or
//! an `{x, y}` point, assigned to the corners as `border-radius` assigns them; radii that would
//! overlap on an edge are scaled down together, and a negative width or height flips the
//! rectangle.

use std::time::Duration;

use snowlark_net::{NetConfig, NetThread};
use snowlark_page::{Page, PageOptions, RenderSetup};

fn page(net: &NetThread, html: &str) -> Page {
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

/// Fills a red 100x50 canvas, then `roundRect(<args>)` in green, and reads back whether each
/// probe point is green (`g`) or red (`r`).
fn round_rect(page: &mut Page, args: &str, probes: &[(u32, u32)]) -> String {
    let probes: Vec<String> = probes.iter().map(|(x, y)| format!("[{x},{y}]")).collect();
    eval(
        page,
        &format!(
            "(() => {{
                const ctx = c.getContext('2d');
                ctx.reset();
                ctx.fillStyle = '#f00';
                ctx.fillRect(0, 0, 100, 50);
                ctx.fillStyle = '#0f0';
                ctx.beginPath();
                ctx.roundRect({args});
                ctx.fill();
                return [{}].map(([x, y]) => {{
                    const d = ctx.getImageData(x, y, 1, 1).data;
                    return d[1] > 200 && d[0] < 50 ? 'g' : d[0] > 200 && d[1] < 50 ? 'r' : '?';
                }}).join('');
            }})()",
            probes.join(",")
        ),
    )
}

const CANVAS: &str = "<!doctype html><canvas id=c width=100 height=50></canvas>";

#[test]
fn each_corner_takes_its_own_radius() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = page(&net, CANVAS);
    // Two radii: upper left and lower right 20, upper right and lower left 0.
    let corners = [(1, 1), (98, 1), (98, 48), (1, 48)];
    assert_eq!(
        round_rect(&mut page, "0, 0, 100, 50, [20, 0]", &corners),
        "rgrg"
    );
    // Three: upper left, then upper right and lower left, then lower right.
    assert_eq!(
        round_rect(&mut page, "0, 0, 100, 50, [0, 20, 0]", &corners),
        "grgr"
    );
    // Four, in border-radius order.
    assert_eq!(
        round_rect(&mut page, "0, 0, 100, 50, [0, 0, 20, 0]", &corners),
        "ggrg"
    );
    // One point radius: an ellipse 40 wide and 5 high at each corner.
    assert_eq!(
        round_rect(
            &mut page,
            "0, 0, 100, 50, {x: 40, y: 5}",
            &[(3, 0), (1, 10), (50, 1)]
        ),
        "rgg"
    );
}

#[test]
fn a_negative_width_flips_the_corners() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = page(&net, CANVAS);
    // The upper-left radius is drawn at the upper right of a rectangle drawn leftwards.
    assert_eq!(
        round_rect(
            &mut page,
            "100, 0, -100, 50, [20, 0, 0, 0]",
            &[(1, 1), (98, 1)]
        ),
        "gr"
    );
    // A negative height: the upper-left radius at the lower left.
    assert_eq!(
        round_rect(
            &mut page,
            "0, 50, 100, -50, [20, 0, 0, 0]",
            &[(1, 1), (1, 48)]
        ),
        "gr"
    );
}

#[test]
fn overlapping_radii_scale_down_together() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = page(&net, CANVAS);
    // Upper left 100 and upper right 0 on a 100x50 box: the left edge (100 + 0 over 50) scales
    // every radius by a half, so the upper left is a quarter circle of radius 50: (2, 2) is
    // outside it, (20, 20) inside, and the upper right stays square.
    assert_eq!(
        round_rect(
            &mut page,
            "0, 0, 100, 50, [100, 0, 0, 0]",
            &[(2, 2), (20, 20), (98, 1)]
        ),
        "rgg"
    );
}

#[test]
fn radii_lists_and_values_are_checked() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = page(&net, CANVAS);
    let r = eval(
        &mut page,
        "(() => {
            const ctx = c.getContext('2d');
            const out = [];
            for (const radii of [[], [0, 0, 0, 0, 0], [1, -1], [{x: 1, y: -1}], -1]) {
                try { ctx.roundRect(0, 0, 10, 10, radii); out.push('none'); }
                catch (e) { out.push(e.name); }
            }
            // A non-finite radius ends the call before a later negative one is seen.
            try { ctx.roundRect(0, 0, 10, 10, [NaN, -1]); out.push('none'); }
            catch (e) { out.push(e.name); }
            return out.join();
        })()",
    );
    assert_eq!(
        r,
        "RangeError,RangeError,RangeError,RangeError,RangeError,none"
    );
}
