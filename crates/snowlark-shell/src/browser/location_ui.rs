// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The user's location in the window (the Geolocation API). A page's asks
//! ([`TabEvent::Geolocation`]) name the top-level origin they are for; the window answers only
//! for the tab's own origin (its own record of the tab, never the page's word) and denies the
//! rest. The permission is the origin's: the user's answer to the location prompt
//! ([`LocationBubble`]) is kept in the settings (an Incognito window's in its own copy of them,
//! which it never saves), shown and reset in the site information panel and on the settings
//! page, and every tab of the origin that asked anything hears of a change. Positions come from
//! the system's location service ([`Locator`]), which runs while a granted request waits for one:
//! with the best accuracy while any of them asks for it.
//!
//! [`TabEvent::Geolocation`]: snowlark_tab::tab::TabEvent::Geolocation

use std::sync::{Arc, Mutex};

use snowlark_page::{
    GeolocationAsk, GeolocationFailure, GeolocationFix, GeolocationNews, GeolocationPermission,
};
use snowlark_paint::location::{Locator, Reading};
use snowlark_paint::Point;
use snowlark_tab::tab::{TabCommand, TabId};

use super::Browser;
use crate::location_bubble::{LocationBubble, LocationHit};
use crate::passwords::page_origin;

/// A request for positions: waiting for the user's answer, or granted and waiting for positions.
#[derive(Clone, Debug, PartialEq)]
struct Request {
    tab: TabId,
    id: u64,
    origin: String,
    high_accuracy: bool,
    /// `watchPosition()`: positions until it stops, not one.
    watch: bool,
}

/// The window's location requests, its prompt and the system's locator.
#[derive(Default)]
pub(super) struct Location {
    /// Requests waiting for the user's answer, oldest first: the prompt is the first one's.
    asking: Vec<Request>,
    /// Granted requests waiting for positions.
    reading: Vec<Request>,
    /// The tabs that asked anything, told when the permission of their origin changes.
    tabs: Vec<TabId>,
    /// The system's locator while a granted request waits, and whether it is set to the best
    /// accuracy.
    locator: Option<(Locator, bool)>,
    /// The locator's last position: a new request gets it at once (the locator reports only
    /// changes).
    last: Option<GeolocationFix>,
    /// Readings from the locator's thread, taken when the window wakes.
    readings: Arc<Mutex<Vec<Reading>>>,
    /// The prompt, and the request it asks for (the first one waiting).
    bubble: Option<(LocationBubble, TabId, String)>,
}

fn fix(p: &snowlark_paint::location::Position) -> GeolocationFix {
    GeolocationFix {
        latitude: p.latitude,
        longitude: p.longitude,
        accuracy: p.accuracy,
        altitude: p.altitude,
        altitude_accuracy: p.altitude_accuracy,
        heading: p.heading.filter(|h| (0.0..360.0).contains(h)),
        speed: p.speed.filter(|s| *s >= 0.0),
        timestamp: p.timestamp,
    }
}

impl Browser {
    /// The origin of the page tab `id` shows, as the window knows it (an `http` or `https` page's).
    fn location_origin(&self, id: TabId) -> Option<String> {
        let e = self.tabs.iter().find(|e| e.tab.id == id)?;
        e.tab
            .current_url()
            .and_then(|u| page_origin(u, e.tab.site()))
    }

    /// The permission state of `origin`: the user's answer, else the prompt.
    fn location_permission(&self, origin: &str) -> GeolocationPermission {
        match self.settings.location(origin) {
            Some(true) => GeolocationPermission::Granted,
            Some(false) => GeolocationPermission::Denied,
            None => GeolocationPermission::Prompt,
        }
    }

    fn tell_location(&self, tab: TabId, id: u64, news: GeolocationNews) {
        self.send_to_tab(tab, TabCommand::Geolocation { id, news });
    }

    /// A tab's page asked for the user's location, or stopped asking.
    pub(super) fn tab_geolocation(&mut self, tab: TabId, ask: GeolocationAsk) {
        if !self.location.tabs.contains(&tab) {
            self.location.tabs.push(tab);
        }
        let own = self.location_origin(tab);
        match ask {
            GeolocationAsk::Query { id, origin } => {
                let state = if own.as_deref() == Some(origin.as_str()) {
                    self.location_permission(&origin)
                } else {
                    GeolocationPermission::Denied
                };
                self.tell_location(tab, id, GeolocationNews::Permission(state));
            }
            GeolocationAsk::Start {
                id,
                origin,
                high_accuracy,
                watch,
            } => {
                let r = Request {
                    tab,
                    id,
                    origin,
                    high_accuracy,
                    watch,
                };
                if own.as_deref() != Some(r.origin.as_str()) {
                    let denied = GeolocationNews::Permission(GeolocationPermission::Denied);
                    self.tell_location(tab, id, denied);
                    return;
                }
                match self.settings.location(&r.origin) {
                    Some(true) => self.grant_location(r),
                    Some(false) => {
                        let denied = GeolocationNews::Permission(GeolocationPermission::Denied);
                        self.tell_location(tab, id, denied);
                    }
                    None => {
                        self.location.asking.push(r);
                        self.location_prompt();
                    }
                }
            }
            GeolocationAsk::Stop { id } => {
                let other = |r: &Request| r.tab != tab || r.id != id;
                self.location.asking.retain(other);
                self.location.reading.retain(other);
                self.location_prompt();
                self.location_locator();
            }
        }
    }

