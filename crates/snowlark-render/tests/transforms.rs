// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! CSS Transforms through the renderer: the resolved values of `transform`, `transform-origin` and
//! `perspective-origin` (CSSOM §6.7.2: used values), for CSS boxes and for SVG elements, whose
//! reference box comes from `transform-box`.

use std::sync::Arc;

use snowlark_net::{NetConfig, NetThread, Url};
use snowlark_paint::{Size, TextEngine};
use snowlark_render::Renderer;
use snowlark_style::DeviceConfig;

fn laid_out(net: &NetThread, html: &str) -> Renderer {
    let mut r = Renderer::new(
        net.client(),
        Arc::new(TextEngine::new().unwrap()),
        DeviceConfig {
            viewport: (400.0, 300.0),
            scripting: false,
            ..Default::default()
        },
    );
    let url = Url::parse("about:blank").unwrap();
    r.load_html(html.as_bytes(), &url, None);
    r.restyle();
    r.layout(Size::new(400.0, 300.0)).unwrap();
    r
}

fn value(r: &Renderer, id: &str, property: &str) -> String {
    let node = {
        let dom = r.dom().unwrap();
        dom.descendants(r.document().unwrap())
            .find(|&n| dom.is_element(n) && dom.get_attribute(n, "id") == Some(id))
            .unwrap()
    };
    r.resolved_property(node, property).unwrap()
}

/// CSS Transforms 2: `perspective-origin` resolves to lengths against the border box.
#[test]
fn perspective_origin_resolves_against_the_border_box() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let r = laid_out(
        &net,
        "<!DOCTYPE html><style>div { width: 200px; height: 300px; font-size: 40px }</style>
         <div id=a style='perspective-origin: right 30% top -60px'></div>
         <div id=b style='perspective-origin: right calc(10px - 0.5em) top calc(10px - 0.5em)'></div>
         <div id=c></div>",
    );
    assert_eq!(value(&r, "a", "perspective-origin"), "140px -60px");
    assert_eq!(value(&r, "b", "perspective-origin"), "210px -10px");
    assert_eq!(value(&r, "c", "perspective-origin"), "100px 150px");
}

/// CSS Transforms 2 §4.1-§4.2 and §10, painted: a parent's `perspective` makes `translateZ()` shrink
/// or grow a box about the perspective origin; in a 3D rendering context two 60° turns about the
/// y axis accumulate to 120°, which shows a `backface-visibility: hidden` box's back face, so it is
/// not drawn (flattened one by one, each turn would only narrow it).
#[test]
fn perspective_and_preserve_3d_are_painted_in_3d() {
    use snowlark_paint::{Color, Point};
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut r = laid_out(
        &net,
        "<!DOCTYPE html><style>
           body { margin: 0; background: white }
           .p { perspective: 200px; width: 200px; height: 200px; position: absolute }
           .c { width: 100px; height: 100px; margin: 50px; background: rgb(0, 128, 0) }
         </style>
         <div class=p style='left: 0; top: 0'><div class=c style='transform: translateZ(-200px)'></div></div>
         <div class=p style='left: 200px; top: 0'><div class=c style='transform: translateZ(100px)'></div></div>
         <div class=p style='left: 0; top: 200px; transform-style: preserve-3d; transform: rotateY(60deg)'>
           <div class=c style='transform: rotateY(60deg); backface-visibility: hidden'></div></div>",
    );
    let pixmap = r
        .rasterize(Size::new(400.0, 300.0), Point::ZERO, 1.0)
        .unwrap();
    let green = Color::rgb(0, 128, 0);
    // (half size at twice the distance: 75..125)
    assert_eq!(pixmap.pixel(100, 100), green);
    assert_ne!(pixmap.pixel(60, 60), green);
    // (twice the size, nearer: 200..400 by 0..200)
    assert_eq!(pixmap.pixel(210, 10), green);
    // (the back face: nothing of the box)
    for x in (0..200).step_by(10) {
        assert_ne!(pixmap.pixel(x, 250), green, "at {x},250");
    }
}

