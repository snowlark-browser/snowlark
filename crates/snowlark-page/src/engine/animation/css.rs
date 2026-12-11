// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! `CSSAnimation` and `CSSTransition` objects (CSS Animations 2 §4, CSS Transitions 2 §4) for the CSS
//! animations and transitions stylo runs: made when script meets them (`getAnimations()`, an event's
//! `animation`), they show stylo's timing. Once script drives one through the `Animation` interface
//! (pause, seek, cancel...), its model leads and stylo's animation follows it.

use std::sync::Arc;

use snowlark_bindings::rt::{Cx, Handle};
use snowlark_dom::NodeId;
use snowlark_style::web_animations::{
    CssAxis, CssInset, CssKey, CssScroller, CssTimeline, CssTiming, FillMode, Phase, RangeOffset,
    Timing,
};

use snowlark_style::web_animations::CssEventKind;

use super::model::{Model, PlayState};
use super::scroll::{InsetSide, ScrollTimelineData, ViewData};
use super::{
    AnimationData, CssEventState, CssOwner, EffectData, LazyPromise, PromiseState, ReplaceState,
};

/// The phase of an object's associated effect for its CSS events, its current iteration, the
/// effect's timing and the object's current time (ms).
pub(crate) type EventPhase = (Phase, Option<f64>, Timing, Option<f64>);
use crate::engine::view::TimelineAxis;
use crate::engine::{Engine, Object};

impl Engine {
    /// The object of a CSS animation or transition, made when needed.
    fn css_object(&self, doc: NodeId, key: &CssKey) -> Handle {
        if let Some(h) = self.animations.borrow().css.get(key) {
            return *h;
        }
        let pseudo = (!key.pseudo_text().is_empty()).then(|| key.pseudo_text());
        let effect = self.alloc(Object::KeyframeEffect(Box::new(EffectData {
            timing: Timing::default(),
            target: Some(key.element),
            pseudo: pseudo.clone(),
            composite: snowlark_style::web_animations::CompositeOperation::Replace,
            keyframes: Arc::new(Vec::new()),
            animation: None,
        })));
        let css = if key.transition {
            CssOwner::Transition {
                element: key.element,
                pseudo,
                property: key.name.clone(),
            }
        } else {
            CssOwner::Animation {
                element: key.element,
                pseudo,
                name: key.name.clone(),
            }
        };
        let timeline = self.default_timeline(doc);
        let h = self.alloc(Object::Animation(Box::new(AnimationData {
            css: Some(css),
            css_key: Some(key.clone()),
            css_controlled: false,
            css_events: None,
            css_effect: Some(effect),
            css_timeline: None,
            css_seen: None,
            css_play_paused: None,
            css_ignore_play_state: false,
            css_style_timing: None,
            range: (RangeOffset::normal(false), RangeOffset::normal(true)),
            id: String::new(),
            timeline: Some(timeline),
            effect: Some(effect),
            model: Model::default(),
            ready: LazyPromise::resolved(),
            finished: LazyPromise::default(),
            replace_state: ReplaceState::Active,
            // (CSS animations sort by their own rules, before script animations)
            sequence: 0,
            finish_queued: false,
            compositor: None,
        })));
        self.effect_mut(effect, |e| e.animation = Some(h));
        self.animations.borrow_mut().css.insert(key.clone(), h);
        h
    }

    /// Brings an object stylo leads up to date with its CSS animation's timing. One no rendering
    /// update showed yet is play-pending (pause-pending when its style pauses it: a new CSS
    /// animation is played, then paused, CSS Animations 2 §4.2), with a pending ready promise.
    /// Returns whether it stopped being pending: its ready promise is to be resolved then.
    fn css_sync(&self, h: Handle, t: &CssTiming) -> bool {
        if self.anim(h, |a| a.css_controlled) {
            return false;
        }
        let (effect, ready) = self.anim_mut(h, |a| {
            let was_pending = a.model.pending();
            a.model.start_time = t.start_time;
            a.model.hold_time = t.hold_time;
            a.model.playback_rate = 1.0;
            a.model.pending_playback_rate = None;
            a.model.pending_play = t.pending && !t.play_paused;
            a.model.pending_pause = t.pending && t.play_paused;
            if t.pending && !was_pending && a.ready.state != PromiseState::Pending {
                a.ready = LazyPromise::default();
            }
            // (an effect script set keeps its own timing)
            (
                a.effect.filter(|&e| Some(e) == a.css_effect),
                was_pending && !t.pending,
            )
        });
        if let Some(e) = effect {
            self.effect_mut(e, |e| {
                e.timing = t.timing.clone();
                e.composite = t.composite;
            });
        }
        self.anim_mut(h, |a| a.css_style_timing = Some(t.timing.clone()));
        ready
    }

