// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The location prompt: a site asks to know the user's location (the Geolocation API), and the
//! window asks the user under the address bar's site button: "<site> wants to know your
//! location", with Allow and Block (each remembered for the site, until the user resets it in the
//! site information panel or the settings) and a close button (no answer: this request is refused,
//! and the site can ask again). Drawn in the window's overlay.

use snowlark_paint::{BoxShadow, Color, DisplayListBuilder, Point, Radii, Rect, Size};

use crate::chrome::{glyph, Face, Fonts, Theme};
use crate::widgets;

const WIDTH: f32 = 340.0;
const HEIGHT: f32 = 120.0;
const BUTTON_HEIGHT: f32 = 30.0;

/// A part of the prompt that does something.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LocationHit {
    Allow,
    Block,
    Close,
}

#[derive(Clone, Debug)]
pub struct LocationBubble {
    pub rect: Rect,
    pub hover: Option<LocationHit>,
    /// The origin that asks, as the prompt names it.
    pub site: String,
}

impl LocationBubble {
    /// The prompt for `site` under the site button at `anchor_x`, inside the content area `area`
    /// (content-area DIPs).
    pub fn new(site: &str, anchor_x: f32, area: Size) -> LocationBubble {
        let mut b = LocationBubble {
            rect: Rect::ZERO,
            hover: None,
            site: site.to_owned(),
        };
        b.place(anchor_x, area);
        b
    }

    pub fn place(&mut self, anchor_x: f32, area: Size) {
        let w = WIDTH.min((area.width - 8.0).max(200.0));
        let x = anchor_x.min(area.width - w - 4.0).max(4.0);
        self.rect = Rect::new(x, 4.0, w, HEIGHT);
    }

    fn close_rect(&self) -> Rect {
        Rect::new(self.rect.right() - 40.0, self.rect.y + 8.0, 30.0, 30.0)
    }

    fn button_rects(&self, fonts: &Fonts) -> (Rect, Rect) {
        let wa = widgets::button_width(fonts, "Allow");
        let wb = widgets::button_width(fonts, "Block");
        let y = self.rect.bottom() - 14.0 - BUTTON_HEIGHT;
        let a = Rect::new(self.rect.right() - 16.0 - wa, y, wa, BUTTON_HEIGHT);
        let b = Rect::new(a.x - 8.0 - wb, y, wb, BUTTON_HEIGHT);
        (a, b)
    }

    pub fn hit(&self, p: Point, fonts: &Fonts) -> Option<LocationHit> {
        let (a, b) = self.button_rects(fonts);
        if self.close_rect().contains(p) {
            Some(LocationHit::Close)
        } else if a.contains(p) {
            Some(LocationHit::Allow)
        } else if b.contains(p) {
            Some(LocationHit::Block)
        } else {
            None
        }
    }

    pub fn paint(&self, b: &mut DisplayListBuilder, fonts: &Fonts, t: &Theme) {
        let r = self.rect;
        b.box_shadow(BoxShadow {
            rect: r,
            radii: Radii::uniform(10.0),
            offset: Point::new(0.0, 4.0),
            blur: 18.0,
            spread: 0.0,
            color: Color::rgba(0, 0, 0, if t.dark { 140 } else { 60 }),
            inset: false,
        });
        b.fill_rounded_rect(r, Radii::uniform(10.0), t.bubble_border);
        b.fill_rounded_rect(r.inflate(-1.0, -1.0), Radii::uniform(9.0), t.dropdown);
        fonts.label_in(
            b,
            Face::Bold,
            &format!("{} wants to", self.site),
            r.x + 18.0,
            r.y + 24.0,
            15.0,
            t.text,
            r.width - 70.0,
        );
        let c = self.close_rect();
        if self.hover == Some(LocationHit::Close) {
            b.fill_rounded_rect(c, Radii::uniform(15.0), t.button_hover);
        }
        fonts.icon(
            b,
            glyph::CLOSE,
            Point::new(c.x + c.width / 2.0, c.y + c.height / 2.0),
            10.0,
            t.text,
        );
        fonts.icon(
            b,
            glyph::INFO,
            Point::new(r.x + 26.0, r.y + 54.0),
            13.0,
            t.text_dim,
        );
        fonts.label_in(
            b,
            Face::Ui,
            "Know your location",
            r.x + 42.0,
            r.y + 54.0,
            13.0,
            t.text,
            r.width - 60.0,
        );
        let (a, bl) = self.button_rects(fonts);
        widgets::draw_button(
            b,
            fonts,
            t,
            bl,
            "Block",
            false,
            self.hover == Some(LocationHit::Block),
        );
        widgets::draw_button(
            b,
            fonts,
            t,
            a,
            "Allow",
            true,
            self.hover == Some(LocationHit::Allow),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn hits_its_buttons_inside_the_prompt() {
        let f = Fonts::new(Arc::new(snowlark_paint::TextEngine::new().unwrap()));
        let b = LocationBubble::new("https://maps.example", 40.0, Size::new(1000.0, 600.0));
        let (a, bl) = b.button_rects(&f);
        for r in [a, bl] {
            assert!(
                b.rect.contains(Point::new(r.x, r.y))
                    && b.rect.contains(Point::new(r.right(), r.bottom()))
            );
        }
        assert!(bl.right() < a.x);
        assert_eq!(
            b.hit(Point::new(a.x + 5.0, a.y + 5.0), &f),
            Some(LocationHit::Allow)
        );
        assert_eq!(
            b.hit(Point::new(bl.x + 5.0, bl.y + 5.0), &f),
            Some(LocationHit::Block)
        );
        let c = b.close_rect();
        assert_eq!(
            b.hit(Point::new(c.x + 5.0, c.y + 5.0), &f),
            Some(LocationHit::Close)
        );
        // (a narrow window: the prompt stays inside it)
        let narrow = LocationBubble::new("https://maps.example", 300.0, Size::new(320.0, 600.0));
        assert!(narrow.rect.x >= 4.0 && narrow.rect.right() <= 320.0);
    }
}
