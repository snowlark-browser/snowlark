// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Inline SVG recorded as display list paint operations (`snowlark_render::svg_paint`): what is
//! recorded paints the pixels the SVG says, and what is not falls back to the image.

use std::sync::Arc;
use std::time::Duration;

use snowlark_net::{NetConfig, NetThread, Url};
use snowlark_paint::{Color, Item, Pixmap, Point, Size, TextEngine};
use snowlark_render::Renderer;
use snowlark_style::DeviceConfig;

const VIEWPORT: Size = Size {
    width: 120.0,
    height: 100.0,
};

fn render(net: &NetThread, body: &str) -> Renderer {
    let html = format!(
        "<!DOCTYPE html><style>body {{ margin: 0 }} svg {{ display: block }}</style>{body}"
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
    r
}

fn svg_of(r: &Renderer) -> snowlark_dom::NodeId {
    let dom = r.dom().unwrap();
    dom.descendants(r.document().unwrap())
        .find(|&n| dom.element(n).is_some_and(|e| &*e.name().local == "svg"))
        .unwrap()
}

fn pixels(r: &mut Renderer) -> Pixmap {
    r.rasterize(VIEWPORT, Point::ZERO, 1.0).unwrap()
}

fn close(a: Color, b: Color) -> bool {
    let d = |x: u8, y: u8| (x as i32 - y as i32).abs() <= 2;
    d(a.r, b.r) && d(a.g, b.g) && d(a.b, b.b) && d(a.a, b.a)
}

#[track_caller]
fn assert_pixel(px: &Pixmap, x: u32, y: u32, want: Color) {
    let got = px.pixel(x, y);
    assert!(close(got, want), "({x}, {y}) is {got:?}, want {want:?}");
}

const RED: Color = Color::rgb(255, 0, 0);
const GREEN: Color = Color::rgb(0, 128, 0);
const BLUE: Color = Color::rgb(0, 0, 255);
const WHITE: Color = Color::rgb(255, 255, 255);
const BLACK: Color = Color::rgb(0, 0, 0);

#[test]
fn shapes_paint_as_path_items() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut r = render(
        &net,
        "<svg width=120 height=100 viewBox='0 0 60 50'>
           <title>a chart</title><style>.s { stroke: blue }</style>
           <rect x=0 y=0 width=10 height=10 fill=red />
           <g transform='translate(20 0)'><circle cx=5 cy=5 r=5 fill=green /></g>
           <path d='M40 0 h10 v10 h-10 z' fill=none class=s stroke-width=2 />
           <line x1=0 y1=30 x2=60 y2=30 stroke=red stroke-width=4 stroke-dasharray='5 5' />
           <rect x=0 y=40 width=10 height=10 fill=green opacity=0 />
           <rect x=20 y=40 width=10 height=10 fill=green visibility=hidden />
         </svg>",
    );
    let list = r.paint(VIEWPORT, Point::ZERO);
    assert!(
        !list.items.iter().any(|i| matches!(i, Item::Image { .. })),
        "{:?}",
        r.inline_svg_unsupported(svg_of(&r))
    );
    let fills = list
        .items
        .iter()
        .filter(|i| matches!(i, Item::FillPath { .. }))
        .count();
    let strokes = list
        .items
        .iter()
        .filter(|i| matches!(i, Item::StrokePath { .. }))
        .count();
    assert_eq!((fills, strokes), (2, 2));
    assert_eq!(r.stats().svgs_recorded, 1);
    // painted again: the recording is reused
    r.paint(VIEWPORT, Point::ZERO);
    assert_eq!(r.stats().svgs_recorded, 1);
    // (the viewBox doubles everything)
    let px = pixels(&mut r);
    assert_pixel(&px, 10, 10, RED);
    assert_pixel(&px, 50, 10, GREEN);
    assert_pixel(&px, 30, 10, WHITE);
    // the stroke along the square's edge, its inside empty
    assert_pixel(&px, 80, 10, BLUE);
    assert_pixel(&px, 90, 10, WHITE);
    // dashes 10 on, 10 off at this scale
    assert_pixel(&px, 5, 60, RED);
    assert_pixel(&px, 15, 60, WHITE);
    // opacity 0 and hidden paint nothing
    assert_pixel(&px, 10, 90, WHITE);
    assert_pixel(&px, 50, 90, WHITE);
}

/// An inline `svg` is clipped to its content box as a replaced element is: by its `overflow`
/// (`hidden` from the UA style sheet), and not where `overflow: visible` (a line hanging above
/// the box, a circle to its right).
#[test]
fn overflow_visible_draws_outside_the_svg() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let shapes = "<line x1=10 y1=-30 x2=10 y2=10 stroke=red stroke-width=6 />
                  <circle cx=50 cy=10 r=8 fill=blue />";
    for (style, outside) in [("", WHITE), ("overflow: visible", RED)] {
        let mut r = render(
            &net,
            &format!("<svg width=40 height=40 style='margin: 40px 20px; {style}'>{shapes}</svg>"),
        );
        let list = r.paint(VIEWPORT, Point::ZERO);
        assert!(
            !list.items.iter().any(|i| matches!(i, Item::Image { .. })),
            "{:?}",
            r.inline_svg_unsupported(svg_of(&r))
        );
        let px = pixels(&mut r);
        // (inside the box: drawn either way)
        assert_pixel(&px, 30, 45, RED);
        assert_pixel(&px, 30, 20, outside);
        let circle = if outside == RED { BLUE } else { WHITE };
        assert_pixel(&px, 70, 50, circle);
    }
}

/// A dashed stroke scaled by `pathLength` whose color is a `color-mix()` of system colors (the
/// signature on jhey.dev): one dash as long as the path draws all of it.
#[test]
fn a_path_length_dash_with_a_mixed_system_color_draws() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    for color in ["color-mix(in lch, canvasText, canvas 30%)", "black"] {
        let mut r = render(
            &net,
            &format!(
                "<svg width=100 height=100 viewBox='0 0 100 100' fill=none style='color: {color}'>
                   <path pathLength=1 d='M10 50 H90' stroke=currentColor stroke-width=10
                         style='stroke-dasharray: 1.025; stroke-dashoffset: 0' />
                 </svg>"
            ),
        );
        let px = pixels(&mut r);
        for x in [15, 50, 85] {
            assert_like(&px, x, 50, color, |c| c.r < 128 && c.a == 255);
        }
    }
}

