// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Grid layout tests (css-grid-2): the taffy integration and the inputs Snowlark gives it, mostly
//! transcribed from WPT css-grid reftests.

use crate::style::*;
use crate::tests::*;

pub(crate) fn px_track(v: f32) -> TrackListItem {
    TrackListItem::Track(TrackSize::Breadth(TrackBreadth::LengthPercentage(
        LengthPercentage::px(v),
    )))
}

pub(crate) fn tracks(items: Vec<TrackListItem>) -> TrackList {
    TrackList {
        items,
        line_names: Vec::new(),
    }
}

#[test]
fn abspos_grid_child_has_its_grid_area_as_containing_block() {
    // css-grid/abspos/positioned-grid-items-002.html: the containing block of an absolutely
    // positioned child of a grid container is the grid area its placement gives (css-grid-2 §9.1);
    // `left: 0` is from that area's start, an `auto` line is the padding edge.
    let mut t = T::new();
    let r0 = t.root();
    let grid = t.doc.block(r0, |s| {
        s.display = Display::GRID;
        s.position = Position::Relative;
        s.width = SizeValue::px(550.0);
        s.height = SizeValue::px(400.0);
        s.padding = [
            LengthPercentage::px(20.0),
            LengthPercentage::px(15.0),
            LengthPercentage::px(10.0),
            LengthPercentage::px(5.0),
        ];
        s.border_width = [9.0, 3.0, 12.0, 6.0];
        s.border_style = [BorderStyle::Solid; 4];
        s.grid_template_columns = tracks(vec![px_track(200.0), px_track(300.0)]);
        s.grid_template_rows = tracks(vec![px_track(150.0), px_track(100.0)]);
    });
    let item = |t: &mut T, col: i16, row: i16| {
        t.doc.block(grid, |s| {
            s.position = Position::Absolute;
            s.inset[3] = LengthPercentageAuto::LengthPercentage(LengthPercentage::px(0.0));
            s.inset[0] = LengthPercentageAuto::LengthPercentage(LengthPercentage::px(0.0));
            s.width = SizeValue::px(10.0);
            s.height = SizeValue::px(10.0);
            s.grid_column_start = GridLine::Line(col);
            s.grid_column_end = GridLine::Line(col + 1);
            s.grid_row_start = GridLine::Line(row);
            s.grid_row_end = GridLine::Line(row + 1);
        })
    };
    let a = item(&mut t, 1, 1);
    let b = item(&mut t, 2, 2);
    let auto = t.doc.block(grid, |s| {
        s.position = Position::Absolute;
        s.inset[3] = LengthPercentageAuto::LengthPercentage(LengthPercentage::px(0.0));
        s.inset[0] = LengthPercentageAuto::LengthPercentage(LengthPercentage::px(0.0));
        s.width = SizeValue::px(10.0);
        s.height = SizeValue::px(10.0);
        s.grid_column_start = GridLine::Line(2);
    });
    let f = t.run(800.0, 600.0);
    let g = rect(&f, grid);
    // The first track starts at the content edge: border 6 + padding 5 across, 9 + 20 down.
    assert_eq!(rect(&f, a), r(g.x + 11.0, g.y + 29.0, 10.0, 10.0));
    assert_eq!(rect(&f, b), r(g.x + 211.0, g.y + 179.0, 10.0, 10.0));
    // Column line 2 to the end padding edge; rows auto/auto: the padding box.
    assert_eq!(rect(&f, auto), r(g.x + 211.0, g.y + 9.0, 10.0, 10.0));
}

#[test]
fn grid_items_are_auto_placed_in_order_modified_document_order() {
    // css-grid/grid-items/grid-order-property-auto-placement-001.html (css-grid-2 §4.2, §8.5).
    let mut t = T::new();
    let r0 = t.root();
    let grid = t.doc.block(r0, |s| {
        s.display = Display::GRID;
        s.grid_template_columns = tracks(vec![px_track(50.0), px_track(50.0)]);
    });
    let item = |t: &mut T, order: i32| {
        t.doc.block(grid, |s| {
            s.order = order;
            s.height = SizeValue::px(50.0);
        })
    };
    let magenta = item(&mut t, 10);
    let lime = item(&mut t, 5);
    let yellow = item(&mut t, 1);
    let blue = item(&mut t, 0);
    let f = t.run(400.0, 400.0);
    assert_eq!((rect(&f, blue).x, rect(&f, blue).y), (0.0, 0.0));
    assert_eq!((rect(&f, yellow).x, rect(&f, yellow).y), (50.0, 0.0));
    assert_eq!((rect(&f, lime).x, rect(&f, lime).y), (0.0, 50.0));
    assert_eq!((rect(&f, magenta).x, rect(&f, magenta).y), (50.0, 50.0));
}

