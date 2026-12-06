// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The text types every text engine shares: what a computed font asks for, how to shape, and the
//! shaped result (runs, glyphs, clusters, break opportunities) that layout measures and paints. The
//! engine that fills them in (`snowlark-paint`'s `TextEngine`) is the platform's.

use std::ops::Range;

use crate::display_list::{DisplayListBuilder, FontId, GlyphOffset};
use crate::geom::{Color, Point};

/// `font-style`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum FontStyle {
    #[default]
    Normal,
    Italic,
    Oblique,
}

/// `font-stretch` as OpenType's nine `usWidthClass` steps: 1 ultra-condensed … 5 normal … 9 ultra-expanded.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FontStretch(pub u8);

impl FontStretch {
    pub const NORMAL: FontStretch = FontStretch(5);
    pub const CONDENSED: FontStretch = FontStretch(3);
    pub const EXPANDED: FontStretch = FontStretch(7);
}

impl Default for FontStretch {
    fn default() -> FontStretch {
        FontStretch::NORMAL
    }
}

/// What a computed font asks for: the `font-family` list in order (names, generic families such as
/// `sans-serif`, or names returned by `TextEngine::add_font_data` (`snowlark-paint`)) and the face descriptors.
#[derive(Clone, Copy, Debug)]
pub struct FontQuery<'a> {
    pub families: &'a [&'a str],
    /// 1..=1000 (400 normal, 700 bold).
    pub weight: u16,
    pub style: FontStyle,
    pub stretch: FontStretch,
    /// What sets a variable web font's axes (CSS Fonts 4 §7.2). Installed fonts are used as their
    /// named instances.
    pub variation: FontVariationRequest<'a>,
}

/// One `font-variation-settings` entry: an axis and its value.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FontVariation {
    pub tag: [u8; 4],
    pub value: f32,
}

impl FontVariation {
    pub const fn new(tag: &[u8; 4], value: f32) -> FontVariation {
        FontVariation { tag: *tag, value }
    }
}

/// The computed values that set a list's faces beyond font matching: a web font's variable axes
/// beyond `font-weight` (CSS Fonts 4 §7.2, font feature and variation resolution), whether a face
/// may be made bold or slanted (`font-synthesis`, §7.1) and how its emoji are presented
/// (`font-variant-emoji`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FontVariationRequest<'a> {
    /// `font-width` in percent (100 is normal): the `wdth` axis.
    pub width: f32,
    /// The slant `font-style` asks for, in degrees clockwise: 0 for `normal`, 14 for `italic` and
    /// `oblique`, the angle of `oblique <angle>` (the `slnt` axis takes its negation).
    pub slope: f32,
    /// `font-style: italic` (the `ital` axis).
    pub italic: bool,
    /// The used font size in CSS px when `font-optical-sizing` is `auto` (the `opsz` axis), `None`
    /// for `none`.
    pub optical_size: Option<f32>,
    /// `font-variation-settings`, in order; a later entry for an axis wins.
    pub settings: &'a [FontVariation],
    /// `font-synthesis-weight: auto`: a face without bold weights may be made bold.
    pub synthesize_weight: bool,
    /// `font-synthesis-style: auto`: a face that is not italic or oblique may be slanted.
    pub synthesize_style: bool,
    /// The metric `font-size-adjust` sets (`None` for `none`), CSS Fonts 5 §2.5: each web
    /// font face is then used at the size that gives it the first available font's ratio of that
    /// metric to the font size, and `size-adjust` has no effect.
    pub size_adjust_basis: Option<SizeAdjustBasis>,
    /// `font-variant-emoji`.
    pub variant_emoji: VariantEmoji,
}

/// `font-variant-emoji` (CSS Fonts 4): the presentation of the emoji that no variation selector
/// asks one for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum VariantEmoji {
    /// As the fonts draw them.
    #[default]
    Normal,
    /// As with U+FE0E.
    Text,
    /// As with U+FE0F.
    Emoji,
    /// As their `Emoji_Presentation` property says (UTS #51).
    Unicode,
}

/// The font metric `font-size-adjust` compares (CSS Fonts 5 §2.5).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SizeAdjustBasis {
    ExHeight,
    CapHeight,
    ChWidth,
    IcWidth,
    IcHeight,
}

impl Default for FontVariationRequest<'_> {
    fn default() -> Self {
        FontVariationRequest {
            width: 100.0,
            slope: 0.0,
            italic: false,
            optical_size: None,
            settings: &[],
            synthesize_weight: true,
            synthesize_style: true,
            size_adjust_basis: None,
            variant_emoji: VariantEmoji::Normal,
        }
    }
}

