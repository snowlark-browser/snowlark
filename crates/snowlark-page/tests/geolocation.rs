// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The Geolocation API through the page: `navigator.geolocation` without a location service
//! (every request is denied, in a task), with one the embedder lends, its secure context and
//! fully active checks, and the watch ids.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use snowlark_page::{
    AutomationGeolocation, GeolocationAsk, GeolocationFailure, GeolocationFix, GeolocationInbox,
    GeolocationNews, GeolocationPermission, GeolocationSource, Page, PageOptions,
};

fn page_at(html: &str, url: &str) -> Page {
    let mut page = Page::new(PageOptions::default());
    page.load_html(html, &url::Url::parse(url).unwrap());
    assert!(page.run_until_settled(Duration::from_secs(60)), "settles");
    page
}

fn page(html: &str) -> Page {
    page_at(html, "https://example.test/")
}

fn eval(page: &mut Page, js: &str) -> String {
    match page.eval(js, "test.js") {
        Ok(v) => v,
        Err(e) => panic!("{js}: threw {e}"),
    }
}

fn settle(page: &mut Page) {
    assert!(page.run_until_settled(Duration::from_secs(60)), "settles");
}

/// A location service that answers what it was given, at once: the permission is granted unless
/// the answer is a denial.
struct Source(Result<GeolocationFix, GeolocationFailure>);

impl GeolocationSource for Source {
    fn ask(&self, ask: GeolocationAsk, inbox: &Arc<GeolocationInbox>) {
        let GeolocationAsk::Start { id, .. } = ask else {
            return;
        };
        let granted = self.0 != Err(GeolocationFailure::PermissionDenied);
        inbox.deliver(
            id,
            GeolocationNews::Permission(if granted {
                GeolocationPermission::Granted
            } else {
                GeolocationPermission::Denied
            }),
        );
        if granted {
            inbox.deliver(
                id,
                match self.0 {
                    Ok(fix) => GeolocationNews::Position(fix),
                    Err(f) => GeolocationNews::Failure(f),
                },
            );
        }
    }
}

/// A source that records the asks and answers only when the test says so (a prompt the user has
/// not answered yet).
#[derive(Default)]
struct Held {
    asks: Mutex<Vec<GeolocationAsk>>,
    inbox: Mutex<Option<Arc<GeolocationInbox>>>,
}

impl GeolocationSource for Held {
    fn ask(&self, ask: GeolocationAsk, inbox: &Arc<GeolocationInbox>) {
        self.asks.lock().unwrap().push(ask);
        *self.inbox.lock().unwrap() = Some(inbox.clone());
    }
}

impl Held {
    fn tell(&self, id: u64, news: GeolocationNews) {
        self.inbox
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .deliver(id, news);
    }

    fn asks(&self) -> Vec<GeolocationAsk> {
        std::mem::take(&mut *self.asks.lock().unwrap())
    }
}

fn start_id(ask: &GeolocationAsk) -> u64 {
    match ask {
        GeolocationAsk::Start { id, .. } | GeolocationAsk::Query { id, .. } => *id,
        GeolocationAsk::Stop { id } => *id,
    }
}

fn fix() -> GeolocationFix {
    GeolocationFix {
        latitude: 51.478,
        longitude: -0.166,
        accuracy: 100.0,
        altitude: Some(12.5),
        altitude_accuracy: None,
        heading: None,
        speed: Some(0.0),
        timestamp: 1_700_000_000_000,
    }
}

#[test]
fn without_a_location_service_a_request_is_denied_in_a_task() {
    let mut p = page("<!doctype html>");
    let r = eval(
        &mut p,
        "window.out = []; let sync = true;\
         navigator.geolocation.getCurrentPosition(() => out.push('success'), e => {\
           out.push([sync, e instanceof GeolocationPositionError, e.code, e.PERMISSION_DENIED, typeof e.message].join());\
         });\
         sync = false; out.length",
    );
    assert_eq!(r, "0", "the callback is not called before the call returns");
    settle(&mut p);
    assert_eq!(eval(&mut p, "out.join('|')"), "false,true,1,1,string");
}

