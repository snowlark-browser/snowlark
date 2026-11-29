// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Canvas colours (HTML §4.12.5.1.6 `fillStyle`/`strokeStyle`, §4.12.5.1.7 `addColorStop`,
//! §4.12.5.1.14 `shadowColor`): a string is parsed as a CSS `<color>` (CSS Color 4 and 5, through
//! the style system's own parser) and serialized back by HTML's "serialization of a color".
//!
//! `currentcolor` takes the canvas element's computed `color` when the value is set; with no
//! element (an `OffscreenCanvas`, a gradient's colour stop) it is opaque black. Values that need an
//! element's style to compute (system colours and `light-dark()`, which follow its `color-scheme`;
//! font-relative lengths in a colour's math) take the element's; with no element, system colours
//! and `light-dark()` take the light colour scheme and font-relative math does not parse.
//!
//! The canvas is sRGB: a colour of another space is drawn as its sRGB value clamped to the sRGB
//! gamut, and serialized as CSS serializes it (`lab(...)`, `color(srgb ...)`).

use resvg::tiny_skia;
use style::color::{AbsoluteColor, ColorSpace};
use style::context::{QuirksMode, TreeCountingCaches};
use style::device::Device;
use style::dom::DummyElementContext;
use style::parser::{Parse, ParserContext};
use style::properties::{ComputedValues, StyleBuilder};
use style::rule_cache::RuleCacheConditions;
use style::rule_tree::RuleCascadeFlags;
use style::stylesheets::container_rule::ContainerSizeQuery;
use style::stylesheets::{CssRuleType, Origin, UrlExtraData};
use style::values::computed::{Color as ComputedColor, Context};
use style::values::specified::Color as SpecifiedColor;
use style_traits::{ParsingMode, ToCss};

/// A parsed canvas colour.
#[derive(Clone, Debug, PartialEq)]
pub struct CanvasColor {
    /// What is drawn: the colour in sRGB, clamped to its gamut.
    pub rgba: tiny_skia::Color,
    /// For a colour that is not in the legacy sRGB syntax (`lab()`, `color()`, `color-mix()`, a
    /// relative colour), its CSS serialization; `None`: the canvas form of `rgba`.
    pub css: Option<Box<str>>,
}

impl CanvasColor {
    /// HTML "serialization of a color": `#rrggbb` for an opaque sRGB colour, `rgba(r, g, b, a)`
    /// for one with alpha, CSS's serialization for a colour of another syntax.
    pub fn serialize(&self) -> String {
        match &self.css {
            Some(css) => css.to_string(),
            None => serialize_color(self.rgba),
        }
    }

    fn legacy(rgba: tiny_skia::Color) -> Self {
        CanvasColor { rgba, css: None }
    }
}

/// What parsing a colour without an element gave.
#[derive(Clone, Debug, PartialEq)]
pub enum ParsedColor {
    Color(CanvasColor),
    /// Not a `<color>`.
    Invalid,
    /// A `<color>` whose value depends on the element: `currentcolor`, a system colour,
    /// `light-dark()`, font-relative math. [`color_for_element`] or [`color_without_element`]
    /// computes it.
    NeedsElement,
}

/// CSS colour syntax for `fillStyle`, `strokeStyle`, `shadowColor`, `addColorStop`, with no
/// element ([`color_without_element`]).
pub fn parse_color(text: &str) -> Option<tiny_skia::Color> {
    color_without_element(text).map(|c| c.rgba)
}

/// A canvas colour as far as it is known without an element: the common forms scripts set
/// thousands of times (`#rrggbb`, `rgb(r, g, b)`, ...) without the style system's parser.
pub fn parse_canvas_color(text: &str) -> ParsedColor {
    let t = trim(text);
    if let Some(c) = super::fast_color(t) {
        return ParsedColor::Color(CanvasColor::legacy(c));
    }
    parse_css(t)
}

/// [`parse_canvas_color`] without its fast path: the style system's parse of `t`.
pub(super) fn parse_css(t: &str) -> ParsedColor {
    let Some(specified) = parse_specified(t) else {
        return ParsedColor::Invalid;
    };
    match specified.to_computed_color(None) {
        Ok(ComputedColor::Absolute(a)) => ParsedColor::Color(from_absolute(&a)),
        _ => ParsedColor::NeedsElement,
    }
}

/// A canvas colour with no element (HTML: an `OffscreenCanvas`, a gradient's colour stop):
/// `currentcolor` is opaque black.
pub fn color_without_element(text: &str) -> Option<CanvasColor> {
    match parse_canvas_color(text) {
        ParsedColor::Color(c) => Some(c),
        ParsedColor::Invalid => None,
        ParsedColor::NeedsElement => {
            let specified = parse_specified(trim(text))?;
            if let Ok(computed) = specified.to_computed_color(None) {
                return Some(from_absolute(
                    &computed.resolve_to_absolute(&AbsoluteColor::BLACK),
                ));
            }
            // A system colour or `light-dark()` takes the light colour scheme; font-relative math
            // has no font to resolve against and does not parse.
            if !matches!(
                specified,
                SpecifiedColor::System(_) | SpecifiedColor::LightDark(_)
            ) {
                return None;
            }
            thread_local! {
                static DEVICE: Device = snowlark_style::standalone_device();
            }
            DEVICE.with(|device| compute_for(&specified, device, QuirksMode::NoQuirks, None))
        }
    }
}

