// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! CSS animations and transitions seen through Web Animations: their events (CSS Animations 2 §4.1
//! and CSS Transitions 2 §5.2: `animationstart`, `animationiteration`, `animationend`,
//! `animationcancel`, `transitionrun`, `transitionstart`, `transitionend`, `transitioncancel`) from the
//! phases of stylo's animations at each "update animations and send events", and the timing the page's
//! `CSSAnimation`/`CSSTransition` objects show.
//!
//! Stylo keeps an animation's start as `started_at` (moved by each iteration) and its iteration index;
//! a transition's as `start_time` (its delay included). The Web Animations start time (local time 0)
//! is derived from them: `started_at - delay - iteration × duration`.

use rustc_hash::FxHashMap;
use style::animation::{Animation, AnimationState, KeyframesIterationState, Transition};
use style::properties::longhands::animation_direction::computed_value::single_value::T as AnimationDirection;
use style::properties::longhands::animation_fill_mode::computed_value::single_value::T as AnimationFillMode;
use style::selector_parser::PseudoElement;
use style_traits::ToCss;

use super::timing::{FillMode, Phase, PlaybackDirection, Timing};
use snowlark_dom::NodeId;

/// The kinds of CSS animation and transition events.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CssEventKind {
    AnimationStart,
    AnimationIteration,
    AnimationEnd,
    AnimationCancel,
    TransitionRun,
    TransitionStart,
    TransitionEnd,
    TransitionCancel,
}

impl CssEventKind {
    /// The event type.
    pub fn type_name(self) -> &'static str {
        match self {
            CssEventKind::AnimationStart => "animationstart",
            CssEventKind::AnimationIteration => "animationiteration",
            CssEventKind::AnimationEnd => "animationend",
            CssEventKind::AnimationCancel => "animationcancel",
            CssEventKind::TransitionRun => "transitionrun",
            CssEventKind::TransitionStart => "transitionstart",
            CssEventKind::TransitionEnd => "transitionend",
            CssEventKind::TransitionCancel => "transitioncancel",
        }
    }

    pub fn is_transition(self) -> bool {
        matches!(
            self,
            CssEventKind::TransitionRun
                | CssEventKind::TransitionStart
                | CssEventKind::TransitionEnd
                | CssEventKind::TransitionCancel
        )
    }
}

/// Identifies one CSS animation (by element, pseudo-element, name and occurrence of the name) or
/// one CSS transition (by element, pseudo-element, property and start time).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct CssKey {
    pub element: NodeId,
    pub pseudo: Option<PseudoElement>,
    pub transition: bool,
    /// The animation name or the transitioned property.
    pub name: String,
    /// The occurrence of the name among the element's animations, or the bits of the transition's
    /// start time.
    pub index: u64,
}

impl CssKey {
    /// The pseudo-element selector (`::before`) or the empty string.
    pub fn pseudo_text(&self) -> String {
        self.pseudo
            .as_ref()
            .map(|p| {
                let mut s = String::new();
                let _ = cssparser::ToCss::to_css(p, &mut s);
                s
            })
            .unwrap_or_default()
    }
}

/// An event to dispatch at the element (or its pseudo-element's originating element).
#[derive(Clone, Debug)]
pub struct CssAnimationEvent {
    pub key: CssKey,
    pub kind: CssEventKind,
    /// `elapsedTime` (s).
    pub elapsed: f64,
    /// The scheduled event time (s on the document timeline).
    pub scheduled: f64,
}

/// `scroll()`'s `<scroller>` (Scroll-driven Animations 1 §2.2.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CssScroller {
    Nearest,
    Root,
    SelfElement,
}

/// A scroll-driven timeline's `<axis>` (§2.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CssAxis {
    Block,
    Inline,
    X,
    Y,
}

/// One side of a `view()` inset (§3.3.1): `auto`, or a length plus a percentage of the scrollport.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CssInset {
    Auto,
    Length { px: f64, percent: f64 },
}

/// A CSS animation's `animation-timeline` when it is not `auto` (CSS Animations 2 §3,
/// Scroll-driven Animations 1 §2.2, §3.3, §4).
#[derive(Clone, Debug, PartialEq)]
pub enum CssTimeline {
    /// `none`: no timeline (the animation is inactive).
    None,
    /// A `<dashed-ident>` naming a scroll or view progress timeline.
    Named(String),
    /// `scroll()`: an anonymous scroll progress timeline.
    Scroll {
        scroller: CssScroller,
        axis: CssAxis,
    },
    /// `view()`: an anonymous view progress timeline whose subject is the animated element.
    View {
        axis: CssAxis,
        inset: (CssInset, CssInset),
    },
    /// A named scroll progress timeline (§2.3 `scroll-timeline`) that `source` declares.
    NamedScroll { source: NodeId, axis: CssAxis },
    /// A named view progress timeline (§3.4 `view-timeline`) that `subject` declares.
    NamedView {
        subject: NodeId,
        axis: CssAxis,
        inset: (CssInset, CssInset),
    },
}

/// The timeline `element` declares by the name `name` (§2.3, §3.4): a scroll progress timeline
/// before a view progress timeline (as Blink's `CSSAnimations::FindTimelineForNode` looks).
fn declared_timeline(
    data: &crate::table::StyleData,
    element: NodeId,
    name: &str,
) -> Option<CssTimeline> {
    let style = data.styles(element)?;
    let ui = style.get_ui();
    for (i, n) in ui.scroll_timeline_name_iter().enumerate() {
        if n.to_css_string() == name {
            return Some(CssTimeline::NamedScroll {
                source: element,
                axis: css_axis(ui.scroll_timeline_axis_mod(i)),
            });
        }
    }
    for (i, n) in ui.view_timeline_name_iter().enumerate() {
        if n.to_css_string() == name {
            let inset = ui.view_timeline_inset_mod(i);
            return Some(CssTimeline::NamedView {
                subject: element,
                axis: css_axis(ui.view_timeline_axis_mod(i)),
                inset: (css_inset(&inset.start), css_inset(&inset.end)),
            });
        }
    }
    None
}

/// Whether `element`'s `timeline-scope` (§4.1) names `name` (or is `all`).
fn scopes(data: &crate::table::StyleData, element: NodeId, name: &str) -> bool {
    let Some(style) = data.styles(element) else {
        return false;
    };
    let scope = style.get_ui().timeline_scope.to_css_string();
    scope == "all" || scope.split(',').any(|s| s.trim() == name)
}