impl FontVariationRequest<'_> {
    /// Whether two requests set the same axes (sizes and values compared bit for bit).
    pub fn same(&self, other: &FontVariationRequest) -> bool {
        self.width.to_bits() == other.width.to_bits()
            && self.slope.to_bits() == other.slope.to_bits()
            && self.italic == other.italic
            && self.optical_size.map(f32::to_bits) == other.optical_size.map(f32::to_bits)
            && self.synthesize_weight == other.synthesize_weight
            && self.synthesize_style == other.synthesize_style
            && self.size_adjust_basis == other.size_adjust_basis
            && self.variant_emoji == other.variant_emoji
            && self.settings.len() == other.settings.len()
            && self
                .settings
                .iter()
                .zip(other.settings)
                .all(|(a, b)| a.tag == b.tag && a.value.to_bits() == b.value.to_bits())
    }

    /// Feeds the request to a hasher (as [`FontVariationRequest::same`] compares it).
    pub fn hash_into(&self, h: &mut impl std::hash::Hasher) {
        h.write_u32(self.width.to_bits());
        h.write_u32(self.slope.to_bits());
        h.write_u8(
            self.italic as u8
                | (self.synthesize_weight as u8) << 1
                | (self.synthesize_style as u8) << 2,
        );
        h.write_u32(self.optical_size.map_or(u32::MAX, f32::to_bits));
        h.write_u8(self.size_adjust_basis.map_or(0, |b| b as u8 + 1));
        h.write_u8(self.variant_emoji as u8);
        for s in self.settings {
            h.write(&s.tag);
            h.write_u32(s.value.to_bits());
        }
    }
}

/// A web font face's `font-weight`, `font-style` and `font-width` descriptors as ranges, `None`
/// where the descriptor is `auto` (absent): the font's own axis range then applies (CSS Fonts 4
/// §4.4-4.6, §7.2 step 1).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FaceRanges {
    pub weight: Option<(f32, f32)>,
    /// Clockwise degrees, as [`FontVariationRequest::slope`].
    pub slope: Option<(f32, f32)>,
    /// Percent.
    pub width: Option<(f32, f32)>,
}

/// A web font face's `size-adjust` and metric override descriptors (CSS Fonts 5 §4.9-4.10): the
/// factor its glyph outlines, advances and metrics are scaled by, and the ascent, descent and line
/// gap that replace its own, as fractions of the size the face is used at (which `size_adjust` has
/// already scaled), `None` where the descriptor is `normal`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FaceMetricsOverride {
    pub size_adjust: f32,
    pub ascent: Option<f32>,
    pub descent: Option<f32>,
    pub line_gap: Option<f32>,
}

impl Default for FaceMetricsOverride {
    fn default() -> FaceMetricsOverride {
        FaceMetricsOverride {
            size_adjust: 1.0,
            ascent: None,
            descent: None,
            line_gap: None,
        }
    }
}

impl FaceMetricsOverride {
    /// Whether the face is used as it is.
    pub fn is_none(&self) -> bool {
        *self == FaceMetricsOverride::default()
    }

    /// The values bit for bit (`u32::MAX` for `normal`), to tell faces apart by.
    pub fn bits(&self) -> [u32; 4] {
        let opt = |v: Option<f32>| v.map_or(u32::MAX, f32::to_bits);
        [
            self.size_adjust.to_bits(),
            opt(self.ascent),
            opt(self.descent),
            opt(self.line_gap),
        ]
    }

    /// `metrics` (of the face at the size it is used at, `size`) with the overrides applied.
    pub fn apply(&self, mut metrics: FontMetrics, size: f32) -> FontMetrics {
        if let Some(a) = self.ascent {
            metrics.ascent = a * size;
        }
        if let Some(d) = self.descent {
            metrics.descent = d * size;
        }
        if let Some(g) = self.line_gap {
            metrics.line_gap = g * size;
        }
        metrics
    }
}

/// One axis of a variable font: its tag and range.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FontAxis {
    pub tag: [u8; 4],
    pub min: f32,
    pub default: f32,
    pub max: f32,
}

/// The weight from which a face without bolder weights is made bold (CSS Fonts 4 §7.1).
const BOLD_THRESHOLD: f32 = 600.0;
/// The slant from which a face that is not slanted is made oblique (`italic` asks for 14deg).
const ITALIC_SLOPE: f32 = 14.0;

/// Whether a web font face is drawn with synthetic bold and slant (CSS Fonts 4 §7.1).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Synthesis {
    pub bold: bool,
    pub oblique: bool,
}

