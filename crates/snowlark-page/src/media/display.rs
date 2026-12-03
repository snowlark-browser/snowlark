// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! WebVTT §7, the rendering of a video's text tracks: the "rules for updating the display of WebVTT
//! text tracks" build, in the video's internal shadow root (closed, made by the engine, never
//! reachable from the page), a container that covers the video and in it a box for each active
//! cue of the showing subtitle and caption tracks, with its text as WebVTT Node Objects. The style
//! engine styles them as the video's pseudo-elements (`::-webkit-media-text-track-container`,
//! `::-webkit-media-text-track-display`, `::cue` and `::cue()`), and layout lays the container over
//! the video's content box, where §7.2's snap-to-lines placement and overlap avoidance run.
//!
//! The boxes are built at the rendering update for the elements whose display changed (a cue
//! became active or stopped being, a track's mode, a cue's settings), as the tree is not visible
//! to scripts before it is drawn.

use snowlark_bindings::generated::{TextTrackImpl, TextTrackKind, TextTrackMode};
use snowlark_bindings::rt::{Cx, Handle};
use snowlark_dom::{local_name, ns, InternalPart, LocalName, NodeId, QualName};

use super::objects::MediaObject;
use super::vtt::{self, Node};
use crate::engine::Engine;

/// The attribute of a cue box that gives layout the cue's computed line, when its snap-to-lines
/// flag is set (§7.2 step 10; layout moves the box by whole lines from there).
pub const SNAP_LINE_ATTR: &str = "snap-line";
/// The attribute of a cue box that gives layout the cue's line alignment, when its snap-to-lines
/// flag is unset.
pub const LINE_ALIGN_ATTR: &str = "line-align";

/// WebVTT §7.2 steps 1-9 for a cue outside a region: what the cue box's CSS properties are made of.
#[derive(Clone, Debug, PartialEq)]
pub struct DisplayParameters {
    /// `ltr` or `rtl`: the paragraph direction of the cue text.
    pub direction: &'static str,
    pub writing_mode: &'static str,
    pub text_align: &'static str,
    /// The box's size along the line axis, a percentage of the video.
    pub size: f64,
    /// The box's left and top, percentages of the video.
    pub left: f64,
    pub top: f64,
    /// The computed line when the snap-to-lines flag is set.
    pub snap_line: Option<f64>,
    pub line_align: &'static str,
}

/// The paragraph direction of a cue's text (§7.2 step 2): the first strong character of its text
/// objects in tree order, ruby text left out (UAX #9 P2, P3); left to right without one.
fn text_direction(nodes: &[Node]) -> &'static str {
    fn walk(nodes: &[Node]) -> Option<&'static str> {
        for n in nodes {
            match n {
                Node::Text(t) => match unicode_bidi::get_base_direction_full(t.as_str()) {
                    unicode_bidi::Direction::Ltr => return Some("ltr"),
                    unicode_bidi::Direction::Rtl => return Some("rtl"),
                    unicode_bidi::Direction::Mixed => {}
                },
                Node::Element(e) if e.tag == "rt" => {}
                Node::Element(e) => {
                    if let Some(d) = walk(&e.children) {
                        return Some(d);
                    }
                }
                Node::Timestamp(_) => {}
            }
        }
        None
    }
    walk(nodes).unwrap_or("ltr")
}

