// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! CSS Anchor Positioning 1 in layout: the target anchor element of an absolutely positioned box
//! (§2.3) and where its box is. An anchor is laid out before the boxes that may refer to it (that is
//! what makes it acceptable), so when a containing block places its out-of-flow boxes, every
//! acceptable anchor's fragments are among the fragments it has placed already; the anchor's border
//! box is found there, relative to the containing block.

use std::cell::{Cell, RefCell};

use rustc_hash::{FxHashMap, FxHashSet};
use smallvec::SmallVec;
use snowlark_dom::NodeId;
use snowlark_paint::{Point, Rect, Size};

use crate::boxes::*;
use crate::fragment::{fragment_flags, FragmentChild, FragmentKind};
use crate::layout::{box_flags, containing_block_in};
use crate::style::*;

/// What anchor positioning keeps across layouts about scrolling (§3.3): the scroll positions
/// anchored boxes are placed by, the remembered scroll offsets of the positioned elements, and the
/// boxes that follow their default anchor box through scroll containers.
#[derive(Default)]
pub(crate) struct ScrollState {
    /// How far the viewport is scrolled.
    pub viewport: Point,
    /// How far each scroll container is scrolled, by element.
    pub offsets: FxHashMap<NodeId, Point>,
    pub followers: FxHashMap<BoxId, Follow>,
    /// The followers laid out before the last anchor recalculation point. The default scroll
    /// shift is a snapshot taken once per frame there: a box that began generating boxes since
    /// has none yet.
    pub snapshotted: FxHashSet<BoxId>,
    /// The remembered scroll offsets, by positioned element.
    pub remembered: FxHashMap<NodeId, Remembered>,
}

/// The remembered scroll offsets of a positioned element (§3.3), by anchor element.
pub(crate) struct Remembered {
    /// The box the element was last laid out as: the offsets are forgotten when the element no
    /// longer generates it at an anchor recalculation point.
    pub box_id: BoxId,
    /// Taken at an anchor recalculation point. Until then they are the offsets of the element's
    /// latest layout, which took the anchors' current scroll offsets.
    pub committed: bool,
    pub offsets: SmallVec<[(NodeId, Point); 2]>,
}

impl Remembered {
    pub fn get(&self, anchor: NodeId) -> Option<Point> {
        self.offsets
            .iter()
            .find(|(n, _)| *n == anchor)
            .map(|&(_, p)| p)
    }
}

/// How an absolutely positioned box follows its default anchor box through scrolling (§3.3).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Follow {
    pub anchor: BoxId,
    /// The positioned box's containing block (`None`: the initial containing block or, for a
    /// fixed box, the viewport).
    pub cb: Option<BoxId>,
    /// The positioned box is fixed: the viewport scrolls between it and an anchor in the document.
    pub fixed: bool,
    /// The axes the box compensates for scroll in (horizontal, vertical).
    pub axes: [bool; 2],
    /// The default anchor element's remembered scroll offset the box was laid out with.
    pub remembered: Point,
    /// The shift it was placed with.
    pub shift: Point,
}

impl Follow {
    /// §3.3 "default scroll shift": the default anchor element's remembered scroll offset minus
    /// its current one, in the axes the box compensates for scroll in; none before the box's
    /// first snapshot.
    pub fn shift_now<S: Style>(
        &self,
        tree: &BoxTree<S>,
        scroll: &ScrollState,
        snapshotted: bool,
    ) -> Point {
        if !snapshotted {
            return Point::ZERO;
        }
        let now = scroll_sum(tree, scroll, self.anchor, self.cb, self.fixed);
        Point::new(
            if self.axes[0] {
                self.remembered.x - now.x
            } else {
                0.0
            },
            if self.axes[1] {
                self.remembered.y - now.y
            } else {
                0.0
            },
        )
    }
}

/// The box whose scrolling moves box `el`: its containing block when it is out of flow, else its
/// parent.
fn container_of<S: Style>(tree: &BoxTree<S>, el: BoxId) -> Option<BoxId> {
    let b = tree.b(el);
    if b.style.position().is_out_of_flow() {
        containing_block_in(tree, el)
    } else {
        b.parent
    }
}