/// CSS Fonts 4 §7.2 (font feature and variation resolution) for a web font face: the axis values
/// `weight` and `request` set (into `out`, for a variable font with `axes`), clamped to the face's
/// descriptor ranges where they are given and to the font's axes, then the face's own
/// `font-variation-settings` descriptor (`face_settings`) and the property's; and the synthesis
/// the face needs (§7.1): bold when the weight is bold and neither the face's weight range nor a
/// `wght` axis reaching past normal (where the range is `auto`) provides it, a slant when the style
/// asks for one the face's range, an `ital` axis or a right-leaning `slnt` axis does not provide.
/// Axes the font lacks are not set; the others start at their defaults.
pub fn resolve_variations(
    axes: &[FontAxis],
    weight: f32,
    request: &FontVariationRequest,
    ranges: &FaceRanges,
    face_settings: &[FontVariation],
    out: &mut Vec<FontVariation>,
) -> Synthesis {
    out.clear();
    out.extend(axes.iter().map(|a| FontVariation::new(&a.tag, a.default)));
    let axis = |tag: &[u8; 4]| axes.iter().find(|a| &a.tag == tag);
    let clamp = |value: f32, range: Option<(f32, f32)>, axis: Option<&FontAxis>| -> f32 {
        match (range, axis) {
            (Some((lo, hi)), Some(a)) => value.clamp(lo, hi).clamp(a.min, a.max),
            (Some((lo, hi)), None) => value.clamp(lo, hi),
            (None, Some(a)) => value.clamp(a.min, a.max),
            (None, None) => value,
        }
    };
    let set = |out: &mut Vec<FontVariation>, tag: &[u8; 4], value: f32| {
        if axis(tag).is_none() {
            return;
        }
        let value = clamp(value, None, axis(tag));
        match out.iter_mut().find(|v| &v.tag == tag) {
            Some(v) => v.value = value,
            None => out.push(FontVariation::new(tag, value)),
        }
    };
    let used_weight = clamp(weight, ranges.weight, axis(b"wght"));
    set(out, b"wght", used_weight);
    set(
        out,
        b"wdth",
        clamp(request.width, ranges.width, axis(b"wdth")),
    );
    let mut synthesis = Synthesis {
        bold: request.synthesize_weight
            && weight >= BOLD_THRESHOLD
            && ranges.weight.map_or(400.0, |r| r.1) < BOLD_THRESHOLD,
        oblique: request.synthesize_style
            && request.slope >= ITALIC_SLOPE
            && ranges.slope.map_or(0.0, |r| r.1) < ITALIC_SLOPE,
    };
    if ranges.weight.is_none() && axis(b"wght").is_some_and(|a| a.max > 400.0) {
        synthesis.bold = false;
    }
    // `italic` sets the `ital` axis where it reaches 1 (and the slant is the font's own); other
    // styles set it to 0 (§5.2: oblique is not matched by an italic axis).
    let ital = request.italic && axis(b"ital").is_some_and(|a| a.min <= 1.0 && a.max >= 1.0);
    if axis(b"ital").is_some() {
        set(out, b"ital", if ital { 1.0 } else { 0.0 });
    }
    // OpenType's `slnt` is counter-clockwise, CSS angles clockwise.
    if ital {
        synthesis.oblique = false;
    } else if let Some(range) = ranges.slope {
        set(out, b"slnt", -request.slope.clamp(range.0, range.1));
    } else if let Some(a) = axis(b"slnt") {
        set(out, b"slnt", -request.slope);
        if a.min < 0.0 {
            synthesis.oblique = false;
        }
    }
    match request.optical_size {
        Some(size) if size.is_finite() => set(out, b"opsz", size),
        Some(_) => set(out, b"opsz", 0.0),
        None => {}
    }
    for s in face_settings.iter().chain(request.settings) {
        set(out, &s.tag, s.value);
    }
    synthesis
}

/// A resolved font list (the families that exist, in order, with the descriptors), from
/// `TextEngine::font_list` (`snowlark-paint`). Cheap to copy; resolve once per computed font and keep it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FontListId(pub u32);

/// An OpenType feature setting (`font-feature-settings`, `font-kerning`, `font-variant-ligatures`):
/// e.g. `FontFeature::new(b"liga", 0)` turns standard ligatures off, `(b"kern", 0)` kerning off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FontFeature {
    pub tag: [u8; 4],
    pub value: u32,
}

impl FontFeature {
    pub const fn new(tag: &[u8; 4], value: u32) -> FontFeature {
        FontFeature { tag: *tag, value }
    }
}

/// The paragraph's base direction.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Direction {
    #[default]
    Ltr,
    Rtl,
}

/// How to shape: em size in CSS px, BCP 47 language (affects glyph choice, e.g. CJK forms), base
/// direction, and feature settings applied to the whole text.
#[derive(Clone, Copy, Debug)]
pub struct ShapeOptions<'a> {
    pub size: f32,
    pub locale: &'a str,
    pub direction: Direction,
    pub features: &'a [FontFeature],
    pub vertical: VerticalText,
    /// The bidi level of each UTF-16 unit, when the text is part of a paragraph analyzed as a whole.
    /// `None`: the text is analyzed on its own, as a paragraph of `direction`.
    pub levels: Option<&'a [u8]>,
}

/// How text is set in a vertical line (CSS Writing Modes 4 §5.1). Rotated text is shaped as
/// horizontal text and drawn turned; upright text is shaped for vertical layout (vertical glyph
/// forms and advances) in runs of its own ([`ShapedRun::upright`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum VerticalText {
    /// Horizontal text, or text set sideways.
    #[default]
    None,
    /// `text-orientation: mixed`: per character, by Unicode's Vertical_Orientation (UAX #50).
    Mixed,
    /// `text-orientation: upright`: every character upright, all strong left-to-right.
    Upright,
}