/// The one timeline by the name `name` that the descendants of `root` declare, leaving out the
/// subtrees of descendants whose own `timeline-scope` names it (their declarations are theirs):
/// none, or more than one, is an inactive timeline (§4.1).
fn scoped_timeline(
    dom: &snowlark_dom::Dom,
    data: &crate::table::StyleData,
    root: NodeId,
    name: &str,
) -> CssTimeline {
    let mut found = None;
    let mut stack: Vec<NodeId> = dom.children_rev(root).collect();
    while let Some(id) = stack.pop() {
        if !dom.is_element(id) || scopes(data, id, name) {
            continue;
        }
        if let Some(t) = declared_timeline(data, id, name) {
            if found.is_some() {
                return CssTimeline::Named(name.to_owned());
            }
            found = Some(t);
        }
        stack.extend(dom.children_rev(id));
    }
    found.unwrap_or_else(|| CssTimeline::Named(name.to_owned()))
}

/// §4.1 named timeline lookup for `element`'s `animation-timeline: <name>`: the timeline declared
/// by the nearest inclusive flat-tree ancestor that declares one by that name; an ancestor whose
/// `timeline-scope` names it first takes the one timeline its descendants declare by that name.
/// With neither, the name is looked up in the whole document, as if its root scoped every name
/// (as Blink's global deferred timelines do). [`CssTimeline::Named`] (inactive) when that finds
/// none, or more than one. `global` keeps the document-wide answers of one pass.
pub(crate) fn resolve_named(
    dom: &snowlark_dom::Dom,
    data: &crate::table::StyleData,
    element: NodeId,
    name: &str,
    global: &mut FxHashMap<String, CssTimeline>,
) -> CssTimeline {
    let mut n = Some(element);
    let mut top = element;
    while let Some(id) = n {
        if let Some(t) = declared_timeline(data, id, name) {
            return t;
        }
        if scopes(data, id, name) {
            return scoped_timeline(dom, data, id, name);
        }
        top = id;
        n = crate::handle::flat_parent(dom, data, id);
    }
    if let Some(t) = global.get(name) {
        return t.clone();
    }
    let t = match dom.parent(top) {
        // (the document: its element children are where the whole tree starts)
        Some(doc) => scoped_timeline(dom, data, doc, name),
        None => CssTimeline::Named(name.to_owned()),
    };
    global.insert(name.to_owned(), t.clone());
    t
}

/// A CSS animation on a progress-based timeline, as the page drives it: its key, timeline, its
/// timing from its style (ms; `duration` `None` for `auto`) and `animation-play-state`.
#[derive(Clone, Debug)]
pub struct CssDriven {
    pub key: CssKey,
    pub timeline: CssTimeline,
    pub timing: Timing,
    pub paused: bool,
    /// `animation-range-start` and `animation-range-end`.
    pub range: (RangeOffset, RangeOffset),
}

/// A named timeline range (Scroll-driven Animations 1 §3.3.1), or `normal`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RangeName {
    /// `normal`, or no name (an offset into the whole timeline).
    Normal,
    Cover,
    Contain,
    Entry,
    Exit,
    EntryCrossing,
    ExitCrossing,
    /// The scroller's whole scroll range.
    Scroll,
}

/// An animation range's start or end (§4.2 `animation-range-start`, Web Animations 2
/// `TimelineRangeOffset`): an offset (a length plus a percentage of the range) into a named range.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RangeOffset {
    pub name: RangeName,
    pub px: f64,
    pub percent: f64,
}

impl RangeOffset {
    /// `normal` at the start (0%) or the end (100%) of the timeline.
    pub fn normal(end: bool) -> RangeOffset {
        RangeOffset {
            name: RangeName::Normal,
            px: 0.0,
            percent: if end { 100.0 } else { 0.0 },
        }
    }
}

fn range_offset(
    v: &style::values::generics::animation::AnimationRangeValue<
        style::values::computed::LengthPercentage,
    >,
) -> RangeOffset {
    use style::values::specified::animation::TimelineRangeName as N;
    let side = css_inset(
        &style::values::generics::length::LengthPercentageOrAuto::LengthPercentage(v.lp.clone()),
    );
    let (px, percent) = match side {
        CssInset::Length { px, percent } => (px, percent),
        CssInset::Auto => (0.0, 0.0),
    };
    let name = match v.name {
        N::Normal | N::None => RangeName::Normal,
        N::Cover => RangeName::Cover,
        N::Contain => RangeName::Contain,
        N::Entry => RangeName::Entry,
        N::Exit => RangeName::Exit,
        N::EntryCrossing => RangeName::EntryCrossing,
        N::ExitCrossing => RangeName::ExitCrossing,
        N::Scroll => RangeName::Scroll,
    };
    RangeOffset { name, px, percent }
}

fn css_axis(a: style::values::specified::animation::ScrollAxis) -> CssAxis {
    use style::values::specified::animation::ScrollAxis;
    match a {
        ScrollAxis::Block => CssAxis::Block,
        ScrollAxis::Inline => CssAxis::Inline,
        ScrollAxis::X => CssAxis::X,
        ScrollAxis::Y => CssAxis::Y,
    }
}

fn css_inset(
    side: &style::values::generics::length::LengthPercentageOrAuto<
        style::values::computed::LengthPercentage,
    >,
) -> CssInset {
    use style::values::computed::Length;
    use style::values::generics::length::LengthPercentageOrAuto;
    match side {
        LengthPercentageOrAuto::Auto => CssInset::Auto,
        LengthPercentageOrAuto::LengthPercentage(lp) => {
            let px = lp.resolve_unclamped(Length::new(0.0)).px() as f64;
            let at_100 = lp.resolve_unclamped(Length::new(100.0)).px() as f64;
            CssInset::Length {
                px,
                percent: at_100 - px,
            }
        }
    }
}