/// Hit testing follows the projection (CSS Transforms 2 §4.2): a point maps onto a plane drawn in
/// perspective as the drawing does, and a hidden back face takes no hit (§10).
#[test]
fn hit_testing_goes_through_perspective_and_back_faces() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let r = laid_out(
        &net,
        "<!DOCTYPE html><style>
           body { margin: 0 }
           .p { perspective: 200px; width: 200px; height: 200px; position: absolute }
           .c { width: 100px; height: 100px; margin: 50px; background: green }
         </style>
         <div class=p id=p1 style='left: 0; top: 0'><div class=c id=far style='transform: translateZ(-200px)'></div></div>
         <div class=p id=p2 style='left: 200px; top: 0'><div class=c id=near style='transform: translateZ(100px)'></div></div>
         <div class=p id=p3 style='left: 0; top: 200px; transform-style: preserve-3d; transform: rotateY(60deg)'>
           <div class=c id=back style='transform: rotateY(60deg); backface-visibility: hidden'></div></div>",
    );
    let id_at = |x: f32, y: f32| {
        let hit = snowlark_layout::hit_test(
            r.fragments().unwrap(),
            snowlark_paint::Point::new(x, y),
            Size::new(400.0, 300.0),
        )?;
        let dom = r.dom().unwrap();
        hit.chain
            .iter()
            .chain(std::iter::once(&hit.node))
            .find_map(|&n| dom.get_attribute(n, "id").map(str::to_owned))
    };
    assert_eq!(id_at(100.0, 100.0).as_deref(), Some("far"));
    assert_eq!(id_at(60.0, 60.0).as_deref(), Some("p1"));
    assert_eq!(id_at(210.0, 10.0).as_deref(), Some("near"));
    assert_ne!(id_at(100.0, 250.0).as_deref(), Some("back"));
}

/// CSS Transforms 2 §4.1.4: `perspective` applies to an element's children and a 3D rendering
/// context takes in its children only, following the element tree: not a grandchild under an inline
/// box it was split out of, nor one whose containing block is the element.
#[test]
fn perspective_and_3d_contexts_reach_element_children_only() {
    use snowlark_paint::{Color, Point};
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut r = laid_out(
        &net,
        "<!DOCTYPE html><style>
           body { margin: 0; background: white }
           div { width: 100px; height: 100px }
           .outer { position: absolute; top: 0; background: red; perspective: 100px }
           .inner { transform: translateZ(-100px); background: rgb(0, 128, 0) }
           .abs { position: absolute; top: 0; left: 0 }
           .cb { position: absolute; left: 0; top: 150px; transform-style: preserve-3d; background: red }
         </style>
         <div class=outer style='left: 0'><div style='display: inline'><div class=inner></div></div></div>
         <div class=outer style='left: 150px'><div><div class='inner abs'></div></div></div>
         <div class=cb><div><div class=abs style='transform: translateZ(20px); background: red'></div></div>
           <div class=abs style='transform: translateZ(10px); background: rgb(0, 128, 0)'></div></div>",
    );
    let pixmap = r
        .rasterize(Size::new(400.0, 300.0), Point::ZERO, 1.0)
        .unwrap();
    let green = Color::rgb(0, 128, 0);
    // (a grandchild takes no perspective: translateZ() leaves it as it is, covering the red)
    assert_eq!(pixmap.pixel(5, 5), green, "under an inline box");
    assert_eq!(pixmap.pixel(155, 5), green, "absolutely positioned");
    // (a grandchild is no plane of the context: it is drawn in order, under the sibling)
    assert_eq!(pixmap.pixel(50, 200), green, "3D rendering context");
}

/// CSS Transforms 2 §4.1.2 and §10: each element in a 3D rendering context is a plane of it,
/// transformed or not. At one depth, what the context's root paints after a plane in it is drawn
/// over that plane (paint order); a child's back face is its own, so the parent's hidden one does
/// not hide it.
#[test]
fn every_element_of_a_3d_context_is_a_plane_of_its_own() {
    use snowlark_paint::{Color, Point};
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut r = laid_out(
        &net,
        "<!DOCTYPE html><style>
           body { margin: 0; background: white }
           .z div { position: absolute; width: 100px; height: 100px; top: 0; left: 0; background: red }
           .z, .z .sibling { transform-style: preserve-3d }
           .z .child { background: rgb(0, 128, 0) }
           .back { position: absolute; left: 150px; top: 0; width: 100px; transform: rotateY(180deg);
                   backface-visibility: hidden; transform-style: preserve-3d }
         </style>
         <div class=z style='position: absolute; left: 0; top: 0'>
           <div class=sibling></div><div><div class=child></div></div></div>
         <div class=back>
           <div style='height: 100px; background: rgb(0, 128, 0); will-change: transform'></div></div>",
    );
    let pixmap = r
        .rasterize(Size::new(400.0, 300.0), Point::ZERO, 1.0)
        .unwrap();
    let green = Color::rgb(0, 128, 0);
    assert_eq!(pixmap.pixel(50, 50), green, "paint order at one depth");
    assert_eq!(pixmap.pixel(200, 50), green, "the child's own back face");
}