/// A character's orientation in a vertical line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CharOrientation {
    Rotated,
    Upright,
    /// Vertical_Orientation `Tr`: a vertical alternate when the font has them, else rotated.
    UprightIfVariant,
}

/// Per UTF-16 unit of `text`, its orientation; `None` when the whole text is rotated.
pub fn orientations(text: &str, vertical: VerticalText) -> Option<Vec<CharOrientation>> {
    if vertical == VerticalText::None {
        return None;
    }
    if vertical == VerticalText::Mixed && text.is_ascii() {
        return None;
    }
    let mut out = Vec::with_capacity(text.len());
    let any_vertical_script = text.chars().any(is_vertical_script);
    let mut any = false;
    let mut last = CharOrientation::Rotated;
    for c in text.chars() {
        use unicode_vo::Orientation as O;
        let o = if is_vertical_script(c) {
            // Scripts written vertically have no upright form of their rotated glyphs: the font's
            // horizontal glyphs are their vertical ones turned (§5.1.1).
            CharOrientation::Rotated
        } else if c.is_whitespace() && last == CharOrientation::Rotated && any_vertical_script {
            // (the spaces of such text are part of it)
            CharOrientation::Rotated
        } else if vertical == VerticalText::Upright {
            CharOrientation::Upright
        } else if is_mark(c) {
            // UAX #50 §4: a combining mark takes the orientation of its base.
            last
        } else {
            match unicode_vo::char_orientation(c) {
                O::Rotated => CharOrientation::Rotated,
                O::Upright | O::TransformedOrUpright => CharOrientation::Upright,
                O::TransformedOrRotated => CharOrientation::UprightIfVariant,
            }
        };
        last = o;
        any |= o != CharOrientation::Rotated;
        out.extend(std::iter::repeat_n(o, c.len_utf16()));
    }
    any.then_some(out)
}

/// Mongolian and Phags-pa, the scripts written top to bottom whose glyphs are stored turned.
pub fn is_vertical_script(c: char) -> bool {
    matches!(c as u32, 0x1800..=0x18AF | 0xA840..=0xA87F | 0x11660..=0x1167F)
}

/// The combining marks and format characters that stay with their base in a vertical line.
pub fn is_mark(c: char) -> bool {
    matches!(c as u32,
        0x0300..=0x036F | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x200D | 0x20D0..=0x20FF
        | 0x302A..=0x302F | 0x3099..=0x309A | 0xFE00..=0xFE0F | 0xFE20..=0xFE2F
        | 0xE0100..=0xE01EF | 0x1F3FB..=0x1F3FF)
}

/// How a variation selector asks an emoji to be drawn (UTS #51 §4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Presentation {
    /// With a color emoji glyph (U+FE0F).
    Emoji,
    /// With a monochrome text glyph (U+FE0E).
    Text,
}

/// An emoji sequence that asks for a presentation: its characters are drawn by one font.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PresentationSequence {
    /// Its length in characters.
    pub chars: usize,
    pub presentation: Presentation,
}

/// The emoji sequence `text` starts with, if a presentation is asked for it: by U+FE0F or
/// U+FE0E after an emoji (UTS #51 §1.4), by a U+FE0F in an element of an emoji ZWJ sequence, or,
/// without a selector, by `variant` (`font-variant-emoji`). An element is an `Emoji` character
/// with its variation selector, skin tone modifier, keycap mark and tag characters. `None` when
/// `text` starts with no emoji, or nothing asks: a selector after any other character asks for
/// nothing.
pub fn presentation_sequence(
    mut text: impl Iterator<Item = char> + Clone,
    variant: VariantEmoji,
) -> Option<PresentationSequence> {
    use icu_properties::props::{Emoji, EmojiPresentation};
    let emoji = icu_properties::CodePointSetData::new::<Emoji>();
    let first = text.next().filter(|&c| emoji.contains(c))?;
    let mut chars = 1;
    let (mut asks_emoji, mut asks_text) = (false, false);
    let (mut joined, mut modified) = (false, false);
    loop {
        let mut ahead = text.clone();
        match ahead.next() {
            Some('\u{FE0F}') => asks_emoji = true,
            Some('\u{FE0E}') => asks_text = true,
            Some('\u{1F3FB}'..='\u{1F3FF}') => modified = true,
            Some('\u{20E3}' | '\u{E0020}'..='\u{E007F}') => {}
            // A zero width joiner and the next element's emoji.
            Some('\u{200D}') if ahead.next().is_some_and(|c| emoji.contains(c)) => {
                joined = true;
                chars += 1;
            }
            _ => break,
        }
        chars += 1;
        text = ahead;
    }
    // (text presentation is a lone emoji's: a joined sequence has none)
    let presentation = if asks_emoji {
        Presentation::Emoji
    } else if asks_text {
        (!joined).then_some(Presentation::Text)?
    } else {
        match variant {
            VariantEmoji::Normal => return None,
            VariantEmoji::Emoji => Presentation::Emoji,
            VariantEmoji::Text => (!joined).then_some(Presentation::Text)?,
            VariantEmoji::Unicode => {
                let shown_as_emoji =
                    icu_properties::CodePointSetData::new::<EmojiPresentation>().contains(first);
                if joined || modified || shown_as_emoji {
                    Presentation::Emoji
                } else {
                    Presentation::Text
                }
            }
        }
    };
    Some(PresentationSequence {
        chars,
        presentation,
    })
}