/// The page's form of an animation's computed `animation-timeline` (`None` for `auto`).
pub(crate) fn css_timeline(
    t: &style::values::computed::animation::AnimationTimeline,
) -> Option<CssTimeline> {
    use style::values::generics::animation::AnimationTimeline;
    use style::values::specified::animation::Scroller;
    Some(match t {
        AnimationTimeline::Auto => return None,
        AnimationTimeline::Timeline(name) => {
            if name.value.is_none() {
                CssTimeline::None
            } else {
                CssTimeline::Named(name.to_css_string())
            }
        }
        AnimationTimeline::Scroll(f) => CssTimeline::Scroll {
            scroller: match f.scroller {
                Scroller::Nearest => CssScroller::Nearest,
                Scroller::Root => CssScroller::Root,
                Scroller::SelfElement => CssScroller::SelfElement,
            },
            axis: css_axis(f.axis),
        },
        AnimationTimeline::View(f) => CssTimeline::View {
            axis: css_axis(f.axis),
            inset: (css_inset(&f.inset.start), css_inset(&f.inset.end)),
        },
    })
}

/// What the page needs to show a CSS animation or transition as an `Animation`: its timing (ms) and
/// its start time on the document timeline (ms, `None` while it waits), or the hold time when paused.
#[derive(Clone, Debug)]
pub struct CssTiming {
    pub key: CssKey,
    pub timing: Timing,
    pub start_time: Option<f64>,
    pub hold_time: Option<f64>,
    /// The effect's composite operation: a CSS animation's `animation-composition`.
    pub composite: super::CompositeOperation,
    /// A CSS animation's position in its owning element's `animation-name` (CSS Animations 2
    /// §4.2: its composite order among the element's animations); `usize::MAX` for a transition.
    pub name_position: usize,
    /// No rendering update has shown it yet (Web Animations 1 §4.5.10, CSS Animations 2 §4.2, CSS
    /// Transitions 2 §4: a new CSS animation or transition is played, so it is play-pending until
    /// then): its object has no start time and a pending ready promise. Never for one on a
    /// progress-based timeline (the page plays those).
    pub pending: bool,
    /// A CSS animation's `animation-play-state` is `paused` (CSS Animations 2 §4.2: its object
    /// follows a change of it unless script played or paused the object).
    pub play_paused: bool,
    /// A transition's generation (CSS Transitions 2 §4.1: transitions sort by when they were
    /// generated, then by property name); 0 for an animation.
    pub generation: u64,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Tracked {
    /// Its place in the last scan, which goes through an element's animations in list order.
    position: u32,
    phase: Phase,
    iteration: f64,
    /// Paused (its phase does not change by itself).
    paused: bool,
    /// The active time (s) as of the scan, clamped to the active interval: a cancel's elapsedTime.
    active_time: f64,
}

/// A time stylo keeps (seconds, from single-precision computed values) to the microsecond: `0.1s`
/// reads 0.1, not 0.10000000149.
fn seconds(x: f64) -> f64 {
    (x * 1e6).round() / 1e6
}

fn iteration_of(a: &Animation) -> (f64, f64) {
    match a.iteration_state {
        KeyframesIterationState::Finite(cur, max) => (cur, max),
        KeyframesIterationState::Infinite(cur) => (cur, f64::INFINITY),
    }
}

/// An animation's delay and iteration duration (s): on a progress-based timeline, those the page
/// converted to the timeline's units (as seconds), once it has.
fn delay_and_duration(a: &Animation) -> (f64, f64) {
    a.progress_timing.unwrap_or((a.delay, a.duration))
}

/// Whether an animation runs on a progress-based timeline (its `animation-timeline` is not
/// `auto`): the page drives it.
pub(crate) fn progress_driven(a: &Animation) -> bool {
    !a.timeline.is_auto()
}

/// An animation's Web Animations timing (ms) and start time (s).
pub(crate) fn animation_timing(a: &Animation) -> (Timing, f64) {
    let (cur, max) = iteration_of(a);
    let (delay, duration) = delay_and_duration(a);
    let timing = Timing {
        delay: seconds(delay) * 1000.0,
        end_delay: 0.0,
        fill: match a.fill_mode {
            AnimationFillMode::None => FillMode::None,
            AnimationFillMode::Forwards => FillMode::Forwards,
            AnimationFillMode::Backwards => FillMode::Backwards,
            AnimationFillMode::Both => FillMode::Both,
        },
        iteration_start: 0.0,
        iterations: max,
        duration: Some(seconds(duration) * 1000.0),
        direction: match a.direction {
            AnimationDirection::Normal => PlaybackDirection::Normal,
            AnimationDirection::Reverse => PlaybackDirection::Reverse,
            AnimationDirection::Alternate => PlaybackDirection::Alternate,
            AnimationDirection::AlternateReverse => PlaybackDirection::AlternateReverse,
        },
        easing: super::Easing::linear(),
    };
    let start = a.started_at - delay - cur * duration;
    (timing, start)
}

/// The local time (ms) of an animation at `now` (s): paused ones hold theirs. NaN for one on a
/// progress-based timeline with no current time.
pub(crate) fn animation_local(a: &Animation, start: f64, now: f64) -> f64 {
    let (delay, duration) = delay_and_duration(a);
    match a.state {
        AnimationState::Paused(p) if p.is_nan() => f64::NAN,
        AnimationState::Paused(p) => {
            let (cur, _) = iteration_of(a);
            if duration > 0.0 {
                (delay + (cur + p) * duration) * 1000.0
            } else if p < 0.0 {
                // (zero-length iterations paused in the delay: its start, where the effect is
                // before its active interval)
                0.0
            } else {
                // (past the delay, zero-length iterations are over: the end of the effect)
                delay * 1000.0
            }
        }
        _ => (now - start) * 1000.0,
    }
}

/// The name of the property a transition animates (its `CssKey::name`).
pub(crate) fn transition_property(t: &Transition) -> String {
    let mut name = String::new();
    let _ = t
        .property_animation
        .property_id()
        .to_css(&mut style_traits::CssWriter::new(&mut name));
    name
}

/// Whether `t` is the transition `key` names: by its creation time and its property (the
/// transitions one style change makes share their creation time).
pub(crate) fn transition_is(t: &Transition, key: &CssKey) -> bool {
    t.created_at.to_bits() == key.index && transition_property(t) == key.name
}

pub(crate) fn transition_timing(t: &Transition) -> (Timing, f64) {
    let timing = Timing {
        delay: seconds(t.delay) * 1000.0,
        duration: Some(seconds(t.property_animation.duration) * 1000.0),
        ..Timing::default()
    };
    (timing, t.start_time - t.delay)
}

/// Times this close (ms) are the same time where an event's phase is decided: a running
/// animation's local time is `now - start`, and that difference rounds, so a seek to an iteration
/// boundary or `finish()` could read back a hair before it and its event wait for the next
/// frame that moves the time, or never come for a paused or finished animation. One microsecond,
/// as precise as the clocks are.
const TIME_TOLERANCE: f64 = 0.001;

/// `local` (ms), or the iteration boundary or end of `timing` within [`TIME_TOLERANCE`] of it.
fn snapped_to_boundary(timing: &Timing, local: f64) -> f64 {
    let Some(d) = timing.duration.filter(|d| *d > 0.0) else {
        return local;
    };
    let end = timing.delay + timing.iterations * d;
    if end.is_finite() && (local - end).abs() <= TIME_TOLERANCE {
        return end;
    }
    let k = ((local - timing.delay) / d).round();
    if k < 0.0 || k > timing.iterations {
        return local;
    }
    let boundary = timing.delay + k * d;
    if (local - boundary).abs() <= TIME_TOLERANCE {
        boundary
    } else {
        local
    }
}

/// The phase and current iteration of `timing` at `local` (ms; NaN: no current time, idle).
fn phase_at(timing: &Timing, local: f64) -> (Phase, f64) {
    if local.is_nan() {
        return (Phase::Idle, 0.0);
    }
    let both = Timing {
        fill: FillMode::Both,
        ..timing.clone()
    };
    let c = both.compute(Some(snapped_to_boundary(timing, local)), false);
    (c.phase, c.current_iteration.unwrap_or(0.0))
}

/// The keys and timings of the CSS animations and transitions of one element's set: each key, its
/// timing, start time (s), local time (ms) and whether it is paused, then whether it is
/// play-pending ([`CssTiming::pending`]), its `animation-play-state` is `paused`, and its
/// [`CssTiming::generation`].
pub(crate) fn entries<'a>(
    element: NodeId,
    pseudo: &'a Option<PseudoElement>,
    animations: &'a [Animation],
    transitions: &'a [Transition],
    now: f64,
) -> impl Iterator<Item = (CssKey, Timing, f64, f64, bool, (bool, bool, u64))> + 'a {
    let mut seen: FxHashMap<&'a str, u64> = FxHashMap::default();
    let a = animations.iter().filter_map(move |a| {
        let name: &str = &a.name;
        let n = seen.entry(name).or_insert(0);
        let index = *n;
        *n += 1;
        // (one script canceled is idle: its object stands for it)
        if matches!(a.state, AnimationState::Canceled) || a.script_canceled {
            return None;
        }
        let (timing, start) = animation_timing(a);
        let local = animation_local(a, start, now);
        let paused = matches!(a.state, AnimationState::Paused(_));
        Some((
            CssKey {
                element,
                pseudo: *pseudo,
                transition: false,
                name: name.to_owned(),
                index,
            },
            timing,
            start,
            local,
            paused,
            (a.play_pending && !progress_driven(a), a.play_paused, 0),
        ))
    });
    let t = transitions.iter().filter_map(move |t| {
        if matches!(t.state, AnimationState::Canceled) {
            return None;
        }
        let (timing, start) = transition_timing(t);
        let name = transition_property(t);
        Some((
            CssKey {
                element,
                pseudo: *pseudo,
                transition: true,
                name,
                index: t.created_at.to_bits(),
            },
            timing,
            start,
            (now - start) * 1000.0,
            false,
            (t.play_pending, false, t.generation),
        ))
    });
    a.chain(t)
}

