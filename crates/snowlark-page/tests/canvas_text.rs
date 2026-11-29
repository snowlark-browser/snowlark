// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! HTML §4.12.5.1.5 "Text styles": `font` is the CSS shorthand computed for the canvas element
//! (against 10px sans-serif with none) and read back serialized; `lang`, `letterSpacing`,
//! `wordSpacing`, `fontKerning`, `fontStretch`, `fontVariantCaps` and `textRendering` are drawing
//! state: kept as set, saved and restored, and reset by `reset()`.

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

#[test]
fn font_is_the_computed_shorthand() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = page(
        &net,
        "<!doctype html><canvas id=c style='font-size: 144px'></canvas>",
    );
    let r = eval(
        &mut page,
        "(() => {
            const ctx = c.getContext('2d');
            const out = [];
            for (const f of ['italic 400 12px serif', 'small-caps italic 700 12px/2 Unknown Font, serif',
                             '10px {bogus}', 'inherit', '50% serif', 'larger serif']) {
                ctx.font = f;
                out.push(ctx.font);
            }
            // A canvas in no document: relative to 10px sans-serif.
            const detached = document.createElement('canvas').getContext('2d');
            detached.font = '1000% serif';
            out.push(detached.font);
            // With no element, a value that asks the element about itself is refused.
            const offscreen = new OffscreenCanvas(8, 8).getContext('2d');
            offscreen.font = '17px Arial';
            offscreen.font = 'calc(10px * sibling-index()) serif';
            out.push(offscreen.font);
            return out.join(' | ');
        })()",
    );
    assert_eq!(
        r,
        "italic 12px serif | italic small-caps bold 12px Unknown Font, serif | \
         italic small-caps bold 12px Unknown Font, serif | \
         italic small-caps bold 12px Unknown Font, serif | 72px serif | 172.8px serif | \
         100px serif | 17px Arial"
    );
}

#[test]
fn setting_font_sets_its_stretch_and_caps() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = page(&net, "<!doctype html><canvas id=c></canvas>");
    let r = eval(
        &mut page,
        "(() => {
            const ctx = c.getContext('2d');
            const out = [];
            const read = () => out.push(ctx.fontStretch + ' ' + ctx.fontVariantCaps);
            ctx.fontStretch = 'expanded';
            ctx.fontVariantCaps = 'unicase';
            ctx.font = '31px serif';
            read();
            ctx.font = 'small-caps condensed 10px serif';
            read();
            ctx.fontVariantCaps = 'normal';
            ctx.font = ctx.font;
            read();
            return out.join(', ');
        })()",
    );
    assert_eq!(
        r,
        "normal normal, condensed small-caps, condensed small-caps"
    );
}

#[test]
fn text_styles_are_drawing_state() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = page(&net, "<!doctype html><canvas id=c></canvas>");
    let r = eval(
        &mut page,
        "(() => {
            const ctx = c.getContext('2d');
            const names = ['lang', 'letterSpacing', 'wordSpacing', 'fontKerning', 'fontStretch',
                           'fontVariantCaps', 'textRendering'];
            const read = () => names.map(n => ctx[n]).join(',');
            const out = [read()];
            ctx.lang = 'tr';
            ctx.letterSpacing = '1EX';
            ctx.wordSpacing = '10%';
            ctx.wordSpacing = '3px';
            ctx.fontKerning = 'none';
            ctx.fontStretch = 'condensed';
            ctx.fontStretch = 'Expanded';
            ctx.fontVariantCaps = 'unicase';
            ctx.textRendering = 'optimizeSpeed';
            out.push(read());
            ctx.save();
            ctx.lang = '';
            ctx.letterSpacing = '0px';
            ctx.restore();
            out.push(read());
            ctx.reset();
            out.push(read());
            return out.join(' | ');
        })()",
    );
    assert_eq!(
        r,
        "inherit,0px,0px,auto,normal,normal,auto | \
         tr,1ex,3px,none,condensed,unicase,optimizeSpeed | \
         tr,1ex,3px,none,condensed,unicase,optimizeSpeed | \
         inherit,0px,0px,auto,normal,normal,auto"
    );
}