    /// A granted request: the page hears so, then positions (the last one at once, when the
    /// locator runs).
    fn grant_location(&mut self, r: Request) {
        self.tell_location(
            r.tab,
            r.id,
            GeolocationNews::Permission(GeolocationPermission::Granted),
        );
        if let (Some(last), Some(_)) = (self.location.last, &self.location.locator) {
            self.tell_location(r.tab, r.id, GeolocationNews::Position(last));
            if !r.watch {
                return;
            }
        }
        self.location.reading.push(r);
        self.location_locator();
    }

    /// The locator runs while a granted request of a tab still on its origin waits, with the best
    /// accuracy while one of them asks for it.
    fn location_locator(&mut self) {
        let live: Vec<(TabId, String)> = self
            .location
            .reading
            .iter()
            .map(|r| (r.tab, r.origin.clone()))
            .filter(|(t, o)| self.location_origin(*t).as_deref() == Some(o.as_str()))
            .collect();
        self.location
            .reading
            .retain(|r| live.iter().any(|(t, o)| *t == r.tab && *o == r.origin));
        if self.location.reading.is_empty() {
            self.location.locator = None;
            self.location.last = None;
            return;
        }
        let high = self.location.reading.iter().any(|r| r.high_accuracy);
        match &mut self.location.locator {
            Some((l, h)) => {
                if *h != high {
                    l.set_high_accuracy(high);
                    *h = high;
                }
            }
            None => {
                let slot = self.location.readings.clone();
                let waker = self.main_proxy.clone();
                let sink = Arc::new(move |r: Reading| {
                    slot.lock().unwrap_or_else(|e| e.into_inner()).push(r);
                    waker.wake();
                });
                self.location.locator = Some((Locator::start(high, sink), high));
            }
        }
    }

    /// Woken: the locator's readings go to the requests waiting for them. A position ends a
    /// single request; a failure ends every request (and stops the locator).
    pub(super) fn take_location_readings(&mut self) {
        let readings = std::mem::take(
            &mut *self
                .location
                .readings
                .lock()
                .unwrap_or_else(|e| e.into_inner()),
        );
        if readings.is_empty() || self.location.locator.is_none() {
            return;
        }
        for reading in readings {
            let news = match reading {
                Reading::Position(p) => {
                    let f = fix(&p);
                    if !f.is_valid() {
                        continue;
                    }
                    self.location.last = Some(f);
                    GeolocationNews::Position(f)
                }
                Reading::Denied => GeolocationNews::Failure(GeolocationFailure::PermissionDenied),
                Reading::Unavailable => {
                    GeolocationNews::Failure(GeolocationFailure::PositionUnavailable)
                }
            };
            for r in &self.location.reading {
                self.tell_location(r.tab, r.id, news);
            }
            match news {
                GeolocationNews::Position(_) => self.location.reading.retain(|r| r.watch),
                _ => self.location.reading.clear(),
            }
        }
        self.location_locator();
    }

    /// The prompt asks for the first request waiting (of a tab still on its origin).
    fn location_prompt(&mut self) {
        let live: Vec<bool> = self
            .location
            .asking
            .iter()
            .map(|r| self.location_origin(r.tab).as_deref() == Some(r.origin.as_str()))
            .collect();
        let mut keep = live.into_iter();
        self.location
            .asking
            .retain(|_| keep.next().unwrap_or(false));
        let first = self
            .location
            .asking
            .first()
            .map(|r| (r.tab, r.origin.clone()));
        let shown = self
            .location
            .bubble
            .as_ref()
            .map(|(_, t, o)| (*t, o.clone()));
        if first == shown {
            return;
        }
        self.location.bubble = first.map(|(tab, origin)| {
            let x = self.layout().site_info.x;
            (
                LocationBubble::new(&origin, x, self.content_dips()),
                tab,
                origin,
            )
        });
        self.overlay_dirty = true;
    }

