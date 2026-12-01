// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The Media Session API through the page: `navigator.mediaSession`, its playback state, action
//! handlers and position state, and `MediaMetadata` with its artwork and chapters.

use std::time::Duration;

use snowlark_page::{Page, PageOptions};

fn page() -> Page {
    let mut page = Page::new(PageOptions::default());
    page.load_html(
        "<!doctype html>",
        &url::Url::parse("https://example.test/dir/").unwrap(),
    );
    assert!(page.run_until_settled(Duration::from_secs(60)), "settles");
    page
}

fn eval(page: &mut Page, js: &str) -> String {
    match page.eval(js, "test.js") {
        Ok(v) => v,
        Err(e) => panic!("{js}: threw {e}"),
    }
}

const NAME: &str =
    "const name = f => { try { f(); return 'no throw' } catch (e) { return e.name } };";

#[test]
fn the_session_is_one_object_with_a_playback_state() {
    let mut p = page();
    let r = eval(
        &mut p,
        "const s = navigator.mediaSession, seen = [s.playbackState];\
         for (const v of ['paused', 'playing', 'invalid', '', 'none']) { s.playbackState = v; seen.push(s.playbackState); }\
         [typeof MediaSession, s === navigator.mediaSession, s instanceof MediaSession, s.metadata, seen.join('/')].join()",
    );
    assert_eq!(
        r,
        "function,true,true,,none/paused/playing/playing/playing/none"
    );
}

#[test]
fn action_handlers_take_the_known_actions() {
    let mut p = page();
    let r = eval(
        &mut p,
        &format!(
            "{NAME} const s = navigator.mediaSession, out = [];\
             for (const a of ['play', 'pause', 'previoustrack', 'nexttrack', 'seekbackward', 'seekforward', 'stop', 'seekto',\
                              'skipad', 'togglemicrophone', 'togglecamera', 'togglescreenshare', 'hangup', 'previousslide',\
                              'nextslide', 'enterpictureinpicture', 'voiceactivity'])\
               out.push(name(() => {{ s.setActionHandler(a, () => {{}}); s.setActionHandler(a, null); }}));\
             out.push(name(() => s.setActionHandler('invalid', null)), name(() => s.setActionHandler('play', 5)),\
                      name(() => s.setActionHandler()));\
             [...new Set(out.slice(0, 17))].join() + '|' + out.slice(17).join()"
        ),
    );
    assert_eq!(r, "no throw|TypeError,TypeError,TypeError");
}

#[test]
fn position_state_is_validated() {
    let mut p = page();
    let r = eval(
        &mut p,
        &format!(
            "{NAME} const s = navigator.mediaSession;\
             [name(() => s.setPositionState()), name(() => s.setPositionState(null)), name(() => s.setPositionState({{}})),\
              name(() => s.setPositionState({{ duration: 60.9, position: 10.1, playbackRate: 1.5 }})),\
              name(() => s.setPositionState({{ duration: 60.9, position: 10.1, playbackRate: -2 }})),\
              name(() => s.setPositionState({{ duration: 0 }})),\
              name(() => s.setPositionState({{ duration: Infinity, position: 5 }})),\
              name(() => s.setPositionState({{ duration: -1 }})),\
              name(() => s.setPositionState({{ duration: 10, position: -1 }})),\
              name(() => s.setPositionState({{ duration: 10, position: 20 }})),\
              name(() => s.setPositionState({{ duration: 10, playbackRate: 0 }})),\
              name(() => s.setPositionState({{ position: 5 }})),\
              name(() => s.setPositionState({{ duration: 'x' }}))].join()"
        ),
    );
    assert_eq!(
        r,
        "no throw,no throw,no throw,no throw,no throw,no throw,no throw,\
         TypeError,TypeError,TypeError,TypeError,TypeError,TypeError"
    );
}

#[test]
fn the_capture_state_calls_resolve() {
    let mut p = page();
    eval(
        &mut p,
        "window.out = []; const s = navigator.mediaSession;\
         Promise.all([s.setMicrophoneActive(true), s.setCameraActive(false), s.setScreenshareActive(true)])\
           .then(v => out.push(v.join('/') + '/' + v.length)); 0",
    );
    assert!(p.run_until_settled(Duration::from_secs(60)));
    assert_eq!(eval(&mut p, "out.join()"), "///3");
}