impl Default for ShapeOptions<'_> {
    fn default() -> Self {
        ShapeOptions {
            size: 16.0,
            locale: "en-us",
            direction: Direction::Ltr,
            features: &[],
            vertical: VerticalText::None,
            levels: None,
        }
    }
}

/// Font metrics scaled to a size (CSS px). `ascent` and `descent` are both positive distances from
/// the baseline; `underline_offset` is positive below the baseline.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FontMetrics {
    pub ascent: f32,
    pub descent: f32,
    pub line_gap: f32,
    pub x_height: f32,
    pub cap_height: f32,
    pub underline_offset: f32,
    pub underline_thickness: f32,
    pub strikeout_offset: f32,
    pub strikeout_thickness: f32,
    pub units_per_em: u16,
}

/// Break opportunity after a cluster (UAX #14).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BreakAfter {
    #[default]
    Never,
    Allowed,
    /// A hard break (a newline character).
    Mandatory,
}

/// Whether a soft wrap opportunity lies between `last` and `next` when both are printable ASCII
/// characters (U+0021 to U+007F; `before` is the character before `last`, 0 for none), `None`
/// otherwise, where UAX #14 decides.
///
/// CSS Text 3 §5.1 leaves the rules to the UA, which tailors UAX #14. Between printable ASCII
/// characters this tailoring replaces it, as web engines have done for compatibility, so text such
/// as URLs and paths wraps where pages expect:
///
/// - none between letters, digits and punctuation in general: `bsky.app/name`, `and/or`, `a|b` and
///   `wow!yes` stay whole (UAX #14 breaks after `/` (SY), `|` (BA) and `!` (EX) before letters);
/// - one before `(`, `<`, `[` and `{`, unless a letter, a digit or one of `$ ' ( / < @ [ ^ _ \` {`
///   and U+007F comes before it;
/// - one after `-` and `?`, but never before `! ) , . / : ; ? ] }`, nor between `-` and `$`, nor
///   between `?` and a quotation mark;
/// - between `-` and a digit only when a letter or digit comes before the `-`, so a minus sign
///   stays with its number while `ABCD-1234` and `1234-5678` may break.
pub fn ascii_soft_wrap(before: u32, last: u32, next: u32) -> Option<bool> {
    const PRINTABLE: std::ops::RangeInclusive<u32> = 0x21..=0x7F;
    if !PRINTABLE.contains(&last) || !PRINTABLE.contains(&next) {
        return None;
    }
    let (a, b) = (last as u8, next as u8);
    let closing = matches!(
        b,
        b'!' | b')' | b',' | b'.' | b'/' | b':' | b';' | b'?' | b']' | b'}'
    );
    Some(match a {
        b'-' if b.is_ascii_digit() => before < 0x80 && (before as u8).is_ascii_alphanumeric(),
        b'-' => !closing && b != b'$',
        b'?' => !closing && !matches!(b, b'"' | b'\''),
        _ => {
            matches!(b, b'(' | b'<' | b'[' | b'{')
                && !matches!(
                    a,
                    b'$' | b'\''
                        | b'('
                        | b'/'
                        | b'0'..=b'9'
                        | b'<'
                        | b'@'
                        | b'A'..=b'Z'
                        | b'['
                        | b'^'..=b'`'
                        | b'a'..=b'z'
                        | b'{'
                        | 0x7F
                )
        }
    })
}

/// The smallest unit that can't be split: one or more characters drawn by one or more glyphs
/// (a ligature, a base with combining marks, an emoji ZWJ sequence).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Cluster {
    /// Byte range in the shaped `&str`.
    pub text: (u32, u32),
    /// Glyph range in [`ShapedText::glyphs`].
    pub glyphs: (u32, u32),
    pub advance: f32,
    pub break_after: BreakAfter,
    pub whitespace: bool,
    pub soft_hyphen: bool,
}

/// A run of glyphs that share font, script and bidi level, in logical order.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShapedRun {
    pub font: FontId,
    pub size: f32,
    /// Byte range in the shaped `&str`.
    pub text: (u32, u32),
    pub glyphs: (u32, u32),
    pub clusters: (u32, u32),
    pub bidi_level: u8,
    /// The text engine's script id (opaque, equal for equal scripts).
    pub script: u16,
    pub advance: f32,
    /// Whether the face has color glyphs (emoji); the rasterizer draws those layer by layer.
    pub color: bool,
    /// Shaped for vertical layout, upright in a vertical line (see [`VerticalText`]).
    pub upright: bool,
}