#[test]
fn group_opacity_composites_once_and_clip_paths_clip() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut r = render(
        &net,
        "<svg width=120 height=100>
           <defs><clipPath id=c><rect x=0 y=0 width=20 height=100 /></clipPath></defs>
           <g opacity=0.5>
             <rect x=0 y=0 width=30 height=20 fill=blue />
             <rect x=10 y=0 width=30 height=20 fill=blue />
           </g>
           <rect x=0 y=40 width=60 height=20 fill=red clip-path='url(#c)' />
           <rect x=0 y=70 width=60 height=20 fill=blue stroke=red opacity=0.5 />
         </svg>",
    );
    let px = pixels(&mut r);
    assert_eq!(r.inline_svg_unsupported(svg_of(&r)), None);
    assert_eq!(r.stats().svgs_recorded, 1);
    // (the overlap is no darker: the group is composited as one)
    let half = Color::rgb(128, 128, 255);
    assert_pixel(&px, 5, 10, half);
    assert_pixel(&px, 15, 10, half);
    assert_pixel(&px, 35, 10, half);
    assert_pixel(&px, 10, 50, RED);
    assert_pixel(&px, 30, 50, WHITE);
    assert_pixel(&px, 30, 80, half);
}

/// CSS Masking 1 §6: a clip path of any shapes, each under its own transform, through the
/// `clipPath`'s transform (in the user space) and `objectBoundingBox` units; several shapes clip as
/// their union.
#[test]
fn clip_paths_of_any_shapes_clip() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut r = render(
        &net,
        "<svg width=120 height=100>
           <defs>
             <clipPath id=t><rect width=10 height=20 transform='translate(10 0)' /></clipPath>
             <clipPath id=c><circle cx=50 cy=10 r=10 /></clipPath>
             <clipPath id=u><rect x=0 y=40 width=10 height=20 /><g><rect x=10 y=40 width=60 height=20 /></g>
               <rect x=30 y=40 width=10 height=20 /></clipPath>
             <clipPath id=b clipPathUnits=objectBoundingBox transform='translate(20 0)'>
               <rect width=0.25 height=1 /></clipPath>
           </defs>
           <rect x=0 y=0 width=40 height=20 fill=red clip-path='url(#t)' />
           <rect x=40 y=0 width=20 height=20 fill=blue clip-path='url(#c)' />
           <rect x=0 y=40 width=60 height=20 fill=green clip-path='url(#u)' />
           <rect x=60 y=70 width=40 height=20 fill=blue clip-path='url(#b)' />
         </svg>",
    );
    let list = r.paint(VIEWPORT, Point::ZERO);
    assert_eq!(r.inline_svg_unsupported(svg_of(&r)), None);
    assert!(list
        .items
        .iter()
        .any(|i| matches!(i, Item::PushClipPath { .. })));
    assert!(list
        .items
        .iter()
        .any(|i| matches!(i, Item::PushMask { .. })));
    let px = pixels(&mut r);
    // the translated rectangle: x 10 to 20
    assert_pixel(&px, 5, 10, WHITE);
    assert_pixel(&px, 15, 10, RED);
    assert_pixel(&px, 25, 10, WHITE);
    // the circle: its center in, the square's corner out
    assert_pixel(&px, 50, 10, BLUE);
    assert_pixel(&px, 41, 1, WHITE);
    // the union of two rectangles (a `g` in a clip path draws nothing)
    assert_pixel(&px, 5, 50, GREEN);
    assert_pixel(&px, 20, 50, WHITE);
    assert_pixel(&px, 35, 50, GREEN);
    assert_pixel(&px, 50, 50, WHITE);
    // the box's units: 60 + [0, 0.25] × 40, moved 20 in the user space
    assert_pixel(&px, 75, 80, WHITE);
    assert_pixel(&px, 85, 80, BLUE);
    assert_pixel(&px, 95, 80, WHITE);
}

/// CSS Masking 1 §6: a clip path of one rectangle clips antialiased, not snapped to device pixels:
/// under a `viewBox` that scales it by 3, its left edge at x = 33.3 covers a tenth of device pixel
/// 99 and its top edge at y = 10.5 half of row 31, as the same rectangle filled does.
#[test]
fn a_rectangle_clip_path_is_antialiased_at_fractional_edges() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut r = render(
        &net,
        "<svg width=120 height=100 viewBox='0 0 40 100' preserveAspectRatio=none>
           <defs><clipPath id=c><rect x=3.3 y=10.5 width=10 height=20 /></clipPath></defs>
           <rect width=40 height=100 fill=black clip-path='url(#c)' />
           <rect x=23.3 y=10.5 width=10 height=20 fill=black />
         </svg>",
    );
    let px = pixels(&mut r);
    assert_eq!(r.inline_svg_unsupported(svg_of(&r)), None);
    // (the left edges at device x 9.9 and 69.9, the top ones at y 10.5)
    let partial = |c: Color| c.r > 200 && c.r < 250;
    let half = |c: Color| c.r > 100 && c.r < 160;
    assert_like(&px, 9, 20, "a tenth covered", partial);
    assert_like(&px, 69, 20, "a tenth covered", partial);
    assert_like(&px, 20, 10, "half covered", half);
    assert_like(&px, 80, 10, "half covered", half);
    assert_pixel(&px, 10, 20, BLACK);
    assert_pixel(&px, 8, 20, WHITE);
}

#[track_caller]
fn assert_like(px: &Pixmap, x: u32, y: u32, what: &str, like: impl Fn(Color) -> bool) {
    let got = px.pixel(x, y);
    assert!(like(got), "({x}, {y}) is {got:?}, want {what}");
}

