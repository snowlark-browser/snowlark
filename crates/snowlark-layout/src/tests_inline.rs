// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Inline layout tests: line box heights, font metric rounding, quirks mode, phantom lines, baselines.
//! The cases mirror what Chrome measures for the same markup (noted per case), on Ahem (ascent 0.8em,
//! descent 0.2em, no line gap).

use snowlark_dom::{NodeId, QuirksMode};
use snowlark_paint::FontMetrics;

use crate::inline::line_metrics;
use crate::style::*;
use crate::tests::*;

/// A block with `line-height: 50px` in a quirks-mode (or standards-mode) document, filled by `f`;
/// returns the block's height.
fn quirks_block(quirks: bool, f: impl FnOnce(&mut T, NodeId)) -> f32 {
    let mut t = T::new();
    if quirks {
        t.doc
            .dom
            .set_quirks_mode(t.doc.document, QuirksMode::Quirks);
    }
    let r0 = t.root();
    let p = t
        .doc
        .block(r0, |s| s.line_height = LineHeight::Length(50.0));
    f(&mut t, p);
    let fr = t.run(400.0, 400.0);
    rect(&fr, p).height
}

fn lh(s: &mut crate::testing::TestStyle, px: f32) {
    s.line_height = LineHeight::Length(px);
}

#[test]
fn metrics_round_to_whole_pixels() {
    // Times New Roman at 16px: ascent 14.26, descent 3.46, line gap 0.67 → 14, 3, 1 (a normal line
    // is 18px with the baseline at 14, as Chrome lays it out).
    let m = line_metrics(FontMetrics {
        ascent: 14.26,
        descent: 3.456,
        line_gap: 0.67,
        ..Default::default()
    });
    assert_eq!((m.ascent, m.descent, m.line_gap), (14.0, 3.0, 1.0));
    let m = line_metrics(FontMetrics {
        ascent: 10.5,
        descent: 2.49,
        line_gap: 0.0,
        ..Default::default()
    });
    assert_eq!((m.ascent, m.descent), (11.0, 2.0));
}

#[test]
fn ahem_13px_line_is_whole_pixels() {
    // Ahem 13px: ascent 10.4 → 10, descent 2.6 → 3; `normal` line-height 13; the text's content area
    // is 13px with its baseline 10px down.
    let mut t = T::new();
    let r0 = t.root();
    let p = t.doc.block(r0, |s| {
        s.font_size = 13.0;
        s.line_height = LineHeight::Normal;
    });
    let a = t.doc.text(p, "x");
    let span = t.doc.span(p, |_| {});
    t.doc.text(span, "y");
    let f = t.run(400.0, 400.0);
    assert_eq!(rect(&f, p).height, 13.0);
    assert_eq!(texts(&f, a)[0], r(0.0, 0.0, 13.0, 13.0));
    assert_eq!(rect(&f, span), r(13.0, 0.0, 13.0, 13.0));
}

#[test]
fn half_leading_above_is_floored() {
    // Ahem 10px (A+D = 10) with line-height 15px: 2.5px of half-leading becomes 2 above, 3 below.
    let mut t = T::new();
    let r0 = t.root();
    let p = t.doc.block(r0, |s| lh(s, 15.0));
    let a = t.doc.text(p, "x");
    let f = t.run(400.0, 400.0);
    assert_eq!(texts(&f, a)[0], r(0.0, 2.0, 10.0, 10.0));
    assert_eq!(rect(&f, p).height, 15.0);
}

#[test]
fn quirks_line_height_from_text_boxes_only() {
    // Quirks Mode §3.3/§3.4: the block's own strut and empty inline boxes don't count.
    // <div lh50><span lh20>X</span></div>: 20 (standards: 50)
    let case = |t: &mut T, p: NodeId| {
        let s = t.doc.span(p, |s| lh(s, 20.0));
        t.doc.text(s, "X");
    };
    assert_eq!(quirks_block(true, case), 20.0);
    assert_eq!(quirks_block(false, case), 50.0);
    // Text directly in the block: its strut counts.
    assert_eq!(
        quirks_block(true, |t, p| {
            t.doc.text(p, "Y");
            let s = t.doc.span(p, |s| lh(s, 20.0));
            t.doc.text(s, "X");
        }),
        50.0
    );
    // An empty span: nothing.
    assert_eq!(
        quirks_block(true, |t, p| {
            t.doc.span(p, |_| {});
            let s = t.doc.span(p, |s| lh(s, 20.0));
            t.doc.text(s, "X");
        }),
        20.0
    );
    // An empty span with inline-axis padding counts (Chrome: 100 with padding-left, 20 with
    // padding-top only)...
    assert_eq!(
        quirks_block(true, |t, p| {
            t.doc.span(p, |s| s.padding[3] = LengthPercentage::px(1.0));
            let s = t.doc.span(p, |s| lh(s, 20.0));
            t.doc.text(s, "X");
        }),
        50.0
    );
    // ...block-axis padding does not.
    assert_eq!(
        quirks_block(true, |t, p| {
            t.doc.span(p, |s| s.padding[0] = LengthPercentage::px(1.0));
            let s = t.doc.span(p, |s| lh(s, 20.0));
            t.doc.text(s, "X");
        }),
        20.0
    );
    // A span holding only another span with text: only the inner one counts.
    assert_eq!(
        quirks_block(true, |t, p| {
            let o = t.doc.span(p, |s| lh(s, 40.0));
            let s = t.doc.span(o, |s| lh(s, 20.0));
            t.doc.text(s, "X");
        }),
        20.0
    );
    // An atomic inline alone: its own height, no strut (images in quirks-mode cells).
    assert_eq!(
        quirks_block(true, |t, p| {
            t.doc.element(p, "span", |s| {
                s.display = Display::INLINE_BLOCK;
                s.width = SizeValue::px(10.0);
                s.height = SizeValue::px(10.0);
            });
        }),
        10.0
    );
}