/// The result of shaping: runs, then per-glyph arrays and per-cluster data. Reuse one across calls to
/// keep its vectors' capacity.
#[derive(Clone, Debug, Default)]
pub struct ShapedText {
    pub runs: Vec<ShapedRun>,
    pub glyphs: Vec<u16>,
    pub advances: Vec<f32>,
    pub offsets: Vec<GlyphOffset>,
    pub clusters: Vec<Cluster>,
}

impl ShapedText {
    pub fn clear(&mut self) {
        self.runs.clear();
        self.glyphs.clear();
        self.advances.clear();
        self.offsets.clear();
        self.clusters.clear();
    }

    /// The total advance.
    pub fn width(&self) -> f32 {
        self.runs.iter().map(|r| r.advance).sum()
    }

    /// The advance of a range of clusters (a line's worth).
    pub fn clusters_width(&self, clusters: Range<usize>) -> f32 {
        self.clusters[clusters].iter().map(|c| c.advance).sum()
    }

    /// Appends the glyph runs of `clusters` (a line) to a display list, in visual order (bidi
    /// reordering per UAX #9 rule L2 over the runs' levels), starting at `origin` (left end of the
    /// baseline). Returns the line's advance.
    pub fn paint(
        &self,
        clusters: Range<usize>,
        origin: Point,
        color: Color,
        out: &mut DisplayListBuilder,
    ) -> f32 {
        if clusters.is_empty() {
            return 0.0;
        }
        let (c0, c1) = (clusters.start as u32, clusters.end as u32);
        // The runs on the line, cut to it.
        let mut parts: Vec<(usize, u32, u32)> = Vec::new();
        for (i, run) in self.runs.iter().enumerate() {
            let a = run.clusters.0.max(c0);
            let b = run.clusters.1.min(c1);
            if a < b {
                parts.push((i, a, b));
            }
        }
        let levels: Vec<u8> = parts.iter().map(|p| self.runs[p.0].bidi_level).collect();
        let mut x = origin.x;
        for k in visual_order(&levels) {
            let (i, a, b) = parts[k];
            let run = &self.runs[i];
            let g0 = self.clusters[a as usize].glyphs.0 as usize;
            let g1 = self.clusters[b as usize - 1].glyphs.1 as usize;
            let width: f32 = self.advances[g0..g1].iter().sum();
            out.text(
                &self.glyphs[g0..g1],
                &self.advances[g0..g1],
                &self.offsets[g0..g1],
                Point::new(x, origin.y),
                run.font,
                run.size,
                color,
                run.bidi_level,
            );
            x += width;
        }
        x - origin.x
    }

    /// Splits the shaping of a concatenation of texts into the shaping of each part, `ends` being the
    /// byte offset in the shaped text where each part ends (ascending, the last one the text's
    /// length). Each part keeps the glyphs and advances shaped with its neighbours (kerning,
    /// contextual forms across the boundary), its clusters' text offsets made relative to its own
    /// start, and a wrap opportunity after its last cluster as if it ended the text (the caller
    /// decides breaks at the boundaries). `None` when a cluster spans a boundary (a ligature of
    /// characters on both sides) or a run is right-to-left: such text is shaped part by part.
    pub fn split(&self, ends: &[u32]) -> Option<Vec<ShapedText>> {
        if self.runs.iter().any(|r| r.bidi_level % 2 == 1) {
            return None;
        }
        let mut parts = Vec::with_capacity(ends.len());
        let mut c = 0usize;
        let mut start = 0u32;
        for &end in ends {
            let c0 = c;
            while c < self.clusters.len() && self.clusters[c].text.1 <= end {
                c += 1;
            }
            if c < self.clusters.len() && self.clusters[c].text.0 < end {
                return None;
            }
            let mut part = ShapedText::default();
            if c > c0 {
                let g0 = self.clusters[c0].glyphs.0;
                let g1 = self.clusters[c - 1].glyphs.1;
                let (gs, ge) = (g0 as usize, g1 as usize);
                part.glyphs.extend_from_slice(&self.glyphs[gs..ge]);
                part.advances.extend_from_slice(&self.advances[gs..ge]);
                part.offsets.extend_from_slice(&self.offsets[gs..ge]);
                part.clusters
                    .extend(self.clusters[c0..c].iter().map(|k| Cluster {
                        text: (k.text.0 - start, k.text.1 - start),
                        glyphs: (k.glyphs.0 - g0, k.glyphs.1 - g0),
                        ..*k
                    }));
                if let Some(last) = part.clusters.last_mut() {
                    if last.break_after != BreakAfter::Mandatory {
                        last.break_after = BreakAfter::Allowed;
                    }
                }
                for run in &self.runs {
                    let a = (run.clusters.0 as usize).max(c0);
                    let b = (run.clusters.1 as usize).min(c);
                    if a >= b {
                        continue;
                    }
                    let (rg0, rg1) = (self.clusters[a].glyphs.0, self.clusters[b - 1].glyphs.1);
                    part.runs.push(ShapedRun {
                        text: (
                            self.clusters[a].text.0 - start,
                            self.clusters[b - 1].text.1 - start,
                        ),
                        glyphs: (rg0 - g0, rg1 - g0),
                        clusters: ((a - c0) as u32, (b - c0) as u32),
                        advance: self.advances[rg0 as usize..rg1 as usize].iter().sum(),
                        ..*run
                    });
                }
            }
            parts.push(part);
            start = end;
        }
        Some(parts)
    }
}

