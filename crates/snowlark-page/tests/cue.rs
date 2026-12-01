// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! WebVTT §8 (CSS extensions) and §7 (rendering): the `::cue` pseudo-elements and the cues of a
//! showing text track drawn over the video.

use std::time::Duration;

use snowlark_net::{NetConfig, NetThread};
use snowlark_page::{Page, PageOptions, RenderSetup};

fn rendered(net: &NetThread, html: &str) -> Page {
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

fn wait_for(page: &mut Page, js: &str) -> bool {
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    while std::time::Instant::now() < deadline {
        page.turn();
        if eval(page, js) == "true" {
            return true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    false
}

/// WebVTT §8.3 `VTTRegion`: the defaults, the percentage attributes' range check, a cue's
/// `region`; §6.2: a file's regions become the regions of the cues that name them, one object per
/// region.
#[test]
fn vtt_regions() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = rendered(&net, "<video></video>");
    let r = eval(
        &mut page,
        "const g = new VTTRegion();
         const d = [g.id, g.width, g.lines, g.regionAnchorX, g.regionAnchorY, g.viewportAnchorX,
           g.viewportAnchorY, g.scroll];
         try { g.width = 101; d.push('no throw'); } catch (e) { d.push(e.name); }
         g.scroll = 'up'; g.scroll = 'down'; g.lines = -1;
         d.push(g.width, g.scroll, g.lines);
         const c = new VTTCue(0, 1, 'x');
         d.push(String(c.region));
         c.region = g;
         d.push(c.region === g);
         try { c.region = {}; } catch (e) { d.push(e.name); }
         const tr = document.createElement('track');
         document.querySelector('video').appendChild(tr);
         tr.track.mode = 'hidden';
         tr.src = 'data:text/vtt,' + encodeURIComponent(
           'WEBVTT\\n\\nREGION\\nid:a lines:2 width:40%\\n\\n' +
           '00:00.000 --> 00:01.000 region:a\\nx\\n\\n00:00.000 --> 00:01.000 region:a\\ny\\n\\n' +
           '00:00.000 --> 00:01.000\\nz');
         d.join('|')",
    );
    assert_eq!(
        r,
        "|100|3|0|100|0|100||IndexSizeError|100|up|4294967295|null|true|TypeError"
    );
    assert!(wait_for(&mut page, "tr.track.cues.length == 3"));
    let r = eval(
        &mut page,
        "const cs = tr.track.cues;
         [cs[0].region.id, cs[0].region.lines, cs[0].region.width, cs[0].region === cs[1].region,
          cs[2].region].join('|')",
    );
    assert_eq!(r, "a|2|40|true|");
}

/// WebVTT §8.2.1: `::cue` and `::cue(<compound-selector-list>)` are pseudo-elements; a rule with
/// one is kept (a selector list holding one is no longer dropped whole), its selector serializes
/// as written, `@supports selector()` knows it, and the single-colon forms stay invalid. §8.2.2:
/// `:past` and `:future` are pseudo-classes.
#[test]
fn cue_pseudo_elements_parse_and_serialize() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = rendered(
        &net,
        "<!doctype html><style>
           video::cue { color: lime }
           ::cue(b, .loud) { color: red }
           ::cue(v[voice='Bob']) { color: blue }
           ::cue(:past), :future { color: gray }
           .a, video::cue { color: green }
           :cue { color: red }
           ::cue(b c) { color: red }
         </style>",
    );
    let r = eval(
        &mut page,
        "const s = [...document.styleSheets[0].cssRules].map(r => r.selectorText);
         const q = s => { try { return String(document.querySelector(s)); } catch (e) { return e.name; } };
         [...s, CSS.supports('selector(::cue)'), CSS.supports('selector(::cue(.x))'),
          CSS.supports('selector(:cue)'), q('::cue(v)'), q('video:past'), q('::cue(a b)')].join('|')",
    );
    assert_eq!(
        r,
        "video::cue|::cue(b, .loud)|::cue(v[voice=\"Bob\"])|::cue(:past), :future|.a, video::cue\
         |true|true|false|null|null|SyntaxError"
    );
}