#[test]
fn a_request_needs_its_callbacks_and_options_to_have_the_right_types() {
    let mut p = page("<!doctype html>");
    let r = eval(
        &mut p,
        "const g = navigator.geolocation, name = f => { try { f(); return 'no throw' } catch (e) { return e.name } };\
         [name(() => g.getCurrentPosition()), name(() => g.getCurrentPosition(null)),\
          name(() => g.getCurrentPosition(() => {}, 4)), name(() => g.getCurrentPosition(() => {}, null, 5)),\
          name(() => g.watchPosition(() => {}, () => {}, 'x')),\
          name(() => g.watchPosition()), name(() => g.clearWatch())].join()",
    );
    assert_eq!(
        r,
        "TypeError,TypeError,TypeError,TypeError,TypeError,TypeError,TypeError"
    );
}

#[test]
fn watch_ids_count_up_and_clear_watch_takes_any_number() {
    let mut p = page("<!doctype html>");
    let r = eval(
        &mut p,
        "window.out = []; const g = navigator.geolocation;\
         const a = g.watchPosition(() => {}, () => out.push('a')), b = g.watchPosition(() => {}, () => out.push('b'));\
         g.clearWatch(a);\
         for (const bad of [NaN, -1, 0, 1000, 2147483648, Infinity, -Infinity]) g.clearWatch(bad);\
         [a > 0, b > a].join()",
    );
    assert_eq!(r, "true,true");
    settle(&mut p);
    // The cleared watch never calls back; the other is denied once.
    assert_eq!(eval(&mut p, "out.join()"), "b");
}

#[test]
fn a_location_service_gives_a_position() {
    let mut p = page("<!doctype html>");
    p.engine()
        .set_geolocation(Some(Arc::new(Source(Ok(fix())))));
    eval(
        &mut p,
        "window.out = [];\
         navigator.geolocation.getCurrentPosition(pos => {\
           const c = pos.coords;\
           out.push([c.latitude, c.longitude, c.accuracy, c.altitude, c.altitudeAccuracy, c.heading, c.speed,\
                     pos.timestamp, pos instanceof GeolocationPosition, c instanceof GeolocationCoordinates].join());\
           out.push(JSON.stringify(pos.toJSON().coords.latitude));\
         }, e => out.push('error ' + e.code)); 0",
    );
    settle(&mut p);
    assert_eq!(
        eval(&mut p, "out.join('|')"),
        "51.478,-0.166,100,12.5,,,0,1700000000000,true,true|51.478"
    );
}

#[test]
fn a_location_service_that_fails_gives_its_code() {
    for (failure, code) in [
        (GeolocationFailure::PermissionDenied, 1),
        (GeolocationFailure::PositionUnavailable, 2),
        (GeolocationFailure::Timeout, 3),
    ] {
        let mut p = page("<!doctype html>");
        p.engine()
            .set_geolocation(Some(Arc::new(Source(Err(failure)))));
        eval(
            &mut p,
            "window.out = []; navigator.geolocation.getCurrentPosition(() => out.push('success'), e => out.push(e.code)); 0",
        );
        settle(&mut p);
        assert_eq!(eval(&mut p, "out.join()"), code.to_string(), "{failure:?}");
    }
    // No time to acquire a position, none cached: the timeout.
    let mut p = page("<!doctype html>");
    p.engine()
        .set_geolocation(Some(Arc::new(Source(Ok(fix())))));
    eval(
        &mut p,
        "window.out = []; navigator.geolocation.getCurrentPosition(() => out.push('success'), e => out.push(e.code),\
           { timeout: 0, maximumAge: 0 }); 0",
    );
    settle(&mut p);
    assert_eq!(eval(&mut p, "out.join()"), "3");
}

#[test]
fn a_page_that_is_not_a_secure_context_is_denied_whatever_the_service_says() {
    let mut p = page_at("<!doctype html>", "http://example.test/");
    p.engine()
        .set_geolocation(Some(Arc::new(Source(Ok(fix())))));
    eval(
        &mut p,
        "window.out = []; navigator.geolocation.getCurrentPosition(() => out.push('success'), e => out.push(e.code)); 0",
    );
    settle(&mut p);
    assert_eq!(eval(&mut p, "out.join()"), "1");
}

