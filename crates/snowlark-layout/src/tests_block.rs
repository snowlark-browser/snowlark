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