/// The CSS animations of one element's set that run on a progress-based timeline (see
/// [`CssDriven`]), keyed as [`entries`] keys them.
pub(crate) fn driven(
    dom: &snowlark_dom::Dom,
    data: &crate::table::StyleData,
    element: NodeId,
    pseudo: &Option<PseudoElement>,
    animations: &[Animation],
    global: &mut FxHashMap<String, CssTimeline>,
    out: &mut Vec<CssDriven>,
) {
    let mut seen: FxHashMap<&str, u64> = FxHashMap::default();
    for a in animations {
        let name: &str = &a.name;
        let n = seen.entry(name).or_insert(0);
        let index = *n;
        *n += 1;
        if matches!(a.state, AnimationState::Canceled) {
            continue;
        }
        let Some(mut timeline) = css_timeline(&a.timeline) else {
            continue;
        };
        if let CssTimeline::Named(name) = &timeline {
            timeline = resolve_named(dom, data, element, name, global);
        }
        // (the timing its style gives, not the one the page converted to the timeline)
        let (mut timing, _) = animation_timing(a);
        timing.delay = seconds(a.delay) * 1000.0;
        timing.duration = (!a.duration_auto).then(|| seconds(a.duration) * 1000.0);
        out.push(CssDriven {
            key: CssKey {
                element,
                pseudo: *pseudo,
                transition: false,
                name: name.to_owned(),
                index,
            },
            timeline,
            timing,
            paused: a.play_paused,
            range: (range_offset(&a.range.0 .0), range_offset(&a.range.1 .0)),
        });
    }
}

/// The timings of one element's set (see [`CssTiming`]).
pub(crate) fn timings(
    element: NodeId,
    pseudo: &Option<PseudoElement>,
    animations: &[Animation],
    transitions: &[Transition],
    now: f64,
    out: &mut Vec<CssTiming>,
) {
    for (key, timing, start, local, paused, (pending, play_paused, generation)) in
        entries(element, pseudo, animations, transitions, now)
    {
        // (a pending one holds its current time, which is zero: Web Animations 1 §4.5.10 "play an
        // animation" seeks a new one to its start; stylo may have made it at the time of the last
        // rendering update, before the document's time now)
        let held = paused || pending;
        out.push(CssTiming {
            key,
            timing,
            start_time: (!held).then_some(start * 1000.0),
            hold_time: if pending {
                Some(0.0)
            } else {
                paused.then_some(local)
            },
            composite: super::CompositeOperation::Replace,
            name_position: usize::MAX,
            pending,
            play_paused,
            generation,
        });
    }
}

