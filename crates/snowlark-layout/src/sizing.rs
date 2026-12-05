// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Box edges and size resolution: CSS 2 §8 (margins, padding, borders), §10 (widths and heights,
//! min/max), css-sizing-3 (intrinsic size keywords, `box-sizing`, `aspect-ratio`, stretch-fit and
//! fit-content sizes).

use snowlark_paint::Sides;

use crate::style::*;

/// A box's resolved margins (`None` for `auto`), borders and padding, in px.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Edges {
    /// top, right, bottom, left
    pub margin: [Option<f32>; 4],
    pub border: Sides,
    pub padding: Sides,
}

impl Edges {
    /// Margins and padding resolve percentages against the containing block's width, in both axes
    /// (CSS 2 §8.3, §8.4).
    pub fn of<S: Style>(s: &S, cb_width: f32) -> Edges {
        let m = |side| s.margin(side).resolve(cb_width);
        let p = |side| s.padding(side).resolve(cb_width).max(0.0);
        Edges {
            margin: [m(Side::Top), m(Side::Right), m(Side::Bottom), m(Side::Left)],
            border: Sides::new(
                s.border_width(Side::Top),
                s.border_width(Side::Right),
                s.border_width(Side::Bottom),
                s.border_width(Side::Left),
            ),
            padding: Sides::new(p(Side::Top), p(Side::Right), p(Side::Bottom), p(Side::Left)),
        }
    }

    #[inline]
    pub fn pb_h(&self) -> f32 {
        self.border.left + self.border.right + self.padding.left + self.padding.right
    }

    #[inline]
    pub fn pb_v(&self) -> f32 {
        self.border.top + self.border.bottom + self.padding.top + self.padding.bottom
    }

    #[inline]
    pub fn mt(&self) -> f32 {
        self.margin[0].unwrap_or(0.0)
    }

    #[inline]
    pub fn mr(&self) -> f32 {
        self.margin[1].unwrap_or(0.0)
    }

    #[inline]
    pub fn mb(&self) -> f32 {
        self.margin[2].unwrap_or(0.0)
    }

    #[inline]
    pub fn ml(&self) -> f32 {
        self.margin[3].unwrap_or(0.0)
    }

    /// Left + right margins with `auto` as zero.
    #[inline]
    pub fn margin_h(&self) -> f32 {
        self.ml() + self.mr()
    }

    #[inline]
    pub fn margin_v(&self) -> f32 {
        self.mt() + self.mb()
    }
}

/// Converts a specified size to a border-box size under `box-sizing`.
#[inline]
pub(crate) fn to_border_box(size: f32, pb: f32, sizing: BoxSizing) -> f32 {
    match sizing {
        BoxSizing::ContentBox => size + pb,
        BoxSizing::BorderBox => size.max(pb),
    }
}

/// Content-box intrinsic inline sizes.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct ContentSizes {
    pub min: f32,
    pub max: f32,
}

impl ContentSizes {
    pub const ZERO: ContentSizes = ContentSizes { min: 0.0, max: 0.0 };

    /// The fit-content size for `available` (CSS 2 §10.3.5 shrink-to-fit): min(max(min, avail), max).
    #[inline]
    pub fn shrink_to_fit(&self, available: f32) -> f32 {
        self.max.min(available.max(self.min))
    }

    pub fn union(self, other: ContentSizes) -> ContentSizes {
        ContentSizes {
            min: self.min.max(other.min),
            max: self.max.max(other.max),
        }
    }

    pub fn add(self, v: f32) -> ContentSizes {
        ContentSizes {
            min: self.min + v,
            max: self.max + v,
        }
    }
}

/// Resolves a `width`/`min-width`-style value to a border-box width. `basis` is the containing block
/// width; `content` lazily gives the content-box min/max-content widths; `stretch` is the border-box
/// width that fills the available space. `None` for `auto`.
pub(crate) fn resolve_width(
    value: SizeValue,
    basis: Option<f32>,
    pb: f32,
    sizing: BoxSizing,
    stretch: f32,
    content: &mut dyn FnMut() -> ContentSizes,
) -> Option<f32> {
    match value {
        SizeValue::Auto => None,
        SizeValue::LengthPercentage(lp) => lp
            .resolve_opt(basis)
            .map(|v| to_border_box(v.max(0.0), pb, sizing)),
        SizeValue::MinContent => Some(content().min + pb),
        SizeValue::MaxContent => Some(content().max + pb),
        SizeValue::FitContent(limit) => {
            let c = content();
            let avail = match limit.and_then(|l| l.resolve_opt(basis)) {
                Some(l) => to_border_box(l, pb, sizing) - pb,
                None => stretch - pb,
            };
            Some(c.shrink_to_fit(avail.max(0.0)) + pb)
        }
        SizeValue::Stretch => Some(stretch.max(pb)),
        // CSS Sizing 4 §7.1: the basis's size, then the calculation. An `auto` basis is resolved
        // where `auto` is ([`finish_auto`]).
        SizeValue::CalcSize(c) => {
            let b = resolve_width(c.basis_value(), basis, pb, sizing, stretch, content)?;
            Some(calc_size_border_box(&c, b, basis, pb, sizing))
        }
    }
}

