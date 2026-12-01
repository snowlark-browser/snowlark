// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Scroll-driven Animations 1: the timeline properties, and `ScrollTimeline` and `ViewTimeline`
//! reading the progress of a scroll container.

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

/// A 100 px tall scroller (`id=s`) of 500 px of content holding a 50 px subject (`id=t`) 300 px
/// down, and a box that does not scroll (`id=n`).
const SCROLLER: &str = "<!doctype html><body style='margin:0'>
    <div id=s style='width:100px;height:100px;overflow:auto'>
      <div style='height:300px'></div><div id=t style='height:50px'></div>
      <div style='height:150px'></div>
    </div>
    <div id=n style='height:50px'></div>";

#[test]
fn timeline_properties_parse_and_compute() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = rendered(&net, SCROLLER);
    let r = eval(
        &mut page,
        "const n = document.getElementById('n');
         n.style.scrollTimeline = '--a x';
         n.style.viewTimeline = '--b inline 10px auto';
         n.style.timelineScope = '--a, --b';
         n.style.animationRange = 'entry 10% exit';
         const c = getComputedStyle(n);
         [c.scrollTimelineName, c.scrollTimelineAxis, c.viewTimelineName, c.viewTimelineAxis,
          c.viewTimelineInset, c.timelineScope, c.animationRangeStart, c.animationRangeEnd,
          CSS.supports('scroll-timeline', '--x block'),
          CSS.supports('view-timeline-inset', 'none')].join('|')",
    );
    assert_eq!(
        r,
        "--a|x|--b|inline|10px auto|--a, --b|entry 10%|exit|true|false"
    );
}

#[test]
fn a_scroll_timeline_reads_its_source_scroll_progress() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = rendered(&net, SCROLLER);
    let r = eval(
        &mut page,
        "const s = document.getElementById('s');
         const t = new ScrollTimeline({source: s});
         const out = [t.source === s, t.axis, String(t.duration), String(t.currentTime)];
         s.scrollTop = 100;
         out.push(String(t.currentTime));
         out.push(String(new ScrollTimeline({source: s, axis: 'x'}).currentTime));
         out.push(String(new ScrollTimeline({source: null}).currentTime));
         out.push(new ScrollTimeline().source === document.scrollingElement);
         out.push(String(new ScrollTimeline({source: document.getElementById('n')}).currentTime));
         let threw = false;
         try { new ScrollTimeline({axis: 'auto'}); } catch (e) { threw = e instanceof TypeError; }
         out.push(threw);
         out.join('|')",
    );
    assert_eq!(r, "true|block|100%|0%|25%|null|null|true|null|true");
}

#[test]
fn a_script_animation_on_a_scroll_timeline_follows_the_scroll_position() {
    // Web Animations 2: on a progress-based timeline the effect's auto duration fills the timeline,
    // the start time is aligned with its start once the animation is ready, and times are
    // percentages.
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = rendered(&net, SCROLLER);
    let r = eval(
        &mut page,
        "const s = document.getElementById('s');
         const n = document.getElementById('n');
         window.A = n.animate([{opacity: 0}, {opacity: 1}],
                              {timeline: new ScrollTimeline({source: s}), fill: 'both'});
         [A.playState, A.pending, String(A.startTime)].join('|')",
    );
    assert_eq!(r, "running|true|null");
    page.update_the_rendering();
    eval(&mut page, "document.getElementById('s').scrollTop = 100");
    page.update_the_rendering();
    let r = eval(
        &mut page,
        "let threw = false;
         try { A.currentTime = 10; } catch (e) { threw = e instanceof TypeError; }
         [A.pending, String(A.startTime), String(A.currentTime),
          getComputedStyle(document.getElementById('n')).opacity,
          String(A.effect.getComputedTiming().duration), threw].join('|')",
    );
    assert_eq!(r, "false|0%|25%|0.25|100%|true");
    let r = eval(
        &mut page,
        "A.currentTime = CSS.percent(50);
         A.pause();
         [A.playState, String(A.currentTime)].join('|')",
    );
    assert_eq!(r, "paused|50%");
}

#[test]
fn a_view_timeline_reads_its_subject_cover_range() {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = rendered(&net, SCROLLER);
    let r = eval(
        &mut page,
        "const s = document.getElementById('s');
         const subject = document.getElementById('t');
         const v = new ViewTimeline({subject});
         // (cover: from 300 - 100 = 200 to 300 + 50 = 350)
         const out = [v.source === s, v.subject === subject, String(v.startOffset),
                      String(v.endOffset), String(v.currentTime)];
         s.scrollTop = 275;
         out.push(String(v.currentTime));
         const inset = new ViewTimeline({subject, inset: '10px 20%'});
         out.push(String(inset.startOffset), String(inset.endOffset));
         const seq = new ViewTimeline({subject, inset: [CSS.px(5), new CSSKeywordValue('auto')]});
         out.push(String(seq.startOffset), String(seq.endOffset));
         let threw = false;
         try { new ViewTimeline({subject, inset: '1px 2px 3px'}); } catch (e) {
           threw = e instanceof TypeError;
         }
         out.push(threw);
         out.join('|')",
    );
    assert_eq!(
        r,
        "true|true|200px|350px|-133.333%|50%|220px|340px|200px|345px|true"
    );
}