/// Where a CSS animation put at local time `t` (s) is, from `t` alone: its current iteration
/// (within its iteration count `max`) and how far into that iteration it is (s; negative in its
/// delay). Not by way of the timeline time: `(now - t) + delay + cur * d` rounds, so a seek to the
/// start of an iteration could read back as the end of the one before (its paused progress a
/// little under 0), and its `animationiteration` never come.
fn seek_position(t: f64, delay: f64, d: f64, max: f64) -> (f64, f64) {
    let active = t - delay;
    let mut cur = if active <= 0.0 || d <= 0.0 {
        0.0
    } else {
        (active / d).floor()
    };
    if max.is_finite() && max > 0.0 {
        cur = cur.min(max - 1.0).max(0.0);
    }
    (cur, active - cur * d)
}

/// Puts a CSS animation at local time `local` (ms), paused or playing, at timeline time `now` (s):
/// script controls it through its `CSSAnimation` object.
pub(crate) fn control_animation(a: &mut Animation, now: f64, local: f64, paused: bool) {
    let t = local / 1000.0;
    let (delay, d) = delay_and_duration(a);
    let (_, max) = iteration_of(a);
    let (mut cur, into) = seek_position(t, delay, d, max);
    // Zero-length iterations (CSS Animations 1 §3.4) are all over once the delay is: the last one
    // is current (an infinite count of them counts as one, as stylo keeps it).
    let zero_over = d <= 0.0 && into >= 0.0;
    if zero_over && max.is_finite() {
        cur = (max.ceil() - 1.0).max(0.0);
    }
    a.started_at = now - into;
    a.iteration_state = match a.iteration_state {
        KeyframesIterationState::Finite(_, m) => KeyframesIterationState::Finite(cur, m),
        KeyframesIterationState::Infinite(_) => KeyframesIterationState::Infinite(cur),
    };
    let flip = matches!(
        a.direction,
        AnimationDirection::Alternate | AnimationDirection::AlternateReverse
    ) && cur % 2.0 == 1.0;
    let base = match a.direction {
        // (an infinite current iteration alternates forwards, Web Animations 1 §4.7.6)
        AnimationDirection::AlternateReverse if d <= 0.0 && max.is_infinite() => {
            AnimationDirection::Normal
        }
        AnimationDirection::Reverse | AnimationDirection::AlternateReverse => {
            AnimationDirection::Reverse
        }
        _ => AnimationDirection::Normal,
    };
    a.current_direction = match (base, flip) {
        (AnimationDirection::Normal, true) => AnimationDirection::Reverse,
        (AnimationDirection::Reverse, true) => AnimationDirection::Normal,
        (b, _) => b,
    };
    a.state = if paused {
        AnimationState::Paused(if d > 0.0 {
            into / d
        } else if zero_over {
            f64::INFINITY
        } else {
            f64::NEG_INFINITY
        })
    } else if a.started_at > now {
        AnimationState::Pending
    } else {
        AnimationState::Running
    };
}

/// Puts a CSS animation on a progress-based timeline where the page's model of it is: `timing`
/// its delay and iteration duration converted to the timeline (ms, in the timeline's units, a
/// percentage of it), `local` its local time in the same units (`None`: no current time, no
/// effect). It is held there: only the page moves it. Returns whether that changed it.
pub(crate) fn drive_animation(a: &mut Animation, timing: (f64, f64), local: Option<f64>) -> bool {
    // (what decides its value and its events, NaN equal to itself)
    fn snapshot(a: &Animation) -> (u64, u64, bool, Option<(u64, u64)>) {
        let state = match a.state {
            AnimationState::Paused(p) => p.to_bits(),
            _ => u64::MAX,
        };
        let (cur, _) = iteration_of(a);
        (
            state,
            cur.to_bits(),
            a.current_direction == AnimationDirection::Reverse,
            a.progress_timing.map(|(d, i)| (d.to_bits(), i.to_bits())),
        )
    }
    let before = snapshot(a);
    a.progress_timing = Some((timing.0 / 1000.0, timing.1 / 1000.0));
    match local {
        Some(l) if l.is_finite() => control_animation(a, 0.0, l, true),
        _ => a.state = AnimationState::Paused(f64::NAN),
    }
    snapshot(a) != before
}

/// Puts a CSS transition at local time `local` (ms) at timeline time `now` (s).
pub(crate) fn control_transition(t: &mut Transition, now: f64, local: f64) {
    t.start_time = now - local / 1000.0 + t.delay;
    t.state = if t.start_time > now {
        AnimationState::Pending
    } else {
        AnimationState::Running
    };
}