    /// An object script drives takes up a change of the timing its style gives its own effect, unless
    /// script changed the effect's timing since (CSS Animations 2 §4.2: script's changes override
    /// the style's; Blink's `CSSAnimations` keeps the timing properties `updateTiming()` set).
    fn css_follow_style_timing(&self, cx: &mut Cx, h: Handle, t: &CssTiming) {
        let (own, seen) = self.anim(h, |a| {
            (
                a.effect
                    .filter(|&e| Some(e) == a.css_effect && a.css_timeline.is_none()),
                a.css_style_timing.clone(),
            )
        });
        let Some(e) = own else {
            return;
        };
        if seen.as_ref() == Some(&t.timing) {
            return;
        }
        self.anim_mut(h, |a| a.css_style_timing = Some(t.timing.clone()));
        let current = self.effect(e, |e| e.timing.clone());
        if seen.is_some_and(|s| s != current) {
            return;
        }
        self.effect_mut(e, |e| e.timing = t.timing.clone());
        self.effect_timing_changed(cx, e);
    }

    /// CSS Animations 2 §4.2: a change of a CSS animation's `animation-play-state` (`paused` now
    /// when `paused`) pauses or plays its object `h`, unless script played or paused it (Blink's
    /// `CSSAnimations::CalculateAnimationUpdate` toggles pause unless `GetIgnoreCSSPlayState()`).
    /// Runs before the object takes up its animation's new timing: the model pauses or plays from
    /// where it was.
    fn css_follow_play_state(&self, cx: &mut Cx, h: Handle, paused: bool) {
        let (seen, ignore, animation) = self.anim(h, |a| {
            (
                a.css_play_paused,
                a.css_ignore_play_state,
                matches!(a.css, Some(CssOwner::Animation { .. })) && a.css_timeline.is_none(),
            )
        });
        if !animation {
            return;
        }
        self.anim_mut(h, |a| a.css_play_paused = Some(paused));
        if ignore || seen.is_none_or(|s| s == paused) {
            return;
        }
        // (resuming does not rewind: Blink's `Animation::Unpause`)
        let _ = self.with_model(cx, h, |m, env, notes| {
            if paused {
                m.pause(env, notes)
            } else {
                m.play(env, false, notes)
            }
        });
    }

    /// The object `h` of a CSS animation or transition takes up `t`, its timing as its style gives it
    /// now: a change of its `animation-play-state`, then the timing (stylo leads it).
    fn css_take_up(&self, cx: &mut Cx, h: Handle, t: &CssTiming) {
        if !t.key.transition {
            self.css_follow_play_state(cx, h, t.play_paused);
        }
        if self.anim(h, |a| a.css_controlled) {
            self.css_follow_style_timing(cx, h, t);
        }
        if self.css_sync(h, t) {
            self.settle(cx, h, true, PromiseState::Resolved);
        }
    }

    /// Script played or paused the `CSSAnimation` `h` (CSS Animations 2 §4.2): its
    /// `animation-play-state` no longer pauses or plays it (Blink's `CSSAnimation::play`, `pause`,
    /// and `reverse` and `setStartTime` when they change whether it is paused).
    pub(crate) fn css_ignore_play_state(&self, h: Handle) {
        self.anim_mut(h, |a| {
            if matches!(a.css, Some(CssOwner::Animation { .. })) {
                a.css_ignore_play_state = true;
            }
        });
    }