/// §7.2 "apply WebVTT cue settings", steps 1-9, for a cue whose track is the `rendered_index`-th
/// (from 0) of the video's showing tracks.
pub fn display_parameters(
    cue: &vtt::Cue,
    nodes: &[Node],
    rendered_index: usize,
) -> DisplayParameters {
    let direction = text_direction(nodes);
    let horizontal = !matches!(cue.vertical.as_str(), "rl" | "lr");
    let writing_mode = match cue.vertical.as_str() {
        "rl" => "vertical-rl",
        "lr" => "vertical-lr",
        _ => "horizontal-tb",
    };
    let text_align = match cue.align.as_str() {
        "start" => "start",
        "end" => "end",
        "left" => "left",
        "right" => "right",
        _ => "center",
    };
    // The computed position (§3.1).
    let position = cue.position.unwrap_or(match cue.align.as_str() {
        "start" | "left" => 0.0,
        "end" | "right" => 100.0,
        _ => 50.0,
    });
    // The computed position alignment.
    let ltr = direction == "ltr";
    let position_align = match cue.position_align.as_str() {
        "line-left" | "center" | "line-right" => cue.position_align.as_str(),
        _ => match cue.align.as_str() {
            "left" => "line-left",
            "right" => "line-right",
            "start" if ltr => "line-left",
            "start" => "line-right",
            "end" if ltr => "line-right",
            "end" => "line-left",
            _ => "center",
        },
    };
    // Step 7: the maximum size, then the size, then the offset of the box from the position.
    let maximum = match position_align {
        "line-left" => 100.0 - position,
        "line-right" => position,
        _ => position.min(100.0 - position) * 2.0,
    };
    let size = cue.size.min(maximum);
    let offset = match position_align {
        "line-left" => 0.0,
        "line-right" => size,
        _ => size / 2.0,
    };
    // The computed line (§3.1).
    let line = match cue.line {
        Some(l) if !cue.snap_to_lines && !(0.0..=100.0).contains(&l) => 100.0,
        Some(l) => l,
        None if !cue.snap_to_lines => 100.0,
        None => -(rendered_index as f64 + 1.0),
    };
    // Step 8: the other coordinate is the line (snap-to-lines: 0, layout places the box).
    let line_coordinate = if cue.snap_to_lines { 0.0 } else { line };
    let (left, top) = if horizontal {
        (position - offset, line_coordinate)
    } else {
        (line_coordinate, position - offset)
    };
    let line_align = match cue.line_align.as_str() {
        "center" => "center",
        "end" => "end",
        _ => "start",
    };
    DisplayParameters {
        direction,
        writing_mode,
        text_align,
        size,
        left,
        top,
        snap_line: cue.snap_to_lines.then_some(line),
        line_align,
    }
}

impl DisplayParameters {
    /// §7.4: the CSS properties of the cue box (the root list of WebVTT Node Objects), as an
    /// inline style.
    pub fn style(&self) -> String {
        let horizontal = self.writing_mode == "horizontal-tb";
        let (width, height) = if horizontal {
            (format!("{}%", self.size), "auto".to_owned())
        } else {
            ("auto".to_owned(), format!("{}%", self.size))
        };
        let mut s = format!(
            "position: absolute !important; unicode-bidi: plaintext; direction: {}; writing-mode: {}; \
             top: {}%; left: {}%; width: {width}; height: {height}; text-align: {}; \
             line-height: 0;",
            self.direction, self.writing_mode, self.top, self.left, self.text_align
        );
        // (a box placed by percentages does not wrap its lines)
        if self.snap_line.is_none() {
            s.push_str(" white-space: pre;");
        }
        s
    }

    /// §7.2: the CSS properties of the box of a cue in a region, which stacks in the region's
    /// box after the cues before it (a region's cues are horizontal and as wide as it).
    pub fn region_style(&self) -> String {
        format!(
            "position: relative; unicode-bidi: plaintext; direction: {}; \
             writing-mode: horizontal-tb; text-align: {}; line-height: 0; overflow: visible; text-wrap: wrap;",
            self.direction, self.text_align
        )
    }
}

/// §7.1: the region a cue is shown in: its region, when its writing direction is horizontal,
/// its line is auto and its size is 100 (a cue with any of those set is placed on its own).
fn shown_region(c: &super::objects::CueData) -> Option<Handle> {
    c.region
        .filter(|_| c.vtt.vertical.is_empty() && c.vtt.line.is_none() && c.vtt.size == 100.0)
}

