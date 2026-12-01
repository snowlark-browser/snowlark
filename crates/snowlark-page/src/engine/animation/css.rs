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
    CssAxis, CssInset, CssKey, CssScroller, CssTimeline, CssTiming, RangeOffset, Timing,
};

use super::model::{Model, PlayState};
use super::scroll::{InsetSide, ScrollTimelineData, ViewData};
use super::{AnimationData, CssOwner, EffectData, LazyPromise, ReplaceState};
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
            css_effect: Some(effect),
            css_timeline: None,
            css_seen: None,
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

    /// Brings an object stylo leads up to date with its CSS animation's timing.
    fn css_sync(&self, h: Handle, t: &CssTiming) {
        if self.anim(h, |a| a.css_controlled) {
            return;
        }
        let effect = self.anim_mut(h, |a| {
            a.model.start_time = t.start_time;
            a.model.hold_time = t.hold_time;
            a.model.playback_rate = 1.0;
            a.model.pending_playback_rate = None;
            a.model.pending_play = false;
            a.model.pending_pause = false;
            // (an effect script set keeps its own timing)
            a.effect.filter(|&e| Some(e) == a.css_effect)
        });
        if let Some(e) = effect {
            self.effect_mut(e, |e| e.timing = t.timing.clone());
        }
    }

    /// The `CSSTransition` and `CSSAnimation` objects of `doc`'s running CSS transitions and
    /// animations, synced, in composite order (CSS Transitions 2 §4.1, CSS Animations 2 §4.2):
    /// transitions before animations, each by their owning element's tree order (the element before
    /// its `::before` and `::after`), transitions then by property name, animations by name position.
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
            // (a stable sort: an element's animations stay in their set's order)
            timings.sort_by_cached_key(|t| {
                let k = &t.key;
                (
                    !k.transition,
                    position[&k.element],
                    pseudo_rank(k),
                    if k.transition {
                        k.name.clone()
                    } else {
                        String::new()
                    },
                )
            });
        }
        let mut out = Vec::with_capacity(timings.len());
        for t in &timings {
            let h = self.css_object(doc, &t.key);
            self.css_sync(h, t);
            let _ = self.run_model(cx, h, |m, env, notes| {
                m.update_finished_state(env, false, false, notes);
                Ok(())
            });
            out.push(h);
        }
        // Objects whose animation is gone (finished, or removed by a style change) become idle.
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
        for (k, h) in gone {
            self.animations.borrow_mut().css.remove(&k);
            if !matches!(&*self.obj(h), Object::Animation(_)) {
                continue;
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
        out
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
        Some(self.css_object(doc, key))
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