/// `calc-size()` for a basis whose border-box size is `b`, as a border-box size.
fn calc_size_border_box(
    c: &CalcSize,
    b: f32,
    basis: Option<f32>,
    pb: f32,
    sizing: BoxSizing,
) -> f32 {
    let size = match sizing {
        BoxSizing::ContentBox => (b - pb).max(0.0),
        BoxSizing::BorderBox => b,
    };
    to_border_box(c.apply(size, basis).max(0.0), pb, sizing)
}

/// The used border-box size of a `width` or `height` that behaved as `auto`, where `auto` gave
/// the border-box size `auto`: a `calc-size()` applies its calculation to it (CSS Sizing 4 §7.1).
pub(crate) fn finish_auto(
    value: SizeValue,
    auto: f32,
    basis: Option<f32>,
    pb: f32,
    sizing: BoxSizing,
) -> f32 {
    match value {
        SizeValue::CalcSize(c) => calc_size_border_box(&c, auto, basis, pb, sizing),
        _ => auto,
    }
}

/// `max-width`: `None` for `none`.
pub(crate) fn resolve_max_width(
    value: MaxSizeValue,
    basis: Option<f32>,
    pb: f32,
    sizing: BoxSizing,
    stretch: f32,
    content: &mut dyn FnMut() -> ContentSizes,
) -> Option<f32> {
    let as_size = match value {
        MaxSizeValue::None => return None,
        MaxSizeValue::LengthPercentage(lp) => SizeValue::LengthPercentage(lp),
        MaxSizeValue::MinContent => SizeValue::MinContent,
        MaxSizeValue::MaxContent => SizeValue::MaxContent,
        MaxSizeValue::FitContent(l) => SizeValue::FitContent(l),
        MaxSizeValue::Stretch => SizeValue::Stretch,
        MaxSizeValue::CalcSize(c) => SizeValue::CalcSize(c),
    };
    resolve_width(as_size, basis, pb, sizing, stretch, content)
}

/// A height-axis length: `height`, `min-height`; intrinsic keywords behave as `auto` for block
/// containers (css-sizing-3 §3.1.1). `None` for auto or a percentage of an indefinite basis.
pub(crate) fn resolve_height(
    value: SizeValue,
    basis: Option<f32>,
    pb: f32,
    sizing: BoxSizing,
) -> Option<f32> {
    match value {
        SizeValue::LengthPercentage(lp) => lp
            .resolve_opt(basis)
            .map(|v| to_border_box(v.max(0.0), pb, sizing)),
        SizeValue::Stretch => basis.map(|b| b.max(pb)),
        // (other bases behave as `auto`: [`finish_auto`])
        SizeValue::CalcSize(c) if c.basis == CalcSizeBasis::Stretch => basis
            .map(|b| b.max(pb))
            .map(|b| calc_size_border_box(&c, b, basis, pb, sizing)),
        _ => None,
    }
}

/// Quirks Mode §3.5, the percentage height calculation quirk: in a document in quirks mode, a
/// percentage height whose containing block has an `auto` height resolves against that block's own
/// containing block instead, up to the first ancestor that has a height, is not a block container,
/// is absolutely positioned or is a table cell. So an in-flow block container (or caption) with an
/// `auto` height passes the basis of its own percentage heights (`cb_height`) to its children,
/// unless it is a table cell's child (whose children's percentages stay indefinite, as the cell's
/// own measuring requires). The root and the body (§3.6, §3.7: they fill the viewport and the
/// root) pass that basis less their own margins, borders and padding. `None` when the box passes
/// nothing.
pub(crate) fn quirk_percentage_basis<S: Style>(
    tree: &crate::boxes::BoxTree<S>,
    id: crate::boxes::BoxId,
    cb_height: Option<f32>,
    edges: &Edges,
) -> Option<f32> {
    let b = tree.b(id);
    if !tree.percentage_height_quirk
        || !matches!(b.style.height(), SizeValue::Auto)
        || b.is_out_of_flow()
        || matches!(b.style.position(), Position::Absolute | Position::Fixed)
    {
        return None;
    }
    let h = cb_height?;
    if fills_quirk(tree, id) {
        return Some((h - edges.margin_v() - edges.pb_v()).max(0.0));
    }
    passes_through(tree, id).then_some(h)
}