/// UAX #9 rule L2: the visual order of items with the given embedding levels (indices into `levels`).
pub fn visual_order(levels: &[u8]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..levels.len()).collect();
    let Some(&max) = levels.iter().max() else {
        return order;
    };
    let min_odd = levels.iter().copied().filter(|l| l % 2 == 1).min();
    let Some(min_odd) = min_odd else {
        return order;
    };
    for level in (min_odd..=max).rev() {
        let mut i = 0;
        while i < order.len() {
            if levels[order[i]] >= level {
                let start = i;
                while i < order.len() && levels[order[i]] >= level {
                    i += 1;
                }
                order[start..i].reverse();
            } else {
                i += 1;
            }
        }
    }
    order
}

#[cfg(test)]
mod tests {
    use super::*;

    /// [`ascii_soft_wrap`] between the last two characters of `s` (with the one before them).
    fn wraps(s: &str) -> Option<bool> {
        let c: Vec<u32> = s.chars().map(|c| c as u32).collect();
        let n = c.len();
        let before = if n >= 3 { c[n - 3] } else { 0 };
        ascii_soft_wrap(before, c[n - 2], c[n - 1])
    }

    #[test]
    fn ascii_soft_wraps() {
        // No break after a slash, a vertical line or an exclamation mark before letters or digits.
        for s in [
            "p/s", "p/1", "a|b", "a|1", "a!b", "a}b", "a,+", "a+b", "b(|",
        ] {
            assert_eq!(wraps(s), Some(false), "{s}");
        }
        assert_eq!(wraps("a|("), Some(true));
        // Before an opening bracket after punctuation, not after a letter, digit or slash.
        for s in ["a.(", "a=[", "a>{", "a*<", "a?(", "a-(", "a\"("] {
            assert_eq!(wraps(s), Some(true), "{s}");
        }
        for s in ["ab(", "a1[", "a/(", "a$(", "a_(", "a@<"] {
            assert_eq!(wraps(s), Some(false), "{s}");
        }
        // After a hyphen or question mark, but not before closing punctuation or (`?`) quotes.
        for s in ["a-b", "a?b", "a-#", "a?-"] {
            assert_eq!(wraps(s), Some(true), "{s}");
        }
        for s in ["a-)", "a-.", "a-/", "a-$", "a?!", "a?\"", "a?'", "a?]"] {
            assert_eq!(wraps(s), Some(false), "{s}");
        }
        // Between `-` and a digit only after a letter or digit.
        assert_eq!(wraps("a-1"), Some(true));
        assert_eq!(wraps("9-1"), Some(true));
        assert_eq!(wraps(" -1"), Some(false));
        assert_eq!(wraps("--1"), Some(false));
        assert_eq!(wraps("-1"), Some(false));
        // Outside printable ASCII the Unicode rules decide.
        for s in ["a b", "a/é", "a/中", "a\u{AD}b", "a\nb"] {
            assert_eq!(wraps(s), None, "{s}");
        }
    }

    fn value(out: &[FontVariation], tag: &[u8; 4]) -> Option<f32> {
        out.iter().find(|v| &v.tag == tag).map(|v| v.value)
    }

    const AXES: [FontAxis; 5] = [
        FontAxis {
            tag: *b"wght",
            min: 100.0,
            default: 400.0,
            max: 900.0,
        },
        FontAxis {
            tag: *b"wdth",
            min: 75.0,
            default: 100.0,
            max: 125.0,
        },
        FontAxis {
            tag: *b"opsz",
            min: 8.0,
            default: 14.0,
            max: 32.0,
        },
        FontAxis {
            tag: *b"slnt",
            min: -10.0,
            default: 0.0,
            max: 0.0,
        },
        FontAxis {
            tag: *b"GRAD",
            min: -1.0,
            default: 0.0,
            max: 1.0,
        },
    ];