/// SVG 2 §14.2: linear and radial gradients paint fills and strokes, in the box's units or the
/// user space, with stops and attributes from the gradient `href` names, and reflected.
#[test]
fn gradients_paint_fills_and_strokes() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut r = render(
        &net,
        "<svg width=120 height=100>
           <linearGradient id=h><stop offset=0 stop-color=red /><stop offset=1 stop-color=blue /></linearGradient>
           <linearGradient id=v href='#h' x2=0 y2=1 />
           <linearGradient id=u gradientUnits=userSpaceOnUse x1=0 x2=10 spreadMethod=reflect href='#h' />
           <radialGradient id=r><stop offset=0 stop-color=white /><stop offset=1 stop-color=green /></radialGradient>
           <rect x=0 y=0 width=40 height=20 fill='url(#h)' />
           <rect x=50 y=0 width=20 height=40 fill='url(#v)' />
           <rect x=0 y=30 width=40 height=10 fill='url(#u)' />
           <rect x=80 y=0 width=40 height=40 fill='url(#r)' />
           <rect x=10 y=60 width=40 height=20 fill=none stroke='url(#h)' stroke-width=10 />
         </svg>",
    );
    let px = pixels(&mut r);
    assert_eq!(r.inline_svg_unsupported(svg_of(&r)), None);
    let red = |c: Color| c.r > 200 && c.b < 60;
    let blue = |c: Color| c.b > 200 && c.r < 60;
    // across the box, red to blue
    assert_like(&px, 1, 10, "red", red);
    assert_like(&px, 20, 10, "purple", |c| {
        (100..156).contains(&c.r) && (100..156).contains(&c.b)
    });
    assert_like(&px, 38, 10, "blue", blue);
    // down the box, with the stops of #h
    assert_like(&px, 60, 1, "red", red);
    assert_like(&px, 60, 38, "blue", blue);
    // 10 user units, then mirrored
    assert_like(&px, 9, 35, "blue", blue);
    assert_like(&px, 19, 35, "red", red);
    assert_like(&px, 29, 35, "blue", blue);
    // white at the center, green beyond the circle
    assert_like(&px, 100, 20, "white", |c| {
        c.r > 230 && c.g > 230 && c.b > 230
    });
    assert_like(&px, 81, 1, "green", |c| close(c, GREEN));
    // the stroke over the path's box: red at its left side, blue at its right, nothing inside
    assert_like(&px, 8, 70, "red", red);
    assert_like(&px, 52, 70, "blue", blue);
    assert_pixel(&px, 30, 70, WHITE);
}

#[test]
fn text_is_shaped_and_anchored() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut r = render(
        &net,
        "<svg width=120 height=100 font-size=20 font-family=Arial>
           <text x=110 y=40 text-anchor=end fill=blue>MM</text>
           <text x=10 y=80>M<tspan fill=red dy=-10>M</tspan></text>
         </svg>",
    );
    let list = r.paint(VIEWPORT, Point::ZERO);
    assert_eq!(r.inline_svg_unsupported(svg_of(&r)), None);
    let runs: Vec<_> = list
        .items
        .iter()
        .filter_map(|i| match i {
            Item::Text(t) => Some(*t),
            _ => None,
        })
        .collect();
    assert_eq!(runs.len(), 3);
    // the end-anchored run ends at x = 110 (in the list, under the svg's transform at 0, 0)
    let end = runs[0].origin.x + list.run_width(&runs[0]);
    assert!((end - 110.0).abs() < 0.01, "{end}");
    assert_eq!(runs[0].color, BLUE);
    // the tspan follows the first glyph, 10 px higher, in its own fill
    let after = runs[1].origin.x + list.run_width(&runs[1]);
    assert!((runs[2].origin.x - after).abs() < 0.01);
    assert_eq!((runs[1].origin.y, runs[2].origin.y), (80.0, 70.0));
    assert_eq!(runs[2].color, RED);
    assert_eq!(runs[1].color, Color::BLACK);
}

#[test]
fn what_is_not_recorded_is_drawn_as_the_image() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut r = render(
        &net,
        "<svg width=120 height=100>
           <pattern id=a width=5 height=5 patternUnits=userSpaceOnUse><rect width=5 height=5 fill=red /></pattern>
           <pattern id=g width=20 height=20 patternUnits=userSpaceOnUse><rect width=20 height=20 fill='url(#a)' /></pattern>
           <rect x=0 y=0 width=20 height=20 fill='url(#g)' />
         </svg>",
    );
    let list = r.paint(VIEWPORT, Point::ZERO);
    assert_eq!(
        r.inline_svg_unsupported(svg_of(&r)),
        Some("pattern in a pattern")
    );
    assert_eq!(r.stats().svgs_not_recorded, 1);
    assert!(list.items.iter().any(|i| matches!(i, Item::Image { .. })));
    let px = pixels(&mut r);
    assert_pixel(&px, 10, 10, RED);
    assert_pixel(&px, 30, 10, WHITE);
}

/// Pattern fills and strokes (SVG 2 §14.3) are recorded, and draw as the image path draws the
/// same svg (in an `img` beside it): user-space and bounding-box tiles and content, a `viewBox`,
/// `patternTransform`, an `href` chain, a stroke and a fill opacity.
#[test]
fn patterns_are_recorded_and_draw_as_the_image_path() {
    let cases = [
        // user space tiles, 10 by 10, a red quarter
        "<pattern id='p' width='10' height='10' patternUnits='userSpaceOnUse'>
           <rect width='5' height='5' fill='red' /><circle cx='7.5' cy='7.5' r='2' fill='blue' /></pattern>
         <rect x='2' y='3' width='44' height='40' fill='url(#p)' />",
        // bounding box tiles (a quarter of the box wide, half high) and content
        "<pattern id='p' width='.25' height='.5' patternContentUnits='objectBoundingBox'>
           <rect width='.125' height='.25' fill='green' /></pattern>
         <rect x='4' y='4' width='40' height='40' fill='url(#p)' />",
        // a viewBox, a rotated and moved tile
        "<pattern id='p' x='3' y='1' width='12' height='8' patternUnits='userSpaceOnUse' viewBox='0 0 6 4'
             patternTransform='rotate(30) translate(2 1)'>
           <rect width='3' height='2' fill='blue' /><rect x='3' y='2' width='3' height='2' fill='red' /></pattern>
         <ellipse cx='25' cy='25' rx='22' ry='18' fill='url(#p)' />",
        // attributes from one pattern, content from the one its href names; a stroke and an opacity
        "<pattern id='c'><rect width='4' height='4' fill='red' /><rect x='4' y='4' width='4' height='4' fill='green' /></pattern>
         <pattern id='p' href='#c' width='8' height='8' patternUnits='userSpaceOnUse' />
         <rect x='5' y='5' width='30' height='30' fill='url(#p)' fill-opacity='.5' stroke='url(#p)' stroke-width='6' />",
    ];
    let net = NetThread::start(NetConfig::default()).unwrap();
    for (i, case) in cases.iter().enumerate() {
        // (edges are antialiased and tiles sampled a little differently)
        assert_draws_like_the_image_path(
            &net,
            &format!("pattern case {i}"),
            case,
            |items| {
                items
                    .iter()
                    .any(|it| matches!(it, Item::FillPattern { .. }))
            },
            60,
        );
    }
}

