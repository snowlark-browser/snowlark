// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Scroll-driven Animations 1 (https://drafts.csswg.org/scroll-animations-1/): scroll progress
//! timelines (`ScrollTimeline`, §3.1) and view progress timelines (`ViewTimeline`, §3.2). Their
//! times are progress percentages of the scroller's scroll range ([`Engine::scroll_progress`]),
//! read from layout as the timeline is asked.

use snowlark_bindings::generated::{
    self as g, CSSNumericValueOrCSSKeywordValue, ScrollTimelineImpl,
    StringOrCSSNumericValueOrCSSKeywordValueSequence, ViewTimelineImpl,
};
use snowlark_bindings::rt::{self, Cx, Error, Handle};
use snowlark_dom::NodeId;
use snowlark_style::web_animations::{RangeName, RangeOffset, Timing};

use super::super::view::{TimelineAxis, TimelineMetrics};
use super::super::{node_handle, Engine, Object};

/// One side of a view progress timeline's inset (§3.2.1 `view-timeline-inset`): `auto` (the
/// scroller's `scroll-padding` on that side) or a `<length-percentage>` of the scrollport.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum InsetSide {
    Auto,
    Length { px: f64, percent: f64, em: f64 },
}

impl InsetSide {
    /// The inset in px for a scrollport of `scrollport` px, `padding` the scroller's
    /// `scroll-padding` on that side and `font_size` the subject's.
    fn resolve(self, scrollport: f64, padding: f64, font_size: f64) -> f64 {
        match self {
            InsetSide::Auto => padding,
            InsetSide::Length { px, percent, em } => {
                px + percent / 100.0 * scrollport + em * font_size
            }
        }
    }
}

/// A view progress timeline's own data.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewData {
    pub subject: NodeId,
    /// The insets at the start and the end of the scrollport.
    pub inset: (InsetSide, InsetSide),
}

/// A `ScrollTimeline` or a `ViewTimeline`.
#[derive(Clone, Debug, PartialEq)]
pub struct ScrollTimelineData {
    /// The source as the timeline was given it (a view timeline's is its subject's nearest
    /// ancestor scroll container, found when asked).
    pub source: Option<NodeId>,
    pub axis: TimelineAxis,
    pub view: Option<ViewData>,
}

/// Where a timeline stands now: its scroll offsets (the scroll positions of progress 0% and 100%)
/// and the scroll position.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Progress {
    pub start: f64,
    pub end: f64,
    pub offset: f64,
    /// A view progress timeline's subject's size along the axis (0 for a scroll progress
    /// timeline): its named ranges.
    pub subject_size: f64,
    /// The scroller's whole scroll range (the `scroll` range).
    pub scroll_range: (f64, f64),
}

impl Progress {
    /// The progress, a percentage.
    pub fn percent(&self) -> f64 {
        (self.offset - self.start) / (self.end - self.start) * 100.0
    }

    /// A named range's scroll offsets (Scroll-driven Animations 1 §3.3.1, as Blink's
    /// `TimelineRange::ConvertNamedRange` maps them): on a scroll progress timeline (no
    /// subject) every name is the whole timeline.
    fn named_range(&self, name: RangeName) -> (f64, f64) {
        let (a, b) = (self.start, self.end);
        if self.subject_size <= 0.0 {
            return (a, b);
        }
        // (the subject's start edge at the view's start; its end edge at the view's end)
        let start_start = b - self.subject_size;
        let end_end = a + self.subject_size;
        let (lo, hi) = (start_start.min(end_end), start_start.max(end_end));
        match name {
            RangeName::Normal | RangeName::Cover => (a, b),
            RangeName::Contain => (lo, hi),
            RangeName::Entry => (a, lo),
            RangeName::EntryCrossing => (a, end_end),
            RangeName::Exit => (hi, b),
            RangeName::ExitCrossing => (start_start, b),
            RangeName::Scroll => self.scroll_range,
        }
    }

    /// Where a range offset falls on the timeline, a percentage (Blink's
    /// `TimelineRange::ToFractionalOffset`): its named range's start plus its length-percentage of
    /// that range.
    pub fn range_percent(&self, o: &RangeOffset) -> f64 {
        let full = self.end - self.start;
        if full <= 0.0 {
            return 0.0;
        }
        let (s, e) = self.named_range(o.name);
        let offset = s + o.px + o.percent / 100.0 * (e - s);
        (offset - self.start) / full * 100.0
    }
}