/// The events a `CSSAnimation` or `CSSTransition` object gives when the phase of its associated
/// effect goes from `previous` to `current` (CSS Animations 2 §4.1 and CSS Transitions 2 §5.2, the
/// tables of "event dispatch"), with their `elapsedTime` (s), for an object whose events come from
/// its own model rather than from stylo's animation (script drove it). `iteration` is the current
/// iteration before and after, `timing` its effect's (the default timing without an effect), and
/// `cancel_local` the current time it had when it was canceled (ms; `None` when it was not canceled
/// but went idle otherwise, for example its timeline was cleared).
pub fn object_events(
    transition: bool,
    previous: Phase,
    current: Phase,
    iteration: (Option<f64>, Option<f64>),
    timing: &Timing,
    cancel_local: Option<f64>,
) -> Vec<(CssEventKind, f64)> {
    let mut out = Vec::new();
    let active = timing.active_duration();
    let delay = timing.delay;
    // (an active time with a fill mode of `both`, at the time it was canceled)
    let cancel_elapsed = cancel_local.map_or(0.0, |t| (t - delay).clamp(0.0, active)) / 1000.0;
    if transition {
        if previous == current {
            return out;
        }
        let from_delay = (-delay).max(0.0) / 1000.0;
        let duration = timing.iteration_duration() / 1000.0;
        if previous == Phase::Idle {
            out.push((CssEventKind::TransitionRun, from_delay));
        }
        match (previous, current) {
            (Phase::Idle | Phase::Before, Phase::Active | Phase::After) => {
                out.push((CssEventKind::TransitionStart, from_delay))
            }
            // (progressing backwards: it starts at the end)
            (Phase::After, Phase::Active | Phase::Before) => {
                out.push((CssEventKind::TransitionStart, duration))
            }
            _ => {}
        }
        match (previous, current) {
            (Phase::Active | Phase::Before | Phase::Idle, Phase::After) => {
                out.push((CssEventKind::TransitionEnd, duration))
            }
            (Phase::Active | Phase::After, Phase::Before) => {
                out.push((CssEventKind::TransitionEnd, from_delay))
            }
            _ => {}
        }
        if current == Phase::Idle && previous != Phase::After {
            out.push((CssEventKind::TransitionCancel, cancel_elapsed));
        }
        return out;
    }
    // The interval start and end (CSS Animations 2 §4.1).
    let interval_start = (-delay).min(active).max(0.0) / 1000.0;
    let effect_end = (delay + active + timing.end_delay).max(0.0);
    let interval_end = (effect_end - delay).min(active).max(0.0) / 1000.0;
    let changed = previous != current;
    let was_idle_or_before = matches!(previous, Phase::Idle | Phase::Before);
    if changed
        && ((was_idle_or_before && matches!(current, Phase::Active | Phase::After))
            || (previous == Phase::After && matches!(current, Phase::Active | Phase::Before)))
    {
        let elapsed = if previous == Phase::After {
            interval_end
        } else {
            interval_start
        };
        out.push((CssEventKind::AnimationStart, elapsed));
    }
    if changed
        && (current == Phase::After
            || (matches!(previous, Phase::Active | Phase::After) && current == Phase::Before))
    {
        let elapsed = if current == Phase::After {
            interval_end
        } else {
            interval_start
        };
        out.push((CssEventKind::AnimationEnd, elapsed));
    }
    if changed && current == Phase::Idle && previous != Phase::After {
        out.push((CssEventKind::AnimationCancel, cancel_elapsed));
    }
    if let (false, Phase::Active, (Some(before), Some(now))) = (changed, current, iteration) {
        if before != now {
            // (one event for every iteration boundary passed since: the first's)
            let boundary = if before > now { now + 1.0 } else { now };
            let elapsed = (boundary - timing.iteration_start) * timing.iteration_duration();
            out.push((CssEventKind::AnimationIteration, elapsed / 1000.0));
        }
    }
    out
}

/// The event tracker: each CSS animation's and transition's phase as of the last scan.
#[derive(Default)]
pub struct CssEventTracker {
    tracked: FxHashMap<CssKey, Tracked>,
    next: FxHashMap<CssKey, Tracked>,
    /// The entries whose events their objects' models give ([`object_events`]): script drove them.
    owned: rustc_hash::FxHashSet<CssKey>,
    /// The timeline time (s) of the last scan.
    last_scan: f64,
}

impl CssEventTracker {
    /// The events of `key` come from its object from now on: its phase and current iteration as of
    /// the last scan (`None`: not seen yet).
    /// Puts `keys` (one element's tracked entries) in that order among the places they had: a
    /// change of `animation-name`'s order reorders their cancel events even when a restyle cancels
    /// them before the next scan.
    pub(crate) fn reorder(&mut self, keys: &[CssKey]) {
        let mut places: Vec<u32> = keys
            .iter()
            .filter_map(|k| self.tracked.get(k).map(|t| t.position))
            .collect();
        if places.len() < 2 {
            return;
        }
        places.sort_unstable();
        let mut places = places.into_iter();
        for k in keys {
            if let Some(t) = self.tracked.get_mut(k) {
                if let Some(p) = places.next() {
                    t.position = p;
                }
            }
        }
    }

    pub(crate) fn hand_over(&mut self, key: &CssKey) -> Option<(Phase, f64)> {
        self.owned.insert(key.clone());
        self.next.remove(key);
        self.tracked.remove(key).map(|t| (t.phase, t.iteration))
    }

    /// The object of `key` is gone, or its animation is.
    pub(crate) fn release(&mut self, key: &CssKey) {
        self.owned.remove(key);
    }

    /// One entry seen at this scan: the events its phase change since the last scan gives.
    pub(crate) fn see(
        &mut self,
        key: CssKey,
        timing: &Timing,
        start: f64,
        local: f64,
        paused: bool,
        out: &mut Vec<CssAnimationEvent>,
    ) {
        if self.owned.contains(&key) {
            return;
        }
        let (phase, iteration) = phase_at(timing, local);
        let previous = self.tracked.get(&key).copied();
        let active = timing.active_duration();
        let begin = (-timing.delay).min(active).max(0.0) / 1000.0;
        let end = active / 1000.0;
        let at = |t: f64| start + t / 1000.0;
        let mut push = |kind: CssEventKind, elapsed: f64, scheduled: f64| {
            out.push(CssAnimationEvent {
                key: key.clone(),
                kind,
                elapsed,
                scheduled,
            });
        };
        let (start_kind, iter_kind, end_kind) = if key.transition {
            (
                CssEventKind::TransitionStart,
                None,
                CssEventKind::TransitionEnd,
            )
        } else {
            (
                CssEventKind::AnimationStart,
                Some(CssEventKind::AnimationIteration),
                CssEventKind::AnimationEnd,
            )
        };
        let begin_at = at(timing.delay.max(0.0));
        let end_at = at(timing.delay + active);
        match previous {
            None => {
                if key.transition {
                    push(CssEventKind::TransitionRun, begin, start);
                }
                match phase {
                    Phase::Active => push(start_kind, begin, begin_at),
                    Phase::After => {
                        push(start_kind, begin, begin_at);
                        push(end_kind, end, end_at);
                    }
                    _ => {}
                }
            }
            Some(p) => match (p.phase, phase) {
                (Phase::Before | Phase::Idle, Phase::Active) => push(start_kind, begin, begin_at),
                (Phase::Before | Phase::Idle, Phase::After) => {
                    push(start_kind, begin, begin_at);
                    push(end_kind, end, end_at);
                }
                (Phase::Active, Phase::Active) => {
                    if let Some(kind) = iter_kind {
                        if iteration != p.iteration {
                            let d = timing.iteration_duration();
                            push(
                                kind,
                                iteration * d / 1000.0,
                                at(timing.delay + iteration * d),
                            );
                        }
                    }
                }
                (Phase::Active, Phase::After) => push(end_kind, end, end_at),
                // Playing backwards (CSS Animations 2 §4.1): the interval's ends swap.
                (Phase::Active, Phase::Before) => push(end_kind, begin, begin_at),
                (Phase::After, Phase::Active) => push(start_kind, end, end_at),
                (Phase::After, Phase::Before) => {
                    push(start_kind, end, end_at);
                    push(end_kind, begin, begin_at);
                }
                _ => {}
            },
        }
        let position = self.next.len() as u32;
        self.next.insert(
            key,
            Tracked {
                position,
                phase,
                iteration,
                paused,
                // (no current time: none of it has passed)
                active_time: if local.is_nan() {
                    0.0
                } else {
                    (local - timing.delay).clamp(0.0, active) / 1000.0
                },
            },
        );
    }

