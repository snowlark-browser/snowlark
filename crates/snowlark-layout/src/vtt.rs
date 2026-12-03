// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! WebVTT §7.2 "apply WebVTT cue settings", the steps that need the laid-out boxes: a video's text
//! track container places each cue box, once laid out where its CSS puts it, by whole lines from
//! the edge of the video when the cue's snap-to-lines flag is set (step 10, avoiding the boxes
//! placed before it), and by its line alignment otherwise.

use crate::boxes::BoxData;
use crate::fragment::{Fragment, FragmentChild, FragmentKind};
use crate::layout::Cx;
use crate::logical::Flip;
use crate::style::Style;
use snowlark_dom::NodeId;
use snowlark_paint::{Point, Rect};

/// How a cue box is placed (what the page's cue settings computed, §7.2 steps 8-9).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CuePlacement {
    /// The snap-to-lines flag is set: the cue's computed line.
    Lines(f32),
    /// It is unset: the line alignment, as the fraction of the box's block size that goes before
    /// the line (0 start, 0.5 center, 1 end).
    Align(f32),
}

/// Where a cue box was placed: its block start, for a title area of that block and inline size
/// and a box of that block size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placed {
    full: f32,
    inline_full: f32,
    size: f32,
    start: f32,
}

/// A rectangle in the container's block axis: `start` from the block-start edge of the title
/// area, `size` along it; the inline extent as is.
#[derive(Clone, Copy, Debug)]
struct Logical {
    start: f32,
    size: f32,
    inline_start: f32,
    inline_size: f32,
}

impl Logical {
    fn overlaps(&self, o: &Logical) -> bool {
        self.start < o.start + o.size
            && o.start < self.start + self.size
            && self.inline_start < o.inline_start + o.inline_size
            && o.inline_start < self.inline_start + self.inline_size
    }

    #[cfg(test)]
    /// The fraction of the box outside `0..full` in the block axis and `0..inline_full` across.
    fn outside(&self, full: f32, inline_full: f32) -> f32 {
        let area = self.size * self.inline_size;
        if area <= 0.0 {
            return 0.0;
        }
        let b = (self.start + self.size).min(full) - self.start.max(0.0);
        let i =
            (self.inline_start + self.inline_size).min(inline_full) - self.inline_start.max(0.0);
        1.0 - (b.max(0.0) * i.max(0.0)) / area
    }

    fn within(&self, full: f32, inline_full: f32) -> bool {
        self.start >= -0.01
            && self.start + self.size <= full + 0.01
            && self.inline_start >= -0.01
            && self.inline_start + self.inline_size <= inline_full + 0.01
    }
}

/// The block axis of a cue box's writing mode, against the title area `area`.
#[derive(Clone, Copy)]
enum Axis {
    /// Top to bottom.
    Down,
    /// Left to right (`vertical-lr`).
    Right,
    /// Right to left (`vertical-rl`).
    Left,
}

impl Axis {
    fn of(view: Flip) -> Axis {
        if !view.swaps() {
            Axis::Down
        } else if view.reverses_y() {
            Axis::Left
        } else {
            Axis::Right
        }
    }

    fn full(self, area: Rect) -> (f32, f32) {
        match self {
            Axis::Down => (area.height, area.width),
            _ => (area.width, area.height),
        }
    }

    fn to_logical(self, area: Rect, r: Rect) -> Logical {
        match self {
            Axis::Down => Logical {
                start: r.y - area.y,
                size: r.height,
                inline_start: r.x - area.x,
                inline_size: r.width,
            },
            Axis::Right => Logical {
                start: r.x - area.x,
                size: r.width,
                inline_start: r.y - area.y,
                inline_size: r.height,
            },
            Axis::Left => Logical {
                start: area.x + area.width - (r.x + r.width),
                size: r.width,
                inline_start: r.y - area.y,
                inline_size: r.height,
            },
        }
    }

    /// The physical offset of a box whose block start is at `start`.
    fn offset(self, area: Rect, at: Point, size: f32, start: f32) -> Point {
        match self {
            Axis::Down => Point::new(at.x, area.y + start),
            Axis::Right => Point::new(area.x + start, at.y),
            Axis::Left => Point::new(area.x + area.width - start - size, at.y),
        }
    }
}

/// The block size of the first line box in `f`, in the axis `axis`.
fn first_line<S: Style>(f: &Fragment<S>, axis: Axis) -> Option<f32> {
    for c in &f.children {
        if matches!(c.fragment.kind, FragmentKind::Line { .. }) {
            let s = c.fragment.size;
            return Some(match axis {
                Axis::Down => s.height,
                _ => s.width,
            });
        }
        if let Some(h) = first_line(&c.fragment, axis) {
            return Some(h);
        }
    }
    None
}