#[test]
fn replaced_grid_item_transfers_its_own_size_through_its_ratio() {
    // css-grid/grid-items/grid-automatic-minimum-intrinsic-aspect-ratio-001.html: a 100x50 image with
    // `height: 25px` in a min-content grid contributes 50px (CSS 2 §10.3.2), with `width: 50px` it
    // is 25px tall.
    let mut t = T::new();
    let r0 = t.root();
    let grid_with = |t: &mut T, f: fn(&mut crate::testing::TestStyle)| {
        let grid = t.doc.block(r0, |s| {
            s.display = Display::GRID;
            s.width = SizeValue::MinContent;
        });
        let img = t.doc.element(grid, "img", f);
        t.doc.replace(
            img,
            ReplacedContent::image(snowlark_paint::ImageId(1), 100.0, 50.0),
        );
        (grid, img)
    };
    let (g1, i1) = grid_with(&mut t, |s| s.height = SizeValue::px(25.0));
    let (g2, i2) = grid_with(&mut t, |s| s.width = SizeValue::px(50.0));
    let f = t.run(400.0, 400.0);
    assert_eq!(rect(&f, g1).width, 50.0);
    assert_eq!((rect(&f, i1).width, rect(&f, i1).height), (50.0, 25.0));
    assert_eq!(rect(&f, g2).width, 50.0);
    assert_eq!((rect(&f, i2).width, rect(&f, i2).height), (50.0, 25.0));
}

#[test]
fn grid_tracks_and_end_padding_are_scrollable_overflow() {
    // css-grid/grid-model/grid-overflow-padding-001.html: an empty grid whose track and end padding
    // overflow its 100px border box scrolls to them (CSS Overflow 3 §2.2).
    let mut t = T::new();
    let r0 = t.root();
    let grid = t.doc.block(r0, |s| {
        s.display = Display::GRID;
        s.width = SizeValue::px(100.0);
        s.height = SizeValue::px(100.0);
        s.box_sizing = BoxSizing::BorderBox;
        s.padding = [
            LengthPercentage::ZERO,
            LengthPercentage::px(50.0),
            LengthPercentage::px(50.0),
            LengthPercentage::ZERO,
        ];
        s.overflow_x = Overflow::Auto;
        s.overflow_y = Overflow::Auto;
        s.grid_template_columns = tracks(vec![px_track(100.0)]);
        s.grid_template_rows = tracks(vec![px_track(100.0)]);
    });
    let f = t.run(400.0, 400.0);
    let (_, gf) = f.find(grid).unwrap();
    assert_eq!(gf.scrollable_overflow(), r(0.0, 0.0, 150.0, 150.0));
}

#[test]
fn rtl_grid_aligns_abspos_children_by_physical_left_and_right() {
    // css-grid/abspos/grid-abspos-staticpos-justify-self-rtl-001.html: in a right-to-left grid,
    // `start` is the right edge of the area, `left`/`right` stay physical (css-align-3 §4.1).
    let mut t = T::new();
    let r0 = t.root();
    let place = |t: &mut T, j: Align| {
        let grid = t.doc.block(r0, |s| {
            s.display = Display::GRID;
            s.direction = Direction::Rtl;
            s.position = Position::Relative;
            s.width = SizeValue::px(30.0);
            s.height = SizeValue::px(20.0);
            s.grid_template_columns = tracks(vec![px_track(2.0), px_track(20.0), px_track(2.0)]);
        });
        let item = t.doc.block(grid, |s| {
            s.direction = Direction::Rtl;
            s.position = Position::Absolute;
            s.justify_self = j;
            s.grid_column_start = GridLine::Line(2);
            s.grid_column_end = GridLine::Line(3);
            s.width = SizeValue::px(6.0);
            s.height = SizeValue::px(8.0);
        });
        (grid, item)
    };
    let cases = [
        (Align::Start, 22.0),
        (Align::End, 8.0),
        (Align::Left, 8.0),
        (Align::Right, 22.0),
        (Align::Normal, 22.0),
    ];
    let placed: Vec<_> = cases.iter().map(|(j, _)| place(&mut t, *j)).collect();
    let f = t.run(400.0, 400.0);
    for ((grid, item), (j, x)) in placed.iter().zip(cases) {
        // The area (column line 2 to 3, from the right): x 8..28 of the 30px grid.
        assert_eq!(
            rect(&f, *item).x - rect(&f, *grid).x,
            x,
            "justify-self {j:?}"
        );
    }
}

#[test]
fn abspos_child_of_an_inline_grid_reaches_its_containing_block() {
    // css-grid/abspos/grid-positioned-item-dynamic-change-003.html: an absolutely positioned child
    // of an inline-level grid whose containing block is further up is laid out (it was dropped with
    // the atomic inline's other out-of-flow descendants).
    let mut t = T::new();
    let r0 = t.root();
    let p = t.doc.block(r0, |_| {});
    let grid = t.doc.element(p, "span", |s| {
        s.display = Display::INLINE_GRID;
        s.grid_template_columns = tracks(vec![px_track(100.0)]);
        s.grid_template_rows = tracks(vec![px_track(100.0)]);
    });
    let item = t.doc.block(grid, |s| {
        s.position = Position::Absolute;
        s.width = SizeValue::px(100.0);
        s.height = SizeValue::px(100.0);
    });
    let f = t.run(400.0, 400.0);
    let g = rect(&f, grid);
    assert_eq!(rect(&f, item), r(g.x, g.y, 100.0, 100.0));
}

