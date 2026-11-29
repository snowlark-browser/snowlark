// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! CSSOM View §5 `elementsFromPoint()`: the elements of every box under the point, topmost first
//! (an overlapped sibling too, not only the topmost element's ancestors), with no hit for table
//! rows and row groups, and the root element last.

use std::time::Duration;

use snowlark_net::{NetConfig, NetThread};
use snowlark_page::{Page, PageOptions, RenderSetup};

#[test]
fn every_box_under_the_point_topmost_first() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut p = Page::new(PageOptions {
        net: Some(net.client()),
        viewport: (800, 600),
        render: Some(RenderSetup::new().unwrap()),
        ..Default::default()
    });
    p.load_html(
        "<!doctype html><body style='margin:0;height:600px'>\
         <div id=under style='width:100px;height:100px'></div>\
         <div id=over style='position:absolute;left:50px;top:50px;width:100px;height:100px'>\
         </div><table id=t style='position:absolute;top:200px;border-spacing:0'>\
         <tr><td id=c style='width:50px;height:50px'></td></tr></table>",
        &url::Url::parse("https://example.test/").unwrap(),
    );
    assert!(p.run_until_settled(Duration::from_secs(60)));
    let r = p
        .eval(
            "const ids = (x, y) => document.elementsFromPoint(x, y)\
             .map(e => e.id || e.localName).join(','); [ids(75, 75), ids(10, 220)].join('|')",
            "test.js",
        )
        .unwrap();
    assert_eq!(r, "over,under,body,html|c,t,body,html");
}

fn page_with(html: &str) -> Page {
    static NET: std::sync::OnceLock<NetThread> = std::sync::OnceLock::new();
    let net = NET.get_or_init(|| NetThread::start(NetConfig::default()).unwrap());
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

fn ids_at(page: &mut Page, x: u32, y: u32) -> String {
    let js =
        format!("document.elementsFromPoint({x}, {y}).map(e => e.id || e.localName).join(',')");
    match page.eval(&js, "test.js") {
        Ok(v) => v,
        Err(e) => panic!("{js}: threw {e}"),
    }
}

/// A `::before` box above another element, over its own element's box: the element is listed for
/// each of its boxes, the other element between them (each node once, by its topmost box, a
/// pseudo-element apart from its element; an element right after itself is not repeated).
#[test]
fn a_pseudo_elements_box_is_listed_apart_from_its_elements() {
    let mut page = page_with(
        "<!doctype html><style>body{margin:0}div{width:100px;height:100px}\
         #with{position:relative}\
         #with::before{content:'';position:absolute;z-index:2;left:0;top:0;width:100px;height:100px}\
         #between{position:absolute;z-index:1;left:0;top:0}</style>\
         <div id=with></div><div id=between></div>",
    );
    assert_eq!(ids_at(&mut page, 50, 50), "with,between,with,body,html");
}

/// SVG 2 §16.5 with CSSOM View §5: overlapping shapes are all listed, topmost first, then the
/// groups that hold the point, innermost first; a `text` element only where its own text is hit.
#[test]
fn every_svg_element_under_the_point_is_listed() {
    let mut page = page_with(
        "<!doctype html><style>body{margin:0}</style>\
         <svg id=svg width=300 height=300>\
         <g id=outer><g id=inner>\
         <rect id=low x=0 y=0 width=100 height=100 />\
         <rect id=high x=10 y=10 width=80 height=80 />\
         <rect id=far x=200 y=0 width=50 height=50 /></g></g>\
         <text id=text x=10 y=250><tspan id=span>Some text</tspan></text>\
         </svg>",
    );
    assert_eq!(
        ids_at(&mut page, 50, 50),
        "high,low,inner,outer,svg,body,html"
    );
    assert_eq!(ids_at(&mut page, 5, 5), "low,inner,outer,svg,body,html");
    assert_eq!(ids_at(&mut page, 20, 245), "span,svg,body,html");
    // (in the groups' bounding box, on no shape: no graphics element is hit, SVG 2 §16.4)
    assert_eq!(ids_at(&mut page, 150, 50), "svg,body,html");
}