#[test]
fn quirks_br_gives_its_box_a_strut_only_when_it_has_none() {
    // <div lh50><br></div>: the line keeps the <br>'s line-height (50).
    assert_eq!(
        quirks_block(true, |t, p| {
            t.doc.element(p, "br", |_| {});
        }),
        50.0
    );
    // ...its own line-height when it has one.
    assert_eq!(
        quirks_block(true, |t, p| {
            t.doc.element(p, "br", |s| lh(s, 10.0));
        }),
        10.0
    );
    // <span lh20>X</span><br>: the block already has metrics from the span: 20.
    assert_eq!(
        quirks_block(true, |t, p| {
            let s = t.doc.span(p, |s| lh(s, 20.0));
            t.doc.text(s, "X");
            t.doc.element(p, "br", |_| {});
        }),
        20.0
    );
    // <span lh20>X</span><span lh30><br></span>: the second span has none: 30.
    assert_eq!(
        quirks_block(true, |t, p| {
            let s = t.doc.span(p, |s| lh(s, 20.0));
            t.doc.text(s, "X");
            let s2 = t.doc.span(p, |s| lh(s, 30.0));
            t.doc.element(s2, "br", |_| {});
        }),
        30.0
    );
    // Two lines: X<br> (20) and a line with only a <br> (50).
    assert_eq!(
        quirks_block(true, |t, p| {
            let s = t.doc.span(p, |s| lh(s, 20.0));
            t.doc.text(s, "X");
            t.doc.element(p, "br", |_| {});
            t.doc.element(p, "br", |_| {});
        }),
        70.0
    );
}

#[test]
fn negative_inline_margins_keep_a_line_from_being_phantom() {
    // CSS Inline 3 §2.4: an empty span with a non-zero inline-axis margin (even negative) makes the
    // line box real: it gets the block's strut.
    let mut t = T::new();
    let r0 = t.root();
    let p = t.doc.block(r0, |_| {});
    t.doc
        .span(p, |s| s.margin[3] = LengthPercentageAuto::px(-1.0));
    let q = t.doc.block(r0, |_| {});
    t.doc
        .span(q, |s| s.margin[0] = LengthPercentageAuto::px(-1.0));
    let f = t.run(400.0, 400.0);
    assert_eq!(rect(&f, p).height, 10.0);
    // A block-axis margin does not.
    assert_eq!(rect(&f, q).height, 0.0);
}

#[test]
fn no_break_space_is_not_collapsible() {
    // CSS Text 3 §4.1: only spaces and tabs collapse; a line holding a lone U+00A0 is not empty.
    let mut t = T::new();
    let r0 = t.root();
    let p = t.doc.block(r0, |_| {});
    t.doc.text(p, "\u{a0}");
    let q = t.doc.block(r0, |_| {});
    t.doc.text(q, " \u{a0} ");
    let f = t.run(400.0, 400.0);
    assert_eq!(rect(&f, p).height, 10.0);
    assert_eq!(rect(&f, q).height, 10.0);
}

#[test]
fn inline_boxes_on_phantom_lines_have_no_height() {
    // CSS Inline 3 §2.4: a line with only an empty inline box is phantom (zero-height), and so is
    // the box (Chrome: 0×0 at the line's top).
    let mut t = T::new();
    let r0 = t.root();
    let p = t.doc.block(r0, |_| {});
    let s = t.doc.span(p, |_| {});
    let f = t.run(400.0, 400.0);
    assert_eq!(rect(&f, p).height, 0.0);
    assert_eq!(rect(&f, s), r(0.0, 0.0, 0.0, 0.0));
}

/// A line `x<inline-flex or -grid ...>`: returns the container's top and the line's height.
fn inline_container(
    display: Display,
    container: impl FnOnce(&mut crate::testing::TestStyle),
    items: impl FnOnce(&mut T, NodeId),
) -> (f32, f32) {
    let mut t = T::new();
    let r0 = t.root();
    let p = t.doc.block(r0, |_| {});
    t.doc.text(p, "x");
    let c = t.doc.element(p, "span", |s| {
        s.display = display;
        container(s);
    });
    items(&mut t, c);
    let f = t.run(400.0, 400.0);
    (rect(&f, c).y, rect(&f, p).height)
}

fn empty_item(s: &mut crate::testing::TestStyle) {
    s.display = Display::BLOCK;
    s.width = SizeValue::px(20.0);
    s.height = SizeValue::px(20.0);
}