#[test]
fn percentage_height_in_a_grid_item_resolves_against_its_area_for_its_width() {
    // css-grid/grid-items/grid-item-inline-contribution-001.html: the item's `height: 100%` is the
    // 50px row, so a 2:1 replaced child with `height: 100%` contributes 100px to the column.
    let mut t = T::new();
    let r0 = t.root();
    let grid = t.doc.block(r0, |s| {
        s.display = Display::INLINE_GRID;
        s.height = SizeValue::px(100.0);
        s.grid_template_rows = tracks(vec![px_track(50.0)]);
    });
    let item = t.doc.block(grid, |s| s.height = SizeValue::percent(100.0));
    let canvas = t.doc.element(item, "canvas", |s| {
        s.display = Display::INLINE_BLOCK;
        s.height = SizeValue::percent(100.0);
    });
    t.doc.replace(
        canvas,
        ReplacedContent::image(snowlark_paint::ImageId(1), 20.0, 10.0),
    );
    let f = t.run(400.0, 400.0);
    assert_eq!(rect(&f, grid).width, 100.0);
    assert_eq!(rect(&f, canvas).width, 100.0);
}

#[test]
fn flexible_rows_of_an_auto_height_grid_are_sized_again_in_its_height() {
    // css-grid/layout-algorithm/flex-sizing-rows-indefinite-height.html: `minmax(0, .5fr)` with a
    // 200px item: the indefinite free space makes the grid 100px tall (an fr of 200px, css-grid-2
    // §11.7.1), and against that definite height the row is 50px, as the 100px-wide grid's column.
    let mut t = T::new();
    let r0 = t.root();
    let half_fr = || {
        tracks(vec![TrackListItem::Track(TrackSize::MinMax(
            TrackBreadth::LengthPercentage(LengthPercentage::ZERO),
            TrackBreadth::Fr(0.5),
        ))])
    };
    let grid = t.doc.block(r0, |s| {
        s.display = Display::INLINE_GRID;
        s.position = Position::Relative;
        s.grid_template_columns = half_fr();
        s.grid_template_rows = half_fr();
    });
    t.doc.block(grid, |s| {
        s.width = SizeValue::px(200.0);
        s.height = SizeValue::px(200.0);
    });
    let abspos = t.doc.block(grid, |s| {
        s.position = Position::Absolute;
        s.grid_row_start = GridLine::Line(1);
        s.grid_row_end = GridLine::Line(2);
        s.grid_column_start = GridLine::Line(1);
        s.grid_column_end = GridLine::Line(2);
        s.width = SizeValue::percent(100.0);
        s.height = SizeValue::percent(100.0);
    });
    let f = t.run(400.0, 400.0);
    let g = rect(&f, grid);
    assert_eq!((g.width, g.height), (100.0, 100.0));
    let a = rect(&f, abspos);
    assert_eq!((a.width, a.height), (50.0, 50.0));
}

#[test]
fn white_space_only_text_in_a_grid_is_not_rendered_even_when_preserved() {
    // css-grid/grid-items/whitespace-in-grid-item-001.html: `white-space: pre` does not make a run of
    // spaces, tabs and newlines a grid item (css-grid-2 §6).
    let mut t = T::new();
    let r0 = t.root();
    let grid = t.doc.block(r0, |s| {
        s.display = Display::GRID;
        s.white_space_collapse = WhiteSpaceCollapse::Preserve;
    });
    t.doc.block(grid, |s| s.width = SizeValue::px(30.0));
    t.doc.text(grid, " \t\n  ");
    let f = t.run(400.0, 400.0);
    assert_eq!(rect(&f, grid).height, 0.0);
}

#[test]
fn clearing_floats_do_not_add_up_in_a_max_content_contribution() {
    // css-grid/grid-model/grid-floats-no-intrude-002.html: four `float: left; clear: both` boxes of
    // 30px stack, so the item's max-content contribution (and a max-content column) is 30px.
    let mut t = T::new();
    let r0 = t.root();
    let grid = t.doc.block(r0, |s| {
        s.display = Display::GRID;
        s.width = SizeValue::MaxContent;
    });
    let item = t.doc.block(grid, |_| {});
    for _ in 0..4 {
        t.doc.block(item, |s| {
            s.float = Float::Left;
            s.clear = Clear::Both;
            s.width = SizeValue::px(30.0);
            s.height = SizeValue::px(10.0);
        });
    }
    let f = t.run(400.0, 400.0);
    assert_eq!(rect(&f, grid).width, 30.0);
}

#[test]
fn grid_item_not_stretched_in_the_block_axis_is_as_tall_as_its_content_at_its_width() {
    // An item that `align-self` does not stretch (css-align-3 §6.1, css-grid-2 §6.2) takes its
    // content's height at its used width (CSS 2 §10.6.3), whether that width is its own `width` or
    // the stretched one. The content has inline-size containment (CSS Contain 2 §3.2), so its
    // max-content width is zero: two 150px floats are side by side in the item's 400px and would
    // stack at the content's shrink-to-fit width.
    for width in [
        SizeValue::percent(100.0),
        SizeValue::px(400.0),
        SizeValue::Auto,
    ] {
        let mut t = T::new();
        let r0 = t.root();
        let grid = t.doc.block(r0, |s| {
            s.display = Display::GRID;
            s.width = SizeValue::px(400.0);
            s.height = SizeValue::px(100.0);
            s.align_items = Align::Center;
        });
        let item = t.doc.block(grid, |s| s.width = width);
        let contained = t.doc.block(item, |s| {
            s.display = Display::FLOW_ROOT;
            s.size_containment = SizeContainment {
                width: true,
                ..Default::default()
            };
        });
        for _ in 0..2 {
            t.doc.block(contained, |s| {
                s.float = Float::Left;
                s.width = SizeValue::px(150.0);
                s.height = SizeValue::px(10.0);
            });
        }
        let f = t.run(800.0, 600.0);
        let (g, i) = (rect(&f, grid), rect(&f, item));
        assert_eq!((i.width, i.height), (400.0, 10.0), "width: {width:?}");
        assert_eq!(i.y - g.y, 45.0, "width: {width:?}");
    }
}