/// A canvas colour computed for a canvas element whose computed style is `values` (`None`: an
/// element not in a document, whose `currentcolor` is opaque black and whose other values compute
/// as for the initial style), on the document's `device`.
pub fn color_for_element(
    text: &str,
    device: &Device,
    quirks: QuirksMode,
    values: Option<&ComputedValues>,
) -> Option<CanvasColor> {
    compute_for(&parse_specified(trim(text))?, device, quirks, values)
}

fn compute_for(
    specified: &SpecifiedColor,
    device: &Device,
    quirks: QuirksMode,
    values: Option<&ComputedValues>,
) -> Option<CanvasColor> {
    let mut conditions = RuleCacheConditions::default();
    let mut caches = TreeCountingCaches::default();
    // (computed as for a property of the element: it inherits the element's font size and
    // `color-scheme`)
    let builder = StyleBuilder::for_inheritance(
        device,
        None,
        Some(values.unwrap_or(device.default_computed_values())),
        None,
    );
    let cx = Context::new(
        builder,
        quirks,
        &mut conditions,
        ContainerSizeQuery::none(),
        RuleCascadeFlags::empty(),
        &DummyElementContext,
        &mut caches,
    );
    let computed = specified.to_computed_color(Some(&cx)).ok()?;
    let current = values.map_or(AbsoluteColor::BLACK, |v| v.get_inherited_text().color);
    Some(from_absolute(&computed.resolve_to_absolute(&current)))
}

/// CSS's whitespace around a component value.
fn trim(text: &str) -> &str {
    text.trim_matches(|c| matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c'))
}

fn parse_specified(text: &str) -> Option<SpecifiedColor> {
    thread_local! {
        static BLANK: UrlExtraData = UrlExtraData::from(
            snowlark_net::Url::parse("about:blank").expect("a valid URL"),
        );
    }
    BLANK.with(|url| {
        let context = ParserContext::new(
            Origin::Author,
            url,
            Some(CssRuleType::Style),
            ParsingMode::DEFAULT,
            QuirksMode::NoQuirks,
            Default::default(),
            None,
            None,
            Default::default(),
        );
        let mut parser = cssparser::Parser::new(text);
        parser
            .parse_entirely(|p| SpecifiedColor::parse(&context, p))
            .ok()
    })
}

/// The canvas colour of a computed colour: a legacy sRGB colour (`rgb()`, `hsl()`, `hwb()`, a
/// named or hex colour) with 8-bit channels, as the canvas stores it; any other converted to sRGB
/// and clamped, and serialized as CSS serializes its computed value.
fn from_absolute(a: &AbsoluteColor) -> CanvasColor {
    if a.is_legacy_syntax() {
        let [r, g, b, alpha] = *a.into_srgb_legacy().raw_components();
        let byte = |v: f32| (unit(v) * 255.0).round() as u8;
        return CanvasColor::legacy(tiny_skia::Color::from_rgba8(
            byte(r),
            byte(g),
            byte(b),
            byte(alpha),
        ));
    }
    let [r, g, b, alpha] = *a.to_color_space(ColorSpace::Srgb).raw_components();
    let rgba = tiny_skia::Color::from_rgba(unit(r), unit(g), unit(b), unit(alpha))
        .expect("components in 0..=1");
    CanvasColor {
        rgba,
        css: Some(a.to_css_string().into()),
    }
}

/// A component clamped to 0..=1 (a missing `none` component is 0).
fn unit(v: f32) -> f32 {
    if v.is_nan() {
        0.0
    } else {
        v.clamp(0.0, 1.0)
    }
}

/// HTML "serialization of a color" of an sRGB colour: `#rrggbb` when opaque, else
/// `rgba(r, g, b, a)` with the alpha as CSSOM writes an `<alphavalue>` (two decimals when they
/// give the same 8-bit alpha, else three).
pub fn serialize_color(c: tiny_skia::Color) -> String {
    let c8 = c.to_color_u8();
    if c8.alpha() == 255 {
        return format!("#{:02x}{:02x}{:02x}", c8.red(), c8.green(), c8.blue());
    }
    let a = f32::from(c8.alpha()) / 255.0;
    let two = (a * 100.0).round() / 100.0;
    let a = if (two * 255.0).round() as u8 == c8.alpha() {
        two
    } else {
        (a * 1000.0).round() / 1000.0
    };
    format!("rgba({}, {}, {}, {a})", c8.red(), c8.green(), c8.blue())
}