/// Renders `case` (the content of a 50 by 50 svg) inline and, beside it, as an image, and checks
/// that the inline svg is recorded, with an item `want` accepts, and draws what the image path
/// draws: at most `max_off` of its 2500 pixels differ.
#[track_caller]
fn assert_draws_like_the_image_path(
    net: &NetThread,
    label: &str,
    case: &str,
    want: fn(&[Item]) -> bool,
    max_off: usize,
) {
    let svg = format!(
        "<svg xmlns='http://www.w3.org/2000/svg' xmlns:xlink='http://www.w3.org/1999/xlink' \
         width='50' height='50'>{case}</svg>"
    );
    let data: String = svg
        .bytes()
        .map(|c| match c {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' => (c as char).to_string(),
            c => format!("%{c:02X}"),
        })
        .collect();
    let mut r = render(
        net,
        &format!(
            "{svg}<img style='position: absolute; left: 60px; top: 0' \
             src=\"data:image/svg+xml,{data}\">"
        ),
    );
    let list = r.paint(VIEWPORT, Point::ZERO);
    assert_eq!(r.inline_svg_unsupported(svg_of(&r)), None, "{label}");
    assert!(want(&list.items), "{label}: the item is not there");
    let px = pixels(&mut r);
    let mut off = 0;
    let mut painted = 0;
    for y in 0..50 {
        for x in 0..50 {
            let (a, b) = (px.pixel(x, y), px.pixel(x + 60, y));
            let d = |p: u8, q: u8| (p as i32 - q as i32).abs();
            if d(a.r, b.r).max(d(a.g, b.g)).max(d(a.b, b.b)) > 40 {
                off += 1;
            }
            if b != WHITE {
                painted += 1;
            }
        }
    }
    assert!(
        painted >= 200,
        "{label}: the image painted {painted} pixels ({:?})",
        r.resource_counts()
    );
    let samples: Vec<String> = [(10, 10), (25, 25), (40, 25), (25, 40), (37, 37), (37, 20)]
        .iter()
        .map(|&(x, y)| format!("({x},{y}) {:?} / {:?}", px.pixel(x, y), px.pixel(x + 60, y)))
        .collect();
    assert!(
        off <= max_off,
        "{label}: {off} of 2500 pixels differ (recorded / image): {samples:?}"
    );
}

/// CSS filter functions on SVG elements (Filter Effects 1 §13) are recorded as filter groups in
/// the element's user space, and draw as the image path does.
#[test]
fn filter_functions_on_svg_elements_are_recorded() {
    let cases = [
        "<g style='filter: brightness(.5)'><rect x='5' y='5' width='40' height='40' fill='white' /></g>",
        "<rect x='5' y='5' width='20' height='40' fill='red' style='filter: hue-rotate(120deg) saturate(.8)' />
         <circle cx='35' cy='25' r='12' fill='blue' style='filter: invert(1)' opacity='.7' />",
        "<g transform='translate(10 5) scale(1.5)' style='filter: blur(2px)'>
           <rect width='20' height='20' fill='green' /></g>",
    ];
    let net = NetThread::start(NetConfig::default()).unwrap();
    for (i, case) in cases.iter().enumerate() {
        assert_draws_like_the_image_path(
            &net,
            &format!("filter function case {i}"),
            case,
            |items| items.iter().any(|it| matches!(it, Item::PushFilter { .. })),
            60,
        );
    }
}

/// The outermost `svg` element's own `filter` is its box's, which layout draws: the svg is still
/// recorded, and filtered once.
#[test]
fn the_outermost_svg_filter_is_its_box_filter() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut r = render(
        &net,
        "<svg width=60 height=40 style='filter: invert(1)'>
           <rect width=30 height=40 fill=white /><rect x=30 width=30 height=40 fill=blue /></svg>",
    );
    r.paint(VIEWPORT, Point::ZERO);
    assert_eq!(r.inline_svg_unsupported(svg_of(&r)), None);
    let px = pixels(&mut r);
    assert_pixel(&px, 10, 20, BLACK);
    assert_pixel(&px, 45, 20, Color::rgb(255, 255, 0));
    assert_pixel(&px, 90, 20, WHITE);
}

/// A drop shadow on an SVG element draws under it, offset in its user space (the image path draws
/// none: it is checked against the pixels).
#[test]
fn a_drop_shadow_on_an_svg_element_is_drawn() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut r = render(
        &net,
        "<svg width=120 height=100><g transform='scale(2)'>
           <rect x=5 y=5 width=15 height=15 fill=blue style='filter: drop-shadow(4px 4px 0 red)' />
         </g></svg>",
    );
    r.paint(VIEWPORT, Point::ZERO);
    assert_eq!(r.inline_svg_unsupported(svg_of(&r)), None);
    let px = pixels(&mut r);
    assert_pixel(&px, 20, 20, BLUE);
    // (4 user units, 8 px at this scale)
    assert_pixel(&px, 44, 44, RED);
    assert_pixel(&px, 49, 49, WHITE);
}