#[test]
fn aspect_ratio_height_of_a_grid_does_not_go_below_its_content() {
    // css-grid/alignment/grid-content-distribution-029.html: 50px wide with `aspect-ratio: 2` is 25px
    // tall, but `min-height: auto` makes the 100px item's height the minimum (css-sizing-4 §5.1).
    let mut t = T::new();
    let r0 = t.root();
    let grid = t.doc.block(r0, |s| {
        s.display = Display::GRID;
        s.width = SizeValue::px(100.0);
        s.max_width = MaxSizeValue::LengthPercentage(LengthPercentage::px(50.0));
        s.align_content = Align::Center;
        s.aspect_ratio = AspectRatio {
            auto: false,
            ratio: Some(2.0),
        };
    });
    let item = t.doc.block(grid, |s| {
        s.width = SizeValue::px(100.0);
        s.height = SizeValue::px(100.0);
    });
    let f = t.run(400.0, 400.0);
    assert_eq!(rect(&f, grid).height, 100.0);
    assert_eq!(rect(&f, item).y, rect(&f, grid).y);
}

#[test]
fn an_empty_item_gives_its_auto_row_a_zero_growth_limit() {
    // css-grid-2 §12.5 step 2: a track's growth limit is the largest max-content contribution of its
    // span-1 items, zero for an empty one; §12.5.1 then gives a spanning item's space "up to limits",
    // so all 40px go to the second `auto` row (which has no item of its own) and the first stays 0px
    // tall.
    let mut t = T::new();
    let r0 = t.root();
    let auto = || TrackListItem::Track(TrackSize::Breadth(TrackBreadth::Auto));
    let grid = t.doc.block(r0, |s| {
        s.display = Display::GRID;
        s.width = SizeValue::px(300.0);
        s.grid_template_rows = tracks(vec![auto(), auto(), px_track(10.0)]);
    });
    let empty = t.doc.block(grid, |s| {
        s.grid_row_start = GridLine::Line(1);
        s.grid_row_end = GridLine::Line(2);
    });
    let spanning = t.doc.block(grid, |s| {
        s.grid_row_start = GridLine::Line(1);
        s.grid_row_end = GridLine::Span(2);
        s.height = SizeValue::px(40.0);
    });
    let last = t.doc.block(grid, |s| {
        s.grid_row_start = GridLine::Line(3);
        s.grid_row_end = GridLine::Line(4);
    });
    let f = t.run(400.0, 400.0);
    let g = rect(&f, grid);
    assert_eq!(rect(&f, empty).height, 0.0);
    assert_eq!(rect(&f, spanning).height, 40.0);
    assert_eq!(rect(&f, last).y - g.y, 40.0);
}

#[test]
fn grid_lanes_items_go_to_the_highest_tracks_within_the_tie_threshold() {
    // css-grid-3 §4.4: each auto-placed item goes to the line whose tracks' running positions are
    // lowest, the first one at or after the placement cursor among those within `fit-tolerance`
    // (1em: 16px); an explicitly placed item takes its own tracks. §5: the container's block size
    // is the stacking range.
    let mut t = T::new();
    let r0 = t.root();
    let grid = t.doc.block(r0, |s| {
        s.display = Display::GRID;
        s.grid_lanes = true;
        s.width = SizeValue::px(320.0);
        s.column_gap = Some(LengthPercentage::px(10.0));
        s.row_gap = Some(LengthPercentage::px(10.0));
        s.grid_template_columns = tracks(vec![px_track(100.0), px_track(100.0), px_track(100.0)]);
    });
    let item = |t: &mut T, height: f32, column: (GridLine, GridLine)| {
        t.doc.block(grid, |s| {
            s.height = SizeValue::px(height);
            (s.grid_column_start, s.grid_column_end) = column;
        })
    };
    let auto = (GridLine::Auto, GridLine::Auto);
    let a = item(&mut t, 50.0, auto.clone());
    let b = item(&mut t, 30.0, auto.clone());
    let c = item(&mut t, 70.0, auto.clone());
    // Lowest is column 2 at 40; column 1 at 60 is 20px further, outside the threshold.
    let d = item(&mut t, 20.0, auto.clone());
    // Spanning 2: lines 1 (max 70) and 2 (max 80).
    let e = item(&mut t, 40.0, (GridLine::Auto, GridLine::Span(2)));
    let f3 = item(&mut t, 10.0, (GridLine::Line(3), GridLine::Auto));
    let f = t.run(800.0, 600.0);
    let g = rect(&f, grid);
    let at = |n| {
        let r = rect(&f, n);
        (r.x - g.x, r.y - g.y, r.width)
    };
    assert_eq!(at(a), (0.0, 0.0, 100.0));
    assert_eq!(at(b), (110.0, 0.0, 100.0));
    assert_eq!(at(c), (220.0, 0.0, 100.0));
    assert_eq!(at(d), (110.0, 40.0, 100.0));
    assert_eq!(at(e), (0.0, 70.0, 210.0));
    assert_eq!(at(f3), (220.0, 80.0, 100.0));
    assert_eq!(g.height, 110.0);
}

