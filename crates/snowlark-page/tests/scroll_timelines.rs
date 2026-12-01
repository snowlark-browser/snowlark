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

/// The scroller of [`SCROLLER`] with a keyframes rule and the style each test gives its subject.
fn css_scroller(style: &str) -> String {
    format!(
        "<!doctype html><style>@keyframes fade {{ from {{ opacity: 0 }} to {{ opacity: 1 }} }}
         {style}</style>
         <body style='margin:0'>
         <div id=s style='width:100px;height:100px;overflow:auto'>
           <div style='height:300px'></div><div id=t style='height:50px'></div>
           <div style='height:150px'></div>
         </div>"
    )
}

#[test]
fn a_css_animation_on_scroll_follows_its_scroller() {
    // CSS Animations 2 §3, Scroll-driven Animations 1 §2.2: `animation-timeline: scroll()` runs
    // the animation on its nearest scroller's scroll progress timeline (an auto duration fills it).
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = rendered(
        &net,
        &css_scroller("#t { animation: fade linear both; animation-timeline: scroll(); }"),
    );
    page.update_the_rendering();
    eval(&mut page, "document.getElementById('s').scrollTop = 200");
    page.update_the_rendering();
    let r = eval(
        &mut page,
        "const t = document.getElementById('t');
         const [a] = t.getAnimations();
         [getComputedStyle(t).opacity, a.timeline instanceof ScrollTimeline,
          a.timeline.source === document.getElementById('s'), String(a.currentTime),
          a.playState].join('|')",
    );
    assert_eq!(r, "0.5|true|true|50%|running");
}

#[test]
fn a_css_animation_on_a_named_timeline_follows_its_declaring_element() {
    // Scroll-driven Animations 1 §4.1: a name resolves to the timeline its element or an ancestor
    // declares (`scroll-timeline`, `view-timeline`), else to the one the document declares by
    // that name; a `timeline-scope` naming it keeps its subtree's declaration to its subtree.
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = rendered(
        &net,
        &css_scroller(
            "#s { scroll-timeline: --s; }
             #s:not(.open) { timeline-scope: --v; }
             #t { view-timeline: --v; }
             #t > i { display: block; animation: fade linear both; animation-timeline: --s; }
             #u { animation: fade linear both; animation-timeline: --s; }
             #w { animation: fade linear both; animation-timeline: --v; }",
        ),
    );
    eval(
        &mut page,
        "document.getElementById('t').append(document.createElement('i'));
         document.body.insertAdjacentHTML('beforeend', '<div id=u></div><div id=w></div>');",
    );
    page.update_the_rendering();
    eval(&mut page, "document.getElementById('s').scrollTop = 200");
    page.update_the_rendering();
    let q = "[document.querySelector('#t > i'), document.getElementById('u'),
              document.getElementById('w')].map(e => getComputedStyle(e).opacity).join('|')";
    // (#u finds --s in the document; --v is #s's, out of #w's reach: inactive, no effect)
    assert_eq!(eval(&mut page, q), "0.5|0.5|1");
    eval(&mut page, "document.getElementById('s').className = 'open'");
    page.update_the_rendering();
    eval(&mut page, "document.getElementById('s').scrollTop = 275");
    page.update_the_rendering();
    // (--v now reaches #w: #t's cover range is 200 to 350)
    assert_eq!(eval(&mut page, q), "0.6875|0.6875|0.5");
}

#[test]
fn a_css_animation_on_view_follows_its_subject() {
    // Scroll-driven Animations 1 §3.3: `view()` runs it on its element's view progress timeline
    // (cover: from 200 to 350 here).
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = rendered(
        &net,
        &css_scroller("#t { animation: fade linear both; animation-timeline: view(); }"),
    );
    page.update_the_rendering();
    eval(&mut page, "document.getElementById('s').scrollTop = 275");
    page.update_the_rendering();
    let r = eval(
        &mut page,
        "const t = document.getElementById('t');
         const [a] = t.getAnimations();
         [getComputedStyle(t).opacity, a.timeline instanceof ViewTimeline,
          a.timeline.subject === t].join('|')",
    );
    assert_eq!(r, "0.5|true|true");
}

#[test]
fn a_css_animation_on_no_timeline_holds_at_zero_and_on_an_unknown_one_has_no_effect() {
    // CSS Animations 2 §3: `animation-timeline: none` gives it no timeline: played, its current
    // time is held at zero. A name no timeline answers to is an inactive timeline: no effect.
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = rendered(
        &net,
        &css_scroller(
            "#t { animation: fade 1s linear; animation-timeline: none; }
             #s { animation: fade 1s linear; animation-timeline: --unknown; }",
        ),
    );
    page.update_the_rendering();
    std::thread::sleep(Duration::from_millis(50));
    page.update_the_rendering();
    let r = eval(
        &mut page,
        "[getComputedStyle(document.getElementById('t')).opacity,
          getComputedStyle(document.getElementById('s')).opacity].join('|')",
    );
    assert_eq!(r, "0|1");
}

#[test]
fn a_css_animation_runs_over_its_animation_range() {
    // Scroll-driven Animations 1 §4.2 `animation-range`, §3.3.1 named ranges: the subject (50 px
    // at 300) covers 200 to 350; entry is 200 to 250, exit 300 to 350. On a scroll timeline a
    // percentage is of the whole scroll range (400 px).
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = rendered(
        &net,
        &css_scroller(
            "#t { animation: fade linear both; animation-timeline: view(); }
             #t > i { display: block; animation: fade linear both; animation-timeline: scroll(nearest);
                      animation-range: 25% 75%; }
             #t.entry { animation-range: entry; }
             #t.exit { animation-range: exit; }",
        ),
    );
    eval(
        &mut page,
        "document.getElementById('t').append(document.createElement('i'))",
    );
    let at = |page: &mut Page, class: &str, top: u32| {
        eval(
            page,
            &format!(
                "document.getElementById('t').className = '{class}';
                 document.getElementById('s').scrollTop = {top}"
            ),
        );
        page.update_the_rendering();
        page.update_the_rendering();
        eval(
            page,
            "[getComputedStyle(document.getElementById('t')).opacity,
              getComputedStyle(document.querySelector('#t > i')).opacity].join('|')",
        )
    };
    // (the scroll animation's range is 100 to 300)
    assert_eq!(at(&mut page, "entry", 225), "0.5|0.625");
    assert_eq!(at(&mut page, "exit", 325), "0.5|1");
    assert_eq!(at(&mut page, "exit", 200), "0|0.5");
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