/// CSS Viewport 1 §zoom: an explicitly inherited `perspective` or `perspective-origin` keeps its
/// value under another zoom (it is zoomed again), and the resolved `perspective-origin` is in the
/// element's CSS pixels, not its zoomed ones.
#[test]
fn perspective_resolves_in_css_pixels_under_zoom() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let r = laid_out(
        &net,
        "<!DOCTYPE html><style>div { width: 100px; height: 100px }</style>
         <div style='perspective: 50px; perspective-origin: 10px 20px'>
           <div id=c style='zoom: 2; perspective: inherit; perspective-origin: inherit'></div></div>",
    );
    assert_eq!(value(&r, "c", "perspective"), "50px");
    assert_eq!(value(&r, "c", "perspective-origin"), "10px 20px");
}

/// CSS View Transitions 1: `view-transition-name` other than `none` is a grouping property, so a
/// `preserve-3d` element with one is flat (CSS Transforms 2 §7.1): its child is no plane of a 3D
/// rendering context and is drawn in order, over it.
#[test]
fn a_view_transition_name_flattens_preserve_3d() {
    use snowlark_paint::{Color, Point};
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut r = laid_out(
        &net,
        "<!DOCTYPE html><style>
           body { margin: 0; background: white; perspective: 1000px; height: 300px }
           div { position: absolute; top: 0; left: 0; width: 100px; height: 100px }
         </style>
         <div style='background: red; transform-style: preserve-3d; view-transition-name: a'>
           <div style='background: rgb(0, 128, 0); transform: translateZ(-500px)'></div></div>",
    );
    let pixmap = r
        .rasterize(Size::new(400.0, 300.0), Point::ZERO, 1.0)
        .unwrap();
    assert_eq!(pixmap.pixel(5, 5), Color::rgb(0, 128, 0));
}

/// Filter Effects 2 §3 on a plane drawn in perspective: its backdrop is what is behind it on the
/// screen, filtered, inside the plane's projected border box.
#[test]
fn a_backdrop_filter_in_perspective_reads_what_is_behind_the_plane() {
    use snowlark_paint::{Color, Point};
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut r = laid_out(
        &net,
        "<!DOCTYPE html><style>
           body { margin: 0; background: white }
           .backdrop { width: 150px; height: 150px; padding: 20px; background: rgb(255, 255, 0);
                       perspective: 600px }
           .card { width: 100px; height: 100px; backdrop-filter: invert(1); transform: rotateY(45deg) }
         </style>
         <div class=backdrop><div class=card></div></div>",
    );
    let pixmap = r
        .rasterize(Size::new(400.0, 300.0), Point::ZERO, 1.0)
        .unwrap();
    // (the card's centre stays where it is; its corners move, the backdrop's beside it does not)
    assert_eq!(pixmap.pixel(70, 70), Color::rgb(0, 0, 255));
    assert_eq!(pixmap.pixel(180, 180), Color::rgb(255, 255, 0));
}

/// CSS Transforms 1 §3: an SVG element's percentages in `transform-origin` and `translate()` resolve
/// against its reference box: the object bounding box for `fill-box`, the nearest viewport for
/// `view-box` (a nested `svg`'s `viewBox` when it has one).
#[test]
fn svg_transform_percentages_resolve_against_the_reference_box() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let r = laid_out(
        &net,
        "<!DOCTYPE html><style>
           rect { transform-origin: 50% 50%; transform: translate(50%, 50%) }
           #fill { transform-box: fill-box }
         </style>
         <svg>
           <rect id=fill x=100 y=100 width=100 height=100 />
           <rect id=view width=100 height=100 />
           <svg viewBox='0 0 50 50' x=100 width=100 height=100><rect id=nested width=100 height=100 /></svg>
         </svg>",
    );
    assert_eq!(value(&r, "fill", "transform-origin"), "50px 50px");
    assert_eq!(value(&r, "fill", "transform"), "matrix(1, 0, 0, 1, 50, 50)");
    assert_eq!(value(&r, "view", "transform-origin"), "150px 75px");
    assert_eq!(
        value(&r, "view", "transform"),
        "matrix(1, 0, 0, 1, 150, 75)"
    );
    assert_eq!(value(&r, "nested", "transform-origin"), "25px 25px");
    assert_eq!(
        value(&r, "nested", "transform"),
        "matrix(1, 0, 0, 1, 25, 25)"
    );
}