/// `filter` references to `<filter>` elements (Filter Effects 1 §5-§9: the region in bounding
/// box and user space units, `primitiveUnits`, blur, color matrix, component transfer, flood,
/// offset, merge) are recorded as filter graphs, as the attribute and as the property.
#[test]
fn filter_elements_are_recorded() {
    let cases = [
        "<filter id='f'><feGaussianBlur stdDeviation='2' /></filter>
         <rect x='10' y='10' width='30' height='30' fill='blue' filter='url(#f)' />",
        "<filter id='f' color-interpolation-filters='sRGB'>
           <feColorMatrix type='matrix' values='0 0 1 0 0  0 1 0 0 0  1 0 0 0 0  0 0 0 1 0' />
           <feComponentTransfer><feFuncG type='table' tableValues='1 0' /></feComponentTransfer></filter>
         <circle cx='25' cy='25' r='18' fill='red' style='filter: url(#f)' />",
        "<filter id='f' filterUnits='userSpaceOnUse' x='0' y='0' width='50' height='50'>
           <feFlood flood-color='green' result='a' /><feOffset in='SourceGraphic' dx='5' dy='5' result='b' />
           <feMerge><feMergeNode in='a' /><feMergeNode in='b' /></feMerge></filter>
         <rect x='10' y='10' width='20' height='20' fill='yellow' filter='url(#f)' />",
        "<filter id='f' primitiveUnits='objectBoundingBox'><feGaussianBlur stdDeviation='.05' /></filter>
         <g filter='url(#f)' transform='translate(5 5)'><rect width='30' height='15' fill='red' />
           <rect y='15' width='30' height='15' fill='blue' /></g>",
    ];
    let net = NetThread::start(NetConfig::default()).unwrap();
    for (i, case) in cases.iter().enumerate() {
        assert_draws_like_the_image_path(
            &net,
            &format!("filter element case {i}"),
            case,
            |items| items.iter().any(|it| matches!(it, Item::PushFilter { .. })),
            80,
        );
    }
}

/// `mask` references to `<mask>` elements (CSS Masking 1 §7: luminance and alpha, `maskUnits`,
/// `maskContentUnits`, the region) are recorded as mask groups.
#[test]
fn mask_elements_are_recorded() {
    let cases = [
        "<linearGradient id='g'><stop stop-color='white' /><stop offset='1' stop-color='black' /></linearGradient>
         <mask id='m'><rect width='50' height='50' fill='url(#g)' /></mask>
         <rect x='5' y='5' width='40' height='40' fill='blue' mask='url(#m)' />",
        "<mask id='m' mask-type='alpha' maskUnits='userSpaceOnUse' x='0' y='0' width='30' height='50'>
           <circle cx='20' cy='25' r='18' fill='red' fill-opacity='.5' /></mask>
         <rect x='5' y='5' width='40' height='40' fill='green' style='mask: url(#m)' />",
        "<mask id='m' maskContentUnits='objectBoundingBox'><rect width='.5' height='1' fill='white' />
           <rect x='.5' width='.5' height='.5' fill='#808080' /></mask>
         <g mask='url(#m)'><rect x='10' y='10' width='30' height='30' fill='red' /></g>",
    ];
    let net = NetThread::start(NetConfig::default()).unwrap();
    for (i, case) in cases.iter().enumerate() {
        assert_draws_like_the_image_path(
            &net,
            &format!("mask case {i}"),
            case,
            |items| items.iter().any(|it| matches!(it, Item::PushMask { .. })),
            60,
        );
    }
}

/// Counts the pixels of the left 60 columns that differ from those 60 to their right by more
/// than `tolerance` in a channel.
fn halves_differ(px: &Pixmap, tolerance: i32) -> usize {
    let mut off = 0;
    for y in 0..100 {
        for x in 0..60 {
            let (a, b) = (px.pixel(x, y), px.pixel(x + 60, y));
            let d = |p: u8, q: u8| (p as i32 - q as i32).abs();
            if d(a.r, b.r).max(d(a.g, b.g)).max(d(a.b, b.b)) > tolerance {
                off += 1;
            }
        }
    }
    off
}

/// CSS Masking 1 §7.1: a luminance mask's value is the luminance times the alpha, so a white
/// shape's antialiased edge masks only as much as it covers, as the shape drawn itself does.
#[test]
fn a_luminance_mask_keeps_its_contents_antialiased_edges() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut r = render(
        &net,
        "<svg width=120 height=100>
           <mask id=m><circle cx=30 cy=50 r=20.3 fill=white /></mask>
           <rect width=60 height=100 fill=black mask='url(#m)' />
           <circle cx=90 cy=50 r=20.3 fill=black />
         </svg>",
    );
    assert_eq!(r.inline_svg_unsupported(svg_of(&r)), None);
    let px = pixels(&mut r);
    assert_eq!(halves_differ(&px, 24), 0, "the masked circle's edge");
}

/// Filter Effects 1: a `filter`'s `href` template lends the primitives and attributes it has none
/// of (SVG 1.1 §15.3); `feTile` fills the filter region by default (§9.4); a light's angles a
/// whole turn apart light alike (§9.22).
#[test]
fn filter_templates_tiles_and_light_angles() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut r = render(
        &net,
        "<svg width=120 height=100>
           <filter id=b filterUnits=userSpaceOnUse x=0 y=0 width=30 height=30>
             <feFlood flood-color=green /></filter>
           <filter id=t href='#b' />
           <rect x=10 y=10 width=10 height=10 fill=red filter='url(#t)' />
           <filter id=tile filterUnits=userSpaceOnUse x=0 y=40 width=60 height=60>
             <feFlood flood-color=blue x=0 y=40 width=5 height=5 /><feTile /></filter>
           <rect y=40 width=10 height=10 filter='url(#tile)' />
         </svg>",
    );
    assert_eq!(r.inline_svg_unsupported(svg_of(&r)), None);
    let px = pixels(&mut r);
    assert_pixel(&px, 25, 25, GREEN);
    assert_pixel(&px, 35, 25, WHITE);
    assert_pixel(&px, 50, 90, BLUE);
    assert_pixel(&px, 70, 90, WHITE);

    let mut r = render(
        &net,
        "<svg width=120 height=100>
           <filter id=a><feDiffuseLighting><feDistantLight azimuth=-45 elevation=390 />
             </feDiffuseLighting></filter>
           <filter id=b><feDiffuseLighting><feDistantLight azimuth=315 elevation=30 />
             </feDiffuseLighting></filter>
           <rect x=10 y=10 width=40 height=80 filter='url(#a)' />
           <rect x=70 y=10 width=40 height=80 filter='url(#b)' />
         </svg>",
    );
    assert_eq!(r.inline_svg_unsupported(svg_of(&r)), None);
    let px = pixels(&mut r);
    // (a flat surface lit from 30 degrees up: half the light)
    assert_like(&px, 30, 50, "half lit", |c| c.r > 170 && c.r < 200);
    assert_eq!(px.pixel(30, 50), px.pixel(90, 50));
}