/// Places the cue boxes among `children`, the fragments of a text track container whose padding
/// box is `area` (the video's rendering area, the title area of §7.2), in order: each avoids
/// the ones before it.
pub(crate) fn place_cues<S: Style>(
    cx: &mut Cx<'_, S>,
    container: Option<NodeId>,
    area: Rect,
    children: &mut [FragmentChild<S>],
) {
    let Some(container) = container else {
        return;
    };
    let before = cx
        .tree
        .cues_placed
        .iter()
        .position(|(c, _)| *c == container)
        .map(|i| cx.tree.cues_placed.swap_remove(i).1)
        .unwrap_or_default();
    let mut placed_now = Vec::new();
    let mut output: Vec<Logical> = Vec::new();
    for c in children.iter_mut() {
        let Some(b) = c.fragment.as_box() else {
            continue;
        };
        let Some(placement) = b.box_id.and_then(|id| match cx.tree.get(id)?.data {
            BoxData::Cue(p) => Some(p),
            _ => None,
        }) else {
            continue;
        };
        let node = b.node;
        let placed = before
            .iter()
            .find(|(n, _)| Some(*n) == node)
            .map(|(_, p)| *p);
        let axis = Axis::of(b.style.view());
        let (full, inline_full) = axis.full(area);
        let size = c.fragment.size;
        let rect = Rect::new(c.offset.x, c.offset.y, size.width, size.height);
        let mut boxed = axis.to_logical(area, rect);
        let kept = placed
            .filter(|p| p.full == full && p.inline_full == inline_full && p.size == boxed.size);
        match placement {
            _ if kept.is_some() => boxed.start = kept.map_or(0.0, |p| p.start),
            CuePlacement::Lines(line) => {
                if let Some(start) = snap_to_lines(
                    boxed,
                    first_line(&c.fragment, axis).unwrap_or(0.0),
                    line,
                    full,
                    inline_full,
                    &output,
                ) {
                    boxed.start = start;
                }
            }
            CuePlacement::Align(fraction) => {
                boxed.start -= boxed.size * fraction;
            }
        }
        c.offset = axis.offset(area, c.offset, boxed.size, boxed.start);
        let placed = Placed {
            full,
            inline_full,
            size: boxed.size,
            start: boxed.start,
        };
        if let Some(n) = node {
            placed_now.push((n, placed));
        }
        output.push(boxed);
    }
    cx.tree.cues_placed.push((container, placed_now));
}

/// §7.2 step 10, the snap-to-lines flag set: where the block start of `boxed` (laid out at the
/// block-start edge) goes, `None` to leave it.
fn snap_to_lines(
    boxed: Logical,
    step: f32,
    line: f32,
    full: f32,
    inline_full: f32,
    output: &[Logical],
) -> Option<f32> {
    // 2-3. Step is the first line box's height; with none, the box stays.
    let mut step = step;
    if step <= 0.0 {
        return None;
    }
    // 4-5. The line, rounded.
    let line = (line + 0.5).floor();
    // 7-9. Below the block-start edge by that many lines; a negative line counts from the end.
    let mut position = step * line;
    if line < 0.0 {
        position += full;
        step = -step;
    }
    let mut current = boxed;
    current.start = boxed.start + position;
    let specified = current.start;
    let mut switched = false;
    // (each pass moves the box a line: bounded, as it leaves the title area in either direction)
    for _ in 0..10_000 {
        // 13. Step loop: within the title area and over no box placed before it, it stays.
        if current.within(full, inline_full) && !output.iter().any(|o| o.overlaps(&current)) {
            return Some(current.start);
        }
        // 16. A first line that left the title area: the other direction.
        let first_top = current.start;
        let first_bottom = current.start + step.abs();
        let past = (step < 0.0 && first_top < 0.0) || (step > 0.0 && first_bottom > full);
        if !past {
            // 17. A line further.
            current.start += step;
            continue;
        }
        // 18-22. Switch direction once; the second time, the boxes are removed (moved past the
        // title area, which the container clips).
        if switched {
            return Some(full + boxed.size.max(1.0));
        }
        current.start = specified;
        step = -step;
        switched = true;
    }
    Some(full + boxed.size.max(1.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(start: f32, size: f32) -> Logical {
        Logical {
            start,
            size,
            inline_start: 0.0,
            inline_size: 100.0,
        }
    }

    #[test]
    fn the_last_line_is_at_the_bottom() {
        // A one-line cue (9px lines) on line -1 of a 180px area: its line box ends at the bottom.
        assert_eq!(
            snap_to_lines(at(0.0, 9.0), 9.0, -1.0, 180.0, 100.0, &[]),
            Some(171.0)
        );
        // Two lines on line -1: moved up a line, so both lines are in the area.
        assert_eq!(
            snap_to_lines(at(0.0, 18.0), 9.0, -1.0, 180.0, 100.0, &[]),
            Some(162.0)
        );
        // Line 0 is at the top, line 2 two lines down.
        assert_eq!(
            snap_to_lines(at(0.0, 9.0), 9.0, 0.0, 180.0, 100.0, &[]),
            Some(0.0)
        );
        assert_eq!(
            snap_to_lines(at(0.0, 9.0), 9.0, 2.0, 180.0, 100.0, &[]),
            Some(18.0)
        );
    }

    #[test]
    fn a_cue_avoids_the_boxes_placed_before_it() {
        let out = [at(171.0, 9.0)];
        assert_eq!(
            snap_to_lines(at(0.0, 9.0), 9.0, -1.0, 180.0, 100.0, &out),
            Some(162.0)
        );
        // A box beside it, not across its inline extent, is no obstacle.
        let beside = [Logical {
            inline_start: 100.0,
            ..at(171.0, 9.0)
        }];
        assert_eq!(
            snap_to_lines(at(0.0, 9.0), 9.0, -1.0, 180.0, 100.0, &beside),
            Some(171.0)
        );
    }

    #[test]
    fn a_line_past_the_area_comes_back_into_it() {
        // Line 100 is below the area: the box goes back up until it is inside.
        assert_eq!(
            snap_to_lines(at(0.0, 9.0), 9.0, 100.0, 180.0, 100.0, &[]),
            Some(171.0)
        );
    }

    #[test]
    fn a_cue_taller_than_the_area_is_removed() {
        // No line puts all of it inside: it goes past the end of the area, which clips it.
        let s = snap_to_lines(at(0.0, 360.0), 9.0, -1.0, 180.0, 100.0, &[]).unwrap();
        assert!(at(s, 360.0).outside(180.0, 100.0) == 1.0);
    }
}