#[test]
fn metadata_is_set_and_read_back() {
    let mut p = page();
    let r = eval(
        &mut p,
        &format!(
            "{NAME} const s = navigator.mediaSession, out = [];\
             const a = new MediaMetadata({{}}), b = new MediaMetadata();\
             out.push([a.title, a.artist, a.album, a.artwork.length, a.chapterInfo.length, b.title].join('/'));\
             s.metadata = a; out.push(s.metadata === a); a.title = 'foo'; out.push(s.metadata.title);\
             s.metadata = null; out.push(s.metadata);\
             out.push(name(() => new MediaMetadata('foobar')), name(() => new MediaMetadata(42)),\
                      name(() => {{ s.metadata = {{}}; }}), name(() => {{ s.metadata = 5; }}));\
             out.push(new MediaMetadata({{ randomValueThatWillNotBeAdded: 1 }}).randomValueThatWillNotBeAdded);\
             out.join('|')"
        ),
    );
    assert_eq!(
        r,
        "///0/0/|true|foo||TypeError|TypeError|TypeError|TypeError|"
    );
}

#[test]
fn artwork_urls_resolve_and_the_array_is_frozen() {
    let mut p = page();
    let r = eval(
        &mut p,
        &format!(
            "{NAME} const m = new MediaMetadata({{ title: 't', artist: 'a', album: 'b',\
               artwork: [{{ src: 'http://example.com/1', sizes: '1x1', type: 'image/png' }}, {{ src: 'icon.png' }},\
                         {{ src: '/abs.png', sizes: '40x40', ignored: 5 }}] }}), out = [];\
             out.push(m.artwork.length, m.artwork[0].src, m.artwork[0].sizes, m.artwork[0].type);\
             out.push(m.artwork[1].src, m.artwork[1].sizes === '', m.artwork[2].src, Object.keys(m.artwork[2]).sort().join('+'));\
             out.push(name(() => m.artwork.push({{ src: 'x' }})), Object.isFrozen(m.artwork), Object.isFrozen(m.artwork[0]));\
             m.artwork[0].src = 'bar'; out.push(m.artwork[0].src);\
             m.artwork = [{{ src: 'x.png', sizes: '40x40', type: 'image/png', extra: 1 }}];\
             out.push(m.artwork.length, m.artwork[0].src, m.artwork[0].sizes);\
             out.push(name(() => {{ m.artwork = [{{}}]; }}), name(() => {{ m.artwork = [5]; }}), name(() => {{ m.artwork = 5; }}),\
                      name(() => {{ m.artwork = [{{ src: 'http://' }}]; }}), m.artwork[0].src);\
             out.push(name(() => new MediaMetadata({{ artwork: [{{ src: 'http://' }}] }})), name(() => new MediaMetadata({{ artwork: [{{}}] }})));\
             out.join('|')"
        ),
    );
    assert_eq!(
        r,
        "3|http://example.com/1|1x1|image/png|\
         https://example.test/dir/icon.png|true|https://example.test/abs.png|sizes+src+type|\
         TypeError|true|true|http://example.com/1|\
         1|https://example.test/dir/x.png|40x40|\
         TypeError|TypeError|TypeError|TypeError|https://example.test/dir/x.png|\
         TypeError|TypeError"
    );
}

#[test]
fn chapters_are_read_only() {
    let mut p = page();
    let r = eval(
        &mut p,
        "const m = new MediaMetadata({ chapterInfo: [\
           { title: 'Chapter 1', startTime: 0, artwork: [{ src: 'http://chapterexample.com/1', sizes: '128x128', type: 'image/png' }] },\
           { title: 'Chapter 2', startTime: 16, artwork: [] }] });\
         const c = m.chapterInfo; m.chapterInfo = [{ title: 'Chapter 3' }];\
         [c.length, m.chapterInfo.length, c[0].title, c[0].startTime, c[0].artwork[0].src, c[0].artwork[0].sizes,\
          c[1].title, c[1].startTime, c[1].artwork.length, c[0] instanceof ChapterInformation,\
          Object.isFrozen(m.chapterInfo), m.chapterInfo === m.chapterInfo, c[0].artwork === c[0].artwork].join()",
    );
    assert_eq!(
        r,
        "2,2,Chapter 1,0,http://chapterexample.com/1,128x128,Chapter 2,16,0,true,true,true,true"
    );
}
