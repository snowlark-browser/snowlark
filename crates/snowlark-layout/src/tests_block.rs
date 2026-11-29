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