/// A scroll container other than the root's box (whose scrolling is the viewport's).
fn scrolls<S: Style>(tree: &BoxTree<S>, c: BoxId) -> bool {
    Some(c) != tree.root && box_flags(tree.b(c)) & fragment_flags::SCROLL_CONTAINER != 0
}

/// §3.3: the sum of the scroll offsets of the scroll container ancestors of `anchor`, up to but
/// not including containing block `cb` (with the viewport's for a fixed box against the viewport,
/// unless the anchor is in a fixed box too).
pub(crate) fn scroll_sum<S: Style>(
    tree: &BoxTree<S>,
    scroll: &ScrollState,
    anchor: BoxId,
    cb: Option<BoxId>,
    fixed: bool,
) -> Point {
    let mut sum = Point::ZERO;
    let mut el = anchor;
    let mut in_fixed = tree.b(el).style.position() == Position::Fixed;
    while let Some(c) = container_of(tree, el).filter(|&c| Some(c) != cb) {
        let b = tree.b(c);
        in_fixed |= b.style.position() == Position::Fixed;
        if scrolls(tree, c) {
            if let Some(s) = b.node.and_then(|n| scroll.offsets.get(&n)) {
                sum = Point::new(sum.x + s.x, sum.y + s.y);
            }
        }
        el = c;
    }
    if fixed && cb.is_none() && !in_fixed {
        sum = Point::new(sum.x + scroll.viewport.x, sum.y + scroll.viewport.y);
    }
    sum
}

/// The nearest scroll container ancestor of box `el` that has the horizontal (else the vertical)
/// axis as a scrollable axis: `scroll` or `auto` in it. `None`: the viewport.
fn nearest_scroller<S: Style>(tree: &BoxTree<S>, el: BoxId, horizontal: bool) -> Option<BoxId> {
    let mut cur = container_of(tree, el);
    while let Some(c) = cur {
        if scrolls(tree, c) {
            let s = &tree.b(c).style;
            let o = if horizontal {
                s.overflow_x()
            } else {
                s.overflow_y()
            };
            if matches!(o, Overflow::Scroll | Overflow::Auto) {
                return Some(c);
            }
        }
        cur = container_of(tree, c);
    }
    None
}

/// The boxes that have anchor names in one layout pass, by name, in tree order.
#[derive(Default)]
pub(crate) struct AnchorIndex {
    by_name: FxHashMap<Box<str>, Vec<BoxId>>,
}

impl AnchorIndex {
    pub fn build<S: Style>(tree: &BoxTree<S>) -> AnchorIndex {
        let mut by_name: FxHashMap<Box<str>, Vec<(u32, BoxId)>> = FxHashMap::default();
        for (index, slot) in tree.boxes.iter().enumerate() {
            let Some(b) = slot else {
                continue;
            };
            // (an element's principal box: its table box shares the wrapper's style)
            if b.is_anonymous()
                || matches!(b.kind, BoxKind::Table | BoxKind::Text | BoxKind::LineBreak)
                || !b.style.has_anchor_name()
            {
                continue;
            }
            let id = BoxId {
                index: index as u32,
                generation: b.generation,
            };
            let order = b.order;
            b.style.anchor_names(&mut |name| {
                by_name.entry(name.into()).or_default().push((order, id));
            });
        }
        AnchorIndex {
            by_name: by_name
                .into_iter()
                .map(|(name, mut boxes)| {
                    boxes.sort_unstable_by_key(|&(order, _)| order);
                    (name, boxes.into_iter().map(|(_, id)| id).collect())
                })
                .collect(),
        }
    }
}

/// [`AnchorQuery`] for the box `pos` being placed by its containing block `cb`, whose padding box
/// is `padding_box` and which has placed `placed` (in its fragment's coordinates).
pub(crate) struct Lookup<'t, S: Style> {
    pub tree: &'t BoxTree<S>,
    pub index: &'t std::cell::OnceCell<AnchorIndex>,
    pub pos: BoxId,
    pub cb: Option<BoxId>,
    pub padding_box: Rect,
    pub placed: &'t [FragmentChild<S>],
    /// The flow frame padding_box and placed are in (see [crate::logical]): anchor boxes
    /// are given in physical coordinates.
    pub frame: Flip,
    /// The default anchor box, once the box's style named it ([`AnchorQuery::default_anchor`]).
    pub default: Cell<Option<BoxId>>,
    /// The scroll offsets the box's anchor references were taken at, by anchor element: the
    /// box's remembered scroll offsets after an anchor recalculation point (§3.3).
    pub used: RefCell<SmallVec<[(NodeId, Point); 2]>>,
}

