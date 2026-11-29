// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! CSS Values 4 §6.1.1: the `lh` and `rlh` units are the computed `line-height` of the element (of
//! the root), with `normal` resolved from the first available font as line layout uses it.

use std::time::Duration;

use snowlark_net::{NetConfig, NetThread};
use snowlark_page::{Page, PageOptions, RenderSetup};

#[test]
fn lh_with_a_normal_line_height_is_one_line_of_text() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = Page::new(PageOptions {
        net: Some(net.client()),
        viewport: (400, 300),
        render: Some(RenderSetup::new().unwrap()),
        ..Default::default()
    });
    page.load_html(
        "<!doctype html><style>html { font: 20px Arial; line-height: normal }\
         div { font: 12px Arial }</style>\
         <div id=normal style='height: 1lh'></div>\
         <div id=text>x</div>\
         <div id=fixed style='line-height: 20px; height: 2lh'></div>\
         <div id=root style='height: 1rlh'></div>\
         <div id=roottext style='font-size: 20px'>x</div>",
        &url::Url::parse("http://example.test/").unwrap(),
    );
    assert!(page.run_until_settled(Duration::from_secs(60)), "settles");
    let v = page
        .eval(
            "[normal, text, fixed, root, roottext].map(e => e.getBoundingClientRect().height).join(' ')",
            "test.js",
        )
        .unwrap();
    let h: Vec<f32> = v.split(' ').map(|s| s.parse().unwrap()).collect();
    // `1lh` under `line-height: normal` is the height of a line of text in the same font (it was 0).
    assert!(h[1] > 12.0, "{v}");
    assert_eq!(h[0], h[1], "{v}");
    assert_eq!(h[2], 40.0, "{v}");
    // `rlh` takes the root's font: one line of 20px Arial.
    assert_eq!(h[3], h[4], "{v}");
}