    /// CSS Fonts 4 §7.2: the weight, width and slant set their axes, clamped to the face's
    /// descriptors where given and to the font's axes; `opsz` follows the size under
    /// `font-optical-sizing: auto` and stays at its default under `none`; the face's
    /// `font-variation-settings` descriptor, then the property's, come last; axes the font lacks
    /// are not set.
    #[test]
    fn variations_resolve_in_the_specs_order() {
        let mut out = Vec::new();
        let request = FontVariationRequest {
            width: 87.5,
            slope: 14.0,
            optical_size: Some(20.0),
            ..Default::default()
        };
        let s = resolve_variations(
            &AXES,
            450.0,
            &request,
            &FaceRanges::default(),
            &[],
            &mut out,
        );
        assert_eq!(value(&out, b"wght"), Some(450.0));
        assert_eq!(value(&out, b"wdth"), Some(87.5));
        assert_eq!(value(&out, b"opsz"), Some(20.0));
        // (14deg clockwise is -14 in OpenType, clamped to the axis)
        assert_eq!(value(&out, b"slnt"), Some(-10.0));
        assert_eq!(value(&out, b"GRAD"), Some(0.0));
        assert_eq!(value(&out, b"ital"), None, "the font has no such axis");
        assert_eq!(s, Synthesis::default(), "the axes slant and embolden");

        // Descriptor ranges clamp first; the size beyond the axis is clamped to it.
        let ranges = FaceRanges {
            weight: Some((300.0, 500.0)),
            slope: Some((0.0, 0.0)),
            width: None,
        };
        let request = FontVariationRequest {
            slope: 14.0,
            optical_size: Some(64.0),
            ..Default::default()
        };
        let s = resolve_variations(&AXES, 700.0, &request, &ranges, &[], &mut out);
        assert_eq!(value(&out, b"wght"), Some(500.0));
        assert_eq!(value(&out, b"opsz"), Some(32.0));
        assert_eq!(value(&out, b"slnt"), Some(0.0));
        assert_eq!(
            s,
            Synthesis {
                bold: true,
                oblique: true
            },
            "the face's descriptors provide neither"
        );
        let request = FontVariationRequest {
            synthesize_weight: false,
            synthesize_style: false,
            ..request
        };
        let s = resolve_variations(&AXES, 700.0, &request, &ranges, &[], &mut out);
        assert_eq!(s, Synthesis::default(), "font-synthesis: none");

        // `none`; the descriptor's settings, then the property's.
        let face = [
            FontVariation::new(b"wght", 650.0),
            FontVariation::new(b"GRAD", 1.0),
        ];
        let settings = [FontVariation::new(b"GRAD", -1.0)];
        let request = FontVariationRequest {
            optical_size: None,
            settings: &settings,
            ..Default::default()
        };
        resolve_variations(
            &AXES,
            400.0,
            &request,
            &FaceRanges::default(),
            &face,
            &mut out,
        );
        assert_eq!(value(&out, b"opsz"), Some(14.0));
        assert_eq!(value(&out, b"wght"), Some(650.0));
        assert_eq!(value(&out, b"GRAD"), Some(-1.0));

        // A static face: bold and a slant are synthesized unless its descriptors provide them.
        let request = FontVariationRequest {
            slope: 14.0,
            italic: true,
            ..Default::default()
        };
        let s = resolve_variations(&[], 700.0, &request, &FaceRanges::default(), &[], &mut out);
        assert!(out.is_empty());
        assert_eq!(
            s,
            Synthesis {
                bold: true,
                oblique: true
            }
        );
        let italic_bold = FaceRanges {
            weight: Some((700.0, 700.0)),
            slope: Some((14.0, 14.0)),
            width: None,
        };
        let s = resolve_variations(&[], 700.0, &request, &italic_bold, &[], &mut out);
        assert_eq!(s, Synthesis::default());
        // `oblique 10deg` is below the angle that synthesizes a slant.
        let request = FontVariationRequest {
            slope: 10.0,
            ..Default::default()
        };
        let s = resolve_variations(&[], 400.0, &request, &FaceRanges::default(), &[], &mut out);
        assert_eq!(s, Synthesis::default());
    }

    /// CSS Fonts 4 §5.2: `italic` sets an `ital` axis to 1, with no synthesized slant; `oblique`
    /// sets it to 0 and uses `slnt`.
    #[test]
    fn italic_uses_the_ital_axis_and_oblique_the_slnt_axis() {
        let axes = [
            FontAxis {
                tag: *b"ital",
                min: 0.0,
                default: 0.0,
                max: 1.0,
            },
            FontAxis {
                tag: *b"slnt",
                min: -15.0,
                default: 0.0,
                max: 0.0,
            },
        ];
        let mut out = Vec::new();
        let italic = FontVariationRequest {
            slope: 14.0,
            italic: true,
            ..Default::default()
        };
        let s = resolve_variations(&axes, 400.0, &italic, &FaceRanges::default(), &[], &mut out);
        assert_eq!(value(&out, b"ital"), Some(1.0));
        assert_eq!(value(&out, b"slnt"), Some(0.0));
        assert!(!s.oblique);
        let oblique = FontVariationRequest {
            italic: false,
            ..italic
        };
        let s = resolve_variations(
            &axes,
            400.0,
            &oblique,
            &FaceRanges::default(),
            &[],
            &mut out,
        );
        assert_eq!(value(&out, b"ital"), Some(0.0));
        assert_eq!(value(&out, b"slnt"), Some(-14.0));
        assert!(!s.oblique);
    }
}