impl<S: Style> Lookup<'_, S> {
    fn target(&self, spec: AnchorSpec<'_>) -> Option<BoxId> {
        match spec {
            AnchorSpec::Name(name) => self.named(name),
            AnchorSpec::Implicit => self.implicit(),
        }
    }

    /// §3.3: anchor box `target` has the same nearest scroll container ancestor with the
    /// horizontal (else the vertical) axis as a scrollable axis as the default anchor box `default`
    /// (or is it): its scrolling in that axis moves both.
    fn same_scroll_context(&self, target: BoxId, default: BoxId, horizontal: bool) -> bool {
        target == default
            || nearest_scroller(self.tree, target, horizontal)
                == nearest_scroller(self.tree, default, horizontal)
    }

    /// §3.3: the remembered scroll offset of anchor box `target` (its current scroll offset when
    /// the box has none for it yet), recorded as used.
    pub(crate) fn remembered_offset(&self, target: BoxId) -> Point {
        let pos = self.tree.b(self.pos);
        let node = self.tree.b(target).node;
        let remembered = pos
            .node
            .and_then(|n| self.tree.scroll.remembered.get(&n))
            .filter(|r| r.committed);
        let at = node.and_then(|n| remembered?.get(n)).unwrap_or_else(|| {
            let fixed = pos.style.position() == Position::Fixed;
            scroll_sum(self.tree, &self.tree.scroll, target, self.cb, fixed)
        });
        if let Some(n) = node {
            let mut used = self.used.borrow_mut();
            if !used.iter().any(|(u, _)| *u == n) {
                used.push((n, at));
            }
        }
        at
    }

    /// §3.3: anchor references are taken as if every scroll container were at its initial scroll
    /// position and then moved by their remembered scroll offset: here in the axes in which the
    /// anchor shares the default anchor box's scrolling, which the box can compensate for; with no
    /// default anchor box, in neither.
    fn scroll_offset(&self, target: BoxId) -> Point {
        let Some(default) = self.default.get() else {
            return Point::ZERO;
        };
        let at = self.remembered_offset(target);
        Point::new(
            if self.same_scroll_context(target, default, true) {
                at.x
            } else {
                0.0
            },
            if self.same_scroll_context(target, default, false) {
                at.y
            } else {
                0.0
            },
        )
    }
}

