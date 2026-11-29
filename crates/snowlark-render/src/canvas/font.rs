// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The canvas `font` (HTML §4.12.5.1.5 "Text styles"): a value is parsed as the CSS `font`
//! shorthand (through the style system's own parser: CSS-wide keywords and `var()` refuse it),
//! computed as for a child of the canvas element (relative sizes and `bolder`/`lighter` against
//! its computed font; with no element, against `10px sans-serif`), and read back as the
//! serialization of that font with no line height and the size in CSS pixels.

use style::context::{QuirksMode, TreeCountingCaches};
use style::device::Device;
use style::dom::DummyElementContext;
use style::parser::ParserContext;
use style::properties::longhands::font_variant_caps::SpecifiedValue as VariantCaps;
use style::properties::shorthands::font as shorthand;
use style::properties::{ComputedValues, StyleBuilder};
use style::rule_cache::RuleCacheConditions;
use style::rule_tree::RuleCascadeFlags;
use style::servo_arc::Arc;
use style::stylesheets::container_rule::ContainerSizeQuery;
use style::stylesheets::{CssRuleType, Origin, UrlExtraData};
use style::values::computed::font::{
    FontFamilyNameSyntax, FontStyle as ComputedStyle, SingleFontFamily,
};
use style::values::computed::{Context, ToComputedValue};
use style_traits::{ParsingMode, ToCss};

use super::{FamilyName, FontSpec};
use snowlark_paint::FontStyle;

/// A canvas font: what text is shaped with, and how `font` reads back.
#[derive(Clone, Debug, PartialEq)]
pub struct CanvasFont {
    pub spec: FontSpec,
    pub css: String,
}

impl Default for CanvasFont {
    /// `10px sans-serif`.
    fn default() -> Self {
        CanvasFont {
            spec: FontSpec {
                families: vec![FamilyName::Generic("sans-serif".into())],
                weight: 400,
                style: FontStyle::Normal,
                stretch: 100.0,
                size: 10.0,
                small_caps: false,
            },
            css: "10px sans-serif".into(),
        }
    }
}

/// The canvas font `text` gives for a canvas element whose computed style is `values` (`None`: no
/// element in a document, or an `OffscreenCanvas`: relative values against `10px sans-serif`), on
/// the document's `device`. `None` when `text` is not a CSS `font` value.
pub fn font_for_element(
    text: &str,
    device: &Device,
    quirks: QuirksMode,
    values: Option<&ComputedValues>,
) -> Option<CanvasFont> {
    let longhands = parse(text, values.is_some())?;
    Some(match values {
        Some(v) => compute(&longhands, device, quirks, v),
        None => compute(&longhands, device, quirks, &default_parent(device)),
    })
}

/// [`font_for_element`] with no element, on a device of the initial style.
pub fn font_without_element(text: &str) -> Option<CanvasFont> {
    thread_local! {
        static DEVICE: Device = snowlark_style::standalone_device();
    }
    thread_local! {
        static PARENT: Arc<ComputedValues> = DEVICE.with(default_parent);
    }
    let longhands = parse(text, false)?;
    DEVICE.with(|device| {
        PARENT.with(|parent| Some(compute(&longhands, device, QuirksMode::NoQuirks, parent)))
    })
}

/// `letterSpacing` and `wordSpacing` (HTML "Text styles"): a CSS `<length>` (no percentage),
/// serialized; `None` for anything else.
pub fn parse_spacing(text: &str) -> Option<String> {
    use style::parser::Parse;
    use style::values::specified::Length;
    with_parser_context(true, |context| {
        let mut parser = cssparser::Parser::new(text);
        parser
            .parse_entirely(|p| Length::parse(context, p))
            .ok()
            .map(|l| l.to_css_string())
    })
}

/// A parser context for a value of an element (`element`), or of none: there the style system
/// refuses what would ask an element about itself (`sibling-index()`, `sibling-count()`), as in
/// an `@page` rule.
fn with_parser_context<R>(element: bool, f: impl FnOnce(&ParserContext) -> R) -> R {
    thread_local! {
        static BLANK: UrlExtraData = UrlExtraData::from(
            snowlark_net::Url::parse("about:blank").expect("a valid URL"),
        );
    }
    BLANK.with(|url| {
        let context = ParserContext::new(
            Origin::Author,
            url,
            Some(if element {
                CssRuleType::Style
            } else {
                CssRuleType::Page
            }),
            ParsingMode::DEFAULT,
            QuirksMode::NoQuirks,
            Default::default(),
            None,
            None,
            Default::default(),
        );
        f(&context)
    })
}

fn parse(text: &str, element: bool) -> Option<shorthand::Longhands> {
    with_parser_context(element, |context| {
        let mut parser = cssparser::Parser::new(text);
        parser
            .parse_entirely(|p| shorthand::parse_value(context, p))
            .ok()
    })
}