/// §7.2: the CSS properties of a region's box: its width, `lines` lines of 6vh, placed so that
/// its region anchor is at its viewport anchor (the video's rendering area is the viewport, so
/// vw and vh are percentages of it).
pub fn region_style(r: &vtt::Region) -> String {
    let height = (f64::from(r.lines) * 6.0).min(1e6);
    let left = r.viewport_anchor.0 - r.region_anchor.0 * r.width / 100.0;
    let top = r.viewport_anchor.1 - r.region_anchor.1 * height / 100.0;
    format!(
        "width: {}%; height: {height}%; left: {left}%; top: {top}%;",
        r.width
    )
}

impl Engine {
    /// The media element whose list of text tracks holds `track`.
    pub(crate) fn text_track_media(&self, track: Handle) -> Option<NodeId> {
        let list = self.text_track(track).list?;
        let m = self.media.borrow();
        m.elements
            .iter()
            .find(|(_, e)| e.text_tracks == Some(list))
            .map(|(n, _)| *n)
    }

    /// The text track display of `el` is to be brought up to date at the next rendering update.
    pub(crate) fn text_track_display_changed(&self, el: NodeId) {
        self.media_el(el, |m| m.cue_display_dirty = true);
        self.render.borrow_mut().dirty = true;
    }

    /// The display of the media element whose text track is `track` changed (its mode, its
    /// cues).
    pub(crate) fn text_track_changed(&self, track: Handle) {
        let Some(el) = self.text_track_media(track) else {
            return;
        };
        // HTML §4.8.11.11.1: a track's mode changing, or its list of cues, runs "time marches on"
        // unless the show poster flag is set (which cues are active, and so shown, follows).
        let (poster, pos, last) =
            self.media_el(el, |m| (m.show_poster, m.current_position(), m.marched));
        if !poster {
            self.time_marches_on(el, pos, last);
            self.media_el(el, |m| m.marched = Some(pos));
        }
        self.text_track_display_changed(el);
    }

    /// A cue's text or settings changed: its box is built again.
    pub(crate) fn cue_display_changed(&self, cue: Handle) {
        let track = self.cue_mut(cue, |c| {
            c.display_stale = true;
            c.track
        });
        if let Some(t) = track {
            self.text_track_changed(t);
        }
    }

    /// The rendering update's part: the rules for updating the display of WebVTT text tracks for
    /// each media element whose display changed.
    pub(crate) fn sync_text_track_display(&self, cx: &mut Cx) {
        let dirty: Vec<NodeId> = self
            .media
            .borrow_mut()
            .elements
            .iter_mut()
            .filter_map(|(n, m)| std::mem::replace(&mut m.cue_display_dirty, false).then_some(*n))
            .collect();
        if dirty.is_empty() {
            return;
        }
        for el in dirty {
            if self.dom().is_alive(el) {
                self.update_text_track_display(el);
            }
        }
        self.process_reactions(cx);
    }