#[test]
fn flex_and_grid_baselines() {
    // css-flexbox-1 §8.5: the first item's baseline, synthesized from its border box's bottom when
    // it has none (not the next item's): the 20px empty item's bottom sits on the baseline, so the
    // container rises 20px above it, 12 more than the strut's 8: the line is 20 + 2 tall.
    let (top, h) = inline_container(
        Display::INLINE_FLEX,
        |_| {},
        |t, c| {
            t.doc.element(c, "div", empty_item);
            let b = t.doc.element(c, "div", |s| s.display = Display::BLOCK);
            t.doc.text(b, "ab");
        },
    );
    assert_eq!((top, h), (0.0, 22.0));
    // The same for a grid's first item.
    let (top, h) = inline_container(
        Display::INLINE_GRID,
        |_| {},
        |t, c| {
            t.doc.element(c, "div", empty_item);
            let b = t.doc.element(c, "div", |s| s.display = Display::BLOCK);
            t.doc.text(b, "ab");
        },
    );
    // (the grid stacks its items in two rows: 20px above the baseline, 10 below)
    assert_eq!((top, h), (0.0, 30.0));
    // The first item in order-modified document order.
    let (top, h) = inline_container(
        Display::INLINE_FLEX,
        |_| {},
        |t, c| {
            let b = t.doc.element(c, "div", |s| {
                s.display = Display::BLOCK;
                s.order = 2;
            });
            t.doc.text(b, "ab");
            t.doc.element(c, "div", |s| {
                empty_item(s);
                s.order = 1;
            });
        },
    );
    assert_eq!((top, h), (0.0, 22.0));
    // An item participating in baseline alignment gives the shared baseline.
    let (top, h) = inline_container(
        Display::INLINE_FLEX,
        |_| {},
        |t, c| {
            let b = t.doc.element(c, "div", |s| s.display = Display::BLOCK);
            t.doc.text(b, "ab");
            t.doc.element(c, "div", |s| {
                empty_item(s);
                s.align_self = Align::Baseline;
            });
        },
    );
    assert_eq!((top, h), (0.0, 22.0));
    // A flex container that clips keeps its items' baseline (an inline-block that clips would
    // sit on its bottom margin edge).
    let (top, h) = inline_container(
        Display::INLINE_FLEX,
        |s| {
            s.overflow_x = Overflow::Hidden;
            s.overflow_y = Overflow::Hidden;
        },
        |t, c| {
            let b = t.doc.element(c, "div", |s| s.display = Display::BLOCK);
            t.doc.text(b, "ab");
        },
    );
    assert_eq!((top, h), (0.0, 10.0));
    let (top, h) = inline_container(
        Display::INLINE_BLOCK,
        |s| {
            s.overflow_x = Overflow::Hidden;
            s.overflow_y = Overflow::Hidden;
        },
        |t, c| {
            t.doc.text(c, "ab");
        },
    );
    assert_eq!((top, h), (0.0, 12.0));
}

#[test]
fn br_has_a_client_rect_where_its_line_ends() {
    // A <br> reports its content area at the end of its line (as Chrome does), empty inline-wise.
    let mut t = T::new();
    let r0 = t.root();
    let p = t.doc.block(r0, |_| {});
    t.doc.text(p, "abc");
    let br = t.doc.element(p, "br", |_| {});
    t.doc.text(p, "d");
    let br2 = t.doc.element(p, "br", |_| {});
    t.run(400.0, 400.0);
    assert_eq!(t.layout.client_rects(br), vec![r(30.0, 0.0, 0.0, 10.0)]);
    assert_eq!(t.layout.client_rects(br2), vec![r(10.0, 10.0, 0.0, 10.0)]);
}

/// Quirks Mode §3.3: in quirks mode a `<br>` in a box that does not count for the line's height
/// itself, on a line its content already has bounds on, is zero high at the box's baseline (as the
/// reference browser reports it: news.ycombinator.com's footer); alone on its line it gives the box
/// its strut and its content area. In standards mode it has its box's content area.
#[test]
fn quirks_br_after_a_nested_box_has_no_height() {
    for quirks in [true, false] {
        let mut t = T::new();
        if quirks {
            t.doc
                .dom
                .set_quirks_mode(t.doc.document, QuirksMode::Quirks);
        }
        let r0 = t.root();
        let p = t.doc.block(r0, |_| {});
        let s = t.doc.span(p, |s| lh(s, 20.0));
        t.doc.text(s, "X");
        let br = t.doc.element(p, "br", |_| {});
        let br2 = t.doc.element(p, "br", |_| {});
        t.run(400.0, 400.0);
        let first = if quirks {
            r(10.0, 13.0, 0.0, 0.0)
        } else {
            r(10.0, 5.0, 0.0, 10.0)
        };
        assert_eq!(t.layout.client_rects(br), vec![first], "quirks {quirks}");
        assert_eq!(
            t.layout.client_rects(br2),
            vec![r(0.0, 20.0, 0.0, 10.0)],
            "quirks {quirks}"
        );
    }
}

fn trim(start: bool, end: bool) -> TextBoxTrim {
    TextBoxTrim { start, end }
}

#[test]
fn text_box_trim_block_container() {
    // CSS Inline 3 §6.1: Ahem 10px in 30px lines has 10px of half-leading on each side; trim-both
    // takes it off the first line's top and the last line's bottom.
    let mut t = T::new();
    let r0 = t.root();
    let p = t.doc.block(r0, |s| {
        lh(s, 30.0);
        s.text_box_trim = trim(true, true);
    });
    let a = t.doc.text(p, "a");
    t.doc.element(p, "br", |_| {});
    t.doc.text(p, "b");
    let f = t.run(400.0, 400.0);
    assert_eq!(rect(&f, p).height, 40.0);
    assert_eq!(texts(&f, a)[0].y, 0.0);

    // trim-end to the alphabetic baseline also drops the descent.
    let mut t = T::new();
    let r0 = t.root();
    let p = t.doc.block(r0, |s| {
        lh(s, 30.0);
        s.text_box_trim = trim(false, true);
        s.text_box_edge = TextBoxEdge {
            over: TextEdgeMetric::Text,
            under: TextEdgeMetric::Alphabetic,
        };
    });
    t.doc.text(p, "a");
    let f = t.run(400.0, 400.0);
    assert_eq!(rect(&f, p).height, 18.0);
}