#[test]
fn the_permissions_policy_and_a_document_that_is_gone_stop_a_request() {
    let mut p = page(
        "<!doctype html><iframe id=a srcdoc='x'></iframe>\
         <iframe id=b allow=\"geolocation 'none'\" srcdoc='x'></iframe>",
    );
    p.engine()
        .set_geolocation(Some(Arc::new(Source(Ok(fix())))));
    eval(
        &mut p,
        "window.out = [];\
         for (const f of [a, b]) f.contentWindow.navigator.geolocation.getCurrentPosition(\
           () => out.push(f.id + ':success'), e => out.push(f.id + ':' + e.code)); 0",
    );
    settle(&mut p);
    assert_eq!(eval(&mut p, "out.join()"), "a:success,b:1");
    // A navigator whose document is no longer fully active: POSITION_UNAVAILABLE, and a watch id of 0.
    eval(
        &mut p,
        "window.out = []; const g = a.contentWindow.navigator.geolocation; a.remove();\
         window.id = g.watchPosition(() => out.push('success'), e => out.push('watch:' + e.code));\
         g.getCurrentPosition(() => out.push('success'), e => out.push('current:' + e.code)); 0",
    );
    settle(&mut p);
    assert_eq!(eval(&mut p, "String(id)"), "0");
    assert_eq!(eval(&mut p, "out.join()"), "watch:2,current:2");
}

#[test]
fn the_interfaces_are_there() {
    let mut p = page("<!doctype html>");
    let r = eval(
        &mut p,
        "[typeof Geolocation, typeof GeolocationPosition, typeof GeolocationCoordinates,\
          typeof GeolocationPositionError, navigator.geolocation === navigator.geolocation,\
          navigator.geolocation instanceof Geolocation,\
          GeolocationPositionError.PERMISSION_DENIED, GeolocationPositionError.POSITION_UNAVAILABLE,\
          GeolocationPositionError.TIMEOUT].join()",
    );
    assert_eq!(r, "function,function,function,function,true,true,1,2,3");
}

/// §6.1: the source is asked for the top-level origin's permission, and the timeout starts only
/// once permission is granted (a prompt takes as long as the user does).
#[test]
fn the_timeout_starts_once_the_permission_is_granted() {
    let mut p = page("<!doctype html><iframe id=f srcdoc='x' allow='geolocation'></iframe>");
    let held = Arc::new(Held::default());
    p.engine().set_geolocation(Some(held.clone()));
    eval(
        &mut p,
        "window.out = []; f.contentWindow.navigator.geolocation.getCurrentPosition(\
           () => out.push('success'), e => out.push(e.code), { timeout: 30, enableHighAccuracy: true }); 0",
    );
    settle(&mut p);
    std::thread::sleep(Duration::from_millis(60));
    settle(&mut p);
    assert_eq!(
        eval(&mut p, "out.join()"),
        "",
        "no timeout while the prompt is up"
    );
    let asks = held.asks();
    assert_eq!(
        asks,
        [GeolocationAsk::Start {
            id: start_id(&asks[0]),
            origin: "https://example.test".into(),
            high_accuracy: true,
            watch: false,
        }]
    );
    held.tell(
        start_id(&asks[0]),
        GeolocationNews::Permission(GeolocationPermission::Granted),
    );
    settle(&mut p);
    std::thread::sleep(Duration::from_millis(60));
    settle(&mut p);
    assert_eq!(eval(&mut p, "out.join()"), "3");
    // (the request is over: the source hears so)
    assert_eq!(
        held.asks(),
        [GeolocationAsk::Stop {
            id: start_id(&asks[0])
        }]
    );
}