/// A 16 by 8 PNG, red on its left half and blue on its right.
const RED_BLUE_PNG: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAABAAAAAICAYAAADwdn+XAAAAGUlEQVR4nGP4z8DwHx8mIP2foIpRA4aCAQCNpv8BMqhbfwAAAABJRU5ErkJggg==";

/// `image` elements (SVG 2 §5.7) are recorded as image draws placed by `preserveAspectRatio`,
/// with an `auto` size from the image, `xlink:href`, and nested `svg` viewports (§5.1.1).
#[test]
fn images_and_nested_svgs_are_recorded() {
    let cases = [
        format!("<image href='{RED_BLUE_PNG}' x='2' y='4' width='40' />"),
        format!("<image href='{RED_BLUE_PNG}' x='5' y='5' width='40' height='40' />"),
        format!("<image xlink:href='{RED_BLUE_PNG}' x='5' y='5' width='40' height='40' preserveAspectRatio='xMinYMax slice' />"),
        format!("<image href='{RED_BLUE_PNG}' x='5' y='5' width='40' height='30' preserveAspectRatio='none' opacity='.5' />"),
        format!("<svg x='5' y='5' width='30' height='40' viewBox='0 0 16 8'><image href='{RED_BLUE_PNG}' width='32' height='16' /></svg>"),
    ];
    let net = NetThread::start(NetConfig::default()).unwrap();
    for (i, case) in cases.iter().enumerate() {
        assert_draws_like_the_image_path(
            &net,
            &format!("image case {i}"),
            case,
            // (the `img` beside it is one)
            |items| {
                items
                    .iter()
                    .filter(|it| matches!(it, Item::Image { .. }))
                    .count()
                    >= 2
            },
            60,
        );
    }
}

/// An SVG image with only a `viewBox` drawn by an `image` element is fitted by the element's
/// `preserveAspectRatio`, not its own (SVG 2 §5.7): with `none` it is stretched, with no bands.
#[test]
fn an_svg_image_is_fitted_by_the_image_elements_aspect_ratio() {
    let image =
        "data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 20 10'%3E\
                 %3Crect width='20' height='10' fill='green'/%3E%3C/svg%3E";
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut r = render(
        &net,
        &format!(
            "<svg width=120 height=100>
               <image href=\"{image}\" x=10 y=10 width=40 height=60 preserveAspectRatio=none />
               <image href=\"{image}\" x=60 y=10 width=40 height=60 />
             </svg>"
        ),
    );
    r.paint(VIEWPORT, Point::ZERO);
    assert_eq!(r.inline_svg_unsupported(svg_of(&r)), None);
    let px = pixels(&mut r);
    // (stretched over the whole 40 by 60 box)
    assert_pixel(&px, 12, 12, GREEN);
    assert_pixel(&px, 30, 40, GREEN);
    assert_pixel(&px, 48, 68, GREEN);
    // (by default, met: 40 by 20 in the middle of the box)
    assert_pixel(&px, 80, 40, GREEN);
    assert_pixel(&px, 80, 25, WHITE);
    assert_pixel(&px, 80, 55, WHITE);
}

/// A clip path of several shapes is a mask of their union, drawn where it was recorded: a mask
/// whose bounds start at a fraction of a pixel is not moved by that fraction.
#[test]
fn a_mask_at_a_fractional_position_is_not_moved() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut r = render(
        &net,
        "<svg width=120 height=100>
           <clipPath id=c><rect x=10.5 y=0.5 width=2 height=40 /><rect x=20 y=10 width=10 height=10 /></clipPath>
           <rect width=60 height=60 fill=green clip-path='url(#c)' />
         </svg>",
    );
    r.paint(VIEWPORT, Point::ZERO);
    assert_eq!(r.inline_svg_unsupported(svg_of(&r)), None);
    let px = pixels(&mut r);
    assert_pixel(&px, 20, 15, GREEN);
    assert_pixel(&px, 29, 15, GREEN);
    assert_pixel(&px, 19, 15, WHITE);
    assert_pixel(&px, 30, 15, WHITE);
    assert_pixel(&px, 25, 10, GREEN);
    assert_pixel(&px, 25, 9, WHITE);
}

/// `mix-blend-mode` (Compositing and Blending 1 §3.1) is recorded: the element blends with what
/// is under it, the page behind the svg included (the outermost svg is not a group by itself),
/// and `isolation: isolate` (§3.2) makes a group whose blending reads only what it painted.
#[test]
fn blend_modes_blend_with_the_page_and_isolation_groups_them() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut r = render(
        &net,
        "<div style='background:#00ff00; width:120px; height:100px'><svg width=120 height=100>
           <rect width=60 height=50 fill=red />
           <rect x=30 width=60 height=50 fill=#808080 style='mix-blend-mode:multiply' />
           <g style='isolation:isolate'>
             <rect y=50 width=20 height=50 fill=yellow />
             <rect y=60 width=120 height=30 fill=white style='mix-blend-mode:difference' />
           </g>
         </svg></div>",
    );
    r.paint(VIEWPORT, Point::ZERO);
    assert_eq!(r.inline_svg_unsupported(svg_of(&r)), None);
    let px = pixels(&mut r);
    assert_pixel(&px, 10, 20, Color::rgb(255, 0, 0));
    assert_pixel(&px, 45, 20, Color::rgb(128, 0, 0));
    assert_pixel(&px, 75, 20, Color::rgb(0, 128, 0));
    assert_pixel(&px, 100, 20, Color::rgb(0, 255, 0));
    assert_pixel(&px, 10, 75, Color::rgb(0, 0, 255));
    assert_pixel(&px, 100, 75, WHITE);
}

