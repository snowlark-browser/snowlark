// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Block layout against CSS 2 §8.3.1 and §10: margin collapsing with min and max heights.

use crate::style::*;
use crate::tests::*;

/// CSS 2 §10.5, css-sizing-3 §5.2: a shrink-to-fit box's definite height resolves its content's
/// percentage heights while its content widths are found, so a replaced child's percentage height
/// transfers through its ratio into them (css/css-sizing/intrinsic-percent-replaced-001).
#[test]
fn a_definite_height_resolves_percentages_in_the_shrink_to_fit_content() {
    let mut t = T::new();
    let r0 = t.root();
    let float = t.doc.block(r0, |s| {
        s.float = Float::Left;
        s.height = SizeValue::px(100.0);
    });
    let canvas = t.doc.element(float, "canvas", |s| {
        s.display = Display::INLINE;
        s.height = SizeValue::percent(100.0);
    });
    t.doc.replace(
        canvas,
        ReplacedContent::image(snowlark_paint::ImageId(1), 10.0, 10.0),
    );
    let f = t.run(800.0, 600.0);
    assert_eq!(rect(&f, canvas).height, 100.0);
    assert_eq!(rect(&f, float).width, 100.0);
}

/// CSS 2 §10.5, css-sizing-3 §5.2: a box with a fixed height inside shrink-to-fit content resolves
/// its children's percentage heights while the content widths are found, whatever its own parent's
/// height, so a replaced child's percentage height transfers through its ratio into the
/// contributions: an inline-block or a block 24 px tall holding a 50×50 image or a ratio-only image
/// at `height: 100%` contributes 24, not the natural width (or zero).
#[test]
fn a_fixed_height_resolves_percentages_in_its_contributions() {
    let mut t = T::new();
    let r0 = t.root();
    let case = |t: &mut T, display: Display, natural: NaturalSize| {
        let float = t.doc.block(r0, |s| {
            s.float = Float::Left;
            s.clear = Clear::Both;
        });
        let wrapper = t.doc.element(float, "span", |s| {
            s.display = display;
            s.height = SizeValue::px(24.0);
        });
        let img = t.doc.element(wrapper, "img", |s| {
            s.display = Display::INLINE;
            s.height = SizeValue::percent(100.0);
        });
        t.doc.replace(
            img,
            ReplacedContent::with_natural(snowlark_paint::ImageId(1), natural),
        );
        (float, img)
    };
    let sized = NaturalSize {
        width: Some(50.0),
        height: Some(50.0),
        ratio: None,
    };
    let ratio_only = NaturalSize {
        width: None,
        height: None,
        ratio: Some(1.0),
    };
    let cases = [
        case(&mut t, Display::INLINE_BLOCK, sized),
        case(&mut t, Display::BLOCK, sized),
        case(&mut t, Display::INLINE_BLOCK, ratio_only),
    ];
    let f = t.run(800.0, 600.0);
    for (i, (float, img)) in cases.into_iter().enumerate() {
        assert_eq!(rect(&f, img).height, 24.0, "case {i}");
        assert_eq!(rect(&f, float).width, 24.0, "case {i}");
    }
}