    /// WebVTT §7.1 "rules for updating the display of WebVTT text tracks" for `el`.
    fn update_text_track_display(&self, el: NodeId) {
        let video = self.dom().is_html_element_named(el, &local_name!("video"));
        let list = self.media_el(el, |m| m.text_tracks);
        // (the tracks shown: showing subtitles and captions)
        let tracks: Vec<Handle> = list
            .map(|l| self.list_tracks(l))
            .unwrap_or_default()
            .into_iter()
            .filter(|&t| {
                self.text_track(t).mode == TextTrackMode::Showing
                    && matches!(
                        TextTrackImpl::kind(self, t),
                        TextTrackKind::Subtitles | TextTrackKind::Captions
                    )
            })
            .collect();
        let container = self
            .media_el(el, |m| m.cue_container)
            .filter(|&c| self.dom().is_alive(c));
        // Step 1: an audio element has no rendering area.
        if !video || tracks.is_empty() {
            if let Some(c) = container {
                let kids: Vec<NodeId> = self.dom().children(c).collect();
                let mut dom = self.dom_mut();
                for k in kids {
                    dom.remove(k, true);
                }
            }
            self.media_el(el, |m| m.cue_regions.clear());
            return;
        }
        let container = match container {
            Some(c) => c,
            None => self.make_text_track_container(el),
        };
        // Steps 6-8: the active cues of the shown tracks, in text track cue order.
        let now = self.media_el(el, |m| m.current_position());
        let mut boxes = Vec::new();
        for (index, &t) in tracks.iter().enumerate() {
            let active = self.text_track(t).active_cues;
            let mut cues: Vec<Handle> = self.mo(active, |o| match o {
                MediaObject::CueList(c) => c.clone(),
                _ => Vec::new(),
            });
            let all = self.text_track(t).cues;
            let order = self.mo(all, |o| match o {
                MediaObject::CueList(c) => c.clone(),
                _ => Vec::new(),
            });
            cues.sort_by_key(|c| order.iter().position(|x| x == c));
            for cue in cues {
                // Step 9: a cue that has its boxes keeps them.
                let (display, stale, timed, region) = {
                    let c = self.cue(cue);
                    (
                        c.display,
                        c.display_stale,
                        c.display_timed,
                        shown_region(&c),
                    )
                };
                let kept = display.filter(|&b| {
                    !stale && {
                        let dom = self.dom();
                        dom.is_alive(b)
                            && match region {
                                None => dom.parent(b) == Some(container),
                                Some(_) => dom.parent(b).is_some_and(|p| {
                                    dom.internal_part(p) == InternalPart::RegionContainer
                                }),
                            }
                    }
                });
                let b = match kept {
                    Some(b) => {
                        if timed {
                            self.update_past_and_future(cue, b, now);
                        }
                        b
                    }
                    None => {
                        let b = self.make_cue_box(el, cue, index, now, region.is_some());
                        self.cue_mut(cue, |c| {
                            c.display = Some(b);
                            c.display_stale = false;
                        });
                        b
                    }
                };
                boxes.push((b, region));
            }
        }
        // §7.2: a box for each region that shows a cue, its settings as its style; the boxes of
        // its cues go in the box inside it, in order.
        let mut regions: Vec<Handle> = Vec::new();
        for r in boxes.iter().filter_map(|(_, r)| *r) {
            if !regions.contains(&r) {
                regions.push(r);
            }
        }
        let old_regions = self.media_el(el, |m| std::mem::take(&mut m.cue_regions));
        let mut region_boxes: Vec<(Handle, NodeId)> = Vec::new();
        for r in regions {
            let style = self.mo(r, |o| match o {
                MediaObject::Region(r) => region_style(r),
                _ => String::new(),
            });
            let existing = old_regions
                .iter()
                .find(|(h, n)| *h == r && self.dom().is_alive(*n))
                .map(|(_, n)| *n);
            let rb = existing.unwrap_or_else(|| self.make_region_box(el));
            if self.dom().get_attribute(rb, "style") != Some(style.as_str()) {
                let _ = self.dom_mut().set_attribute(rb, "style", &style);
            }
            region_boxes.push((r, rb));
        }
        // The boxes of cues and regions no longer shown leave; new ones go after those kept
        // (step 10: they avoid the boxes already in the output).
        let keep: Vec<NodeId> = region_boxes
            .iter()
            .map(|(_, n)| *n)
            .chain(boxes.iter().filter(|(_, r)| r.is_none()).map(|(b, _)| *b))
            .collect();
        let old: Vec<NodeId> = self.dom().children(container).collect();
        let mut dom = self.dom_mut();
        for k in old {
            if !keep.contains(&k) {
                dom.remove(k, true);
            }
        }
        for &(r, rb) in &region_boxes {
            if dom.parent(rb) != Some(container) {
                let _ = dom.append_child(container, rb);
            }
            let Some(inner) = dom.first_child(rb) else {
                continue;
            };
            let mine: Vec<NodeId> = boxes
                .iter()
                .filter(|(_, x)| *x == Some(r))
                .map(|(b, _)| *b)
                .collect();
            let old: Vec<NodeId> = dom.children(inner).collect();
            for k in old {
                if !mine.contains(&k) {
                    dom.remove(k, true);
                }
            }
            for b in mine {
                if dom.parent(b) != Some(inner) {
                    let _ = dom.append_child(inner, b);
                }
            }
        }
        for &(b, r) in &boxes {
            if r.is_none() && dom.parent(b) != Some(container) {
                let _ = dom.append_child(container, b);
            }
        }
        drop(dom);
        self.media_el(el, |m| m.cue_regions = region_boxes);
    }