#[test]
fn effect_attributes_the_style_engine_drops_are_read_as_written() {
    // (`filter: url()` does not parse in the style engine as an attribute: it is read as written;
    // markers are not recorded yet)
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut r = render(
        &net,
        "<svg width=120 height=100>
           <filter id=f><feFlood flood-color=green /></filter>
           <rect width=20 height=20 fill=red filter='url(#f)' />
         </svg>",
    );
    r.paint(VIEWPORT, Point::ZERO);
    assert_eq!(r.inline_svg_unsupported(svg_of(&r)), None);
    let px = pixels(&mut r);
    assert_pixel(&px, 10, 10, GREEN);
    // (the default region: 10% beyond the bounding box)
    assert_pixel(&px, 21, 21, GREEN);
    assert_pixel(&px, 30, 30, WHITE);
    let mut r = render(
        &net,
        "<svg width=120 height=100>
           <marker id=m><rect width=2 height=2 /></marker>
           <path d='M0 0 L20 20' stroke=red marker-end='url(#m)' />
         </svg>",
    );
    r.paint(VIEWPORT, Point::ZERO);
    assert_eq!(r.inline_svg_unsupported(svg_of(&r)), Some("markers"));
}

/// What is not recorded yet still falls back, with its own reason: `mix-blend-mode`, an
/// `feImage`, a mask's own content naming it.
#[test]
fn plus_lighter_and_filter_images_fall_back() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    for (body, why) in [
        (
            "<rect width=20 height=20 fill=red style='mix-blend-mode: plus-lighter' />",
            "mix-blend-mode",
        ),
        (
            "<filter id=f><feImage href='#r' /></filter><rect id=r width=9 height=9 />
             <rect width=20 height=20 fill=red filter='url(#f)' />",
            "feImage",
        ),
        (
            "<mask id=m><rect width=20 height=20 fill=white mask='url(#m)' /></mask>
             <rect width=20 height=20 fill=red mask='url(#m)' />",
            "mask in its own content",
        ),
    ] {
        let mut r = render(&net, &format!("<svg width=120 height=100>{body}</svg>"));
        r.paint(VIEWPORT, Point::ZERO);
        assert_eq!(r.inline_svg_unsupported(svg_of(&r)), Some(why), "{body}");
    }
}

/// An `image` element's image is fetched as the document's images are, and the svg is recorded
/// again when it arrives, without its markup.
#[test]
fn an_image_arriving_records_the_svg_again() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut r = render(
        &net,
        &format!(
            "<svg width=120 height=100><image href='{RED_BLUE_PNG}' width=32 height=16 /></svg>"
        ),
    );
    r.paint(VIEWPORT, Point::ZERO);
    assert_eq!(r.inline_svg_unsupported(svg_of(&r)), None);
    assert_eq!(r.stats().svgs_serialized, 0, "no markup was written");
    let px = pixels(&mut r);
    assert_pixel(&px, 4, 8, RED);
    assert_pixel(&px, 28, 8, BLUE);
}

#[test]
fn a_zero_view_box_disables_rendering() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut r = render(
        &net,
        "<svg width=120 height=100 viewBox='0 0 0 100'><rect width=100 height=100 fill=red /></svg>",
    );
    let list = r.paint(VIEWPORT, Point::ZERO);
    assert_eq!(r.inline_svg_unsupported(svg_of(&r)), None);
    assert!(!list
        .items
        .iter()
        .any(|i| matches!(i, Item::FillPath { .. } | Item::Image { .. })));
    let px = pixels(&mut r);
    assert_pixel(&px, 50, 50, WHITE);
}

#[test]
fn equal_svgs_share_one_recording() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let icon = "<svg width=30 height=30><rect width=30 height=30 fill=currentColor /></svg>";
    let mut r = render(
        &net,
        &format!("<div style='color: red'>{icon}{icon}</div><div style='color: blue'>{icon}</div>"),
    );
    let list = r.paint(VIEWPORT, Point::ZERO);
    assert!(!list.items.iter().any(|i| matches!(i, Item::Image { .. })));
    // the two red icons are one recording; the blue one's markup carries its own color
    assert_eq!(r.stats().svgs_recorded, 2);
    let px = pixels(&mut r);
    assert_pixel(&px, 15, 15, RED);
    assert_pixel(&px, 15, 45, RED);
    assert_pixel(&px, 15, 75, BLUE);
}

#[test]
fn lengths_read_only_the_font_metrics_their_units_need() {
    use snowlark_layout::svg::LengthUnit;
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut r = render(
        &net,
        "<svg width=120 height=100 font-size=20 font-family=Arial>
           <text x=10 y=50 dy=0.5em>MM</text>
         </svg>",
    );
    // (the lengths resolve as they did: dy 0.5em of a 20px font is 10)
    let list = r.paint(VIEWPORT, Point::ZERO);
    assert_eq!(r.inline_svg_unsupported(svg_of(&r)), None);
    let run = list
        .items
        .iter()
        .find_map(|i| match i {
            Item::Text(t) => Some(*t),
            _ => None,
        })
        .unwrap();
    assert_eq!((run.origin.x, run.origin.y), (10.0, 60.0));
    let text = {
        let dom = r.dom().unwrap();
        dom.descendants(r.document().unwrap())
            .find(|&n| dom.element(n).is_some_and(|e| &*e.name().local == "text"))
            .unwrap()
    };
    let q = r.svg_query().unwrap();
    let full = q.length_context(text);
    assert!(full.ch.is_some() && full.ic.is_some() && full.viewport.is_some());
    // user units and `em` read the font size only: no metrics, no `0` or `水` shaped
    let em = q.length_context_for(text, [&LengthUnit::Number, &LengthUnit::Em]);
    assert_eq!(em.font_size, Some(20.0));
    assert_eq!(
        (em.x_height, em.cap_height, em.ch, em.ic, em.viewport),
        (None, None, None, None, None)
    );
    let ch = q.length_context_for(text, [&LengthUnit::Other("ch".into())]);
    assert_eq!((ch.ch, ch.ic), (full.ch, None));
    let ex = q.length_context_for(text, [&LengthUnit::Ex]);
    assert_eq!((ex.x_height, ex.ch), (full.x_height, None));
    let pct = q.length_context_for(text, [&LengthUnit::Percent]);
    assert_eq!((pct.viewport, pct.font_size), (full.viewport, None));
}