/// Quirks Mode §3.5: in quirks mode a percentage height whose containing block has an `auto`
/// height resolves against the nearest ancestor with a height, in layout and in contributions
/// (css/css-sizing/intrinsic-percent-replaced-002, -006; quirks/percentage-height-calculation). In
/// standards mode it stays `auto`.
#[test]
fn quirks_mode_passes_percentage_heights_through_auto_heights() {
    for quirks in [true, false] {
        let mut t = T::new();
        if quirks {
            t.doc
                .dom
                .set_quirks_mode(t.doc.document, snowlark_dom::QuirksMode::Quirks);
        }
        let r0 = t.root();
        let image = |t: &mut T, parent| {
            let img = t.doc.element(parent, "canvas", |s| {
                s.display = Display::INLINE;
                s.height = SizeValue::percent(100.0);
            });
            t.doc.replace(
                img,
                ReplacedContent::image(snowlark_paint::ImageId(1), 10.0, 10.0),
            );
            img
        };
        // a block's percentage height through an auto-height block
        let tall = t.doc.block(r0, |s| s.height = SizeValue::px(100.0));
        let auto = t.doc.block(tall, |_| {});
        let half = t.doc.block(auto, |s| s.height = SizeValue::percent(50.0));
        // only a percentage takes the quirk, not `stretch` or a `calc()` with a percentage
        let stretched = t.doc.block(auto, |s| s.height = SizeValue::Stretch);
        let calc = t.doc.block(auto, |s| {
            s.height = SizeValue::LengthPercentage(LengthPercentage::linear(1.0, Some(0.5)))
        });
        // a float with a height, an auto block, a replaced element (intrinsic-percent-replaced-002)
        let float = t.doc.block(r0, |s| {
            s.float = Float::Left;
            s.height = SizeValue::px(100.0);
        });
        let inner = t.doc.block(float, |_| {});
        let img = image(&mut t, inner);
        // an auto-height float in a block with a height (intrinsic-percent-replaced-006)
        let outer = t.doc.block(r0, |s| {
            s.clear = Clear::Both;
            s.height = SizeValue::px(100.0);
        });
        let auto_float = t.doc.block(outer, |s| s.float = Float::Left);
        let inner = t.doc.block(auto_float, |_| {});
        let img2 = image(&mut t, inner);
        let f = t.run(800.0, 600.0);
        let (block, side) = if quirks { (50.0, 100.0) } else { (0.0, 10.0) };
        assert_eq!(rect(&f, half).height, block, "quirks {quirks}");
        assert_eq!(rect(&f, calc).height, 0.0, "quirks {quirks}");
        assert_eq!(rect(&f, stretched).height, 0.0, "quirks {quirks}");
        assert_eq!(rect(&f, img).height, side, "quirks {quirks}");
        assert_eq!(rect(&f, float).width, side, "quirks {quirks}");
        assert_eq!(rect(&f, img2).height, side, "quirks {quirks}");
        assert_eq!(rect(&f, auto_float).width, side, "quirks {quirks}");
    }
}

/// Quirks Mode §3.6, §3.7: in quirks mode an auto-height root fills the viewport less its margins,
/// and the body the root's content box less its margins, as they collapse with its content's
/// (quirks/html-fills-viewport-quirk, body-fills-html-quirk); not a floated body, nor in standards
/// mode.
#[test]
fn quirks_mode_html_fills_the_viewport_and_body_the_html() {
    let margins = |s: &mut crate::testing::TestStyle, m: [f32; 4]| {
        for (i, v) in m.into_iter().enumerate() {
            s.margin[i] = LengthPercentageAuto::px(v);
        }
    };
    // (root margins, root height, body margins, body float, child margins) -> (root, body heights)
    let case = |quirks: bool, root_h: Option<f32>, body_m: [f32; 4], float: bool, child_m: f32| {
        let mut t = T::new();
        if quirks {
            t.doc
                .dom
                .set_quirks_mode(t.doc.document, snowlark_dom::QuirksMode::Quirks);
        }
        let r0 = t.root();
        t.doc.restyle(r0, |s| {
            margins(s, [10.0, 11.0, 12.0, 14.0]);
            s.padding[0] = LengthPercentage::px(3.0);
            s.padding[2] = LengthPercentage::px(5.0);
            if let Some(h) = root_h {
                s.height = SizeValue::px(h);
            }
        });
        let body = t.doc.element(r0, "body", |s| {
            s.display = Display::BLOCK;
            margins(s, body_m);
            if float {
                s.float = Float::Left;
            }
        });
        t.doc.block(body, |s| {
            s.height = SizeValue::px(100.0);
            s.margin[0] = LengthPercentageAuto::px(child_m);
            s.margin[2] = LengthPercentageAuto::px(child_m);
        });
        let f = t.run(800.0, 600.0);
        (rect(&f, r0).height, rect(&f, body).height)
    };
    // the root: 600 less its margins (22); the body (no margins): its content box (578 - 8)
    assert_eq!(case(true, None, [0.0; 4], false, 0.0), (578.0, 570.0));
    // the body in a 200 px root: 200 less its margins
    let m = [10.0, 11.0, 12.0, 14.0];
    assert_eq!(case(true, Some(200.0), m, false, 0.0).1, 178.0);
    // margins collapsed with the content's: 200 less 16 and 20
    let m = [8.0, 8.0, 20.0, 8.0];
    assert_eq!(case(true, Some(200.0), m, false, 16.0).1, 164.0);
    // a floated body, and standards mode: the content's height
    assert_eq!(case(true, Some(200.0), [0.0; 4], true, 0.0).1, 100.0);
    assert_eq!(case(false, None, [0.0; 4], false, 0.0), (108.0, 100.0));
}