    /// The box of a WebVTT region (§7.2), with the box in it that holds the boxes of its cues.
    fn make_region_box(&self, el: NodeId) -> NodeId {
        let mut dom = self.dom_mut();
        let doc = dom.node_document(el);
        let region = dom.create_html_element(doc, local_name!("div"));
        dom.set_internal_part(region, InternalPart::Region);
        let inner = dom.create_html_element(doc, local_name!("div"));
        dom.set_internal_part(inner, InternalPart::RegionContainer);
        let _ = dom.append_child(region, inner);
        region
    }

    /// The container of a video's text track display, in its internal shadow root.
    fn make_text_track_container(&self, el: NodeId) -> NodeId {
        let font = self.text_track_font_size(el);
        let mut dom = self.dom_mut();
        let doc = dom.node_document(el);
        let root = dom.media_shadow_root(el);
        let c = dom.create_html_element(doc, local_name!("div"));
        dom.set_internal_part(c, InternalPart::TextTrackContainer);
        if let Some(px) = font {
            let _ = dom.set_attribute(c, "style", &format!("font-size: {px}px"));
        }
        let _ = dom.append_child(root, c);
        drop(dom);
        self.media_el(el, |m| {
            m.cue_container = Some(c);
            m.cue_font = font;
        });
        c
    }

    /// WebVTT §7.4: the text of a video's captions is 5vh, with the video's height as vh; as other
    /// browsers do, the smaller of its content box's sides.
    fn text_track_font_size(&self, el: NodeId) -> Option<f32> {
        let sizes = self.view_box_sizes(el)?;
        let (w, h) = sizes.content;
        Some((w.min(h) * 0.05) as f32)
    }

    /// After layout: the text of each video's captions follows the video's size.
    pub(crate) fn text_track_display_after_layout(&self, cx: &mut Cx) {
        let shown: Vec<(NodeId, NodeId, Option<f32>)> = self
            .media
            .borrow()
            .elements
            .iter()
            .filter_map(|(n, m)| m.cue_container.map(|c| (*n, c, m.cue_font)))
            .collect();
        let mut changed = false;
        for (el, c, font) in shown {
            if !self.dom().is_alive(el) || !self.dom().is_alive(c) {
                continue;
            }
            let now = self.text_track_font_size(el);
            if now.is_none() || now == font {
                continue;
            }
            self.media_el(el, |m| m.cue_font = now);
            if let Some(px) = now {
                let _ = self
                    .dom_mut()
                    .set_attribute(c, "style", &format!("font-size: {px}px"));
                changed = true;
            }
        }
        if changed {
            self.process_reactions(cx);
        }
    }