#[test]
fn text_box_trim_reaches_nested_lines_without_intervening_borders() {
    // The first and last formatted lines are in the children; a child's own border stops it, the
    // trimming box's own border does not (text-box-trim border-padding-001).
    let mut t = T::new();
    let r0 = t.root();
    let p = t.doc.block(r0, |s| {
        lh(s, 30.0);
        s.text_box_trim = trim(true, true);
        s.border(5.0, snowlark_paint::Color::BLACK);
    });
    let c1 = t.doc.block(p, |_| {});
    t.doc.text(c1, "a");
    let c2 = t
        .doc
        .block(p, |s| s.border(1.0, snowlark_paint::Color::BLACK));
    t.doc.text(c2, "b");
    let f = t.run(400.0, 400.0);
    assert_eq!(rect(&f, c1).height, 20.0);
    assert_eq!(rect(&f, c2).height, 32.0);
    assert_eq!(rect(&f, p).height, 62.0);
}

#[test]
fn text_box_trim_on_inline_box_sets_its_content_area() {
    // An inline box's content area runs from the text-box-edge over to the under metric when
    // trimmed (to the alphabetic baseline: the ascent only).
    let mut t = T::new();
    let r0 = t.root();
    let p = t.doc.block(r0, |_| {});
    let s = t.doc.span(p, |s| {
        s.text_box_trim = trim(true, true);
        s.text_box_edge = TextBoxEdge {
            over: TextEdgeMetric::Text,
            under: TextEdgeMetric::Alphabetic,
        };
    });
    t.doc.text(s, "x");
    let f = t.run(400.0, 400.0);
    assert_eq!(rect(&f, s), r(0.0, 0.0, 10.0, 8.0));
    assert_eq!(rect(&f, p).height, 10.0);
}

#[test]
fn inline_split_around_a_block_reports_the_block_too() {
    // <a><div 20x20></div></a>: the link's client rects include the anonymous block box that holds
    // the block it was split around (CSS 2 §9.2.1.1; Hacker News' logo and vote links).
    let mut t = T::new();
    let r0 = t.root();
    let p = t.doc.block(r0, |_| {});
    let a = t.doc.span(p, |_| {});
    let d = t.doc.block(a, |s| {
        s.width = SizeValue::px(20.0);
        s.height = SizeValue::px(20.0);
        s.margin = [
            LengthPercentageAuto::px(3.0),
            LengthPercentageAuto::px(2.0),
            LengthPercentageAuto::px(6.0),
            LengthPercentageAuto::px(2.0),
        ];
    });
    t.run(400.0, 400.0);
    // (across the containing block, the block's border box high, as Chrome reports it)
    let rects = t.layout.client_rects(a);
    assert!(rects.contains(&r(0.0, 3.0, 400.0, 20.0)), "{rects:?}");
    assert_eq!(t.layout.client_rects(d), vec![r(2.0, 3.0, 20.0, 20.0)]);
}

#[test]
fn inline_split_around_a_table_reports_one_rect_for_it() {
    // <span><a style="display:table; width:500px"></a></span> in 400 px: the span's rects are its
    // two empty pieces and the anonymous block box across the containing block, not the table's
    // grid box as well (as the reference browser reports wikipedia's picture captions).
    let mut t = T::new();
    let r0 = t.root();
    let p = t.doc.block(r0, |_| {});
    let span = t.doc.span(p, |_| {});
    t.doc.element(span, "a", |s| {
        s.display = Display::TABLE;
        s.width = SizeValue::px(500.0);
        s.height = SizeValue::px(20.0);
    });
    t.run(400.0, 400.0);
    let rects = t.layout.client_rects(span);
    assert_eq!(rects.len(), 3, "{rects:?}");
    assert_eq!(rects[1], r(0.0, 0.0, 400.0, 20.0), "{rects:?}");
}

#[test]
fn inline_split_around_a_transformed_block_reports_its_untransformed_box() {
    // <picture><img style="display:block; transform:scale(2)"></picture>: the block's transform
    // is not one of the inline's (CSSOM View §6.1), so the inline reports the untransformed
    // anonymous block box around it; the block's own rect is transformed.
    let mut t = T::new();
    let r0 = t.root();
    let p = t.doc.block(r0, |_| {});
    let a = t.doc.span(p, |_| {});
    let d = t.doc.block(a, |s| {
        s.width = SizeValue::px(20.0);
        s.height = SizeValue::px(10.0);
        s.margin[3] = LengthPercentageAuto::px(30.0);
        s.transform = Some(snowlark_paint::Matrix::scale(2.0, 2.0));
    });
    t.run(400.0, 400.0);
    let rects = t.layout.client_rects(a);
    assert!(rects.contains(&r(0.0, 0.0, 400.0, 10.0)), "{rects:?}");
    assert!(rects.iter().all(|r| r.y >= 0.0), "{rects:?}");
    // scaled about its center (40, 5)
    assert_eq!(t.layout.client_rects(d), vec![r(20.0, -5.0, 40.0, 20.0)]);
}