#[test]
fn a_size_contained_grid_with_an_intrinsic_width_keyword_takes_its_contain_intrinsic_size() {
    // CSS Contain 2 §3.2, CSS Sizing 4 §5.1 (grid-lanes-contain-intrinsic-size-004): under size
    // containment the min-content width of a grid (or grid lanes) container is that of the box with
    // no content, `contain-intrinsic-width` here, also when its own `width` is `min-content`.
    for lanes in [false, true] {
        let mut t = T::new();
        let r0 = t.root();
        let grid = t.doc.block(r0, |s| {
            s.display = Display::GRID;
            s.grid_lanes = lanes;
            s.width = SizeValue::MinContent;
            s.size_containment = SizeContainment {
                width: true,
                height: true,
                intrinsic_width: Some(111.0),
                intrinsic_height: Some(222.0),
            };
        });
        let f = t.run(400.0, 400.0);
        let g = rect(&f, grid);
        assert_eq!((g.width, g.height), (111.0, 222.0), "lanes: {lanes}");
    }
}

#[test]
fn a_row_lanes_items_sizing_keyword_width_counts_in_the_containers_min_content_width() {
    // css-grid-3 §5 (row-intrinsic-inline-container-size): stacked in the inline axis, an item with
    // `width: max-content` takes its max-content width when the container is measured for its
    // min-content width, as a grid item's contributions do (css-grid-2 §6.6).
    let mut t = T::new();
    let r0 = t.root();
    let grid = t.doc.block(r0, |s| {
        s.display = Display::GRID;
        s.grid_lanes = true;
        s.width = SizeValue::MinContent;
        s.grid_template_rows = tracks(vec![px_track(20.0), px_track(20.0)]);
    });
    let item = t.doc.block(grid, |s| s.width = SizeValue::MaxContent);
    for _ in 0..2 {
        t.doc.block(item, |s| {
            s.float = Float::Left;
            s.width = SizeValue::px(50.0);
            s.height = SizeValue::px(10.0);
        });
    }
    let f = t.run(400.0, 400.0);
    assert_eq!(rect(&f, item).width, 100.0);
    assert_eq!(rect(&f, grid).width, 100.0);
}

#[test]
fn row_lanes_items_in_one_row_share_a_baseline_that_sizes_the_row() {
    // css-grid-3 §6.5 and §3.4.2 (grid-lanes-baseline-alignment-affects-intrinsic-size-001): with rows
    // as the grid axis, `align-items: baseline` aligns the items that start in the same row as in a grid
    // container, and the shim adds to the row's size. Ahem 10px: a line's baseline is 8px down.
    let mut t = T::new();
    let r0 = t.root();
    let grid = t.doc.block(r0, |s| {
        s.display = Display::GRID;
        s.grid_lanes = true;
        s.width = SizeValue::px(100.0);
        s.align_items = Align::Baseline;
        s.grid_template_rows = tracks(vec![TrackListItem::Track(TrackSize::Breadth(
            TrackBreadth::Auto,
        ))]);
    });
    let item = |t: &mut T, height: f32, above: f32| {
        let item = t.doc.block(grid, |s| {
            s.width = SizeValue::px(40.0);
            s.height = SizeValue::px(height);
            s.grid_row_start = GridLine::Line(1);
        });
        t.doc.block(item, |s| s.height = SizeValue::px(above));
        t.doc.text(item, "x");
        item
    };
    // baselines 58 and 8
    let tall = item(&mut t, 60.0, 50.0);
    let short = item(&mut t, 30.0, 0.0);
    let f = t.run(400.0, 400.0);
    assert_eq!(rect(&f, tall).y, 0.0);
    assert_eq!(rect(&f, short).x, 40.0);
    assert_eq!(rect(&f, short).y, 50.0);
    assert_eq!(rect(&f, grid).height, 80.0);
}