/// Quirks Mode §3.6 and §3.7: in a document in quirks mode, the root `html` element and the `body`
/// element that is its child, with an `auto` height, fill their containing block (the root the
/// initial containing block, the body the root's content box) less their margins, unless the box
/// is floated, absolutely positioned or inline-level.
pub(crate) fn fills_quirk<S: Style>(
    tree: &crate::boxes::BoxTree<S>,
    id: crate::boxes::BoxId,
) -> bool {
    let b = tree.b(id);
    tree.percentage_height_quirk
        && (b.has(crate::boxes::flags::ROOT) || tree.quirky_body == Some(id))
        && matches!(b.style.height(), SizeValue::Auto)
        && !b.is_out_of_flow_or_float()
        && !b.is_atomic_inline()
        && !matches!(b.style.position(), Position::Absolute | Position::Fixed)
}

/// Whether the auto-height box `id` passes its own percentage basis to its children as it is
/// (see [`quirk_percentage_basis`]; not the root or the body, which fill their containing block).
pub(crate) fn passes_through<S: Style>(
    tree: &crate::boxes::BoxTree<S>,
    id: crate::boxes::BoxId,
) -> bool {
    use crate::boxes::{flags, BoxKind};
    let b = tree.b(id);
    tree.percentage_height_quirk
        && matches!(b.kind, BoxKind::Block | BoxKind::TableCaption)
        && matches!(b.style.height(), SizeValue::Auto)
        && !b.is_out_of_flow()
        && !b.has(flags::ROOT)
        && !fills_quirk(tree, id)
        && !matches!(b.style.position(), Position::Absolute | Position::Fixed)
        && b.parent
            .is_none_or(|p| tree.b(p).kind != BoxKind::TableCell)
}

pub(crate) fn resolve_max_height(
    value: MaxSizeValue,
    basis: Option<f32>,
    pb: f32,
    sizing: BoxSizing,
) -> Option<f32> {
    match value {
        MaxSizeValue::LengthPercentage(lp) => lp
            .resolve_opt(basis)
            .map(|v| to_border_box(v.max(0.0), pb, sizing)),
        MaxSizeValue::Stretch => basis.map(|b| b.max(pb)),
        MaxSizeValue::CalcSize(c) if c.basis == CalcSizeBasis::Stretch => basis
            .map(|b| b.max(pb))
            .map(|b| calc_size_border_box(&c, b, basis, pb, sizing)),
        _ => None,
    }
}

/// CSS 2 §10.4 / §10.7: max first, then min (min wins over max).
#[inline]
pub(crate) fn clamp(v: f32, min: Option<f32>, max: Option<f32>) -> f32 {
    let mut v = v;
    if let Some(m) = max {
        v = v.min(m);
    }
    if let Some(m) = min {
        v = v.max(m);
    }
    v
}

/// The min/max border-box widths a style imposes (`min-width: auto` is 0 outside flex/grid).
pub(crate) fn width_bounds<S: Style>(
    s: &S,
    basis: Option<f32>,
    pb: f32,
    stretch: f32,
    content: &mut dyn FnMut() -> ContentSizes,
) -> (Option<f32>, Option<f32>) {
    let sizing = s.box_sizing();
    let min = resolve_width(s.min_width(), basis, pb, sizing, stretch, content);
    let max = resolve_max_width(s.max_width(), basis, pb, sizing, stretch, content);
    (min, max)
}

/// The min/max border-box heights. `stretch` is the border-box height that fills the available
/// space (the containing block less the margins, css-sizing-4 §6) where it differs from `basis`.
pub(crate) fn height_bounds<S: Style>(
    s: &S,
    basis: Option<f32>,
    pb: f32,
    stretch: Option<f32>,
) -> (Option<f32>, Option<f32>) {
    let sizing = s.box_sizing();
    let min = match s.min_height() {
        SizeValue::Stretch if stretch.is_some() => stretch.map(|v| v.max(pb)),
        v => resolve_height(v, basis, pb, sizing),
    };
    let max = match s.max_height() {
        MaxSizeValue::Stretch if stretch.is_some() => stretch.map(|v| v.max(pb)),
        v => resolve_max_height(v, basis, pb, sizing),
    };
    (min, max)
}

/// The preferred aspect ratio a non-replaced box's style gives (width / height), if any.
pub(crate) fn style_ratio<S: Style>(s: &S) -> Option<f32> {
    let r = s.aspect_ratio();
    r.ratio.filter(|v| *v > 0.0 && v.is_finite())
}

