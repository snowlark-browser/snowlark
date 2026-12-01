// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The Geolocation API through the page: `navigator.geolocation` without a location service
//! (every request is denied, in a task), with one the embedder lends, its secure context and
//! fully active checks, and the watch ids.

use std::sync::Arc;
use std::time::Duration;

use snowlark_page::{GeolocationFailure, GeolocationFix, GeolocationSource, Page, PageOptions};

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

/// A location service that answers what it was given.
struct Source(Result<GeolocationFix, GeolocationFailure>);

impl GeolocationSource for Source {
    fn position(&self, _high_accuracy: bool) -> Result<GeolocationFix, GeolocationFailure> {
        self.0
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