#[test]
fn auto_repetitions_count_a_percentage_min_width_of_a_shrink_to_fit_grid() {
    // css-grid-2 §7.2.3.2 (grid-lanes column-auto-repeat-006): an inline grid with `min-width: 60%`
    // of a 100px containing block has the smallest number of 50px repetitions that fills 60px, two,
    // so it is 100px wide, also after the containing block's width changes from zero.
    for lanes in [false, true] {
        let mut t = T::new();
        let r0 = t.root();
        let p = t.doc.block(r0, |s| s.width = SizeValue::px(0.0));
        let grid = t.doc.element(p, "span", |s| {
            s.display = Display::INLINE_GRID;
            s.grid_lanes = lanes;
            s.height = SizeValue::px(10.0);
            s.min_width = SizeValue::percent(60.0);
            s.grid_template_columns = tracks(vec![TrackListItem::Repeat {
                count: RepeatCount::AutoFill,
                tracks: vec![TrackSize::Breadth(TrackBreadth::LengthPercentage(
                    LengthPercentage::px(50.0),
                ))],
                line_names: Vec::new(),
            }]);
        });
        t.run(400.0, 400.0);
        t.doc.restyle(p, |s| s.width = SizeValue::px(100.0));
        t.layout.update(
            &t.doc.dom,
            t.doc.document,
            &t.doc.styles,
            &crate::TreeChanges {
                restyled: vec![crate::ElementChange::restyled(
                    p,
                    crate::BoxDamage::Relayout,
                    false,
                )],
                ..Default::default()
            },
        );
        let f = t.relayout();
        assert_eq!(rect(&f, grid).width, 100.0, "lanes: {lanes}");
    }
}

#[test]
fn grid_lanes_intrinsic_auto_repetitions_are_counted_with_their_hypothetical_size() {
    // css-grid-3 §3.1.1: `repeat(auto-fill, auto)` sizes its track hypothetically from the items
    // (50px wide here), so 200px holds four repetitions and the fifth item goes back to the first.
    let mut t = T::new();
    let r0 = t.root();
    let grid = t.doc.block(r0, |s| {
        s.display = Display::GRID;
        s.grid_lanes = true;
        s.width = SizeValue::px(200.0);
        s.fit_tolerance = Some(LengthPercentage::px(0.0));
        s.grid_template_columns = tracks(vec![TrackListItem::Repeat {
            count: RepeatCount::AutoFill,
            tracks: vec![TrackSize::Breadth(TrackBreadth::Auto)],
            line_names: Vec::new(),
        }]);
    });
    let items: Vec<_> = (0..5)
        .map(|_| {
            t.doc.block(grid, |s| {
                s.width = SizeValue::px(50.0);
                s.height = SizeValue::px(10.0);
            })
        })
        .collect();
    let f = t.run(400.0, 400.0);
    let g = rect(&f, grid);
    let at = |n| {
        let r = rect(&f, n);
        (r.x - g.x, r.y - g.y)
    };
    assert_eq!(at(items[3]), (150.0, 0.0));
    assert_eq!(at(items[4]), (0.0, 10.0));
}

#[test]
fn grid_lanes_intrinsic_repetitions_take_the_tracks_max_content_size() {
    // css-grid-3 §3.1.1, css-grid-2 §12.5 (column-auto-repeat-auto-027): an item whose min-content
    // contribution is zero (`min-width: 0` here, with 120px of content) still makes the hypothetical
    // `auto` track 120px, its growth limit, so 400px holds three repetitions, not one per pixel.
    let mut t = T::new();
    let r0 = t.root();
    let grid = t.doc.block(r0, |s| {
        s.display = Display::GRID;
        s.grid_lanes = true;
        s.width = SizeValue::px(400.0);
        s.fit_tolerance = Some(LengthPercentage::px(0.0));
        s.column_gap = Some(LengthPercentage::px(10.0));
        s.grid_template_columns = tracks(vec![TrackListItem::Repeat {
            count: RepeatCount::AutoFill,
            tracks: vec![TrackSize::Breadth(TrackBreadth::Auto)],
            line_names: Vec::new(),
        }]);
    });
    let items: Vec<_> = (0..4)
        .map(|_| {
            let item = t.doc.block(grid, |s| {
                s.min_width = SizeValue::px(0.0);
                s.overflow_x = Overflow::Hidden;
                s.overflow_y = Overflow::Hidden;
            });
            t.doc.block(item, |s| {
                s.width = SizeValue::px(120.0);
                s.height = SizeValue::px(10.0);
            });
            item
        })
        .collect();
    let f = t.run(800.0, 400.0);
    let g = rect(&f, grid);
    let r = rect(&f, items[0]);
    assert!((r.width - 380.0 / 3.0).abs() < 0.02, "width {}", r.width);
    assert_eq!(rect(&f, items[3]).x - g.x, 0.0);
}

#[test]
fn auto_repetitions_floor_each_track_at_one_pixel() {
    // css-grid-2 §7.2.3.2: to count auto repetitions, each track's size is floored at 1px. Zero-wide
    // tracks with a 9px gap in 100px give 1 + floor(99 / 10) = 10 repetitions, not
    // 1 + floor(100 / 9) = 12, so the eleventh item starts a second row (a second item in its lane).
    for lanes in [false, true] {
        let mut t = T::new();
        let r0 = t.root();
        let grid = t.doc.block(r0, |s| {
            s.display = Display::GRID;
            s.grid_lanes = lanes;
            s.width = SizeValue::px(100.0);
            s.fit_tolerance = Some(LengthPercentage::px(0.0));
            s.column_gap = Some(LengthPercentage::px(9.0));
            s.grid_template_columns = tracks(vec![TrackListItem::Repeat {
                count: RepeatCount::AutoFill,
                tracks: vec![TrackSize::Breadth(TrackBreadth::LengthPercentage(
                    LengthPercentage::px(0.0),
                ))],
                line_names: Vec::new(),
            }]);
        });
        let items: Vec<_> = (0..11)
            .map(|_| t.doc.block(grid, |s| s.height = SizeValue::px(10.0)))
            .collect();
        let f = t.run(400.0, 400.0);
        let g = rect(&f, grid);
        let r = rect(&f, items[10]);
        assert_eq!((r.x - g.x, r.y - g.y), (0.0, 10.0), "lanes: {lanes}");
    }
}