#[test]
fn inline_split_around_a_relative_block_reports_the_anonymous_block() {
    // <div padding-left 7><picture style="position:relative; left:4px"><img block 300x40
    // style="position:relative; left:50%; top:5px"></picture></div> (600px wide): the picture's
    // rect beside the img is the anonymous block box across the containing block (CSS 2
    // §9.2.1.1), moved by the picture's offset and not by the img's (Chrome: 11,0,600x40).
    let mut t = T::new();
    let r0 = t.root();
    let p = t.doc.block(r0, |s| {
        s.width = SizeValue::px(600.0);
        s.padding[3] = LengthPercentage::px(7.0);
    });
    let a = t.doc.span(p, |s| {
        s.position = Position::Relative;
        s.inset[3] = LengthPercentageAuto::px(4.0);
    });
    let d = t.doc.block(a, |s| {
        s.width = SizeValue::px(300.0);
        s.height = SizeValue::px(40.0);
        s.position = Position::Relative;
        s.inset[3] = LengthPercentageAuto::percent(50.0);
        s.inset[0] = LengthPercentageAuto::px(5.0);
    });
    t.run(800.0, 400.0);
    let rects = t.layout.client_rects(a);
    assert!(rects.contains(&r(11.0, 0.0, 600.0, 40.0)), "{rects:?}");
    assert_eq!(t.layout.client_rects(d), vec![r(311.0, 5.0, 300.0, 40.0)]);
    assert_eq!(t.layout.layout_rects(a), rects);
}

#[test]
fn fallback_fonts_count_for_normal_line_height() {
    // CSS Inline 3 §5.1: with `line-height: normal`, the metrics of the fonts the text falls back
    // to count. Ahem has no CJK glyphs: a system font takes 中, and its ascent and descent are
    // taller than Ahem's 10px em (the line grows past 10px, as in Chrome).
    let mut t = T::new();
    let r0 = t.root();
    let p = t.doc.block(r0, |s| s.line_height = LineHeight::Normal);
    t.doc.text(p, "x");
    let q = t.doc.block(r0, |s| s.line_height = LineHeight::Normal);
    t.doc.text(q, "x\u{4e2d}");
    let f = t.run(400.0, 400.0);
    assert_eq!(rect(&f, p).height, 10.0);
    assert!(rect(&f, q).height > 10.0, "{}", rect(&f, q).height);
}

/// Four 40px words in a 150px wide block of 10px Ahem, with `text-wrap-style` and `text-align`;
/// returns the rects of the text on each line.
fn four_words(wrap: TextWrapStyle, align: TextAlign) -> Vec<snowlark_paint::Rect> {
    let mut t = T::new();
    let r0 = t.root();
    let p = t.doc.block(r0, |s| {
        lh(s, 10.0);
        s.text_wrap_style = wrap;
        s.text_align = align;
    });
    let a = t.doc.text(p, "aaaa bbbb cccc dddd");
    let f = t.run(150.0, 400.0);
    texts(&f, a)
}

#[test]
fn balanced_lines_break_as_narrow_as_their_count_allows() {
    // CSS Text 4 §6.2: `balance` takes as many lines as `auto` (two here), with the space left at
    // their ends evened out: two words on each line, not three and one.
    let auto = four_words(TextWrapStyle::Auto, TextAlign::Start);
    assert_eq!(auto.len(), 2, "{auto:?}");
    assert_eq!(auto[1], r(0.0, 10.0, 40.0, 10.0));
    let balanced = four_words(TextWrapStyle::Balance, TextAlign::Start);
    assert_eq!(balanced.len(), 2, "{balanced:?}");
    assert_eq!(balanced[1], r(0.0, 10.0, 90.0, 10.0));
    // `stable` leaves this paragraph as `auto` does.
    assert_eq!(four_words(TextWrapStyle::Stable, TextAlign::Start), auto);
}

#[test]
fn balanced_lines_align_in_the_whole_line_box() {
    // Balancing narrows only where lines break: `text-align: center` still centers each 90px line
    // in the 150px line box.
    let balanced = four_words(TextWrapStyle::Balance, TextAlign::Center);
    assert_eq!(balanced.len(), 2, "{balanced:?}");
    assert_eq!((balanced[0].x, balanced[1].x), (30.0, 30.0), "{balanced:?}");
}

/// `pre-wrap` text in a 150px wide block of 10px Ahem with `text-wrap: balance`: the rects of its
/// lines.
fn balanced_pre_wrap(text: &str) -> Vec<snowlark_paint::Rect> {
    let mut t = T::new();
    let r0 = t.root();
    let p = t.doc.block(r0, |s| {
        lh(s, 10.0);
        s.text_wrap_style = TextWrapStyle::Balance;
        s.white_space_collapse = WhiteSpaceCollapse::Preserve;
    });
    let a = t.doc.text(p, text);
    let f = t.run(150.0, 400.0);
    texts(&f, a)
}

#[test]
fn balancing_leaves_paragraphs_longer_than_the_limit_alone() {
    // Seven lines in one paragraph, the last a single word: past the limit of lines balanced,
    // they break as `auto` does. Six lines with the same last one are balanced.
    let lines = |words: usize| {
        let mut t = T::new();
        let r0 = t.root();
        let p = t.doc.block(r0, |s| {
            lh(s, 10.0);
            s.text_wrap_style = TextWrapStyle::Balance;
        });
        let a = t.doc.text(p, &["a"; 60][..words].join(" "));
        let f = t.run(150.0, 400.0);
        texts(&f, a)
    };
    // (eight one-letter words fit a line: 41 words make 8+8+8+8+8+1, balanced 7+7+7+7+7+6; 49
    // make 8 * 6 + 1)
    let six = lines(41);
    assert_eq!(six.len(), 6, "{six:?}");
    assert_eq!(six[5].width, 110.0, "{six:?}");
    let seven = lines(49);
    assert_eq!(seven.len(), 7, "{seven:?}");
    assert_eq!(seven[6].width, 10.0, "{seven:?}");
}