/// The box `aspect-ratio` sizes: the `box-sizing` one, but always the content box for
/// `auto && <ratio>` (css-sizing-4 §5.1).
pub(crate) fn ratio_box_sizing<S: Style>(s: &S) -> BoxSizing {
    if s.aspect_ratio().auto {
        BoxSizing::ContentBox
    } else {
        s.box_sizing()
    }
}

/// The border-box width a preferred aspect ratio `r` (width / height) gives the border-box height
/// `height` (css-sizing-4 §5.1). `pb`/`pbv`: horizontal/vertical padding and border.
pub(crate) fn width_from_ratio(height: f32, r: f32, pb: f32, pbv: f32, sizing: BoxSizing) -> f32 {
    match sizing {
        BoxSizing::BorderBox => (height * r).max(pb),
        BoxSizing::ContentBox => (height - pbv).max(0.0) * r + pb,
    }
}

/// The border-box height a preferred aspect ratio `r` gives the border-box width `width`.
pub(crate) fn height_from_ratio(width: f32, r: f32, pb: f32, pbv: f32, sizing: BoxSizing) -> f32 {
    match sizing {
        BoxSizing::BorderBox => (width / r).max(pbv),
        BoxSizing::ContentBox => (width - pb).max(0.0) / r + pbv,
    }
}

/// css-sizing-4 §5.2.2 (size transfers): the border-box minimum and maximum widths that a box with
/// the preferred aspect ratio `r` and an automatic width takes from its `min-height` and
/// `max-height` (`basis`: their percentage basis). The minimum is never above the maximum.
pub(crate) fn transferred_width_bounds<S: Style>(
    s: &S,
    r: f32,
    basis: Option<f32>,
    pb: f32,
    pbv: f32,
) -> (Option<f32>, Option<f32>) {
    let (min_h, max_h) = height_bounds(s, basis, pbv, None);
    let sizing = ratio_box_sizing(s);
    let min = min_h
        .filter(|h| *h > 0.0)
        .map(|h| width_from_ratio(h, r, pb, pbv, sizing));
    let max = max_h.map(|h| width_from_ratio(h, r, pb, pbv, sizing));
    let max = match (min, max) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (_, b) => b,
    };
    (min, max)
}

/// Adds transferred bounds `t` to a box's own min/max widths: the transferred minimum never goes
/// past the box's own maximum, the transferred maximum only lowers it (css-sizing-4 §5.2.2).
pub(crate) fn with_transferred(
    (min, max): (Option<f32>, Option<f32>),
    t: (Option<f32>, Option<f32>),
) -> (Option<f32>, Option<f32>) {
    let mut out = (min, max);
    if let Some(tmin) = t.0 {
        let v = max.map_or(tmin, |m| tmin.min(m));
        out.0 = Some(min.map_or(v, |m| m.max(v)));
    }
    if let Some(tmax) = t.1 {
        out.1 = Some(max.map_or(tmax, |m| m.min(tmax)));
    }
    out
}

/// Whether a `width` (or `height`) value behaves as `auto` for `aspect-ratio`.
pub(crate) fn is_auto_size(v: SizeValue) -> bool {
    match v {
        SizeValue::Auto => true,
        SizeValue::CalcSize(c) => c.basis == CalcSizeBasis::Auto,
        _ => false,
    }
}

/// Resolves `auto` horizontal margins of a block-level box in normal flow (CSS 2 §10.3.3): with the
/// border-box width fixed, both auto margins center the box, one takes the remaining space, and an
/// over-constrained box ignores its end margin, unless its parent aligns descendants (`legacy`,
/// HTML §15.3.3), which places the leftover space as the keyword says. Returns (left, right).
pub(crate) fn resolve_auto_margins(
    edges: &Edges,
    width: f32,
    available: f32,
    rtl: bool,
    legacy: Option<LegacyAlign>,
) -> (f32, f32) {
    let free = available - width;
    match (edges.margin[3], edges.margin[1]) {
        (None, None) => {
            let m = (free / 2.0).max(0.0);
            (m, m)
        }
        (None, Some(r)) => (free - r, r),
        (Some(l), None) => (l, free - l),
        (Some(l), Some(r)) if legacy.is_some() && free - l - r > 0.0 => {
            let extra = free - l - r;
            match legacy {
                Some(LegacyAlign::Center) => (l + extra / 2.0, r + extra / 2.0),
                Some(LegacyAlign::Right) => (l + extra, r),
                _ => (l, r + extra),
            }
        }
        (Some(l), Some(r)) => {
            // Over-constrained: the end margin is ignored (recomputed).
            if rtl {
                (free - r, r)
            } else {
                (l, free - l)
            }
        }
    }
}