    /// The objects of `doc`'s CSS animations and transitions take up what their style changed
    /// since they were last looked at ([`Engine::css_take_up`]): at each rendering update, and after
    /// one showed new animations (they are no longer pending).
    pub(crate) fn css_refresh_objects(&self, cx: &mut Cx, doc: NodeId) {
        let objects: Vec<(CssKey, Handle)> = {
            let dom = self.dom();
            self.animations
                .borrow()
                .css
                .iter()
                .filter(|(k, _)| dom.is_alive(k.element) && dom.node_document(k.element) == doc)
                .map(|(k, h)| (k.clone(), *h))
                .collect()
        };
        if objects.is_empty() || !self.is_rendered_document(doc) {
            return;
        }
        let Some(now) = self.document_time(doc) else {
            return;
        };
        let timings = self
            .with_doc_renderer(doc, |r, _| r.css_timings(now / 1000.0))
            .unwrap_or_default();
        for (k, h) in objects {
            if !matches!(&*self.obj(h), Object::Animation(_)) {
                continue;
            }
            if let Some(t) = timings.iter().find(|t| t.key == k) {
                self.css_take_up(cx, h, t);
            } else if self.anim(h, |a| a.css_events.is_none())
                && !self
                    .with_doc_renderer(doc, |r, _| r.css_key_alive(&k))
                    .unwrap_or(false)
            {
                // (a style change removed it: its object is canceled, CSS Animations 2 §4.2, CSS
                // Transitions 2 §4.1; one whose events come from its model is canceled with its
                // events, `Engine::css_owned_update`)
                self.css_gone(cx, h, &k);
            }
        }
    }

    /// The `CSSTransition` and `CSSAnimation` objects of `doc`'s running CSS transitions and
    /// animations, synced, in composite order (CSS Transitions 2 §4.1, CSS Animations 2 §4.2):
    /// transitions before animations, each by their owning element's tree order (the element before
    /// its `::before` and `::after`), transitions then by when they were generated and by property name,
    /// animations by name position.
    pub(crate) fn css_animation_objects(&self, cx: &mut Cx, doc: NodeId) -> Vec<Handle> {
        if !self.is_rendered_document(doc) {
            return Vec::new();
        }
        let Some(now) = self.document_time(doc) else {
            return Vec::new();
        };
        self.sync_css_driven(cx, doc);
        let mut timings = self
            .with_doc_renderer(doc, |r, _| r.css_timings(now / 1000.0))
            .unwrap_or_default();
        {
            // Each owning element's position in shadow-including tree order.
            let dom = self.dom();
            let mut position: rustc_hash::FxHashMap<NodeId, usize> = timings
                .iter()
                .map(|t| (t.key.element, usize::MAX))
                .collect();
            let mut n = Some(doc);
            let mut i = 0;
            let mut left = position.len();
            while let (Some(id), true) = (n, left > 0) {
                if let Some(p) = position.get_mut(&id) {
                    *p = i;
                    left -= 1;
                }
                i += 1;
                n = dom.next_in_shadow_including_tree_order(id, doc);
            }
            let pseudo_rank = |k: &CssKey| match k.pseudo_text().as_str() {
                "" => 0,
                "::marker" => 1,
                "::before" => 2,
                "::after" => 3,
                _ => 4,
            };
            // (a stable sort: an element's animations by their place in its `animation-name`, then
            // in their set's order)
            timings.sort_by_cached_key(|t| {
                let k = &t.key;
                (
                    !k.transition,
                    position[&k.element],
                    pseudo_rank(k),
                    // (transitions by when they were generated, then by property name)
                    t.generation,
                    if k.transition {
                        k.name.clone()
                    } else {
                        String::new()
                    },
                    t.name_position,
                )
            });
        }
        let mut out = Vec::with_capacity(timings.len());
        for t in &timings {
            let h = self.css_object(doc, &t.key);
            self.css_take_up(cx, h, t);
            let _ = self.run_model(cx, h, |m, env, notes| {
                m.update_finished_state(env, false, false, notes);
                Ok(())
            });
            out.push(h);
        }
        // Objects whose animation is gone (finished, or removed by a style change) become idle.
        // (one script canceled keeps its animation, idle: CSS Animations 2 §4.2)
        let gone: Vec<(CssKey, Handle)> = {
            let dom = self.dom();
            self.animations
                .borrow()
                .css
                .iter()
                .filter(|(k, _)| {
                    !timings.iter().any(|t| t.key == **k)
                        && (!dom.is_alive(k.element) || dom.node_document(k.element) == doc)
                })
                .map(|(k, h)| (k.clone(), *h))
                .collect()
        };
        let gone: Vec<(CssKey, Handle)> = gone
            .into_iter()
            .filter(|(k, _)| {
                !self
                    .with_doc_renderer(doc, |r, _| r.css_key_alive(k))
                    .unwrap_or(false)
            })
            .collect();
        for (k, h) in gone {
            self.css_gone(cx, h, &k);
        }
        out
    }