/// Quirks Mode §3.7: a flex or grid body fills the html less its margins as a block body does
/// (css-flexbox/flexbox_quirks_body), and still grows to content taller than that.
#[test]
fn quirks_mode_flex_and_grid_bodies_fill_the_html() {
    let case = |display: Display, child_h: f32| {
        let mut t = T::new();
        t.doc
            .dom
            .set_quirks_mode(t.doc.document, snowlark_dom::QuirksMode::Quirks);
        let r0 = t.root();
        let body = t.doc.element(r0, "body", |s| {
            s.display = display;
            s.margin[0] = LengthPercentageAuto::px(10.0);
            s.margin[2] = LengthPercentageAuto::px(20.0);
            s.padding[0] = LengthPercentage::px(5.0);
        });
        t.doc.block(body, |s| s.height = SizeValue::px(child_h));
        let f = t.run(800.0, 600.0);
        rect(&f, body).height
    };
    assert_eq!(case(Display::FLEX, 100.0), 570.0);
    assert_eq!(case(Display::GRID, 100.0), 570.0);
    assert_eq!(case(Display::FLEX, 900.0), 905.0);
}

/// §8.3.1: the last child's bottom margin collapses through its parent only while the parent's
/// used height is its auto height. A `min-height` above the content or a `max-height` below it
/// drops the margin; a `min-height` below the content leaves the collapsing as it is
/// (css/CSS2/normal-flow/margin-collapse-min-height-001, -003, max-height-separates-margin).
#[test]
fn a_last_childs_bottom_margin_collapses_through_only_at_the_auto_height() {
    let mut t = T::new();
    let r0 = t.root();
    let parent = |t: &mut T, f: &dyn Fn(&mut crate::testing::TestStyle)| {
        let p = t.doc.block(r0, |s| f(s));
        t.doc.block(p, |s| {
            s.height = SizeValue::px(30.0);
            s.margin[2] = LengthPercentageAuto::px(50.0);
        });
        let next = t.doc.block(r0, |s| s.height = SizeValue::px(10.0));
        (p, next)
    };
    // (60: above the content's 30, below the content with the margin)
    let (raised, after_raised) = parent(&mut t, &|s| s.min_height = SizeValue::px(60.0));
    let (kept, after_kept) = parent(&mut t, &|s| s.min_height = SizeValue::px(5.0));
    let (lowered, after_lowered) = parent(&mut t, &|s| {
        s.max_height = MaxSizeValue::LengthPercentage(LengthPercentage::px(20.0))
    });
    let f = t.run(800.0, 600.0);
    let gap = |a, b| rect(&f, b).y - (rect(&f, a).y + rect(&f, a).height);
    assert_eq!(rect(&f, raised).height, 60.0);
    assert_eq!(gap(raised, after_raised), 0.0);
    assert_eq!(rect(&f, kept).height, 30.0);
    assert_eq!(gap(kept, after_kept), 50.0);
    assert_eq!(rect(&f, lowered).height, 20.0);
    assert_eq!(gap(lowered, after_lowered), 0.0);
}