    /// The user answered the prompt: Allow and Block are the origin's from now on (and answer all
    /// its requests waiting); closing it refuses this request alone.
    fn answer_location(&mut self, hit: LocationHit) {
        let Some((_, tab, origin)) = self.location.bubble.take() else {
            return;
        };
        self.overlay_dirty = true;
        match hit {
            LocationHit::Close => {
                if let Some(i) = self
                    .location
                    .asking
                    .iter()
                    .position(|r| r.tab == tab && r.origin == origin)
                {
                    let r = self.location.asking.remove(i);
                    let denied = GeolocationNews::Permission(GeolocationPermission::Denied);
                    self.tell_location(r.tab, r.id, denied);
                }
            }
            LocationHit::Allow | LocationHit::Block => {
                let allowed = hit == LocationHit::Allow;
                if self.settings.set_location(&origin, Some(allowed)) {
                    self.save_settings();
                    self.refresh_settings_pages();
                }
                self.location_settings_changed();
            }
        }
        self.location_prompt();
    }

    /// The location answers in the settings changed (the prompt, a reset in the site panel or
    /// on the settings page, another window): the requests waiting for an answer get it, granted
    /// ones of an origin no longer allowed end, and the tabs that asked hear their origin's state.
    pub(super) fn location_settings_changed(&mut self) {
        let asking = std::mem::take(&mut self.location.asking);
        for r in asking {
            match self.settings.location(&r.origin) {
                Some(true) => self.grant_location(r),
                Some(false) => {
                    let denied = GeolocationNews::Permission(GeolocationPermission::Denied);
                    self.tell_location(r.tab, r.id, denied);
                }
                None => self.location.asking.push(r),
            }
        }
        let revoked: Vec<Request> = self
            .location
            .reading
            .iter()
            .filter(|r| self.settings.location(&r.origin) != Some(true))
            .cloned()
            .collect();
        for r in &revoked {
            let denied = GeolocationNews::Failure(GeolocationFailure::PermissionDenied);
            self.tell_location(r.tab, r.id, denied);
        }
        self.location.reading.retain(|r| !revoked.contains(r));
        let tabs: Vec<TabId> = self
            .location
            .tabs
            .iter()
            .copied()
            .filter(|t| self.tabs.iter().any(|e| e.tab.id == *t))
            .collect();
        self.location.tabs = tabs.clone();
        for t in tabs {
            if let Some(origin) = self.location_origin(t) {
                let state = self.location_permission(&origin);
                self.tell_location(t, 0, GeolocationNews::Permission(state));
            }
        }
        self.location_locator();
        self.location_prompt();
    }

    /// The prompt shows while its tab is the active one.
    fn location_bubble_shown(&self) -> Option<&LocationBubble> {
        let (b, tab, _) = self.location.bubble.as_ref()?;
        (self.active_id() == Some(*tab)).then_some(b)
    }

    /// A press while the prompt shows; whether it was on the prompt.
    pub(super) fn location_bubble_press(&mut self, cp: Point) -> bool {
        let Some(b) = self.location_bubble_shown() else {
            return false;
        };
        if !b.rect.contains(cp) {
            return false;
        }
        let hit = b.hit(cp, &self.fonts);
        self.swallow_release = true;
        if let Some(hit) = hit {
            self.answer_location(hit);
        }
        true
    }

    /// The pointer moved; whether the prompt is under it.
    pub(super) fn location_bubble_move(&mut self, cp: Point) -> bool {
        let Some(b) = self.location_bubble_shown() else {
            return false;
        };
        let inside = b.rect.contains(cp);
        let h = if inside { b.hit(cp, &self.fonts) } else { None };
        if let Some((b, _, _)) = &mut self.location.bubble {
            if h != b.hover {
                b.hover = h;
                self.overlay_dirty = true;
            }
        }
        inside
    }

    pub(super) fn place_location_bubble(&mut self, area: snowlark_paint::Size) {
        let x = self.layout().site_info.x;
        if let Some((b, _, _)) = &mut self.location.bubble {
            b.place(x, area);
        }
    }

    pub(super) fn paint_location_bubble(
        &self,
        b: &mut snowlark_paint::DisplayListBuilder,
        theme: &crate::chrome::Theme,
    ) {
        if let Some(bubble) = self.location_bubble_shown() {
            bubble.paint(b, &self.fonts, theme);
        }
    }

    /// The site information panel's location row: the active page's origin and its answer.
    pub(super) fn active_location(&self) -> Option<(String, bool)> {
        let origin = self.location_origin(self.active_id()?)?;
        let allowed = self.settings.location(&origin)?;
        Some((origin, allowed))
    }

    /// The site information panel's Reset on its location row: the site asks again.
    pub(super) fn reset_location(&mut self, origin: &str) {
        if self.settings.set_location(origin, None) {
            self.save_settings();
            self.refresh_settings_pages();
            self.location_settings_changed();
        }
    }
}