    /// The object `h` of the CSS animation or transition `key` names, which a style change removed
    /// (or which finished): it no longer stands for it, and becomes idle unless it finished.
    fn css_gone(&self, cx: &mut Cx, h: Handle, key: &CssKey) {
        {
            let mut st = self.animations.borrow_mut();
            if st.css.get(key) == Some(&h) {
                st.css.remove(key);
            }
        }
        if !matches!(&*self.obj(h), Object::Animation(_)) {
            return;
        }
        // (one whose events come from its model gives its own cancel event)
        if self.anim(h, |a| a.css_events.is_some()) {
            self.css_owned_gone(cx, h, key);
            self.css_object_events(h, false);
            return;
        }
        self.anim_mut(h, |a| {
            a.css_controlled = true;
            a.css_key = None;
        });
        // A finished animation stays finished; one a style change removed is canceled.
        if Engine::play_state(self, h) != PlayState::Finished {
            let _ = self.run_model(cx, h, |m, env, notes| {
                m.cancel(env, notes);
                Ok(())
            });
        }
    }

    /// CSS Animations 2 §4.2, CSS Transitions 2 §4.2: before script reads the state of the object
    /// `h` of a CSS animation or transition, its owning element's style is updated (a change of
    /// `animation-name`, or `display: none`, cancels it then).
    /// Then it takes up its style's `animation-play-state` and, while stylo leads it, its timing.
    pub(crate) fn css_flush_object(&self, cx: &mut Cx, h: Handle) {
        let Some((key, controlled)) =
            self.anim(h, |a| a.css_key.clone().map(|k| (k, a.css_controlled)))
        else {
            return;
        };
        let doc = {
            let dom = self.dom();
            if !dom.is_alive(key.element) || !dom.is_connected(key.element) {
                None
            } else {
                Some(dom.node_document(key.element))
            }
        };
        let alive = doc.is_some_and(|doc| {
            self.with_style(key.element, |_| ());
            self.with_doc_renderer(doc, |r, _| r.css_key_alive(&key))
                .unwrap_or(false)
        });
        if !alive {
            // (one script drives follows its own model)
            if !controlled {
                self.css_gone(cx, h, &key);
            }
            return;
        }
        let Some(doc) = doc else {
            return;
        };
        // (its `animation-timeline` too)
        self.sync_css_driven(cx, doc);
        let Some(now) = self.document_time(doc) else {
            return;
        };
        let timing = self
            .with_doc_renderer(doc, |r, _| r.css_timings(now / 1000.0))
            .unwrap_or_default()
            .into_iter()
            .find(|t| t.key == key);
        if let Some(t) = timing {
            self.css_take_up(cx, h, &t);
        }
    }

    /// The object for a CSS event's `animation` attribute.
    pub(crate) fn css_event_object(&self, key: &CssKey) -> Option<Handle> {
        if let Some(h) = self.animations.borrow().css.get(key) {
            return Some(*h);
        }
        let doc = {
            let dom = self.dom();
            if !dom.is_alive(key.element) {
                return None;
            }
            dom.node_document(key.element)
        };
        let h = self.css_object(doc, key);
        // (with the timing stylo has for it, as `getAnimations()` would show it)
        if let Some(now) = self.document_time(doc) {
            let timings = self
                .with_doc_renderer(doc, |r, _| r.css_timings(now / 1000.0))
                .unwrap_or_default();
            if let Some(t) = timings.iter().find(|t| t.key == *key) {
                self.css_sync(h, t);
                self.anim_mut(h, |a| a.css_play_paused = Some(t.play_paused));
            }
        }
        Some(h)
    }