/// Web Animations 2 "converting a time-based animation to a proportional animation": an effect's
/// timing on a progress-based timeline, in percentages of the timeline, `range` (percent) the
/// length of the animation's range on it. An `auto` duration fills the range (the intrinsic
/// iteration duration: the range over the iterations, time-based delays ignored); a duration in
/// time is scaled with the delays so that the end time is the range's length.
pub(crate) fn proportional_timing(t: &Timing, range: f64) -> Timing {
    let mut out = t.clone();
    let range = if t.iterations > 0.0 {
        range.max(0.0)
    } else {
        0.0
    };
    match t.duration {
        None => {
            out.delay = 0.0;
            out.end_delay = 0.0;
            out.duration = Some(if t.iterations > 0.0 {
                range / t.iterations
            } else {
                0.0
            });
        }
        Some(d) => {
            let active = if d == 0.0 || t.iterations == 0.0 {
                0.0
            } else {
                d * t.iterations
            };
            let end = (t.delay + active + t.end_delay).max(0.0);
            if end == 0.0 {
                out.delay = 0.0;
                out.end_delay = 0.0;
                out.duration = Some(0.0);
            } else if end.is_infinite() {
                out.delay = 0.0;
                out.end_delay = 0.0;
                out.duration = Some(range / t.iterations);
            } else {
                out.delay = t.delay / end * range;
                out.end_delay = t.end_delay / end * range;
                out.duration = Some(d / end * range);
            }
        }
    }
    out
}

fn axis_of(a: g::ScrollAxis) -> TimelineAxis {
    match a {
        g::ScrollAxis::Block => TimelineAxis::Block,
        g::ScrollAxis::Inline => TimelineAxis::Inline,
        g::ScrollAxis::X => TimelineAxis::X,
        g::ScrollAxis::Y => TimelineAxis::Y,
    }
}

fn axis_value(a: TimelineAxis) -> g::ScrollAxis {
    match a {
        TimelineAxis::Block => g::ScrollAxis::Block,
        TimelineAxis::Inline => g::ScrollAxis::Inline,
        TimelineAxis::X => g::ScrollAxis::X,
        TimelineAxis::Y => g::ScrollAxis::Y,
    }
}

fn invalid_inset() -> Error {
    Error::Type("The view timeline inset is not valid".into())
}

/// One `<length-percentage>` or `auto` of an inset written as text.
fn parse_inset_token(tok: &str) -> Option<InsetSide> {
    if tok.eq_ignore_ascii_case("auto") {
        return Some(InsetSide::Auto);
    }
    let split = tok
        .find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-' || c == '+' || c == 'e'))
        .unwrap_or(tok.len());
    // ("1e3px": an exponent is part of the number; "1em": the unit starts at the "e")
    let split =
        if tok[..split].ends_with('e') && !tok[split..].starts_with(|c: char| c.is_ascii_digit()) {
            split - 1
        } else {
            split
        };
    let (n, unit) = tok.split_at(split);
    let v: f64 = n.parse().ok()?;
    if !v.is_finite() {
        return None;
    }
    let side = |px: f64, percent: f64, em: f64| Some(InsetSide::Length { px, percent, em });
    match unit.to_ascii_lowercase().as_str() {
        "" if v == 0.0 => side(0.0, 0.0, 0.0),
        "px" => side(v, 0.0, 0.0),
        "%" => side(0.0, v, 0.0),
        "em" => side(0.0, 0.0, v),
        "cm" => side(v * 96.0 / 2.54, 0.0, 0.0),
        "mm" => side(v * 96.0 / 25.4, 0.0, 0.0),
        "q" => side(v * 96.0 / 101.6, 0.0, 0.0),
        "in" => side(v * 96.0, 0.0, 0.0),
        "pt" => side(v * 96.0 / 72.0, 0.0, 0.0),
        "pc" => side(v * 16.0, 0.0, 0.0),
        _ => None,
    }
}

/// §3.2.1 `view-timeline-inset` as text: one or two of `auto` and `<length-percentage>` (the end
/// is the start when only one is given).
fn parse_inset(s: &str) -> Option<(InsetSide, InsetSide)> {
    let toks: Vec<&str> = s.split_ascii_whitespace().collect();
    match toks.as_slice() {
        [a] => {
            let a = parse_inset_token(a)?;
            Some((a, a))
        }
        [a, b] => Some((parse_inset_token(a)?, parse_inset_token(b)?)),
        _ => None,
    }
}