#[test]
fn grid_lanes_auto_fit_occupies_the_unoccupied_tracks_among_the_first_n() {
    // css-grid-3 §3.3.1: with items in tracks 1 and 3 and three auto-placed items (N = 3), tracks 1 to 3 are
    // occupied and the auto-fit tracks after them collapse, so no auto-placed item goes to track 4: the second
    // and third auto-placed items stack in tracks 3 and 1.
    let mut t = T::new();
    let r0 = t.root();
    let grid = t.doc.block(r0, |s| {
        s.display = Display::GRID;
        s.grid_lanes = true;
        s.width = SizeValue::px(1000.0);
        s.fit_tolerance = Some(LengthPercentage::px(0.0));
        s.grid_template_columns = tracks(vec![TrackListItem::Repeat {
            count: RepeatCount::AutoFit,
            tracks: vec![TrackSize::Breadth(TrackBreadth::LengthPercentage(
                LengthPercentage::px(100.0),
            ))],
            line_names: Vec::new(),
        }]);
    });
    for col in [1, 3] {
        t.doc.block(grid, |s| {
            s.height = SizeValue::px(100.0);
            s.grid_column_start = GridLine::Line(col);
            s.grid_column_end = GridLine::Line(col + 1);
        });
    }
    let auto: Vec<_> = (0..3)
        .map(|_| t.doc.block(grid, |s| s.height = SizeValue::px(100.0)))
        .collect();
    let f = t.run(1200.0, 600.0);
    let g = rect(&f, grid);
    let at = |node| {
        let r = rect(&f, node);
        (r.x - g.x, r.y - g.y)
    };
    assert_eq!(at(auto[0]), (100.0, 0.0));
    assert_eq!(at(auto[1]), (200.0, 100.0));
    assert_eq!(at(auto[2]), (0.0, 100.0));
}

#[test]
fn an_empty_row_lanes_container_takes_no_block_size_from_its_tracks() {
    // css-grid/grid-lanes/track-sizing/auto-repeat/row-auto-repeat-006: `min-height: 60px` gives two 50px
    // auto-fill rows (css-grid-2 §7.2.3.2), but with no item in them the container is only its min-height tall.
    let mut t = T::new();
    let r0 = t.root();
    let grid = t.doc.block(r0, |s| {
        s.display = Display::GRID;
        s.grid_lanes = true;
        s.width = SizeValue::px(100.0);
        s.min_height = SizeValue::px(60.0);
        s.grid_template_rows = tracks(vec![TrackListItem::Repeat {
            count: RepeatCount::AutoFill,
            tracks: vec![TrackSize::Breadth(TrackBreadth::LengthPercentage(
                LengthPercentage::px(50.0),
            ))],
            line_names: Vec::new(),
        }]);
    });
    let f = t.run(400.0, 400.0);
    assert_eq!(rect(&f, grid).height, 60.0);

    // grid-lanes-contain-intrinsic-size-row-004: under size containment the items are ignored, not missing,
    // and the container is as tall as its rows (two 35px rows and a 5px gap)
    let mut t = T::new();
    let r0 = t.root();
    let grid = t.doc.block(r0, |s| {
        s.display = Display::GRID;
        s.grid_lanes = true;
        s.width = SizeValue::px(100.0);
        s.row_gap = Some(LengthPercentage::px(5.0));
        s.size_containment = SizeContainment {
            width: true,
            height: true,
            ..Default::default()
        };
        s.grid_template_rows = tracks(vec![px_track(35.0), px_track(35.0)]);
    });
    for _ in 0..4 {
        t.doc.block(grid, |s| s.height = SizeValue::px(20.0));
    }
    let f = t.run(400.0, 400.0);
    assert_eq!(rect(&f, grid).height, 75.0);
}

#[test]
fn a_subgrids_areas_add_no_tracks_in_its_subgridded_axis() {
    // css-grid/grid-lanes/subgrid/.../column-line-names-013: a subgrid spanning one column whose
    // `grid-template-areas` is two columns wide; its explicit grid there is its span (css-grid-2 §9), so the
    // item in the area fills the one column (an item past the parent's tracks panicked)
    for lanes in [false, true] {
        let mut t = T::new();
        let r0 = t.root();
        let grid = t.doc.block(r0, |s| {
            s.display = Display::GRID;
            s.grid_lanes = lanes;
            s.width = SizeValue::px(100.0);
            s.grid_template_columns = tracks(vec![px_track(100.0)]);
        });
        let sub = t.doc.block(grid, |s| {
            s.display = Display::GRID;
            s.grid_template_subgrid = (true, false);
            s.grid_template_areas = Some(GridTemplateAreas {
                areas: vec![GridArea {
                    name: "item".into(),
                    row_start: 1,
                    row_end: 3,
                    column_start: 1,
                    column_end: 3,
                }],
                rows: 2,
                columns: 2,
            });
        });
        let item = t.doc.block(sub, |s| {
            s.height = SizeValue::px(100.0);
            s.grid_row_start = GridLine::Named("item".into(), 0);
            s.grid_row_end = GridLine::Named("item".into(), 0);
            s.grid_column_start = GridLine::Named("item".into(), 0);
            s.grid_column_end = GridLine::Named("item".into(), 0);
        });
        let f = t.run(400.0, 400.0);
        let r = rect(&f, item);
        assert_eq!((r.width, r.height), (100.0, 100.0), "lanes: {lanes}");
    }
}