    /// The timeline a CSS animation of `element` with `animation-timeline: spec` runs on now
    /// (Scroll-driven Animations 1 §2.2 `scroll()`, §3.3 `view()`): `None` for `none` and for a
    /// name no timeline answers to (an inactive timeline, CSS Animations 2 §3). `current` is the
    /// one it has: kept when it is still the same timeline.
    fn css_timeline_object(
        &self,
        element: NodeId,
        spec: &CssTimeline,
        current: Option<Handle>,
    ) -> Option<Handle> {
        let axis = |a: CssAxis| match a {
            CssAxis::Block => TimelineAxis::Block,
            CssAxis::Inline => TimelineAxis::Inline,
            CssAxis::X => TimelineAxis::X,
            CssAxis::Y => TimelineAxis::Y,
        };
        let inset = |i: CssInset| match i {
            CssInset::Auto => InsetSide::Auto,
            CssInset::Length { px, percent } => InsetSide::Length {
                px,
                percent,
                em: 0.0,
            },
        };
        let data = match spec {
            CssTimeline::None => return None,
            // (a name no timeline answers to: an inactive timeline, CSS Animations 2 §3, so that
            // the animation has no effect; `none` holds it at zero instead)
            CssTimeline::Named(_) => ScrollTimelineData {
                source: None,
                axis: TimelineAxis::Block,
                view: None,
            },
            CssTimeline::Scroll { scroller, axis: a } => {
                let a = axis(*a);
                let source = match scroller {
                    CssScroller::Nearest => self.nearest_timeline_scroller(element, a),
                    // (the viewport: the scrolling element, the body in quirks mode)
                    CssScroller::Root => {
                        let doc = self.dom().node_document(element);
                        self.scrolling_element_of(doc)
                            .or_else(|| self.dom().document_element(doc))
                    }
                    CssScroller::SelfElement => Some(element),
                };
                ScrollTimelineData {
                    source,
                    axis: a,
                    view: None,
                }
            }
            CssTimeline::View { axis: a, inset: i } => ScrollTimelineData {
                source: None,
                axis: axis(*a),
                view: Some(ViewData {
                    subject: element,
                    inset: (inset(i.0), inset(i.1)),
                }),
            },
            CssTimeline::NamedScroll { source, axis: a } => ScrollTimelineData {
                source: Some(*source),
                axis: axis(*a),
                view: None,
            },
            CssTimeline::NamedView {
                subject,
                axis: a,
                inset: i,
            } => ScrollTimelineData {
                source: None,
                axis: axis(*a),
                view: Some(ViewData {
                    subject: *subject,
                    inset: (inset(i.0), inset(i.1)),
                }),
            },
        };
        if let Some(c) = current {
            if self.scroll_timeline(c, |t| *t == data) == Some(true) {
                return Some(c);
            }
        }
        Some(self.alloc(Object::ScrollTimeline(Box::new(data))))
    }

    /// CSS Animations 2 §3 `animation-timeline`: the CSS animations of `doc` whose timeline is not
    /// `auto` run on their progress-based timelines, which the page drives (as Blink's
    /// `CSSAnimations::CalculateTimelineUpdate` gives each its timeline). Each gets its object at
    /// once, on its timeline, played (or paused, by `animation-play-state`); its timeline, timing
    /// and play state follow its style. One whose timeline became `auto` goes back to stylo.
    pub(crate) fn sync_css_driven(&self, cx: &mut Cx, doc: NodeId) {
        if !self.is_rendered_document(doc) {
            return;
        }
        let driven = self
            .with_doc_renderer(doc, |r, _| r.css_driven())
            .unwrap_or_default();
        // Objects that were driven and no longer are: stylo leads them again.
        let undriven: Vec<Handle> = {
            let st = self.animations.borrow();
            st.css
                .iter()
                .filter(|(k, _)| !driven.iter().any(|d| d.key == **k))
                .map(|(_, h)| *h)
                .collect()
        };
        for h in undriven {
            if !matches!(&*self.obj(h), Object::Animation(_)) {
                continue;
            }
            if self.anim(h, |a| a.css_timeline.is_some()) {
                let timeline = self.default_timeline(doc);
                self.anim_mut(h, |a| {
                    a.css_timeline = None;
                    a.css_seen = None;
                    a.css_controlled = false;
                    a.timeline = Some(timeline);
                });
            }
        }
        for d in driven {
            let h = self.css_object(doc, &d.key);
            let (was, current, seen) = self.anim(h, |a| {
                (a.css_timeline.clone(), a.timeline, a.css_seen.clone())
            });
            let timeline = self.css_timeline_object(d.key.element, &d.timeline, current);
            let new = was.is_none();
            if new {
                // (set up before it plays: the model of an idle object would cancel its animation)
                let effect = self.anim_mut(h, |a| {
                    a.css_controlled = true;
                    a.css_timeline = Some(d.timeline.clone());
                    a.timeline = timeline;
                    a.range = d.range;
                    a.model = Model::default();
                    a.css_effect
                });
                if let Some(e) = effect {
                    self.effect_mut(e, |e| e.timing = d.timing.clone());
                }
                let _ = self.with_model(cx, h, |m, env, notes| {
                    if d.paused {
                        m.pause(env, notes)
                    } else {
                        m.play(env, true, notes)
                    }
                });
                self.anim_mut(h, |a| a.css_seen = Some((d.paused, d.timing)));
                continue;
            }
            // (its range and its own effect's timing follow its style)
            self.anim_mut(h, |a| a.range = d.range);
            if seen.as_ref().map(|s| &s.1) != Some(&d.timing) {
                if let Some(e) = self.anim(h, |a| a.css_effect) {
                    self.effect_mut(e, |e| e.timing = d.timing.clone());
                    self.effect_timing_changed(cx, e);
                }
            }
            if timeline != current {
                let _ = self.set_animation_timeline(cx, h, timeline);
            }
            if seen.as_ref().is_some_and(|s| s.0 != d.paused) {
                let _ = self.with_model(cx, h, |m, env, notes| {
                    if d.paused {
                        m.pause(env, notes)
                    } else {
                        m.play(env, true, notes)
                    }
                });
            }
            self.anim_mut(h, |a| a.css_seen = Some((d.paused, d.timing)));
        }
    }