/// §6.1 step 8: a denied (or dismissed) prompt calls back with `PERMISSION_DENIED`, and a watch
/// that was denied is cleared.
#[test]
fn a_denied_prompt_calls_back_with_permission_denied() {
    let mut p = page("<!doctype html>");
    let held = Arc::new(Held::default());
    p.engine().set_geolocation(Some(held.clone()));
    eval(
        &mut p,
        "window.out = []; navigator.geolocation.watchPosition(() => out.push('success'), e => out.push(e.code)); 0",
    );
    settle(&mut p);
    let id = start_id(&held.asks()[0]);
    held.tell(
        id,
        GeolocationNews::Permission(GeolocationPermission::Prompt),
    );
    settle(&mut p);
    assert_eq!(eval(&mut p, "out.join()"), "1");
    assert_eq!(held.asks(), [GeolocationAsk::Stop { id }]);
    // (positions after the denial are not the watch's)
    held.tell(id, GeolocationNews::Position(fix()));
    settle(&mut p);
    assert_eq!(eval(&mut p, "out.join()"), "1");
}

/// A watch calls back with each position until it is cleared; then the source is told to stop.
#[test]
fn a_watch_streams_positions_until_it_is_cleared() {
    let mut p = page("<!doctype html>");
    let held = Arc::new(Held::default());
    p.engine().set_geolocation(Some(held.clone()));
    eval(
        &mut p,
        "window.out = []; window.w = navigator.geolocation.watchPosition(\
           pos => out.push(pos.coords.latitude), e => out.push('e' + e.code)); 0",
    );
    settle(&mut p);
    let asks = held.asks();
    assert!(matches!(
        asks[..],
        [GeolocationAsk::Start { watch: true, .. }]
    ));
    let id = start_id(&asks[0]);
    held.tell(
        id,
        GeolocationNews::Permission(GeolocationPermission::Granted),
    );
    for lat in [1.0, 2.0] {
        held.tell(
            id,
            GeolocationNews::Position(GeolocationFix {
                latitude: lat,
                ..fix()
            }),
        );
    }
    // (an invalid position is dropped)
    held.tell(
        id,
        GeolocationNews::Position(GeolocationFix {
            latitude: 200.0,
            ..fix()
        }),
    );
    held.tell(
        id,
        GeolocationNews::Failure(GeolocationFailure::PositionUnavailable),
    );
    settle(&mut p);
    assert_eq!(eval(&mut p, "out.join()"), "1,2,e2");
    eval(&mut p, "navigator.geolocation.clearWatch(w); 0");
    assert_eq!(held.asks(), [GeolocationAsk::Stop { id }]);
    held.tell(id, GeolocationNews::Position(fix()));
    settle(&mut p);
    assert_eq!(eval(&mut p, "out.join()"), "1,2,e2");
}

