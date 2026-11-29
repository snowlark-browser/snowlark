// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! HTML §4.12.5.1.6 and §4.12.5.1.7: the colours of `fillStyle`, `strokeStyle`, `shadowColor` and
//! `addColorStop` are CSS `<color>` values (CSS Color 4 and 5), `currentcolor` the canvas element's
//! `color` when the value is set (opaque black with no element in a document, on an
//! `OffscreenCanvas` and for a gradient's colour stop).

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

const PX: &str = "
    function px(ctx) { return Array.from(ctx.getImageData(0, 0, 1, 1).data).join(); }
";

#[test]
fn modern_colour_syntax_sets_and_draws() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = page(
        &net,
        "<!doctype html><canvas id=c width=4 height=4></canvas>",
    );
    let r = eval(
        &mut page,
        &format!(
            "{PX}
            const ctx = c.getContext('2d');
            const out = [];
            for (const s of ['rgb(255 231 184 / .21)', 'hsl(120deg 100% 50%)', 'hwb(240 0% 0%)',
                             'color(srgb 0 1 0)', 'color-mix(in srgb, red, blue)', 'lab(50 20 30)',
                             'rgb(from red g r b)']) {{
                ctx.fillStyle = '#123456';
                ctx.fillStyle = s;
                out.push(ctx.fillStyle);
            }}
            ctx.strokeStyle = 'oklch(0.5 0.1 120 / 0.5)'; out.push(ctx.strokeStyle);
            ctx.shadowColor = 'rgb(0 0 255 / 50%)'; out.push(ctx.shadowColor);
            // The colour is drawn.
            ctx.fillStyle = 'rgb(0 255 0)'; ctx.fillRect(0, 0, 4, 4); out.push(px(ctx));
            // A gradient's colour stop takes the modern syntax (it used to throw a SyntaxError).
            const g = ctx.createLinearGradient(0, 0, 4, 0);
            g.addColorStop(0, 'rgb(255 0 0 / 1)'); g.addColorStop(1, 'rgb(255 0 0)');
            ctx.fillStyle = g; ctx.fillRect(0, 0, 4, 4); out.push(px(ctx));
            try {{ g.addColorStop(0, 'rgb(1 2)'); out.push('no throw'); }} catch (e) {{ out.push(e.name); }}
            out.join('|')"
        ),
    );
    assert_eq!(
        r,
        "rgba(255, 231, 184, 0.21)|#00ff00|#0000ff|color(srgb 0 1 0)|color(srgb 0.5 0 0.5)|\
         lab(50 20 30)|color(srgb 0 1 0)|oklch(0.5 0.1 120 / 0.5)|rgba(0, 0, 255, 0.5)|\
         0,255,0,255|255,0,0,255|SyntaxError"
    );
}

#[test]
fn currentcolor_is_the_canvas_elements_color_when_set() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = page(
        &net,
        "<!doctype html><style>canvas { color: rgb(0 128 0) }</style>\
         <canvas id=c width=4 height=4></canvas>",
    );
    let r = eval(
        &mut page,
        "const ctx = c.getContext('2d');
         const out = [];
         ctx.fillStyle = 'currentColor'; out.push(ctx.fillStyle);
         // computed when set, not when painted
         c.style.color = '#00f'; out.push(ctx.fillStyle);
         // setting the same string again computes it again
         ctx.fillStyle = 'currentColor'; out.push(ctx.fillStyle);
         ctx.strokeStyle = 'color-mix(in srgb, black, currentcolor)'; out.push(ctx.strokeStyle);
         ctx.shadowColor = 'currentcolor'; out.push(ctx.shadowColor);
         // an element not in a document: opaque black
         const lone = document.createElement('canvas').getContext('2d');
         lone.canvas.style.color = '#f00';
         lone.fillStyle = 'currentcolor'; out.push(lone.fillStyle);
         // an OffscreenCanvas has no element
         const off = new OffscreenCanvas(1, 1).getContext('2d');
         off.fillStyle = 'currentcolor'; out.push(off.fillStyle);
         off.fillStyle = '#0f0'; off.fillStyle = 'rgb(calc(255 * 1em / 1px) 0 0)'; out.push(off.fillStyle);
         out.join('|')",
    );
    assert_eq!(
        r,
        "#008000|#008000|#0000ff|color(srgb 0 0 0.5)|#0000ff|#000000|#000000|#00ff00"
    );
}