    /// Script is about to drive the object `h` of a CSS animation or transition (one on a document
    /// timeline: the page drives those on progress-based ones from the start): its events come from
    /// its own model from now on (CSS Animations 2 §4.1, CSS Transitions 2 §5.2: they follow the
    /// phase of its associated effect), going on from the phase stylo's events had reached. When
    /// no scan saw it yet, returns its phase now ([`Engine::css_event_phase`]): the phase a scan
    /// would have found, which a cancel before the next update passes through.
    pub(crate) fn css_take_events(&self, cx: &mut Cx, h: Handle) -> Option<EventPhase> {
        let key = self.anim(h, |a| {
            a.css_key
                .clone()
                .filter(|_| a.css_events.is_none() && a.css_timeline.is_none())
        })?;
        let doc = {
            let dom = self.dom();
            if !dom.is_alive(key.element) {
                return None;
            }
            dom.node_document(key.element)
        };
        // (gone since its object was last synced, its cancel event sent: it no longer stands for
        // it, as `getAnimations()` would have found)
        if !self
            .with_doc_renderer(doc, |r, _| r.css_key_alive(&key))
            .unwrap_or(false)
        {
            {
                let mut st = self.animations.borrow_mut();
                if st.css.get(&key) == Some(&h) {
                    st.css.remove(&key);
                }
            }
            self.anim_mut(h, |a| {
                a.css_controlled = true;
                a.css_key = None;
            });
            if Engine::play_state(self, h) != PlayState::Finished {
                let _ = self.run_model(cx, h, |m, env, notes| {
                    m.cancel(env, notes);
                    Ok(())
                });
            }
            return None;
        }
        let previous = self
            .with_doc_renderer(doc, |r, _| r.css_hand_over_events(&key))
            .flatten();
        self.anim_mut(h, |a| {
            a.css_events = Some(CssEventState {
                phase: previous.map_or(Phase::Idle, |p| p.0),
                iteration: previous.map(|p| p.1),
                cancel_local: None,
                last_local: None,
                cancel_scheduled: None,
                last_at: f64::NEG_INFINITY,
                generation: if key.transition { key.index } else { 0 },
            })
        });
        self.animations.borrow_mut().css_owned.push(h);
        if previous.is_none() {
            return Some(self.css_event_phase(h));
        }
        None
    }

    /// The phase and current iteration of the associated effect of `h`, for its CSS events: idle
    /// while it is idle (or has no current time), and without an effect, before or after by its
    /// current time alone (CSS Animations 2 §4.1).
    pub(crate) fn css_event_phase(&self, h: Handle) -> EventPhase {
        let env = self.env(h);
        let (local, state, effect, backwards) = self.anim(h, |a| {
            (
                a.model.current_time(&env),
                a.model.play_state(&env),
                a.effect,
                a.model.playback_rate < 0.0,
            )
        });
        let timing = effect.map_or_else(Timing::default, |e| self.effective_timing(e));
        let Some(local) = local.filter(|_| state != PlayState::Idle) else {
            return (Phase::Idle, None, timing, None);
        };
        if effect.is_none() {
            let phase = if local < 0.0 {
                Phase::Before
            } else {
                Phase::After
            };
            return (phase, None, timing, Some(local));
        }
        let both = Timing {
            fill: FillMode::Both,
            ..timing.clone()
        };
        let c = both.compute_with(Some(local), backwards, false);
        (c.phase, c.current_iteration, timing, Some(local))
    }