impl Engine {
    pub(crate) fn scroll_timeline<R>(
        &self,
        h: Handle,
        f: impl FnOnce(&ScrollTimelineData) -> R,
    ) -> Option<R> {
        match &*self.obj(h) {
            Object::ScrollTimeline(t) => Some(f(t)),
            _ => None,
        }
    }

    /// The source a timeline's progress is read from: a scroll timeline's own, a view timeline's
    /// subject's nearest ancestor scroll container (§3.2: on the timeline's axis).
    pub(crate) fn timeline_source(&self, t: &ScrollTimelineData) -> Option<NodeId> {
        match &t.view {
            None => t.source,
            Some(v) => self.nearest_timeline_scroller(v.subject, t.axis),
        }
    }

    /// The timeline's scroll offsets and position now (§3.1.2, §3.2.2), `None` while it is
    /// inactive (also when its offsets do not make a positive range).
    pub(crate) fn scroll_progress(&self, timeline: Handle) -> Option<Progress> {
        let t = self.scroll_timeline(timeline, |t| t.clone())?;
        let source = self.timeline_source(&t)?;
        let subject = t.view.map(|v| v.subject);
        let m = self.timeline_metrics(source, t.axis, subject)?;
        let p = self.progress_of(&t, &m)?;
        (p.end - p.start > 0.0).then_some(p)
    }

    fn progress_of(&self, t: &ScrollTimelineData, m: &TimelineMetrics) -> Option<Progress> {
        match &t.view {
            None => Some(Progress {
                start: 0.0,
                end: m.range,
                offset: m.offset,
                subject_size: 0.0,
                scroll_range: (0.0, m.range),
            }),
            Some(v) => {
                let (pos, size) = m.subject?;
                let font_size = self.font_size_px(v.subject);
                let start_inset = v.inset.0.resolve(m.scrollport, m.padding.0, font_size);
                let end_inset = v.inset.1.resolve(m.scrollport, m.padding.1, font_size);
                // (§3.2.2: the cover range, from the subject's start edge meeting the scrollport's
                // end edge, inset, to its end edge meeting the scrollport's start edge)
                Some(Progress {
                    start: pos - m.scrollport + end_inset,
                    end: pos + size - start_inset,
                    offset: m.offset,
                    subject_size: size,
                    scroll_range: (0.0, m.range),
                })
            }
        }
    }

    /// An element's computed `font-size` in px (16 without a style).
    fn font_size_px(&self, el: NodeId) -> f64 {
        use snowlark_layout::style::Style;
        self.with_node_renderer(el, |r, _| r.element_style(el).map(|s| s.font_size() as f64))
            .flatten()
            .unwrap_or(16.0)
    }

    /// `AnimationTimeline.currentTime` of a scroll-driven timeline: its progress as a percentage,
    /// null while it is inactive.
    pub(crate) fn scroll_timeline_current_time(&self, timeline: Handle) -> Option<Handle> {
        let p = self.scroll_progress(timeline)?;
        Some(self.new_unit_value(p.percent(), "percent"))
    }

    /// §3.2.1 the `inset` option.
    fn view_inset(
        &self,
        inset: StringOrCSSNumericValueOrCSSKeywordValueSequence,
    ) -> rt::Result<(InsetSide, InsetSide)> {
        match inset {
            StringOrCSSNumericValueOrCSSKeywordValueSequence::String(s) => {
                parse_inset(&s).ok_or_else(invalid_inset)
            }
            StringOrCSSNumericValueOrCSSKeywordValueSequence::CSSNumericValueOrCSSKeywordValueSequence(
                items,
            ) => {
                let side = |v: &CSSNumericValueOrCSSKeywordValue| -> rt::Result<InsetSide> {
                    match v {
                        CSSNumericValueOrCSSKeywordValue::CSSKeywordValue(h) => {
                            match self.keyword_value(*h) {
                                Some(k) if k.eq_ignore_ascii_case("auto") => Ok(InsetSide::Auto),
                                _ => Err(invalid_inset()),
                            }
                        }
                        CSSNumericValueOrCSSKeywordValue::CSSNumericValue(h) => {
                            if !self.is_length_percentage(*h) {
                                return Err(invalid_inset());
                            }
                            parse_inset_token(&self.style_value_css(*h)).ok_or_else(invalid_inset)
                        }
                    }
                };
                match items.as_slice() {
                    [a] => {
                        let a = side(a)?;
                        Ok((a, a))
                    }
                    [a, b] => Ok((side(a)?, side(b)?)),
                    _ => Err(invalid_inset()),
                }
            }
        }
    }
}

