// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! `mix-blend-mode` on boxes (Compositing and Blending 1 §3.1): the element's group, its opacity
//! applied, blended with what is painted under it, the canvas included.

use std::sync::Arc;
use std::time::Duration;

use snowlark_net::{NetConfig, NetThread, Url};
use snowlark_paint::{Color, Pixmap, Point, Size, TextEngine};
use snowlark_render::Renderer;
use snowlark_style::DeviceConfig;

const VIEWPORT: Size = Size {
    width: 120.0,
    height: 100.0,
};

fn pixels(body: &str) -> Pixmap {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let html = format!(
        "<!DOCTYPE html><style>body {{ margin: 0 }} div {{ position: absolute }}</style>{body}"
    );
    let mut r = Renderer::new(
        net.client(),
        Arc::new(TextEngine::new().unwrap()),
        DeviceConfig {
            viewport: (VIEWPORT.width, VIEWPORT.height),
            scripting: false,
            ..Default::default()
        },
    );
    let url = Url::parse("about:blank").unwrap();
    r.load_html(html.as_bytes(), &url, None);
    r.restyle();
    assert!(r.render_until_settled(Duration::from_secs(20)).complete);
    r.layout(VIEWPORT).unwrap();
    r.paint(VIEWPORT, Point::ZERO);
    r.rasterize(VIEWPORT, Point::ZERO, 1.0).unwrap()
}

#[track_caller]
fn assert_pixel(px: &Pixmap, x: u32, y: u32, want: Color) {
    let got = px.pixel(x, y);
    let d = |x: u8, y: u8| (x as i32 - y as i32).abs() <= 2;
    assert!(
        d(got.r, want.r) && d(got.g, want.g) && d(got.b, want.b) && d(got.a, want.a),
        "({x}, {y}) is {got:?}, want {want:?}"
    );
}

#[test]
fn a_box_blends_with_what_is_under_it() {
    let px = pixels(
        "<div style='left:0; top:0; width:60px; height:50px; background:red'></div>
         <div style='left:30px; top:0; width:60px; height:50px; background:#808080;
                     mix-blend-mode:multiply'></div>
         <div style='left:0; top:50px; width:120px; height:50px; background:yellow'></div>
         <div style='left:0; top:50px; width:60px; height:50px; background:white; opacity:0.5;
                     mix-blend-mode:difference'></div>",
    );
    assert_pixel(&px, 10, 20, Color::rgb(255, 0, 0));
    assert_pixel(&px, 45, 20, Color::rgb(128, 0, 0));
    // (over the white canvas)
    assert_pixel(&px, 75, 20, Color::rgb(128, 128, 128));
    // (the difference, blue, at half opacity over yellow)
    assert_pixel(&px, 30, 75, Color::rgb(128, 128, 128));
    assert_pixel(&px, 90, 75, Color::rgb(255, 255, 0));
}