    /// A cue's box (§7.2, §7.4): the box with the cue's settings as its style, the cue background
    /// box (`::cue`) in it, and in that the cue's text as WebVTT Node Objects.
    fn make_cue_box(
        &self,
        el: NodeId,
        cue: Handle,
        rendered_index: usize,
        now: f64,
        in_region: bool,
    ) -> NodeId {
        let (vtt, id, start, track) = {
            let c = self.cue(cue);
            (c.vtt.clone(), c.id.clone(), c.start, c.track)
        };
        let track = track.and_then(|t| self.text_track(t).element);
        let nodes = vtt::parse_cue_text(&vtt.text);
        let params = display_parameters(&vtt, &nodes, rendered_index);
        let timed = has_timestamps(&nodes);
        let mut dom = self.dom_mut();
        let doc = dom.node_document(el);
        let b = dom.create_html_element(doc, local_name!("div"));
        dom.set_internal_part(b, InternalPart::CueBox);
        if in_region {
            let _ = dom.set_attribute(b, "style", &params.region_style());
        } else {
            let _ = dom.set_attribute(b, "style", &params.style());
            match params.snap_line {
                Some(line) => {
                    let _ = dom.set_attribute(b, SNAP_LINE_ATTR, &line.to_string());
                }
                None => {
                    let _ = dom.set_attribute(b, LINE_ALIGN_ATTR, params.line_align);
                }
            }
        }
        let bg = dom.create_html_element(doc, local_name!("span"));
        dom.set_internal_part(bg, InternalPart::CueBackground);
        if let Some(track) = track {
            dom.set_cue_track(bg, track);
        }
        let _ = dom.append_child(b, bg);
        let mut past = start <= now;
        build_nodes(&mut dom, doc, bg, &nodes, &id, now, &mut past);
        drop(dom);
        self.cue_mut(cue, |c| c.display_timed = timed);
        b
    }

    /// WebVTT §8.2.2: which of a shown cue's node objects are in the past, after the playback
    /// position moved (only cues with timestamps in their text change).
    fn update_past_and_future(&self, cue: Handle, b: NodeId, now: f64) {
        let (text, id, start) = {
            let c = self.cue(cue);
            (c.vtt.text.clone(), c.id.clone(), c.start)
        };
        let nodes = vtt::parse_cue_text(&text);
        let mut dom = self.dom_mut();
        let Some(bg) = dom.first_child(b) else {
            return;
        };
        let doc = dom.node_document(b);
        let kids: Vec<NodeId> = dom.children(bg).collect();
        for k in kids {
            dom.remove(k, true);
        }
        let mut past = start <= now;
        build_nodes(&mut dom, doc, bg, &nodes, &id, now, &mut past);
    }
}

fn has_timestamps(nodes: &[Node]) -> bool {
    nodes.iter().any(|n| match n {
        Node::Timestamp(_) => true,
        Node::Element(e) => has_timestamps(&e.children),
        Node::Text(_) => false,
    })
}