/// A watch with a short timeout and no position times out once, not again and again.
#[test]
fn a_watch_times_out_at_most_once_without_a_position() {
    let mut p = page("<!doctype html>");
    let held = Arc::new(Held::default());
    p.engine().set_geolocation(Some(held.clone()));
    eval(
        &mut p,
        "window.out = []; navigator.geolocation.watchPosition(() => out.push('s'), e => out.push(e.code), { timeout: 1 }); 0",
    );
    settle(&mut p);
    let id = start_id(&held.asks()[0]);
    held.tell(
        id,
        GeolocationNews::Permission(GeolocationPermission::Granted),
    );
    for _ in 0..5 {
        settle(&mut p);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(eval(&mut p, "out.join()"), "3");
    held.tell(id, GeolocationNews::Position(fix()));
    settle(&mut p);
    assert_eq!(eval(&mut p, "out.join()"), "3,s");
}

/// §6.6: a cached position no older than `maximumAge`, acquired with the same accuracy, is given
/// without a new one.
#[test]
fn maximum_age_takes_the_cached_position() {
    let mut p = page("<!doctype html>");
    let held = Arc::new(Held::default());
    p.engine().set_geolocation(Some(held.clone()));
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    eval(
        &mut p,
        "window.out = []; navigator.geolocation.getCurrentPosition(p => out.push(p.timestamp)); 0",
    );
    settle(&mut p);
    let id = start_id(&held.asks()[0]);
    held.tell(
        id,
        GeolocationNews::Permission(GeolocationPermission::Granted),
    );
    held.tell(
        id,
        GeolocationNews::Position(GeolocationFix {
            timestamp: now,
            ..fix()
        }),
    );
    settle(&mut p);
    held.asks();
    eval(
        &mut p,
        "const g = navigator.geolocation;\
         g.getCurrentPosition(p => out.push('cached ' + p.timestamp), null, { maximumAge: 600000 });\
         g.getCurrentPosition(p => out.push('high ' + p.timestamp), null, { maximumAge: 600000, enableHighAccuracy: true });\
         g.getCurrentPosition(p => out.push('fresh ' + p.timestamp), null, { maximumAge: 0 }); 0",
    );
    settle(&mut p);
    for ask in held.asks() {
        if let GeolocationAsk::Start { id, .. } = ask {
            held.tell(
                id,
                GeolocationNews::Permission(GeolocationPermission::Granted),
            );
        }
    }
    settle(&mut p);
    // (only the first is answered: the other two wait for a position)
    assert_eq!(eval(&mut p, "out.join()"), format!("{now},cached {now}"));
}

/// Permissions: `query({name: "geolocation"})` gives the source's state for the top-level origin
/// (denied without one, or where the policy rules it out), and its status fires `change` when the
/// state changes.
#[test]
fn the_permission_state_is_the_sources_and_follows_its_changes() {
    let mut p =
        page("<!doctype html><iframe id=f allow=\"geolocation 'none'\" srcdoc='x'></iframe>");
    eval(
        &mut p,
        "window.out = []; navigator.permissions.query({name: 'geolocation'}).then(s => out.push(s.state)); 0",
    );
    settle(&mut p);
    assert_eq!(eval(&mut p, "out.join()"), "denied", "no source: denied");
    let held = Arc::new(Held::default());
    p.engine().set_geolocation(Some(held.clone()));
    eval(
        &mut p,
        "window.out = []; window.statuses = [];\
         navigator.permissions.query({name: 'geolocation'}).then(s => {\
           statuses.push(s); out.push(s.state); s.onchange = () => out.push('change ' + s.state); });\
         f.contentWindow.navigator.permissions.query({name: 'geolocation'}).then(s => {\
           out.push('frame ' + s.state); s.onchange = () => out.push('frame change'); }); 0",
    );
    settle(&mut p);
    let asks = held.asks();
    assert_eq!(
        asks,
        [GeolocationAsk::Query {
            id: start_id(&asks[0]),
            origin: "https://example.test".into()
        }],
        "the frame the policy rules out is not asked about"
    );
    held.tell(
        start_id(&asks[0]),
        GeolocationNews::Permission(GeolocationPermission::Prompt),
    );
    settle(&mut p);
    assert_eq!(eval(&mut p, "out.join()"), "frame denied,prompt");
    held.tell(
        0,
        GeolocationNews::Permission(GeolocationPermission::Granted),
    );
    held.tell(
        0,
        GeolocationNews::Permission(GeolocationPermission::Granted),
    );
    settle(&mut p);
    assert_eq!(
        eval(&mut p, "out.join()"),
        "frame denied,prompt,change granted"
    );
}

/// The WebDriver source: a permission set for the origin and an emulated position.
#[test]
fn the_automation_source_answers_as_set() {
    let mut p = page("<!doctype html>");
    let auto = Arc::new(AutomationGeolocation::default());
    p.engine().set_geolocation(Some(auto.clone()));
    eval(
        &mut p,
        "window.out = []; navigator.geolocation.getCurrentPosition(() => out.push('s'), e => out.push(e.code)); 0",
    );
    settle(&mut p);
    assert_eq!(eval(&mut p, "out.join()"), "1", "a prompt nobody answers");
    auto.set_permission("https://example.test", GeolocationPermission::Granted);
    eval(
        &mut p,
        "out = []; navigator.geolocation.getCurrentPosition(p => out.push(p.coords.latitude), e => out.push(e.code)); 0",
    );
    settle(&mut p);
    assert_eq!(eval(&mut p, "out.join()"), "", "waits for a position");
    auto.set_override(Some(Ok(fix())));
    settle(&mut p);
    assert_eq!(eval(&mut p, "out.join()"), "51.478");
    auto.set_override(Some(Err(GeolocationFailure::PositionUnavailable)));
    eval(
        &mut p,
        "out = []; navigator.geolocation.getCurrentPosition(p => out.push('s'), e => out.push(e.code)); 0",
    );
    settle(&mut p);
    assert_eq!(eval(&mut p, "out.join()"), "2");
}