impl ScrollTimelineImpl for Engine {
    fn source(&self, this: Handle) -> Option<Handle> {
        let t = self.scroll_timeline(this, |t| t.clone())?;
        let source = self.timeline_source(&t);
        self.opt_node(source)
    }

    fn axis(&self, this: Handle) -> g::ScrollAxis {
        axis_value(
            self.scroll_timeline(this, |t| t.axis)
                .unwrap_or(TimelineAxis::Block),
        )
    }

    /// §3.1.1 `new ScrollTimeline(options)`.
    fn constructor(&self, cx: &mut Cx, options: g::ScrollTimelineOptions) -> rt::Result<Handle> {
        let source = match options.source {
            Some(s) => s.map(|h| self.n(h)),
            None => {
                let doc = self.current_document(cx)?;
                self.scrolling_element_of(doc)
            }
        };
        Ok(
            self.alloc(Object::ScrollTimeline(Box::new(ScrollTimelineData {
                source,
                axis: axis_of(options.axis),
                view: None,
            }))),
        )
    }
}

impl ViewTimelineImpl for Engine {
    fn subject(&self, this: Handle) -> Handle {
        let subject = self
            .scroll_timeline(this, |t| t.view.map(|v| v.subject))
            .flatten()
            .expect("a ViewTimeline has a subject");
        node_handle(subject)
    }

    /// The scroll position of the timeline's 0% progress (§3.2.1), 0px while it is inactive.
    fn start_offset(&self, this: Handle) -> Handle {
        let start = self.view_offsets(this).map_or(0.0, |p| p.start);
        self.new_unit_value(start, "px")
    }

    /// The scroll position of the timeline's 100% progress.
    fn end_offset(&self, this: Handle) -> Handle {
        let end = self.view_offsets(this).map_or(0.0, |p| p.end);
        self.new_unit_value(end, "px")
    }

    /// §3.2.1 `new ViewTimeline(options)`.
    fn constructor(&self, _cx: &mut Cx, options: g::ViewTimelineOptions) -> rt::Result<Handle> {
        let inset = self.view_inset(options.inset)?;
        let subject = self.n(options.subject);
        Ok(
            self.alloc(Object::ScrollTimeline(Box::new(ScrollTimelineData {
                source: None,
                axis: axis_of(options.axis),
                view: Some(ViewData { subject, inset }),
            }))),
        )
    }
}

impl Engine {
    /// A view timeline's offsets (its scroller active, whatever their range).
    fn view_offsets(&self, timeline: Handle) -> Option<Progress> {
        let t = self.scroll_timeline(timeline, |t| t.clone())?;
        let source = self.timeline_source(&t)?;
        let m = self.timeline_metrics(source, t.axis, t.view.map(|v| v.subject))?;
        self.progress_of(&t, &m)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn insets_parse_one_or_two_values() {
        let px = |v| InsetSide::Length {
            px: v,
            percent: 0.0,
            em: 0.0,
        };
        assert_eq!(
            parse_inset("auto"),
            Some((InsetSide::Auto, InsetSide::Auto))
        );
        assert_eq!(parse_inset("10px"), Some((px(10.0), px(10.0))));
        assert_eq!(
            parse_inset("10% auto"),
            Some((
                InsetSide::Length {
                    px: 0.0,
                    percent: 10.0,
                    em: 0.0
                },
                InsetSide::Auto
            ))
        );
        assert_eq!(
            parse_inset("2em 0"),
            Some((
                InsetSide::Length {
                    px: 0.0,
                    percent: 0.0,
                    em: 2.0
                },
                px(0.0)
            ))
        );
        assert_eq!(parse_inset("1px 2px 3px"), None);
        assert_eq!(parse_inset("10"), None);
        assert_eq!(parse_inset("none"), None);
        assert_eq!(parse_inset(""), None);
    }
}