impl<S: Style> Lookup<'_, S> {
    fn in_top_layer(&self, id: BoxId) -> bool {
        self.tree.b(id).has(flags::TOP_LAYER)
    }

    /// §2.3: `anchor` is laid out strictly before the positioned box: it has the same containing
    /// block and is in a lower top layer, or in the same one and not absolutely positioned or
    /// earlier in tree order; or the box generating its containing block is acceptable.
    fn acceptable(&self, anchor: BoxId) -> bool {
        let pos = self.tree.b(self.pos);
        let mut el = anchor;
        loop {
            if el == self.pos {
                return false;
            }
            let b = self.tree.b(el);
            // (as if it were absolutely positioned: the static boxes between an element and its
            // containing block do not matter here)
            let cb = containing_block_in(self.tree, el);
            if cb == self.cb {
                let (a_top, p_top) = (self.in_top_layer(el), self.in_top_layer(self.pos));
                if a_top != p_top {
                    return !a_top;
                }
                return !b.style.position().is_out_of_flow() || b.order < pos.order;
            }
            match cb {
                Some(c) => el = c,
                None => return false,
            }
        }
    }

    /// §2.2 `anchor-scope`: the name of `anchor` is in scope for the positioned box: the nearest
    /// element at or above the anchor that scopes the name, if any, has the box in its subtree.
    fn in_scope(&self, anchor: BoxId, name: &str) -> bool {
        let mut cur = Some(anchor);
        while let Some(c) = cur {
            let b = self.tree.b(c);
            if !b.is_anonymous() && b.style.scopes_anchor_name(name) {
                let mut p = Some(self.pos);
                while let Some(x) = p {
                    if x == c {
                        return true;
                    }
                    p = self.tree.b(x).parent;
                }
                return false;
            }
            cur = b.parent;
        }
        true
    }

    /// The target anchor element for a name (§2.3): the nearest acceptable ancestor with the name,
    /// else the last acceptable box with it in tree order; only boxes whose name is in scope for
    /// the positioned box (§2.2).
    fn named(&self, name: &str) -> Option<BoxId> {
        let index = self.index.get_or_init(|| AnchorIndex::build(self.tree));
        let boxes = index.by_name.get(name)?;
        let ok = |b: BoxId| self.acceptable(b) && self.in_scope(b, name);
        let mut cur = self.tree.b(self.pos).parent;
        while let Some(c) = cur {
            if boxes.contains(&c) && ok(c) {
                return Some(c);
            }
            cur = self.tree.b(c).parent;
        }
        boxes.iter().rev().copied().find(|&b| ok(b))
    }

    /// The implicit anchor element (§2.4.1): the style's, or a pseudo-element's originating
    /// element, when it is acceptable.
    fn implicit(&self) -> Option<BoxId> {
        let b = self.tree.b(self.pos);
        let node = b.style.implicit_anchor().or(b.pseudo_of)?;
        let id = self.tree.box_of(node)?;
        self.acceptable(id).then_some(id)
    }

    /// The border box of `target` among the placed fragments (the bounding box of its pieces),
    /// relative to the containing block's padding box.
    fn border_box(&self, target: BoxId) -> Option<Rect> {
        let mut ancestors: SmallVec<[BoxId; 16]> = SmallVec::new();
        let mut cur = self.tree.b(target).parent;
        while let Some(c) = cur {
            ancestors.push(c);
            cur = self.tree.b(c).parent;
        }
        let mut found = None;
        find(self.placed, Point::ZERO, target, &ancestors, &mut found);
        let within = Size::new(self.padding_box.width, self.padding_box.height);
        found.map(|r: Rect| {
            self.frame.rect(
                r.translate(-self.padding_box.x, -self.padding_box.y),
                within,
            )
        })
    }
}

fn find<S: Style>(
    children: &[FragmentChild<S>],
    at: Point,
    target: BoxId,
    ancestors: &[BoxId],
    found: &mut Option<Rect>,
) {
    for c in children {
        let o = Point::new(at.x + c.offset.x, at.y + c.offset.y);
        let f = &c.fragment;
        let descend = match &f.kind {
            FragmentKind::Box(b) if b.box_id == Some(target) => {
                let r = Rect::new(o.x, o.y, f.size.width, f.size.height);
                *found = Some(match *found {
                    Some(u) => Rect::from_ltrb(
                        u.x.min(r.x),
                        u.y.min(r.y),
                        (u.x + u.width).max(r.x + r.width),
                        (u.y + u.height).max(r.y + r.height),
                    ),
                    None => r,
                });
                false
            }
            FragmentKind::Box(b) => b.box_id.is_none_or(|id| ancestors.contains(&id)),
            FragmentKind::Line { .. } => true,
            FragmentKind::Text(_) => false,
        };
        if descend {
            find(&f.children, o, target, ancestors, found);
        }
    }
}

impl<S: Style> AnchorQuery<S> for Lookup<'_, S> {
    fn anchor(&self, spec: AnchorSpec<'_>) -> Option<Rect> {
        let target = self.target(spec)?;
        let r = self.border_box(target)?;
        let o = self.scroll_offset(target);
        Some(r.translate(-o.x, -o.y))
    }

    fn compensates_with(&self, spec: AnchorSpec<'_>, horizontal: bool) -> bool {
        match (self.target(spec), self.default.get()) {
            (Some(target), Some(default)) => self.same_scroll_context(target, default, horizontal),
            _ => false,
        }
    }

    fn containing_block(&self) -> Size {
        self.frame
            .size(Size::new(self.padding_box.width, self.padding_box.height))
    }

    fn containing_style(&self) -> Option<&S> {
        let cb = self.cb.or(self.tree.root)?;
        Some(&self.tree.b(cb).style)
    }

    fn default_anchor(&self, spec: AnchorSpec<'_>) {
        self.default.set(self.target(spec));
    }
}
