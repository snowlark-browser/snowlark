// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! A new CSS animation or transition is played (CSS Animations 2 §4.2, CSS Transitions 2 §4), so
//! its object is play-pending, with no start time, until a rendering update shows it; a change of
//! `animation-play-state` pauses or plays a `CSSAnimation` unless script played or paused it.
//! Transitions sort by when they were generated.

use std::time::{Duration, Instant};

use snowlark_net::{NetConfig, NetThread};
use snowlark_page::{Page, PageOptions, RenderSetup};

/// Runs `script` on a page with `@keyframes anim` and returns its `log`.
fn run(script: &str) -> String {
    let net = NetThread::start(NetConfig::default()).unwrap();
    let mut page = Page::new(PageOptions {
        net: Some(net.client()),
        viewport: (800, 600),
        render: Some(RenderSetup::new().unwrap()),
        ..Default::default()
    });
    page.load_html(
        "<!doctype html><style>@keyframes anim { from { margin-left: 0px } to { margin-left: 100px } }</style><body>",
        &url::Url::parse("http://example.test/").unwrap(),
    );
    assert!(page.run_until_settled(Duration::from_secs(60)), "settles");
    page.eval(
        &format!(
            "window.log = [];
             (async () => {{ {script}; window.done = 'yes'; }})().catch(e => {{ log.push('threw ' + e); window.done = 'yes'; }});"
        ),
        "test.js",
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_millis(3000);
    let done = page.run_until(deadline, |p| {
        p.global_string("done").as_deref() == Some("yes")
    });
    let log = page.eval("log.join(',')", "test.js").unwrap();
    assert!(done, "the script finishes: {log}");
    log
}

#[test]
fn a_new_css_animation_or_transition_is_pending_until_a_rendering_update() {
    let log = run("const d = document.createElement('div');
         document.body.append(d);
         d.style.animation = 'anim 100s';
         const a = d.getAnimations()[0];
         log.push(a.pending, a.playState, a.startTime, a.currentTime);
         await a.ready;
         log.push(a.pending, a.startTime !== null);
         const p = document.createElement('div');
         p.style.animation = 'anim 100s paused';
         document.body.append(p);
         const b = p.getAnimations()[0];
         log.push(b.pending, b.playState);
         await b.ready;
         log.push(b.pending, b.playState);
         const t = document.createElement('div');
         t.style.transition = 'margin-left 100s';
         document.body.append(t);
         getComputedStyle(t).marginLeft;
         t.style.marginLeft = '100px';
         const c = t.getAnimations()[0];
         log.push(c.pending, c.startTime);
         await c.ready;
         log.push(c.pending, c.startTime !== null);");
    assert_eq!(
        log,
        "true,running,,0,false,true,true,paused,false,paused,true,,false,true"
    );
}

/// The ready promise resolves before the events of the update that ends the pending state.
#[test]
fn a_css_animations_ready_promise_resolves_before_its_animationstart() {
    let log = run("const d = document.createElement('div');
         document.body.append(d);
         d.style.animation = 'anim 1ms';
         const a = d.getAnimations()[0];
         a.ready.then(() => log.push('ready'));
         await new Promise(r => d.addEventListener('animationstart', () => { log.push('start'); r(); }));");
    assert_eq!(log, "ready,start");
}

/// A style change that removes a pending animation rejects its ready promise.
#[test]
fn removing_a_pending_css_animation_rejects_its_ready_promise() {
    let log = run("const d = document.createElement('div');
         document.body.append(d);
         d.style.animation = 'anim 100s';
         const a = d.getAnimations()[0];
         const ready = a.ready;
         d.style.animation = '';
         getComputedStyle(d).animationName;
         await ready.then(() => log.push('resolved'), e => log.push(e.name));
         log.push(a.playState);");
    assert_eq!(log, "AbortError,idle");
}

/// Changing `animation-play-state` pauses or plays the object with a new ready promise; once
/// script plays or pauses it, the style's play state no longer does.
#[test]
fn animation_play_state_drives_the_object_until_script_plays_or_pauses_it() {
    let log = run("const d = document.createElement('div');
         document.body.append(d);
         d.style.animation = 'anim 100s';
         const a = d.getAnimations()[0];
         await a.ready;
         const first = a.ready;
         d.style.animationPlayState = 'paused';
         const second = a.ready;
         log.push(second !== first, a.pending, a.playState);
         a.pause();
         log.push(a.ready === second);
         await a.ready;
         d.style.animationPlayState = 'running';
         log.push(a.playState);
         d.style.animationPlayState = 'paused';
         log.push(a.playState);
         const e = document.createElement('div');
         document.body.append(e);
         e.style.animation = 'anim 100s paused';
         const b = e.getAnimations()[0];
         b.play();
         e.style.animationPlayState = 'running';
         getComputedStyle(e).animationPlayState;
         e.style.animationPlayState = 'paused';
         log.push(b.playState);");
    assert_eq!(log, "true,true,paused,true,paused,paused,running");
}

/// An object its style paused (its model leads now) still takes up its style's new timing.
#[test]
fn a_css_animation_paused_by_style_takes_up_a_new_duration() {
    let log = run("const d = document.createElement('div');
         document.body.append(d);
         d.style.animation = 'anim 100s';
         d.getAnimations()[0];
         d.style.animationPlayState = 'paused';
         const a = d.getAnimations()[0];
         d.style.animationDuration = '200s';
         log.push(d.getAnimations()[0] === a, a.effect.getTiming().duration);");
    assert_eq!(log, "true,200000");
}

/// CSS Transitions 2 §4.1: transitions sort by when they were generated, then by property name;
/// script drives one of the transitions a style change made for several properties, not all.
#[test]
fn css_transitions_sort_by_generation_and_are_driven_one_by_one() {
    let log = run("const d = document.createElement('div');
         d.style.cssText = 'transform: translate(0px); opacity: 0; margin-left: 0px; margin-top: 0px';
         document.body.append(d);
         getComputedStyle(d).transform;
         d.style.transition = 'all 100s linear';
         d.style.transform = 'translate(100px)';
         d.getAnimations();
         d.style.opacity = '1';
         log.push(d.getAnimations().map(a => a.transitionProperty).join('/'));
         d.style.marginLeft = '100px';
         d.style.marginTop = '100px';
         const [l, t] = d.getAnimations().slice(2);
         l.currentTime = 50000;
         log.push(l.transitionProperty, getComputedStyle(d).marginLeft, getComputedStyle(d).marginTop);");
    assert_eq!(log, "transform/opacity,margin-left,50px,0px");
}

/// CSS Animations 2 §4.2: the cancel events of animations a style change removes go in the order
/// of `animation-name` as it was when they were canceled, after a change of its order.
#[test]
fn cancel_events_follow_the_reordered_animation_name() {
    let log = run("const s = document.createElement('style');
         s.textContent = '@keyframes b { to { margin-top: 10px } } @keyframes c { to { padding-top: 10px } }';
         document.head.append(s);
         const d = document.createElement('div');
         document.body.append(d);
         const frame = () => new Promise(r => requestAnimationFrame(r));
         d.style.animation = 'anim 100s, b 100s, c 100s';
         const all = d.getAnimations();
         let starts = 0;
         await new Promise(r => d.addEventListener('animationstart', () => { if (++starts == 3) r(); }));
         d.addEventListener('animationcancel', e => log.push(e.animationName));
         d.style.animation = 'b 100s, anim 100s, c 100s';
         getComputedStyle(d).animationName;
         d.style.animation = 'c 100s';
         // (reading a ready promise brings the style up to date: the cancels happen here)
         all[0].ready;
         await frame(); await frame(); await frame();");
    assert_eq!(log, "b,anim");
}
