// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! `aspect-ratio` on non-replaced block containers (css-sizing-4 §5): sizes through the ratio,
//! the box it applies to, the automatic minimum size, size transfers and intrinsic contributions.

use crate::style::*;
use crate::tests::*;

fn ratio(r: f32) -> AspectRatio {
    AspectRatio {
        auto: false,
        ratio: Some(r),
    }
}

/// §5.1: a block with a definite height and an automatic width takes its width through the ratio,
/// not the stretch-fit width (block-aspect-ratio-002, -016).
#[test]
fn a_definite_height_gives_an_auto_width_through_the_ratio() {
    let mut t = T::new();
    let r0 = t.root();
    let a = t.doc.block(r0, |s| {
        s.height = SizeValue::px(100.0);
        s.aspect_ratio = ratio(1.0);
    });
    let b = t.doc.block(r0, |s| {
        s.height = SizeValue::px(100.0);
        s.aspect_ratio = ratio(1.0);
    });
    t.doc.block(b, |s| s.width = SizeValue::px(50.0));
    let f = t.run(800.0, 600.0);
    assert_eq!(rect(&f, a).width, 100.0);
    assert_eq!(rect(&f, b).width, 100.0);
}

/// §5.1: the ratio sizes the box `box-sizing` names, but `auto && <ratio>` always the content box
/// (block-aspect-ratio-004 to -007).
#[test]
fn the_ratio_applies_to_the_box_sizing_box() {
    let mut t = T::new();
    let r0 = t.root();
    let border_box = t.doc.block(r0, |s| {
        s.width = SizeValue::px(100.0);
        s.aspect_ratio = ratio(2.0);
        s.box_sizing = BoxSizing::BorderBox;
        s.padding[3] = LengthPercentage::px(50.0);
    });
    let auto = t.doc.block(r0, |s| {
        s.width = SizeValue::px(100.0);
        s.aspect_ratio = AspectRatio {
            auto: true,
            ratio: Some(1.0),
        };
        s.box_sizing = BoxSizing::BorderBox;
        s.padding[3] = LengthPercentage::px(50.0);
    });
    let content_box = t.doc.block(r0, |s| {
        s.width = SizeValue::px(50.0);
        s.aspect_ratio = ratio(1.0);
        s.padding[3] = LengthPercentage::px(50.0);
    });
    let from_height = t.doc.block(r0, |s| {
        s.height = SizeValue::px(25.0);
        s.aspect_ratio = ratio(4.0);
        s.padding[0] = LengthPercentage::px(25.0);
    });
    let f = t.run(800.0, 600.0);
    assert_eq!(rect(&f, border_box).height, 50.0);
    assert_eq!(rect(&f, auto).height, 50.0);
    assert_eq!(rect(&f, content_box).height, 50.0);
    assert_eq!(rect(&f, from_height).width, 100.0);
}

/// §5.1.1: a size from the ratio grows to the content's min-content size, unless the box scrolls
/// (block-aspect-ratio-009, -015, -018).
#[test]
fn a_size_from_the_ratio_has_an_automatic_minimum_of_its_content() {
    let mut t = T::new();
    let r0 = t.root();
    let tall = t.doc.block(r0, |s| {
        s.width = SizeValue::px(100.0);
        s.aspect_ratio = ratio(2.0);
    });
    t.doc.block(tall, |s| s.height = SizeValue::px(100.0));
    let wide = t.doc.block(r0, |s| {
        s.height = SizeValue::px(100.0);
        s.aspect_ratio = ratio(0.5);
    });
    t.doc.block(wide, |s| s.width = SizeValue::px(100.0));
    let scrolls = t.doc.block(r0, |s| {
        s.height = SizeValue::px(100.0);
        s.aspect_ratio = ratio(0.5);
        s.overflow_x = Overflow::Hidden;
        s.overflow_y = Overflow::Hidden;
    });
    t.doc.block(scrolls, |s| s.width = SizeValue::px(100.0));
    let f = t.run(800.0, 600.0);
    assert_eq!(rect(&f, tall).height, 100.0);
    assert_eq!(rect(&f, wide).width, 100.0);
    assert_eq!(rect(&f, scrolls).width, 50.0);
}

/// §5.2.2: `min-height` and `max-height` transfer through the ratio into the automatic width's
/// bounds, under the box's own `min-width` (block-aspect-ratio-020, -023).
#[test]
fn min_and_max_height_transfer_to_the_width() {
    let mut t = T::new();
    let r0 = t.root();
    let outer = t.doc.block(r0, |s| s.height = SizeValue::px(100.0));
    let pct = t.doc.block(outer, |s| {
        s.aspect_ratio = ratio(1.0);
        s.max_height = MaxSizeValue::LengthPercentage(LengthPercentage::percent(100.0));
    });
    let own_min = t.doc.block(r0, |s| {
        s.aspect_ratio = ratio(1.0);
        s.max_height = MaxSizeValue::LengthPercentage(LengthPercentage::px(40.0));
        s.min_width = SizeValue::px(100.0);
    });
    let f = t.run(800.0, 600.0);
    assert_eq!(rect(&f, pct).width, 100.0);
    assert_eq!(rect(&f, pct).height, 100.0);
    assert_eq!(rect(&f, own_min).width, 100.0);
}