#[test]
fn balancing_takes_each_paragraph_between_forced_breaks_alone() {
    // CSS Text 4 §6.2: the lines a forced break separates balance apart. The one-letter lines
    // before the four words do not count toward their limit either.
    let lines = balanced_pre_wrap(&format!("{}aaaa bbbb cccc dddd", "x\n".repeat(6)));
    assert_eq!(lines.len(), 8, "{lines:?}");
    assert_eq!(lines[7], r(0.0, 70.0, 90.0, 10.0));
    // A short paragraph does not narrow the long one.
    let lines = balanced_pre_wrap("aaaa bbbb cccc dddd\nxx");
    assert_eq!(lines[1], r(0.0, 10.0, 90.0, 10.0), "{lines:?}");
}

/// `text` in a 150px wide block of 10px Ahem with `text-wrap-style`; the rects of its lines.
fn wrapped(text: &str, wrap: TextWrapStyle) -> Vec<snowlark_paint::Rect> {
    let mut t = T::new();
    let r0 = t.root();
    let p = t.doc.block(r0, |s| {
        lh(s, 10.0);
        s.text_wrap_style = wrap;
    });
    let a = t.doc.text(p, text);
    let f = t.run(150.0, 400.0);
    texts(&f, a)
}

#[test]
fn pretty_lines_do_not_leave_a_short_last_word_alone() {
    // CSS Text 4 §6.2: `auto` leaves "gg" (20px, under a third of the line) alone on the last
    // line; `pretty` keeps three lines and brings a word down to it.
    let text = "aaaa bbbb cccc dddd eeee ffff gg";
    let auto = wrapped(text, TextWrapStyle::Auto);
    assert_eq!(auto.len(), 3, "{auto:?}");
    assert_eq!(auto[2], r(0.0, 20.0, 20.0, 10.0));
    let pretty = wrapped(text, TextWrapStyle::Pretty);
    assert_eq!(pretty.len(), 3, "{pretty:?}");
    assert_eq!(pretty[2], r(0.0, 20.0, 70.0, 10.0));
    // (two lines: the same)
    let pretty = wrapped("aaaa bbbb cccc dddd", TextWrapStyle::Pretty);
    assert_eq!(pretty[1], r(0.0, 10.0, 90.0, 10.0), "{pretty:?}");
}

#[test]
fn pretty_lines_keep_a_last_line_of_several_words() {
    let text = "aaaa bbbb cccc dddd eeee";
    let auto = wrapped(text, TextWrapStyle::Auto);
    assert_eq!(auto.len(), 2, "{auto:?}");
    assert_eq!(wrapped(text, TextWrapStyle::Pretty), auto);
    // A last word wider than a third of the line stays alone too.
    let text = "aaaa bbbb cccc dddddd";
    assert_eq!(
        wrapped(text, TextWrapStyle::Pretty),
        wrapped(text, TextWrapStyle::Auto)
    );
}

#[test]
fn balancing_does_not_break_inside_words() {
    // `overflow-wrap: break-word` keeps two lines however narrow they get, breaking inside the
    // long word; balancing narrows no further than lines break at soft wrap opportunities.
    let mut t = T::new();
    let r0 = t.root();
    let p = t.doc.block(r0, |s| {
        lh(s, 10.0);
        s.text_wrap_style = TextWrapStyle::Balance;
        s.overflow_wrap = OverflowWrap::BreakWord;
    });
    let a = t.doc.text(p, "aaaaaaaaaaa bbbb cc");
    let f = t.run(150.0, 400.0);
    let lines = texts(&f, a);
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert_eq!(lines[1], r(0.0, 10.0, 70.0, 10.0));
}

/// The pieces of `node`'s inline box from top to bottom: (border box, padding).
fn inline_pieces(f: &F, node: NodeId) -> Vec<(Rect, snowlark_paint::Sides)> {
    let mut out = Vec::new();
    f.walk(&mut |fr, at| {
        if let crate::fragment::FragmentKind::Box(b) = &fr.kind {
            if b.node == Some(node) {
                out.push((
                    Rect::new(at.x, at.y, fr.size.width, fr.size.height),
                    b.padding,
                ));
            }
        }
    });
    out.sort_by(|a, b| a.0.y.total_cmp(&b.0.y));
    out
}

#[test]
fn a_broken_inline_box_has_its_start_edge_on_its_first_piece_right_to_left() {
    // CSS 2 §8.6, CSS Writing Modes 4 §6.4: the start edge of a right-to-left box is its right
    // one, so a box broken across lines right to left has its right padding on its first piece
    // and none on its last (Chrome: the same).
    for rtl in [false, true] {
        let mut t = T::new();
        let r0 = t.root();
        let p = t.doc.block(r0, |s| {
            if rtl {
                s.direction = Direction::Rtl;
            }
        });
        t.doc.text(p, "aa ");
        let a = t.doc.span(p, |s| {
            s.padding[1] = LengthPercentage::px(16.0);
            s.padding[3] = LengthPercentage::px(4.0);
        });
        t.doc.text(a, "bbbb bbbb bbbb");
        t.doc.text(p, " cc");
        let f = t.run(100.0, 400.0);
        let pieces = inline_pieces(&f, a);
        assert!(pieces.len() >= 2, "{pieces:?}");
        let (first, last) = (pieces[0].1, pieces[pieces.len() - 1].1);
        let (start, end) = if rtl {
            (first.right, last.left)
        } else {
            (first.left, last.right)
        };
        assert_eq!(
            (start, end),
            (if rtl { 16.0 } else { 4.0 }, if rtl { 4.0 } else { 16.0 }),
            "rtl {rtl}: {pieces:?}"
        );
        // (no edges where the box is broken)
        let (first_end, last_start) = if rtl {
            (first.left, last.right)
        } else {
            (first.right, last.left)
        };
        assert_eq!((first_end, last_start), (0.0, 0.0), "rtl {rtl}: {pieces:?}");
    }
}

