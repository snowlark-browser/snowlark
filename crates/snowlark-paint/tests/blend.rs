// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Blend groups (Compositing and Blending 1 §5) rastered headless and on GPU tiles: the group's
//! content blended with what is under it, the canvas included, and only with what is painted
//! since the nearest enclosing group, which isolates it (§3.2).

use snowlark_paint::*;

const W: u32 = 120;
const H: u32 = 120;
const RED: Color = Color::rgb(255, 0, 0);
const BLUE: Color = Color::rgb(0, 0, 255);
const YELLOW: Color = Color::rgb(255, 255, 0);
const GRAY: Color = Color::rgb(128, 128, 128);

fn close(a: Color, b: Color, tolerance: i32) -> bool {
    (a.r as i32 - b.r as i32).abs() <= tolerance
        && (a.g as i32 - b.g as i32).abs() <= tolerance
        && (a.b as i32 - b.b as i32).abs() <= tolerance
        && (a.a as i32 - b.a as i32).abs() <= tolerance
}

/// `list` rendered headless and in tiles.
fn render(list: &DisplayList) -> [Pixmap; 2] {
    let text = TextEngine::new().unwrap();
    let images = ImageStore::new();
    let mut headless = HeadlessRenderer::new().unwrap();
    let mut tiles = TileRasterizer::new(Gpu::with_driver(Driver::Warp).unwrap()).unwrap();
    let view = Viewport {
        width: W,
        height: H,
        scale: 1.0,
        background: Color::WHITE,
    };
    let sources = Sources {
        text: &text,
        images: &images,
    };
    let a = headless.render(list, sources, &view).unwrap();
    let frame = tiles.raster(list, sources, &view).unwrap();
    [a, tiles.read_back(&frame).unwrap()]
}

fn check(list: &DisplayList, probes: &[(u32, u32, Color)]) {
    for (what, pm) in ["headless", "tiles"].into_iter().zip(render(list)) {
        for &(x, y, expected) in probes {
            let got = pm.pixel(x, y);
            assert!(
                close(got, expected, 2),
                "{what}: ({x}, {y}) is {got:?}, expected {expected:?}"
            );
        }
    }
}

/// `multiply` over red and blue halves and over the white canvas below them.
#[test]
fn a_blend_group_blends_with_what_is_under_it() {
    let mut b = DisplayListBuilder::new();
    b.fill_rect(Rect::new(0.0, 0.0, 60.0, 60.0), RED);
    b.fill_rect(Rect::new(60.0, 0.0, 60.0, 60.0), BLUE);
    b.push_blend(1, Rect::new(20.0, 20.0, 80.0, 80.0));
    b.fill_rect(Rect::new(20.0, 20.0, 80.0, 80.0), GRAY);
    b.pop_blend();
    let list = b.build();
    check(
        &list,
        &[
            (30, 30, Color::rgb(128, 0, 0)),
            (90, 30, Color::rgb(0, 0, 128)),
            // (over the canvas)
            (50, 90, GRAY),
            // (outside the group)
            (10, 10, RED),
            (110, 10, BLUE),
            (10, 90, Color::WHITE),
        ],
    );
}

/// In an opacity group (at full opacity, as an isolated element's), `difference` reads only what
/// the group painted: white over nothing stays white, over yellow it is blue.
#[test]
fn a_blend_group_in_a_group_blends_with_the_group_only() {
    let mut b = DisplayListBuilder::new();
    b.fill_rect(Rect::new(0.0, 0.0, W as f32, H as f32), RED);
    b.push_opacity(1.0, Rect::new(0.0, 0.0, W as f32, H as f32));
    b.fill_rect(Rect::new(0.0, 0.0, 40.0, H as f32), YELLOW);
    b.push_blend(10, Rect::new(0.0, 40.0, W as f32, 40.0));
    b.fill_rect(Rect::new(0.0, 40.0, W as f32, 40.0), Color::WHITE);
    b.pop_blend();
    b.pop_opacity();
    let list = b.build();
    check(
        &list,
        &[
            (20, 60, BLUE),
            (80, 60, Color::WHITE),
            (20, 20, YELLOW),
            (80, 20, RED),
        ],
    );
}