    /// The events of an object whose events come from its own model ([`Engine::css_take_events`]):
    /// those its effect's phase change since its last events gives, queued for the next "update
    /// animations and send events". Runs at each update, and when script cancels it (`canceled`:
    /// its cancel event then follows every playback event queued at its time, the `cancel` event
    /// first, transitions' before animations').
    pub(crate) fn css_object_events(&self, h: Handle, canceled: bool) {
        self.css_object_events_to(h, canceled, self.css_event_phase(h));
    }

    /// [`Engine::css_object_events`] for its effect at `now`, a phase it was in.
    pub(crate) fn css_object_events_to(&self, h: Handle, canceled: bool, now: EventPhase) {
        let Some((state, owner)) = self.anim(h, |a| a.css_events.zip(a.css.clone())) else {
            return;
        };
        let (phase, iteration, timing, local) = now;
        let (element, pseudo, name, transition) = match owner {
            CssOwner::Animation {
                element,
                pseudo,
                name,
            } => (element, pseudo, name, false),
            CssOwner::Transition {
                element,
                pseudo,
                property,
            } => (element, pseudo, property, true),
        };
        // (an animation that went idle without being canceled, its timeline cleared, was canceled
        // where it last was; a transition then gives 0)
        let cancel_local = if transition {
            state.cancel_local
        } else {
            state.cancel_local.or(state.last_local)
        };
        let events = snowlark_style::web_animations::object_events(
            transition,
            state.phase,
            phase,
            (state.iteration, iteration),
            &timing,
            cancel_local,
        );
        self.anim_mut(h, |a| {
            if let Some(s) = a.css_events.as_mut() {
                s.phase = phase;
                s.iteration = iteration;
                if phase != Phase::Idle {
                    s.cancel_local = None;
                    s.cancel_scheduled = None;
                    s.last_local = local;
                }
            }
        });
        if events.is_empty() {
            return;
        }
        let doc = {
            let dom = self.dom();
            if !dom.is_alive(element) {
                return;
            }
            dom.node_document(element)
        };
        let now = self.document_time(doc).unwrap_or(0.0);
        for (kind, elapsed) in events {
            // The scheduled event time (CSS Animations 2 §4.1): when the boundary it marks was
            // passed, at the latest now (a cancel: when it was canceled).
            let at = match kind {
                CssEventKind::AnimationCancel | CssEventKind::TransitionCancel => {
                    state.cancel_scheduled.unwrap_or(now)
                }
                CssEventKind::TransitionRun => self
                    .origin_relative_from_animation_time(h, 0.0)
                    .unwrap_or(now),
                _ => self
                    .origin_relative_from_animation_time(h, timing.delay + elapsed * 1000.0)
                    .unwrap_or(now),
            }
            .min(now)
            .max(self.anim(h, |a| a.css_events.map_or(f64::NEG_INFINITY, |s| s.last_at)));
            self.anim_mut(h, |a| {
                if let Some(s) = a.css_events.as_mut() {
                    s.last_at = at;
                }
            });
            let order = match kind {
                CssEventKind::TransitionCancel if canceled => Some(u64::MAX - 1),
                CssEventKind::AnimationCancel if canceled => Some(u64::MAX),
                _ => None,
            };
            self.push_css_event(
                element,
                pseudo.clone().unwrap_or_default(),
                name.clone(),
                kind,
                elapsed,
                at,
                Some(h),
                state.generation,
                order,
            );
        }
    }

    /// Script canceled `h` (its play state went from `was` to idle with neither a start nor a hold
    /// time): its cancel event's elapsed time comes from `before`, its current time until then.
    /// Returns whether it was canceled.
    pub(crate) fn css_note_cancel(&self, h: Handle, was: PlayState, before: Option<f64>) -> bool {
        let env = self.env(h);
        let canceled = was != PlayState::Idle
            && self.anim(h, |a| {
                a.model.play_state(&env) == PlayState::Idle
                    && a.model.start_time.is_none()
                    && a.model.hold_time.is_none()
            });
        if canceled {
            self.anim_mut(h, |a| {
                if let Some(s) = a.css_events.as_mut() {
                    s.cancel_local = Some(before.unwrap_or(0.0));
                }
            });
        }
        canceled
    }