/// WebVTT §7.4 / §8.2: the cue text's node objects under `parent`: text, and the internal node
/// objects as elements in no namespace named by their WebVTT tag, with their classes, a voice's
/// `voice` and a language object's `lang` attribute, and the cue's identifier as their id (for
/// `::cue(#id)`). `past` says whether the next node object is in the past: a timestamp after the
/// playback position ends that.
fn build_nodes(
    dom: &mut snowlark_dom::Dom,
    doc: NodeId,
    parent: NodeId,
    nodes: &[Node],
    cue_id: &str,
    now: f64,
    past: &mut bool,
) {
    for n in nodes {
        match n {
            Node::Text(s) => {
                let t = dom.create_text_node(doc, s);
                let _ = dom.append_child(parent, t);
            }
            Node::Timestamp(t) => {
                if *t > now {
                    *past = false;
                }
            }
            Node::Element(e) => {
                let name = QualName::new(None, ns!(), LocalName::from(e.tag));
                let el = dom.create_element_with_name(doc, name, None);
                dom.set_internal_part(el, InternalPart::CueNode { past: *past });
                if !e.classes.is_empty() {
                    let _ = dom.set_attribute(el, "class", &e.classes.join(" "));
                }
                match e.tag {
                    "v" => {
                        let _ = dom.set_attribute(el, "voice", &e.annotation);
                    }
                    "lang" => {
                        let _ = dom.set_attribute(el, "lang", &e.annotation);
                    }
                    _ => {}
                }
                if !cue_id.is_empty() {
                    let _ = dom.set_attribute(el, "id", cue_id);
                }
                let _ = dom.append_child(parent, el);
                build_nodes(dom, doc, el, &e.children, cue_id, now, past);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cue(settings: impl FnOnce(&mut vtt::Cue)) -> vtt::Cue {
        let mut c = vtt::Cue::new();
        settings(&mut c);
        c
    }

    #[test]
    fn default_cue_is_centred_on_the_last_line() {
        let c = cue(|_| {});
        let p = display_parameters(&c, &vtt::parse_cue_text("Hello"), 0);
        assert_eq!((p.left, p.top, p.size), (0.0, 0.0, 100.0));
        assert_eq!(p.snap_line, Some(-1.0));
        assert_eq!(p.text_align, "center");
        assert_eq!(p.direction, "ltr");
        // The second shown track's cues go a line above the first's.
        let p = display_parameters(&c, &vtt::parse_cue_text("Hello"), 1);
        assert_eq!(p.snap_line, Some(-2.0));
    }

    /// §7.2: a region's box is `lines` lines of 6vh, its region anchor at its viewport anchor.
    #[test]
    fn a_region_box_puts_its_anchor_at_the_viewport_anchor() {
        let r = vtt::Region::default();
        assert_eq!(
            region_style(&r),
            "width: 100%; height: 18%; left: 0%; top: 82%;"
        );
        let r = vtt::Region {
            width: 50.0,
            lines: 1,
            region_anchor: (50.0, 50.0),
            viewport_anchor: (10.0, 20.0),
            ..vtt::Region::default()
        };
        assert_eq!(
            region_style(&r),
            "width: 50%; height: 6%; left: -15%; top: 17%;"
        );
    }

    #[test]
    fn position_and_size_follow_the_position_alignment() {
        // align:start in left-to-right text: line-left, the box starts at the position.
        let c = cue(|c| {
            c.align = "start".into();
            c.position = Some(10.0);
            c.size = 50.0;
        });
        let p = display_parameters(&c, &vtt::parse_cue_text("a"), 0);
        assert_eq!((p.left, p.size), (10.0, 50.0));
        // Right-to-left text: start is line-right, the box ends at the position.
        let p = display_parameters(&c, &vtt::parse_cue_text("\u{5D0}"), 0);
        assert_eq!((p.direction, p.left, p.size), ("rtl", 0.0, 10.0));
        // Centred at 30%: at most twice the distance to the nearer edge.
        let c = cue(|c| c.position = Some(30.0));
        let p = display_parameters(&c, &vtt::parse_cue_text("a"), 0);
        assert_eq!((p.left, p.size), (0.0, 60.0));
    }

    #[test]
    fn a_cue_without_snap_to_lines_is_placed_by_percentages() {
        let c = cue(|c| {
            c.snap_to_lines = false;
            c.line = Some(150.0);
        });
        let p = display_parameters(&c, &vtt::parse_cue_text("a"), 0);
        assert_eq!((p.top, p.snap_line), (100.0, None));
        assert!(p.style().contains("white-space: pre"));
        let c = cue(|c| {
            c.snap_to_lines = false;
            c.line = Some(25.0);
            c.vertical = "rl".into();
        });
        let p = display_parameters(&c, &vtt::parse_cue_text("a"), 0);
        assert_eq!((p.left, p.top, p.writing_mode), (25.0, 0.0, "vertical-rl"));
    }

    #[test]
    fn ruby_text_does_not_set_the_direction() {
        let nodes = vtt::parse_cue_text("<ruby>.<rt>\u{5D0}</rt></ruby>a");
        assert_eq!(text_direction(&nodes), "ltr");
    }
}