/// A 10px Ahem block `width` wide holding `text`, styled by `f`: the rects of the text's fragments
/// and the block's height.
fn white_space_block(
    text: &str,
    width: f32,
    f: impl FnOnce(&mut crate::testing::TestStyle),
) -> (Vec<snowlark_paint::Rect>, f32) {
    let mut t = T::new();
    let r0 = t.root();
    let p = t.doc.block(r0, |s| {
        lh(s, 10.0);
        f(s);
    });
    let a = t.doc.text(p, text);
    let fr = t.run(width, 400.0);
    (texts(&fr, a), rect(&fr, p).height)
}

#[test]
fn other_space_separators_hang_at_a_line_end() {
    // CSS Text 3 §4.1.2 phase II: step 3 removes only collapsible spaces (and U+1680) at a line
    // end; an ideographic space stays and hangs (step 4), outside the line for `text-align`.
    let (rects, _) = white_space_block("aa\u{3000}", 100.0, |s| s.text_align = TextAlign::Right);
    assert_eq!(rects.len(), 1, "{rects:?}");
    assert_eq!(rects[0].x, 80.0, "{rects:?}");
    assert!(
        rects[0].right() > 100.0,
        "the ideographic space is kept: {rects:?}"
    );
}

#[test]
fn pre_wrap_spaces_hang_at_a_soft_wrap() {
    // `pre-wrap`: the space a line wraps after hangs unconditionally, so the right-aligned line's
    // text ends at the right edge.
    let (rects, _) = white_space_block("aaaaa bbb", 70.0, |s| {
        s.white_space_collapse = WhiteSpaceCollapse::Preserve;
        s.text_align = TextAlign::Right;
    });
    assert_eq!(rects.len(), 2, "{rects:?}");
    assert_eq!((rects[0].x, rects[1].x), (20.0, 40.0), "{rects:?}");
    // Before a forced break it hangs only where it does not fit: here it fits, and counts.
    let (rects, _) = white_space_block("aaa  \nb", 100.0, |s| {
        s.white_space_collapse = WhiteSpaceCollapse::Preserve;
        s.text_align = TextAlign::Right;
    });
    assert_eq!(rects[0].x, 50.0, "{rects:?}");
}

#[test]
fn hanging_spaces_go_to_the_left_end_of_a_right_to_left_line() {
    // UAX #9 L1 puts the white space a line ends with at the paragraph's level: in a right-to-left
    // paragraph it sits at the left, where it hangs past the start-aligned (right) edge.
    let (rects, _) = white_space_block("aaaaa bbb", 70.0, |s| {
        s.white_space_collapse = WhiteSpaceCollapse::Preserve;
        s.direction = Direction::Rtl;
    });
    let first: Vec<_> = rects.iter().filter(|r| r.y == 0.0).collect();
    assert_eq!(first.len(), 2, "{rects:?}");
    let left = first.iter().map(|r| r.x).fold(f32::INFINITY, f32::min);
    let right = first.iter().map(|r| r.right()).fold(0.0, f32::max);
    assert_eq!((left, right), (10.0, 70.0), "{rects:?}");
}

#[test]
fn pre_wrap_tabs_hang() {
    // Preserved tabs are in the white space that hangs at a line end (step 4): the second `XX`
    // wraps after them instead of the tabs overflowing a line of their own.
    let (_, height) = white_space_block("XX\t\tXX", 20.0, |s| {
        s.white_space_collapse = WhiteSpaceCollapse::Preserve;
    });
    assert_eq!(height, 20.0);
}

#[test]
fn wbr_is_a_line_break_opportunity() {
    // HTML §15.3.2: `wbr { display-outside: break-opportunity }`.
    let mut t = T::new();
    let r0 = t.root();
    let p = t.doc.block(r0, |s| lh(s, 10.0));
    let a = t.doc.text(p, "aaaaa");
    t.doc.element(p, "wbr", |_| {});
    t.doc.text(p, "bbbbb");
    let fr = t.run(60.0, 400.0);
    assert_eq!(rect(&fr, p).height, 20.0);
    assert_eq!(texts(&fr, a), vec![r(0.0, 0.0, 50.0, 10.0)]);
}

/// The widths of the lines `text` takes in a 150px wide block of 10px Ahem (`word-break` from `f`).
fn line_widths(text: &str, f: impl FnOnce(&mut crate::testing::TestStyle)) -> Vec<f32> {
    let (rects, _) = white_space_block(text, 150.0, f);
    let mut lines: Vec<(f32, f32)> = Vec::new();
    for r in rects {
        match lines.iter_mut().find(|l| l.0 == r.y) {
            Some(l) => l.1 += r.width,
            None => lines.push((r.y, r.width)),
        }
    }
    lines.into_iter().map(|l| l.1).collect()
}