/// §5.1 for an absolutely positioned box: an automatic height follows the ratio rather than
/// stretching between the insets, a height that is not automatic gives an automatic width rather
/// than the inset-stretched one, and `max-height` transfers into the width's bounds
/// (aspect-ratio/abspos-003, -005, -006, -008, -021).
#[test]
fn an_absolutely_positioned_box_sizes_through_the_ratio() {
    let mut t = T::new();
    let r0 = t.root();
    let zero = LengthPercentageAuto::px(0.0);
    let cb = |t: &mut T, w: f32, h: f32| {
        t.doc.block(r0, |s| {
            s.width = SizeValue::px(w);
            s.height = SizeValue::px(h);
            s.position = Position::Relative;
        })
    };
    let abs = |t: &mut T, cb, f: &dyn Fn(&mut crate::testing::TestStyle)| {
        t.doc.block(cb, |s| {
            s.position = Position::Absolute;
            s.aspect_ratio = ratio(1.0);
            f(s)
        })
    };
    let all = |s: &mut crate::testing::TestStyle| s.inset = [zero; 4];
    let c = cb(&mut t, 100.0, 500.0);
    let both_auto = abs(&mut t, c, &all);
    let c = cb(&mut t, 100.0, 500.0);
    let width = abs(&mut t, c, &|s| {
        all(s);
        s.width = SizeValue::px(100.0);
    });
    let c = cb(&mut t, 500.0, 100.0);
    let height = abs(&mut t, c, &|s| {
        all(s);
        s.height = SizeValue::px(100.0);
    });
    let c = cb(&mut t, 200.0, 300.0);
    let capped = abs(&mut t, c, &|s| {
        all(s);
        s.max_height = MaxSizeValue::LengthPercentage(LengthPercentage::px(100.0));
    });
    // (only the block axis stretches: the width follows the ratio, abspos-004)
    let c = cb(&mut t, 300.0, 100.0);
    let block_only = abs(&mut t, c, &|s| {
        s.inset[0] = zero;
        s.inset[2] = zero;
        s.inset[3] = zero;
    });
    // (an explicit `stretch` stretches its axis whatever the ratio, css-align/abspos/
    // stretch-intrinsic-size-*)
    let c = cb(&mut t, 100.0, 300.0);
    let explicit = abs(&mut t, c, &|s| {
        all(s);
        s.justify_self = Align::Stretch;
        s.align_self = Align::Stretch;
    });
    let c = cb(&mut t, 300.0, 100.0);
    let explicit_block = abs(&mut t, c, &|s| {
        all(s);
        s.align_self = Align::Stretch;
        s.justify_self = Align::Start;
    });
    let f = t.run(800.0, 2000.0);
    for id in [both_auto, width, height, capped, block_only, explicit_block] {
        assert_eq!(
            (rect(&f, id).width, rect(&f, id).height),
            (100.0, 100.0),
            "{id:?}"
        );
    }
    assert_eq!(
        (rect(&f, explicit).width, rect(&f, explicit).height),
        (100.0, 300.0)
    );
}

/// §5.1: a definite height gives the box's min- and max-content contributions through the ratio,
/// whatever its parent's height (aspect-ratio/intrinsic-size-001).
#[test]
fn a_definite_height_gives_the_intrinsic_contribution_through_the_ratio() {
    let mut t = T::new();
    let r0 = t.root();
    let outer = t.doc.block(r0, |s| {
        s.width = SizeValue::MinContent;
    });
    t.doc.block(outer, |s| {
        s.height = SizeValue::px(100.0);
        s.aspect_ratio = ratio(1.0);
    });
    // (a percentage width is cyclic here: the ratio gives the contribution, with its automatic
    // minimum, block-aspect-ratio-057)
    let fit = t.doc.block(r0, |s| s.width = SizeValue::FitContent(None));
    let pct = t.doc.block(fit, |s| {
        s.width = SizeValue::percent(100.0);
        s.height = SizeValue::px(100.0);
        s.aspect_ratio = ratio(0.5);
    });
    t.doc.block(pct, |s| s.width = SizeValue::px(100.0));
    let f = t.run(800.0, 600.0);
    assert_eq!(rect(&f, outer).width, 100.0);
    assert_eq!(rect(&f, fit).width, 100.0);
    assert_eq!(rect(&f, pct).width, 100.0);
}