    /// The active time of an entry that is about to be canceled (its element stops displaying, or
    /// script cancels it), for its cancel event's elapsedTime.
    pub(crate) fn note_active(&mut self, key: &CssKey, timing: &Timing, local: f64) {
        if let Some(t) = self.tracked.get_mut(key).filter(|_| !local.is_nan()) {
            t.active_time = (local - timing.delay).clamp(0.0, timing.active_duration()) / 1000.0;
        }
    }

    /// Whether an entry seen at the last scan that `keep` accepts has an event to come (it has not
    /// ended).
    pub(crate) fn unfinished_where(&self, keep: impl Fn(&CssKey) -> bool) -> bool {
        self.tracked
            .iter()
            .any(|(k, t)| !t.paused && !matches!(t.phase, Phase::After) && keep(k))
    }

    /// Ends a scan: entries that were not seen are gone (removed by a style change, or their element
    /// left): those that had not ended are canceled. Their cancel events go before the events this
    /// scan found from `first` on: what a style change canceled went before what it started.
    pub(crate) fn finish(&mut self, now: f64, out: &mut Vec<CssAnimationEvent>, first: usize) {
        // Cancel events go in composite order (CSS Animations 2 §4.2): an earlier position in the
        // animation list comes first, whatever order the keys hash in.
        let mut gone: Vec<(CssKey, Tracked)> = self
            .tracked
            .drain()
            .filter(|(key, t)| !self.next.contains_key(key) && !matches!(t.phase, Phase::After))
            .collect();
        gone.sort_by_key(|(_, t)| t.position);
        // (canceled after the last scan saw it: as of then, not later than what replaced it)
        let at = self.last_scan.min(now);
        let cancels = gone.into_iter().map(|(key, t)| CssAnimationEvent {
            kind: if key.transition {
                CssEventKind::TransitionCancel
            } else {
                CssEventKind::AnimationCancel
            },
            key,
            elapsed: t.active_time,
            scheduled: at,
        });
        let first = first.min(out.len());
        out.splice(first..first, cancels);
        self.last_scan = now;
        std::mem::swap(&mut self.tracked, &mut self.next);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(transition: bool) -> CssKey {
        CssKey {
            element: NodeId::from_bits(1 << 32 | 1).unwrap(),
            pseudo: None,
            transition,
            name: "a".into(),
            index: 0,
        }
    }

    fn timing(delay: f64, duration: f64, iterations: f64) -> Timing {
        Timing {
            delay,
            duration: Some(duration),
            iterations,
            ..Timing::default()
        }
    }

    fn kinds(out: &[CssAnimationEvent]) -> Vec<CssEventKind> {
        out.iter().map(|e| e.kind).collect()
    }

    /// The tables of CSS Transitions 2 §5.2 and CSS Animations 2 §4.1 for an object script drives,
    /// with the elapsed times the WPT `event-dispatch` tests expect.
    #[test]
    fn object_events_follow_the_event_dispatch_tables() {
        use CssEventKind::*;
        use Phase::*;
        let delayed = timing(100_000.0, 100_000.0, 1.0);
        let t = |from, to, cancel| object_events(true, from, to, (None, None), &delayed, cancel);
        let a = |from, to, cancel| object_events(false, from, to, (None, None), &delayed, cancel);
        assert_eq!(
            t(Idle, After, None),
            [
                (TransitionRun, 0.0),
                (TransitionStart, 0.0),
                (TransitionEnd, 100.0)
            ]
        );
        assert_eq!(
            t(After, Before, None),
            [(TransitionStart, 100.0), (TransitionEnd, 0.0)]
        );
        assert_eq!(t(Active, Idle, None), [(TransitionCancel, 0.0)]);
        assert!(t(After, Idle, None).is_empty());
        assert_eq!(a(After, Active, None), [(AnimationStart, 100.0)]);
        assert_eq!(
            a(After, Before, None),
            [(AnimationStart, 100.0), (AnimationEnd, 0.0)]
        );
        // (canceled 100 ms into its active interval)
        assert_eq!(a(Active, Idle, Some(100_100.0)), [(AnimationCancel, 0.1)]);
        let twice = timing(0.0, 100_000.0, 2.0);
        assert_eq!(
            object_events(false, Active, Active, (Some(0.0), Some(1.0)), &twice, None),
            [(AnimationIteration, 100.0)]
        );
        assert!(
            object_events(false, Active, Active, (Some(1.0), Some(1.0)), &twice, None).is_empty()
        );
    }

    #[test]
    fn cancel_events_follow_the_animation_list_whatever_the_keys_hash_to() {
        let mut t = CssEventTracker::default();
        let mut out = Vec::new();
        let tm = timing(0.0, 1000.0, 1.0);
        let names: Vec<String> = (0..32).map(|i| format!("anim{i}")).collect();
        let keyed = |name: &String| CssKey {
            name: name.clone(),
            ..key(false)
        };
        for name in &names {
            t.see(keyed(name), &tm, 0.0, 100.0, false, &mut out);
        }
        t.finish(0.1, &mut out, 0);
        out.clear();
        // All but the last are removed by a style change.
        t.see(keyed(&names[31]), &tm, 0.0, 200.0, false, &mut out);
        t.finish(0.2, &mut out, 0);
        let canceled: Vec<&str> = out
            .iter()
            .filter(|e| e.kind == CssEventKind::AnimationCancel)
            .map(|e| e.key.name.as_str())
            .collect();
        let expected: Vec<&str> = names[..31].iter().map(String::as_str).collect();
        assert_eq!(canceled, expected);
    }

    /// A seek to the start of an iteration is at that iteration, exactly: a paused animation's
    /// local time, `delay + (cur + progress) * duration`, reads it back whatever the timeline time
    /// (by way of the timeline time, 0.0263 s read 99999.99999999999 ms for a seek to 100 s).
    #[test]
    fn a_seek_to_an_iteration_start_reads_back_exactly() {
        for (t, delay, d, max, cur) in [
            (100.0, 0.0, 100.0, 2.0, 1.0),
            (3.0, 1.0, 0.5, f64::INFINITY, 4.0),
            (250.0, 50.0, 100.0, 3.0, 2.0),
        ] {
            let (c, into) = seek_position(t, delay, d, max);
            assert_eq!((c, into), (cur, 0.0), "{t} {delay} {d}");
            assert_eq!(delay + (c + into / d) * d, t);
        }
        // In its delay: the first iteration, before its start.
        assert_eq!(seek_position(0.5, 1.0, 2.0, 1.0), (0.0, -0.5));
        // Past its last iteration: in the last one.
        assert_eq!(seek_position(9.0, 0.0, 2.0, 2.0), (1.0, 7.0));
    }

    /// A local time a rounding error short of an iteration boundary or the end is at it (a running
    /// animation's is `now - start`): its iteration and end events come.
    #[test]
    fn events_come_at_a_local_time_a_rounding_error_short() {
        let mut t = CssEventTracker::default();
        let mut out = Vec::new();
        let tm = timing(0.0, 100_000.0, 2.0);
        t.see(key(false), &tm, 0.0, 50_000.0, false, &mut out);
        t.finish(0.05, &mut out, 0);
        out.clear();
        t.see(key(false), &tm, 0.0, 99_999.999_999_999_99, false, &mut out);
        t.finish(0.1, &mut out, 0);
        assert_eq!(kinds(&out), vec![CssEventKind::AnimationIteration]);
        out.clear();
        t.see(
            key(false),
            &tm,
            0.0,
            199_999.999_999_999_97,
            false,
            &mut out,
        );
        t.finish(0.2, &mut out, 0);
        assert_eq!(kinds(&out), vec![CssEventKind::AnimationEnd]);
        // A time clearly before the boundary is not at it.
        assert_eq!(snapped_to_boundary(&tm, 99_999.9), 99_999.9);
    }

    #[test]
    fn animation_events_follow_phases() {
        let mut t = CssEventTracker::default();
        let mut out = Vec::new();
        let tm = timing(100.0, 1000.0, 2.0);
        // In its delay: nothing yet.
        t.see(key(false), &tm, 0.0, 50.0, false, &mut out);
        t.finish(0.05, &mut out, 0);
        assert!(out.is_empty());
        t.see(key(false), &tm, 0.0, 200.0, false, &mut out);
        t.finish(0.2, &mut out, 0);
        assert_eq!(kinds(&out), vec![CssEventKind::AnimationStart]);
        out.clear();
        t.see(key(false), &tm, 0.0, 1200.0, false, &mut out);
        t.finish(1.2, &mut out, 0);
        assert_eq!(kinds(&out), vec![CssEventKind::AnimationIteration]);
        assert_eq!(out[0].elapsed, 1.0);
        out.clear();
        t.see(key(false), &tm, 0.0, 2500.0, false, &mut out);
        t.finish(2.5, &mut out, 0);
        assert_eq!(kinds(&out), vec![CssEventKind::AnimationEnd]);
        assert_eq!(out[0].elapsed, 2.0);
        out.clear();
        // Gone after it ended: no cancel.
        t.finish(3.0, &mut out, 0);
        assert!(out.is_empty());
    }

    #[test]
    fn backwards_and_cancel_times() {
        let mut t = CssEventTracker::default();
        let mut out = Vec::new();
        let tm = timing(0.0, 1000.0, 1.0);
        t.see(key(false), &tm, 0.0, 500.0, false, &mut out);
        t.finish(0.5, &mut out, 0);
        out.clear();
        // Seeked back before the start: the end event says the interval's start.
        t.see(key(false), &tm, 0.0, -10.0, false, &mut out);
        t.finish(0.5, &mut out, 0);
        assert_eq!(kinds(&out), vec![CssEventKind::AnimationEnd]);
        assert_eq!(out[0].elapsed, 0.0);
        out.clear();
        // Back in the active phase, then canceled at 300 ms.
        t.see(key(false), &tm, 0.0, 200.0, false, &mut out);
        t.finish(0.6, &mut out, 0);
        out.clear();
        t.note_active(&key(false), &tm, 300.0);
        t.finish(0.7, &mut out, 0);
        assert_eq!(kinds(&out), vec![CssEventKind::AnimationCancel]);
        assert_eq!(out[0].elapsed, 0.3);
    }

    #[test]
    fn transitions_run_then_cancel() {
        let mut t = CssEventTracker::default();
        let mut out = Vec::new();
        let tm = timing(500.0, 1000.0, 1.0);
        t.see(key(true), &tm, 0.0, 0.0, false, &mut out);
        t.finish(0.0, &mut out, 0);
        assert_eq!(kinds(&out), vec![CssEventKind::TransitionRun]);
        out.clear();
        t.see(key(true), &tm, 0.0, 600.0, false, &mut out);
        t.finish(0.6, &mut out, 0);
        assert_eq!(kinds(&out), vec![CssEventKind::TransitionStart]);
        out.clear();
        t.finish(0.7, &mut out, 0);
        assert_eq!(kinds(&out), vec![CssEventKind::TransitionCancel]);
        // A transition whose whole run fits between two scans: run, start and end at once.
        let mut t = CssEventTracker::default();
        out.clear();
        t.see(
            key(true),
            &timing(0.0, 10.0, 1.0),
            0.0,
            20.0,
            false,
            &mut out,
        );
        assert_eq!(
            kinds(&out),
            vec![
                CssEventKind::TransitionRun,
                CssEventKind::TransitionStart,
                CssEventKind::TransitionEnd
            ]
        );
        // A negative delay starts it part-way: elapsedTime says how far.
        out.clear();
        let mut t = CssEventTracker::default();
        t.see(
            key(true),
            &timing(-300.0, 1000.0, 1.0),
            0.0,
            10.0,
            false,
            &mut out,
        );
        assert_eq!(out[1].elapsed, 0.3);
    }
}