    /// An object whose events come from its own model, at "update animations and send events":
    /// when its CSS animation or transition is gone (a style change removed or canceled it, its
    /// element left the document or stopped displaying), it no longer stands for it, and it is
    /// canceled unless it finished (CSS Animations 2 §4.2, CSS Transitions 2 §4.1). Then its events.
    /// `since` is the time of the update before (ms on its document's timeline): a style change
    /// since then canceled it.
    pub(crate) fn css_owned_update(&self, cx: &mut Cx, h: Handle, since: Option<f64>) {
        if let Some(key) = self.anim(h, |a| a.css_key.clone()) {
            let doc = {
                let dom = self.dom();
                dom.is_alive(key.element)
                    .then(|| dom.node_document(key.element))
            };
            let alive = doc.is_some_and(|d| {
                self.with_doc_renderer(d, |r, _| r.css_key_alive(&key))
                    .unwrap_or(false)
            });
            if !alive {
                self.css_owned_gone(cx, h, &key);
                self.anim_mut(h, |a| {
                    if let Some(s) = a.css_events.as_mut() {
                        s.cancel_scheduled = since;
                    }
                });
            }
        }
        self.css_object_events(h, false);
    }

    /// The CSS animation or transition `key` of the object `h` whose events come from its model is
    /// gone: see [`Engine::css_owned_update`].
    fn css_owned_gone(&self, cx: &mut Cx, h: Handle, key: &CssKey) {
        let doc = {
            let dom = self.dom();
            dom.is_alive(key.element)
                .then(|| dom.node_document(key.element))
        };
        if let Some(d) = doc {
            self.with_doc_renderer(d, |r, _| r.css_release_events(key));
        }
        {
            let mut st = self.animations.borrow_mut();
            if st.css.get(key) == Some(&h) {
                st.css.remove(key);
            }
        }
        self.anim_mut(h, |a| {
            a.css_controlled = true;
            a.css_key = None;
        });
        let was = Engine::play_state(self, h);
        if !matches!(was, PlayState::Finished | PlayState::Idle) {
            // (an animation with no current time now, its timeline cleared, is canceled where it
            // last was)
            let before = self.anim_current_time(h).or_else(|| {
                self.anim(h, |a| {
                    matches!(a.css, Some(CssOwner::Animation { .. }))
                        .then(|| a.css_events.and_then(|s| s.last_local))
                        .flatten()
                })
            });
            let _ = self.run_model(cx, h, |m, env, notes| {
                m.cancel(env, notes);
                Ok(())
            });
            self.css_note_cancel(h, was, before);
        }
    }

    /// After script drove a CSS animation's object, stylo's animation follows its model: it is put at
    /// the object's current time, paused when the object is, canceled when it is idle.
    pub(crate) fn css_follow_model(&self, h: Handle) {
        let Some(key) = self.anim(h, |a| a.css_key.clone()) else {
            return;
        };
        self.anim_mut(h, |a| a.css_controlled = true);
        let env = self.env(h);
        // On a progress-based timeline (one whose `animation-timeline` is not `auto`): it is held
        // where the model is, its timing converted to the timeline's percentages.
        if self.anim(h, |a| a.css_timeline.is_some()) {
            let (local, state, effect) = self.anim(h, |a| {
                (
                    a.model.current_time(&env),
                    a.model.play_state(&env),
                    a.css_effect.or(a.effect),
                )
            });
            let doc = {
                let dom = self.dom();
                if !dom.is_alive(key.element) {
                    return;
                }
                dom.node_document(key.element)
            };
            if state == PlayState::Idle {
                let now = self.document_time(doc).unwrap_or(0.0);
                self.with_doc_renderer(doc, |r, st| {
                    r.css_control(&key, now / 1000.0, None, false);
                    st.dirty = true;
                });
                return;
            }
            let timing = effect.map_or_else(Timing::default, |e| self.effective_timing(e));
            let delay_duration = (timing.delay, timing.duration.unwrap_or(0.0));
            self.with_doc_renderer(doc, |r, st| {
                if r.css_drive(&key, delay_duration, local) {
                    st.dirty = true;
                }
            });
            return;
        }
        let (local, state, rate) = self.anim(h, |a| {
            (
                a.model.current_time(&env),
                a.model.play_state(&env),
                a.model.playback_rate,
            )
        });
        let doc = {
            let dom = self.dom();
            if !dom.is_alive(key.element) {
                return;
            }
            dom.node_document(key.element)
        };
        let Some(now) = self.document_time(doc) else {
            return;
        };
        let paused = state == PlayState::Paused || rate == 0.0;
        let local = if state == PlayState::Idle {
            None
        } else {
            local
        };
        self.with_doc_renderer(doc, |r, st| {
            r.css_control(&key, now / 1000.0, local, paused);
            st.dirty = true;
        });
    }
}