/// Applies `f` to the DOM as a script would, then styles and lays the page out again.
fn change(r: &mut Renderer, f: impl FnOnce(&mut snowlark_dom::Dom)) {
    let mut dom = r.dom_mut().unwrap();
    dom.set_reactions_enabled(true);
    f(&mut dom);
    let reactions = dom.take_reactions();
    drop(dom);
    r.dom_changed(&reactions);
    r.restyle();
    r.layout(VIEWPORT).unwrap();
}

fn by_id(r: &Renderer, id: &str) -> snowlark_dom::NodeId {
    let dom = r.dom().unwrap();
    dom.descendants(r.document().unwrap())
        .find(|&n| dom.element(n).is_some() && dom.get_attribute(n, "id") == Some(id))
        .unwrap()
}

#[test]
fn a_recorded_svg_is_never_written_out() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut r = render(
        &net,
        "<svg width=120 height=100 viewBox='0 0 60 50'><rect id=r width=10 height=10 fill=red /></svg>",
    );
    r.paint(VIEWPORT, Point::ZERO);
    assert_eq!(r.stats().svgs_serialized, 0);
    assert_eq!(r.stats().svgs_recorded, 1);
    assert_pixel(&pixels(&mut r), 10, 10, RED);
    // a change inside it is recorded again, still without markup
    let rect = by_id(&r, "r");
    change(&mut r, |dom| {
        dom.set_attribute(rect, "fill", "blue").unwrap()
    });
    r.paint(VIEWPORT, Point::ZERO);
    assert_eq!(r.stats().svgs_serialized, 0);
    assert_eq!(r.stats().svgs_recorded, 2);
    assert_pixel(&pixels(&mut r), 10, 10, BLUE);
    // the natural size comes from the root's attributes
    let svg = svg_of(&r);
    change(&mut r, |dom| dom.set_attribute(svg, "width", "60").unwrap());
    // (60 x 100 shows the 60 x 50 viewBox at scale 1, centred: the rect at 0..10, 25..35)
    let px = pixels(&mut r);
    assert_pixel(&px, 5, 30, BLUE);
    assert_pixel(&px, 15, 30, WHITE);
    assert_pixel(&px, 70, 30, WHITE);
}

#[test]
fn an_unchanged_svg_is_not_recorded_again() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut r = render(
        &net,
        "<svg width=120 height=50><rect width=10 height=10 fill=red /></svg>
         <svg width=120 height=50><g id=sprite><rect id=r width=10 height=10 fill=red /></g></svg>",
    );
    r.paint(VIEWPORT, Point::ZERO);
    assert_eq!(r.stats().svgs_recorded, 2);
    // (a change inside an element with an id may change what other svgs refer to: every svg is
    // looked at again, and only the changed one is recorded)
    let rect = by_id(&r, "r");
    change(&mut r, |dom| {
        dom.set_attribute(rect, "fill", "green").unwrap()
    });
    r.paint(VIEWPORT, Point::ZERO);
    assert_eq!(r.stats().svgs_recorded, 3);
    assert_eq!(r.stats().svgs_serialized, 0);
    let px = pixels(&mut r);
    assert_pixel(&px, 5, 5, RED);
    assert_pixel(&px, 5, 55, GREEN);
}

#[test]
fn an_svg_that_fetches_is_written_out() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut r = render(
        &net,
        "<svg width=120 height=100><use href='other.svg#a' /></svg>",
    );
    assert_eq!(r.stats().svgs_serialized, 1);
    r.paint(VIEWPORT, Point::ZERO);
    assert_eq!(r.inline_svg_unsupported(svg_of(&r)), Some("use"));
}

#[test]
fn an_svg_its_fingerprint_takes_and_paint_cannot_record_gets_its_markup() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut r = render(
        &net,
        "<svg width=120 height=100><rect width=20 height=20 fill=red style='vector-effect: non-scaling-stroke' /></svg>",
    );
    assert_eq!(r.stats().svgs_serialized, 0);
    let list = r.paint(VIEWPORT, Point::ZERO);
    assert_eq!(r.inline_svg_unsupported(svg_of(&r)), Some("vector-effect"));
    assert_eq!(r.stats().svgs_serialized, 1);
    assert!(list.items.iter().any(|i| matches!(i, Item::Image { .. })));
    let px = pixels(&mut r);
    assert_pixel(&px, 10, 10, RED);
    assert_pixel(&px, 30, 10, WHITE);
}

#[test]
fn icons_with_equal_styles_share_one_recording() {
    // (the two divs match different rules, so their icons' styles are equal, not shared)
    let net = NetThread::start(NetConfig::default()).unwrap();
    let icon = "<svg width=30 height=30><rect width=30 height=30 fill=currentColor /></svg>";
    let mut r = render(
        &net,
        &format!(
            "<style>.a {{ color: red }} .b {{ color: rgb(255, 0, 0) }}</style>
             <div class=a>{icon}</div><div class=b>{icon}</div>"
        ),
    );
    r.paint(VIEWPORT, Point::ZERO);
    assert_eq!(r.stats().svgs_recorded, 1);
    assert_eq!(r.stats().svgs_serialized, 0);
    let px = pixels(&mut r);
    assert_pixel(&px, 15, 15, RED);
    assert_pixel(&px, 15, 45, RED);
}