#[test]
fn an_auto_placed_subgrid_in_grid_lanes_takes_none_of_its_line_names() {
    // css-grid/grid-lanes/subgrid/.../column-line-names-016: an auto-placed subgrid's place in a grid lanes
    // container is only known after track sizing, so it takes none of the container's line names. With no
    // line `a` in the subgrid, `span a / a 8` spans the whole subgrid (the implicit lines named `a` are
    // clamped away); with the container's `a` on its last line it would span only the last column.
    let mut t = T::new();
    let r0 = t.root();
    let a: std::sync::Arc<str> = "a".into();
    let grid = t.doc.block(r0, |s| {
        s.display = Display::GRID;
        s.grid_lanes = true;
        s.width = SizeValue::px(40.0);
        s.grid_template_columns = TrackList {
            items: (0..4).map(|_| px_track(10.0)).collect(),
            line_names: vec![
                Vec::new(),
                Vec::new(),
                vec![a.clone()],
                vec![a.clone()],
                vec![a.clone()],
            ],
        };
    });
    let sub = t.doc.block(grid, |s| {
        s.display = Display::GRID;
        s.grid_template_subgrid = (true, false);
        s.grid_column_start = GridLine::Auto;
        s.grid_column_end = GridLine::Span(2);
    });
    let x = t.doc.block(sub, |s| {
        s.height = SizeValue::px(10.0);
        s.grid_column_start = GridLine::NamedSpan(a.clone(), 1);
        s.grid_column_end = GridLine::Named(a.clone(), 8);
    });
    let f = t.run(400.0, 400.0);
    let (g, r) = (rect(&f, grid), rect(&f, x));
    assert_eq!((r.x - g.x, r.width), (0.0, 20.0));
}

#[test]
fn a_row_subgrid_in_row_lanes_takes_the_lanes_rows() {
    // css-grid-3 §3.2: a subgrid in a grid lanes container takes the container's tracks in the grid axis,
    // and its items size them: the second row grows to the subgrid's 70px item
    let mut t = T::new();
    let r0 = t.root();
    let grid = t.doc.block(r0, |s| {
        s.display = Display::GRID;
        s.grid_lanes = true;
        s.width = SizeValue::px(300.0);
        s.grid_template_rows = tracks(vec![
            px_track(50.0),
            TrackListItem::Track(TrackSize::Breadth(TrackBreadth::Auto)),
        ]);
    });
    let sub = t.doc.block(grid, |s| {
        s.display = Display::GRID;
        s.grid_template_subgrid = (false, true);
        s.grid_template_columns = tracks(vec![px_track(40.0)]);
        s.grid_row_start = GridLine::Line(1);
        s.grid_row_end = GridLine::Line(3);
    });
    let first = t.doc.block(sub, |s| s.height = SizeValue::px(10.0));
    let second = t.doc.block(sub, |s| s.height = SizeValue::px(70.0));
    let f = t.run(400.0, 400.0);
    let (g, a, b) = (rect(&f, grid), rect(&f, first), rect(&f, second));
    assert_eq!((a.y - g.y, b.y - g.y), (0.0, 50.0));
    assert_eq!(g.height, 120.0);
}

#[test]
fn grid_lanes_row_lanes_stack_items_inline_at_their_own_width() {
    // css-grid-3 §2.3: with only `grid-template-rows`, the rows are the grid axis and items stack
    // in the inline axis, each at its fit-content width (§6.4: at the start of its slot).
    let mut t = T::new();
    let r0 = t.root();
    let grid = t.doc.block(r0, |s| {
        s.display = Display::GRID;
        s.grid_lanes = true;
        s.width = SizeValue::px(300.0);
        s.column_gap = Some(LengthPercentage::px(5.0));
        s.row_gap = Some(LengthPercentage::px(5.0));
        s.grid_template_rows = tracks(vec![px_track(30.0), px_track(30.0)]);
    });
    let item = |t: &mut T, width: f32| t.doc.block(grid, |s| s.width = SizeValue::px(width));
    let a = item(&mut t, 50.0);
    let b = item(&mut t, 80.0);
    let c = item(&mut t, 20.0);
    let f = t.run(800.0, 600.0);
    let g = rect(&f, grid);
    let at = |n| {
        let r = rect(&f, n);
        (r.x - g.x, r.y - g.y, r.height)
    };
    assert_eq!(at(a), (0.0, 0.0, 30.0));
    assert_eq!(at(b), (0.0, 35.0, 30.0));
    assert_eq!(at(c), (55.0, 0.0, 30.0));
    assert_eq!(g.height, 65.0);
}
