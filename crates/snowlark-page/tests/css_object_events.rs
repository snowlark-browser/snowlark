// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! A `CSSAnimation` or `CSSTransition` object that script drives (seeks, finishes, cancels) fires
//! its events from the phase changes of its own associated effect (CSS Animations 2 §4.1, CSS
//! Transitions 2 §5.2): seeking it back from the after phase, or clearing its effect, gives the
//! events of that change.

use std::time::{Duration, Instant};

use snowlark_net::{NetConfig, NetThread};
use snowlark_page::{Page, PageOptions, RenderSetup};

/// Runs `script` (which sets `done` when it has finished) on a page with `@keyframes anim`, and
/// returns its `log`.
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
             const once = (d, n) => new Promise(r => d.addEventListener(n, r, {{ once: true }}));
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
    assert!(done, "all the events arrive: {log}");
    log
}

#[test]
fn a_finished_transition_seeked_back_to_its_before_phase_starts_and_ends_again() {
    let log = run(
        "const d = document.createElement('div');
         d.style.transition = 'margin-left 100s 100s';
         document.body.append(d);
         for (const n of ['run', 'start', 'end', 'cancel']) d['ontransition' + n] = e => log.push(e.type + ' ' + e.elapsedTime);
         getComputedStyle(d).marginLeft;
         d.style.marginLeft = '100px';
         const t = d.getAnimations()[0];
         t.finish();
         await once(d, 'transitionend');
         log.push('|');
         t.currentTime = 0;
         await once(d, 'transitionend');",
    );
    assert_eq!(
        log,
        "transitionrun 0,transitionstart 0,transitionend 100,|,transitionstart 100,transitionend 0"
    );
}

/// Without an associated effect, an animation is in the after phase at a current time of zero or
/// more (CSS Animations 2 §4.1): clearing a running one's effect ends it.
#[test]
fn a_running_animation_whose_effect_is_cleared_ends() {
    let log = run(
        "const d = document.createElement('div');
         d.style.animation = 'anim 100s';
         document.body.append(d);
         for (const n of ['start', 'iteration', 'end', 'cancel']) d['onanimation' + n] = e => log.push(e.type + ' ' + e.elapsedTime);
         const a = d.getAnimations()[0];
         await once(d, 'animationstart');
         log.push('|');
         a.currentTime = 50000;
         a.effect = null;
         log.push(a.playState);
         await once(d, 'animationend');",
    );
    assert_eq!(log, "animationstart 0,|,finished,animationend 0");
}

/// CSS Animations 2 §4.2: a `CSSAnimation` script canceled keeps its animation, idle: it applies
/// nothing and is not listed, seeking or playing it again applies its keyframes and lists it
/// again, and changes to its `animation-*` values leave it idle.
#[test]
fn a_canceled_css_animation_can_be_seeked_and_played_again() {
    let log = run("const d = document.createElement('div');
         d.style.animation = 'anim 100s linear -50s';
         document.body.append(d);
         const a = d.getAnimations()[0];
         await a.ready;
         const ml = () => getComputedStyle(d).marginLeft;
         a.cancel();
         log.push(ml(), d.getAnimations().length);
         a.currentTime = 25000;
         log.push(ml(), a.playState);
         a.cancel();
         a.play();
         log.push(ml(), d.getAnimations().length, d.getAnimations()[0] === a);
         await a.ready;
         log.push(a.playState);
         a.cancel();
         d.style.animationDuration = '200s';
         log.push(ml(), a.playState, d.getAnimations().length);");
    assert_eq!(log, "0px,0,75px,paused,50px,1,true,running,0px,idle,0");
}