#[test]
fn no_wrap_after_a_slash_that_letters_follow() {
    // Between printable ASCII characters the UA's tailoring of UAX #14 (CSS Text 3 §5.1) allows no
    // break after `/` or `!`: `bsky.app/steverattner` moves to the next line whole (and overflows
    // it) instead of breaking after `bsky.app/`, which would have filled the first line; the same
    // after `|`.
    assert_eq!(
        line_widths("aaaaa bsky.app/steverattner", |_| {}),
        vec![50.0, 210.0]
    );
    assert_eq!(line_widths("aaaaa and/orxxxxx", |_| {}), vec![50.0, 110.0]);
    assert_eq!(
        line_widths("aaaaaaaaa b!cdefghij", |_| {}),
        vec![90.0, 100.0]
    );
    // Nor after `|`, which UAX #14 (class BA) would break after.
    assert_eq!(
        line_widths("aaaaaaaaa b|cdefghij", |_| {}),
        vec![90.0, 100.0]
    );
    // A break after a hyphen before a letter, and between `-` and a digit when a letter or digit
    // comes before the `-` (`ABCD-1234`, which UAX #14 LB25 keeps whole), but not after a hyphen
    // that may be a minus sign.
    assert_eq!(
        line_widths("aaaaaaaaa b-cdefghij", |_| {}),
        vec![120.0, 80.0]
    );
    assert_eq!(
        line_widths("aaaaaaaaa b-12345678", |_| {}),
        vec![120.0, 80.0]
    );
    assert_eq!(
        line_widths("aaaaaaaaa -123456789", |_| {}),
        vec![90.0, 100.0]
    );
    // A break before an opening bracket after punctuation, none after a letter.
    assert_eq!(
        line_widths("aaaaaaaaaaaa.(bbbbbb", |_| {}),
        vec![130.0, 70.0]
    );
    assert_eq!(line_widths("aaaaaaaaaaaaa(bbbbbb", |_| {}), vec![200.0]);
    // `break-all` still breaks between letters around the slash.
    let break_all = |s: &mut crate::testing::TestStyle| s.word_break = WordBreak::BreakAll;
    assert_eq!(
        line_widths("aaaaa bsky.app/steverattner", break_all),
        vec![150.0, 120.0]
    );
}

#[test]
fn a_line_fits_within_a_sixty_fourth_of_a_pixel() {
    // Content up to 1/64 px wider than the line still fits (the layout grid's unit): 150px of
    // text on one line in 149.986px, two lines in 149.98px.
    let (_, height) = white_space_block("aaaaa bbbbbbbbb", 149.986, |_| {});
    assert_eq!(height, 10.0);
    let (_, height) = white_space_block("aaaaa bbbbbbbbb", 149.98, |_| {});
    assert_eq!(height, 20.0);
}

#[test]
fn break_all_does_not_break_before_a_space() {
    // `word-break: break-all` breaks between letters, but UAX #14 LB7 still forbids a break before
    // a space: `X XX X` in 4ch of `break-spaces` breaks between the two X, not before the space
    // that follows them (which would start the next line).
    let (rects, _) = white_space_block("X XX X", 40.0, |s| {
        s.white_space_collapse = WhiteSpaceCollapse::BreakSpaces;
        s.word_break = WordBreak::BreakAll;
    });
    assert_eq!(rects.len(), 2, "{rects:?}");
    assert_eq!((rects[0].width, rects[1].width), (30.0, 30.0), "{rects:?}");
}

#[test]
fn quirks_list_item_lines_keep_the_strut() {
    // Quirks mode: every line of a list item keeps the root inline box's strut, with or without
    // a marker (Chrome: <li style="list-style: none" lh50><span lh20>X</span></li> is 50).
    let case = |t: &mut T, p: NodeId| {
        t.doc.restyle(p, |s| {
            s.display = Display::LIST_ITEM;
            s.list_style_type = ListStyleType::None;
        });
        let s = t.doc.span(p, |s| lh(s, 20.0));
        t.doc.text(s, "X");
    };
    assert_eq!(quirks_block(true, case), 50.0);
    // Two lines: both keep it.
    assert_eq!(
        quirks_block(true, |t, p| {
            case(t, p);
            t.doc.element(p, "br", |_| {});
            let s = t.doc.span(p, |s| lh(s, 20.0));
            t.doc.text(s, "X");
        }),
        100.0
    );
    // A plain block still drops it.
    assert_eq!(
        quirks_block(true, |t, p| {
            let s = t.doc.span(p, |s| lh(s, 20.0));
            t.doc.text(s, "X");
        }),
        20.0
    );
}

#[test]
fn overflow_clip_keeps_an_inline_blocks_baseline() {
    // CSS 2 §10.8.1 with css-align-3 §9.1: only a scroll container puts the bottom margin edge on
    // the baseline; `overflow: clip` makes none, so the line's baseline is the content's (Chrome:
    // the block is 20 tall with clip, 22 with hidden: Ahem 10px, the strut's descent 2 below).
    let line = |overflow: Overflow| {
        let mut t = T::new();
        let r0 = t.root();
        let p = t.doc.block(r0, |s| lh(s, 10.0));
        let ib = t.doc.element(p, "span", |s| {
            s.display = Display::INLINE_BLOCK;
            s.overflow_x = overflow;
            s.overflow_y = overflow;
            s.height = SizeValue::px(20.0);
            s.line_height = LineHeight::Length(10.0);
        });
        t.doc.text(ib, "x");
        let f = t.run(400.0, 400.0);
        rect(&f, p).height
    };
    assert_eq!(line(Overflow::Visible), 20.0);
    assert_eq!(line(Overflow::Clip), 20.0);
    assert_eq!(line(Overflow::Hidden), 22.0);
}