/// The style a canvas font with no element inherits from: the initial style with `10px
/// sans-serif`.
fn default_parent(device: &Device) -> Arc<ComputedValues> {
    let ten = parse("10px sans-serif", false).expect("a font");
    with_context(device, QuirksMode::NoQuirks, None, |cx| {
        let size = ten.font_size.to_computed_value(cx);
        let family = ten.font_family.to_computed_value(cx);
        let mut builder = StyleBuilder::for_inheritance(device, None, None, None);
        builder.set_font_size(size);
        builder.set_font_family(family);
        builder.build()
    })
}

fn with_context<R>(
    device: &Device,
    quirks: QuirksMode,
    parent: Option<&ComputedValues>,
    f: impl FnOnce(&Context) -> R,
) -> R {
    let mut conditions = RuleCacheConditions::default();
    let mut caches = TreeCountingCaches::default();
    let builder = StyleBuilder::for_inheritance(device, None, parent, None);
    let cx = Context::new(
        builder,
        quirks,
        &mut conditions,
        ContainerSizeQuery::none(),
        RuleCascadeFlags::empty(),
        // (computed as for a child of the canvas element: the tree-counting functions get the
        // style system's answer for no element)
        &DummyElementContext,
        &mut caches,
    );
    f(&cx)
}

fn compute(
    l: &shorthand::Longhands,
    device: &Device,
    quirks: QuirksMode,
    parent: &ComputedValues,
) -> CanvasFont {
    with_context(device, quirks, Some(parent), |cx| {
        let size = l.font_size.to_computed_value(cx).computed_size().px();
        let weight = l.font_weight.to_computed_value(cx).value();
        let style = l.font_style.to_computed_value(cx);
        let stretch = l.font_width.to_computed_value(cx).to_percentage().0 * 100.0;
        let family = l.font_family.to_computed_value(cx);
        let small_caps = l.font_variant_caps == VariantCaps::SmallCaps;
        // The serialization: the shorthand's parts that are not their initial value, then the
        // size in px (no line height) and the families.
        let mut css = String::new();
        let mut part = |s: &str| {
            css.push_str(s);
            css.push(' ');
        };
        let slant = if style == ComputedStyle::NORMAL {
            None
        } else if style == ComputedStyle::ITALIC {
            part("italic");
            Some(FontStyle::Italic)
        } else {
            let degrees = style.oblique_degrees();
            if degrees == f32::from(ComputedStyle::DEFAULT_OBLIQUE_DEGREES) {
                part("oblique");
            } else {
                part(&format!("oblique {degrees}deg"));
            }
            Some(FontStyle::Oblique)
        };
        if small_caps {
            part("small-caps");
        }
        if weight == 700.0 {
            part("bold");
        } else if weight != 400.0 {
            part(&weight.to_string());
        }
        if let Some(name) = width_keyword(stretch) {
            part(name);
        }
        css.push_str(&format!("{size}px "));
        css.push_str(&family.to_css_string());
        let families = family
            .families
            .iter()
            .map(|f| match f {
                SingleFontFamily::Generic(g) => FamilyName::Generic(g.to_css_string()),
                // (CSS Fonts 4 §4.2: an unquoted generic keyword the style system keeps as a
                // name, `math` or `ui-monospace`, is still the generic family)
                SingleFontFamily::FamilyName(n)
                    if n.syntax == FontFamilyNameSyntax::Identifiers
                        && super::is_generic_keyword(n.name.as_ref()) =>
                {
                    FamilyName::Generic(n.name.to_string().to_ascii_lowercase())
                }
                SingleFontFamily::FamilyName(n) => FamilyName::Named(n.name.to_string()),
            })
            .collect();
        CanvasFont {
            spec: FontSpec {
                families,
                weight: weight.round().clamp(1.0, 1000.0) as u16,
                style: slant.unwrap_or(FontStyle::Normal),
                stretch,
                size,
                small_caps,
            },
            css,
        }
    })
}

/// The `font-stretch` keyword of a percentage other than `normal`'s 100%.
pub(super) fn width_keyword(percent: f32) -> Option<&'static str> {
    const KEYWORDS: [(f32, &str); 8] = [
        (50.0, "ultra-condensed"),
        (62.5, "extra-condensed"),
        (75.0, "condensed"),
        (87.5, "semi-condensed"),
        (112.5, "semi-expanded"),
        (125.0, "expanded"),
        (150.0, "extra-expanded"),
        (200.0, "ultra-expanded"),
    ];
    KEYWORDS
        .iter()
        .find(|(p, _)| *p == percent)
        .map(|(_, name)| *name)
}
