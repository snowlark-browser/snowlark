//! Snowlark patch: grid lanes layout (CSS Grid Layout Module Level 3, <https://drafts.csswg.org/css-grid-3/>).
//!
//! A grid lanes container lays its items out in the tracks of one axis (the grid axis), sized as grid tracks,
//! and stacks them freely in the other (the stacking axis): each auto-placed item goes to the tracks that would
//! place it highest (§4.4).
#[cfg(feature = "content_size")]
use super::super::common::scrollable_overflow::{ScrollableOverflowContainer, finalize_scrollable_overflow};
use super::alignment::{align_and_position_item, align_tracks};
use super::explicit_grid::{AutoRepeatStrategy, compute_explicit_grid_size_in_axis_with, initialize_grid_tracks};
use super::subgrid;
use super::track_sizing::{
    determine_if_item_crosses_flexible_or_intrinsic_tracks, resolve_item_baselines, resolve_item_track_indexes,
    track_sizing_algorithm,
};
use super::types::{GridItem, GridTrack, NamedLineResolver, TrackCounts};
use super::{
    DetailedGridInfo, DetailedGridItemsInfo, DetailedGridTracksInfo, GridContainerConstants, MAX_GRID_TRACKS,
    OriginZeroLine, compute_container_constants, resolve_static_position_grid_area,
};
use crate::compute::common::alignment::{apply_alignment_fallback, compute_alignment_offset};
use crate::geometry::{AbsoluteAxis, AbstractAxis, InBothAbsAxis, Line, Point, Rect, Size};
use crate::style::{
    AlignContent, AlignContentKeyword, AlignItems, AlignSelf, AvailableSpace, GenericGridTemplateComponent, GridLanes,
    LengthPercentage, MaxTrackSizingFunction, MinTrackSizingFunction, OriginZeroGridPlacement, RepetitionCount,
};
use crate::style_helpers::*;
use crate::tree::{
    AxisStaticPosition, Baselines, Layout, LayoutInput, LayoutOutput, LayoutPartialTreeExt, NodeId, OofCandidate,
    OofCandidates, OofPositioningArea, RunMode, SizingMode,
};
use crate::util::sys::{GridTrackVec, Vec, f32_max};
use crate::util::{MaybeMath, ResolveOrZero};
use crate::{BoxGenerationMode, CoreStyle, GenericRepetition, GridContainerStyle, GridItemStyle, LayoutGridContainer, RequestedAxis};

/// Running positions within this distance of each other are tied (layout's precision, 1/64 px)
const TIE_EPSILON: f32 = 1.0 / 64.0;

/// An item's place: its first track (0 is the first track of the implicit grid), its span, the running position
/// it starts at in the stacking axis, and its outer size there
#[derive(Clone, Copy)]
struct Slot {
    start: usize,
    span: usize,
    position: f32,
    outer: f32,
}

/// The tracks of the grid axis and of the stacking axis as (columns, rows)
fn by_abs<'a>(
    rows_are_grid: bool,
    grid: &'a mut [GridTrack],
    stack: &'a mut [GridTrack],
) -> (&'a mut [GridTrack], &'a mut [GridTrack]) {
    if rows_are_grid { (stack, grid) } else { (grid, stack) }
}

/// Grid lanes layout (css-grid-3 §2-§8)
pub(super) fn grid_lanes_layout<Tree: LayoutGridContainer>(
    tree: &mut Tree,
    node: NodeId,
    inputs: LayoutInput,
    lanes: GridLanes,
) -> LayoutOutput {
    let LayoutInput { known_dimensions, run_mode, .. } = inputs;
    let style = tree.get_grid_container_style(node);
    let constants = compute_container_constants(tree, &style, inputs);
    let GridContainerConstants {
        direction,
        contain,
        containing_block_claims,
        padding,
        border,
        padding_border_size,
        min_size,
        max_size,
        preferred_size,
        scrollbar_gutter,
        #[cfg(feature = "content_size")]
        is_scroll_container,
        content_box_inset,
        align_content,
        justify_content,
        align_items,
        justify_items,
        available_grid_space,
        outer_node_size,
        inner_min_size,
        inner_max_size,
        inner_node_size,
    } = constants;

    if run_mode == RunMode::ComputeSize {
        if let Size { width: Some(width), height: Some(height) } = outer_node_size {
            return LayoutOutput::from_outer_size(Size { width, height });
        }
        if inputs.axis == RequestedAxis::Horizontal {
            if let Some(width) = outer_node_size.width {
                return LayoutOutput::from_outer_size(Size { width, height: 0.0 });
            }
        }
    }

    // §3.1.1: an auto-repeat listing with intrinsic tracks counts its repetitions with their hypothetical sizes
    drop(style);
    let (grid_alignment, stack_alignment) =
        if lanes.rows { (align_content, justify_content) } else { (justify_content, align_content) };
    let hypothetical = intrinsic_repeat_sizes(
        tree,
        node,
        lanes.rows,
        (align_items, justify_items),
        (inner_min_size, inner_max_size, inner_node_size),
        available_grid_space,
        stack_alignment,
    );
    let style = tree.get_grid_container_style(node);

    // §2.3: the grid axis holds the tracks; items stack in the other
    let rows_are_grid = lanes.rows;
    let (grid_axis, grid_abs) =
        if rows_are_grid { (AbstractAxis::Block, AbsoluteAxis::Vertical) } else { (AbstractAxis::Inline, AbsoluteAxis::Horizontal) };
    let stack_axis = grid_axis.other();
    let stack_abs = grid_abs.other_axis();
    let is_rtl = direction.is_rtl();

    // §3.1: the explicit grid of the grid axis, formed as for a grid container. The stacking axis has none.
    let auto_fit_container_size = outer_node_size
        .or(max_size)
        .or(min_size)
        .maybe_clamp(min_size, max_size)
        .maybe_max(padding_border_size)
        .maybe_sub(content_box_inset.sum_axes());
    let auto_repeat_fit_strategy = outer_node_size.or(max_size).map(|val| match val {
        Some(_) => AutoRepeatStrategy::MaxRepetitionsThatDoNotOverflow,
        None => AutoRepeatStrategy::MinRepetitionsThatDoOverflow,
    });
    let (repetitions, template_count) = compute_explicit_grid_size_in_axis_with(
        &style,
        auto_fit_container_size.get(grid_axis),
        auto_repeat_fit_strategy.get(grid_axis),
        |val, basis| tree.calc(val, basis),
        grid_abs,
        hypothetical.as_deref(),
    );
    let (column_repetitions, row_repetitions) = if rows_are_grid { (0, repetitions) } else { (repetitions, 0) };
    let mut name_resolver = NamedLineResolver::new(&style, column_repetitions, row_repetitions);
    let area_count = if rows_are_grid { name_resolver.area_row_count() } else { name_resolver.area_column_count() };
    let explicit = template_count.max(area_count).min(MAX_GRID_TRACKS);
    if rows_are_grid {
        name_resolver.set_explicit_row_count(explicit);
        name_resolver.set_explicit_column_count(0);
    } else {
        name_resolver.set_explicit_column_count(explicit);
        name_resolver.set_explicit_row_count(0);
    }
    let mut detailed_column_line_names = name_resolver.detailed_line_names(AbsoluteAxis::Horizontal);
    let mut detailed_row_line_names = name_resolver.detailed_line_names(AbsoluteAxis::Vertical);

    // The items, in order-modified document order, with their placement in the grid axis (§4.1). Items start
    // their slot in the stacking axis (§6.4).
    let mut items: Vec<GridItem> = Vec::new();
    let mut placements: Vec<Line<OriginZeroGridPlacement>> = Vec::new();
    for (index, child) in tree.child_ids(node).enumerate() {
        let child_style = tree.get_grid_child_style(child);
        if child_style.box_generation_mode() == BoxGenerationMode::None || child_style.position().is_out_of_flow() {
            continue;
        }
        placements.push(if rows_are_grid {
            name_resolver.resolve_row_names(&child_style.grid_row()).into_origin_zero(explicit)
        } else {
            name_resolver.resolve_column_names(&child_style.grid_column()).into_origin_zero(explicit)
        });
        // §3.2: a subgrid takes the container's tracks in the grid axis; the stacking axis has none to give
        let subgrid_axes = child_style.subgrid();
        let subgrid_axes = Size {
            width: subgrid_axes.width && !rows_are_grid,
            height: subgrid_axes.height && rows_are_grid,
        };
        let mut item = GridItem::new_with_style_and_order(child, child_style, align_items, justify_items, index as u16);
        if subgrid_axes.width || subgrid_axes.height {
            subgrid::mark_subgrid(&mut item, subgrid_axes);
        }
        start_in_stacking_axis(&mut item, stack_axis);
        items.push(item);
    }
    let definite: Vec<Option<Line<OriginZeroLine>>> =
        placements.iter().map(|p| p.is_definite().then(|| p.resolve_definite_grid_lines())).collect();
    let spans: Vec<u16> = placements
        .iter()
        .zip(&definite)
        .map(|(p, d)| match d {
            Some(lines) => (lines.end.0 - lines.start.0).max(1) as u16,
            None => p.indefinite_span().clamp(1, MAX_GRID_TRACKS),
        })
        .collect();

    // The implicit grid (§3): explicitly placed items add tracks before or after the explicit grid, and an
    // auto-placed item with a span larger than the grid adds tracks after it.
    let mut negative = 0u16;
    let mut positive = 0u16;
    let mut auto_span = 0u16;
    let mut auto_span_sum = 0usize;
    for (d, &span) in definite.iter().zip(&spans) {
        match d {
            Some(lines) => {
                negative = negative.max(lines.start.implied_negative_implicit_tracks());
                positive = positive.max(lines.end.implied_positive_implicit_tracks(explicit));
            }
            None => {
                auto_span = auto_span.max(span);
                auto_span_sum += span as usize;
            }
        }
    }
    let total = negative + explicit + positive;
    if auto_span > total {
        positive += auto_span - total;
    }
    let counts = TrackCounts::from_raw(negative, explicit, positive);
    let track_count = counts.len();

    // §3.3.1: an auto-fit repetition's tracks are occupied when an explicitly placed item is in them, and the
    // unoccupied tracks are occupied up to the Nth track of the grid, N the sum of the spans of the auto-placed
    // items (the tracks are counted from the first one, occupied or not: with items in tracks 1 and 3 and three
    // auto-placed items, tracks 1 to 3 are occupied and track 4 is collapsed)
    let mut occupied: Vec<bool> = (0..track_count).map(|index| index < auto_span_sum).collect();
    for lines in definite.iter().flatten() {
        let range = counts.oz_line_range_to_track_range(*lines);
        for track in range.start.max(0) as usize..(range.end.max(0) as usize).min(track_count) {
            occupied[track] = true;
        }
    }
    let mut grid_tracks: Vec<GridTrack> = GridTrackVec::new();
    initialize_grid_tracks(&mut grid_tracks, counts, &style, grid_abs, repetitions, |index| occupied[index]);

    // The stacking axis is one track spanning the stacking range
    let stack_counts = TrackCounts::from_raw(0, 1, 0);
    let mut stack_tracks: Vec<GridTrack> = GridTrackVec::new();
    stack_tracks.push(GridTrack::gutter(LengthPercentage::length(0.0)));
    stack_tracks.push(GridTrack::new(MinTrackSizingFunction::AUTO, MaxTrackSizingFunction::AUTO));
    stack_tracks.push(GridTrack::gutter(LengthPercentage::length(0.0)));
    // The items' containing block in the stacking axis is the container's content box (§4.4.1); in the inline
    // axis an item without a definite size there is sized against the space available
    let stack_size = inner_node_size.get(stack_axis);
    let stack_estimate = stack_size.or(match stack_axis {
        AbstractAxis::Inline => available_grid_space.width.into_option(),
        AbstractAxis::Block => None,
    });
    stack_tracks[1].base_size = stack_estimate.unwrap_or(0.0);
    stack_tracks[1].growth_limit = stack_estimate.unwrap_or(f32::INFINITY);

    let gap = style.gap();
    let stack_gap = gap.get(stack_axis).resolve_or_zero(stack_size, |val, basis| tree.calc(val, basis));
    let fit_tolerance = lanes.fit_tolerance;
    drop(style);

    // §3.4 Grid axis track sizing: an explicitly placed item contributes to its tracks, an auto-placed one as if
    // it were placed at every line it could start at
    let (column_counts, row_counts) = if rows_are_grid { (stack_counts, counts) } else { (counts, stack_counts) };
    let mut sizing_items: Vec<GridItem> = Vec::new();
    let mut sizing_auto: Vec<bool> = Vec::new();
    for (index, item) in items.iter().enumerate() {
        let span = spans[index] as usize;
        let mut add = |tree: &mut Tree, lines: Line<OriginZeroLine>| {
            let child_style = tree.get_grid_child_style(item.node);
            let mut copy =
                GridItem::new_with_style_and_order(item.node, child_style, align_items, justify_items, item.source_order);
            if item.subgrid.width || item.subgrid.height {
                subgrid::mark_subgrid(&mut copy, item.subgrid);
            }
            start_in_stacking_axis(&mut copy, stack_axis);
            set_lines(&mut copy, rows_are_grid, lines);
            sizing_items.push(copy);
        };
        match definite[index] {
            Some(lines) => add(tree, lines),
            None => {
                for start in 0..=track_count.saturating_sub(span) {
                    if is_collapsed(&grid_tracks, start, span) {
                        continue;
                    }
                    add(tree, oz_lines(counts, start, span));
                }
            }
        }
        sizing_auto.resize(sizing_items.len(), definite[index].is_none());
    }
    resolve_item_track_indexes(&mut sizing_items, column_counts, row_counts);
    {
        let (columns, rows) = by_abs(rows_are_grid, &mut grid_tracks, &mut stack_tracks);
        determine_if_item_crosses_flexible_or_intrinsic_tracks(&mut sizing_items, columns, rows);
    }
    // §3.2 (css-grid-2 §9): the items of a subgrid take part in the sizing of the grid axis's tracks, from
    // each place the subgrid could have, as the subgrid's own contributions would
    let subgrid_gap = Size {
        width: gap.width.resolve_or_zero(inner_node_size.width, |val, basis| tree.calc(val, basis)),
        height: gap.height.resolve_or_zero(inner_node_size.width, |val, basis| tree.calc(val, basis)),
    };
    if sizing_items.iter().any(|item| item.subgrid.width || item.subgrid.height) {
        let mut subgrids = subgrid::collect_lanes_subgrids(
            tree,
            &mut sizing_items,
            &sizing_auto,
            &detailed_column_line_names,
            &detailed_row_line_names,
            subgrid_gap,
            inner_node_size.width,
        );
        let (columns, rows) = by_abs(rows_are_grid, &mut grid_tracks, &mut stack_tracks);
        subgrid::add_subgrid_items(
            tree,
            &mut subgrids,
            &mut sizing_items,
            columns,
            rows,
            column_counts,
            row_counts,
            subgrid_gap,
            rows_are_grid,
        );
    }
    // §6.5: baseline alignment in the grid axis works as in a grid container, and §3.4.2 adds the items'
    // shims to their contributions: items that start in the same row share a baseline. (Baselines are
    // horizontal, so only rows as the grid axis have them; the stacking axis has none.)
    if rows_are_grid && sizing_items.iter().any(|item| item.participates_in_baseline_alignment()) {
        // (`Inline`: the items are grouped by their placement in the other axis, the rows)
        resolve_item_baselines(tree, AbstractAxis::Inline, &mut sizing_items, inner_node_size);
    }
    track_sizing_algorithm(
        tree,
        grid_axis,
        inner_min_size.get(grid_axis),
        inner_max_size.get(grid_axis),
        grid_alignment,
        stack_alignment,
        available_grid_space,
        inner_node_size,
        &mut grid_tracks,
        &mut stack_tracks,
        &mut sizing_items,
        |track: &GridTrack, _, _| track.growth_limit.is_finite().then_some(track.base_size),
        false,
    );
    drop(sizing_items);

    // §5: the container's size in the grid axis is that of its tracks, as for a grid container
    let resolved_style_size = known_dimensions.or(preferred_size);
    // An empty container with rows as its grid axis has no intrinsic block size: its tracks hold no item, so
    // only its own sizes (such as a min-height) give it one. In the inline axis the tracks still count, as for
    // a grid container, and so they do for a box measured without its children for size containment.
    let empty_rows = rows_are_grid && items.is_empty() && !tree.children_ignored(node);
    let grid_track_sum: f32 = if empty_rows { 0.0 } else { grid_tracks.iter().map(|track| track.base_size).sum() };
    let grid_inset = match grid_axis {
        AbstractAxis::Inline => content_box_inset.horizontal_axis_sum(),
        AbstractAxis::Block => content_box_inset.vertical_axis_sum(),
    };
    let stack_inset = match stack_axis {
        AbstractAxis::Inline => content_box_inset.horizontal_axis_sum(),
        AbstractAxis::Block => content_box_inset.vertical_axis_sum(),
    };
    let grid_border_box = resolved_style_size
        .get(grid_axis)
        .unwrap_or(grid_track_sum + grid_inset)
        .maybe_clamp(min_size.get(grid_axis), max_size.get(grid_axis))
        .max(padding_border_size.get(grid_axis));
    let grid_content = f32_max(0.0, grid_border_box - grid_inset);
    let grid_requested = match grid_abs {
        AbsoluteAxis::Horizontal => RequestedAxis::Horizontal,
        AbsoluteAxis::Vertical => RequestedAxis::Vertical,
    };
    if run_mode == RunMode::ComputeSize && inputs.axis == grid_requested {
        let mut size = Size::ZERO;
        size.set(grid_axis, grid_border_box);
        return LayoutOutput::from_outer_size(size);
    }

    // Align the tracks of the grid axis (§6.2, as in a grid container)
    match grid_axis {
        AbstractAxis::Inline => {
            let gutter = scrollbar_gutter.x.min(grid_content);
            align_tracks(
                grid_content,
                Line {
                    start: padding.left + if is_rtl { gutter } else { 0.0 },
                    end: padding.right + if is_rtl { 0.0 } else { gutter },
                },
                Line { start: border.left, end: border.right },
                &mut grid_tracks,
                justify_content,
                is_rtl,
            )
        }
        AbstractAxis::Block => align_tracks(
            grid_content,
            Line { start: padding.top, end: padding.bottom },
            Line { start: border.top, end: border.bottom },
            &mut grid_tracks,
            align_content,
            false,
        ),
    }

    // §4.4 Placement: each track keeps a running position. An auto-placed item goes to the line whose tracks
    // would place it highest (ties within the tie threshold go to the first line at or after the auto-placement
    // cursor), then is laid out, and its tracks' running positions move past it and the gap.
    let tie_threshold = match fit_tolerance {
        Some(tolerance) => tolerance.resolve_or_zero(Some(grid_content), |val, basis| tree.calc(val, basis)),
        None => f32::INFINITY,
    };
    let stack_space =
        stack_size.map(AvailableSpace::Definite).unwrap_or_else(|| available_grid_space.get(stack_axis));
    let inline_basis = match grid_axis {
        AbstractAxis::Inline => None,
        AbstractAxis::Block => stack_size.or(stack_estimate),
    };
    let mut running: Vec<f32> = (0..track_count).map(|_| 0.0).collect();
    let mut used: Vec<bool> = (0..track_count).map(|_| false).collect();
    let mut cursor = 0usize;
    let mut slots: Vec<Slot> = Vec::with_capacity(items.len());
    for (index, item) in items.iter_mut().enumerate() {
        let span = (spans[index] as usize).min(track_count.max(1));
        let start = match definite[index] {
            Some(lines) => counts.oz_line_to_next_track(lines.start).max(0) as usize,
            None => {
                let max_position = |start: usize| running[start..start + span].iter().copied().fold(0.0, f32_max);
                let candidates =
                    (0..=track_count.saturating_sub(span)).filter(|&start| !is_collapsed(&grid_tracks, start, span));
                let lowest = candidates.clone().map(max_position).fold(f32::INFINITY, f32::min);
                let tied = |&start: &usize| max_position(start) - lowest <= tie_threshold + TIE_EPSILON;
                let start = candidates.clone().filter(tied).find(|&start| start >= cursor);
                let start = start.or_else(|| candidates.clone().find(tied)).unwrap_or(0);
                cursor = start + span;
                start
            }
        };
        let span = span.min(track_count.saturating_sub(start)).max(1);
        let position = running[start..start + span].iter().copied().fold(0.0, f32_max);
        let area = track_area(&grid_tracks, start, span);
        let basis = inline_basis.unwrap_or(area);
        set_lines(item, rows_are_grid, oz_lines(counts, start, span));
        // A subgrid is laid out with the tracks it spans at its place
        if item.subgrid.width || item.subgrid.height {
            resolve_item_track_indexes(core::slice::from_mut(item), column_counts, row_counts);
            let (columns, rows): (&[GridTrack], &[GridTrack]) =
                if rows_are_grid { (&stack_tracks, &grid_tracks) } else { (&grid_tracks, &stack_tracks) };
            subgrid::set_lanes_subgrid_tracks(
                tree,
                item,
                definite[index].is_none(),
                &detailed_column_line_names,
                &detailed_row_line_names,
                subgrid_gap,
                inner_node_size.width,
                columns,
                rows,
                is_rtl,
            );
        }
        let outer = stacking_outer_size(tree, item, grid_axis, area, stack_size, stack_space, basis);
        for track in start..start + span {
            running[track] = position + outer + stack_gap;
            used[track] = true;
        }
        slots.push(Slot { start, span, position, outer });
    }

    // §5: the stacking range runs from the start of the first items (the start of the content box) to the
    // furthest end of the last ones
    let stacking_range = running
        .iter()
        .zip(&used)
        .filter(|(_, used)| **used)
        .map(|(position, _)| position - stack_gap)
        .fold(0.0, f32_max);
    let stack_border_box = resolved_style_size
        .get(stack_axis)
        .unwrap_or(stacking_range + stack_inset)
        .maybe_clamp(min_size.get(stack_axis), max_size.get(stack_axis))
        .max(padding_border_size.get(stack_axis));
    let mut container_border_box = Size::ZERO;
    container_border_box.set(grid_axis, grid_border_box);
    container_border_box.set(stack_axis, stack_border_box);
    if run_mode == RunMode::ComputeSize {
        return LayoutOutput::from_outer_size(container_border_box);
    }
    let stack_content = f32_max(0.0, stack_border_box - stack_inset);

    // §6.3: content distribution in the stacking axis aligns the stacking range as a whole
    let stack_free = stack_content - stacking_range;
    let keyword = match stack_alignment.keyword {
        AlignContentKeyword::Normal | AlignContentKeyword::Stretch => AlignContentKeyword::Start,
        _ => apply_alignment_fallback(stack_free, 1, stack_alignment),
    };
    let stack_offset = compute_alignment_offset(stack_free, 1, 0.0, keyword, false, true);
    // The start of the stacking range: the content edge, from the right in a right-to-left inline axis
    let (stack_start, reversed) = match stack_axis {
        AbstractAxis::Block => (border.top + padding.top + stack_offset, false),
        AbstractAxis::Inline if is_rtl => {
            (container_border_box.width - border.right - padding.right - scrollbar_gutter.x - stack_offset, true)
        }
        AbstractAxis::Inline => (border.left + padding.left + stack_offset, false),
    };
    // The stacking track covers the stacking range: line 1 is its start and line 2 its end (§8)
    {
        let range_start = if reversed { stack_start - stacking_range } else { stack_start };
        stack_tracks[0].offset = range_start;
        stack_tracks[1].offset = range_start;
        stack_tracks[1].base_size = stacking_range;
        stack_tracks[2].offset = range_start + stacking_range;
    }

    // Final layout of the items in their slots
    #[cfg_attr(not(feature = "content_size"), allow(unused_mut))]
    let mut item_overflow_rect = Rect::ZERO;
    let padding_box_inset = border
        + Rect {
            left: if is_rtl { scrollbar_gutter.x } else { 0.0 },
            right: if is_rtl { 0.0 } else { scrollbar_gutter.x },
            top: 0.0,
            bottom: scrollbar_gutter.y,
        };
    #[cfg(feature = "content_size")]
    let overflow_container = ScrollableOverflowContainer {
        parent_is_scroll_container: is_scroll_container,
        parent_size: Size { width: container_border_box.width - padding_box_inset.horizontal_axis_sum(), height: 0.0 },
        reversed: Point { x: is_rtl, y: false },
        padding,
    };
    // §6.5: the placed items that start in the same row share a baseline (as when sizing the tracks)
    if rows_are_grid && items.iter().any(|item| item.participates_in_baseline_alignment()) {
        resolve_item_baselines(tree, AbstractAxis::Inline, &mut items, inner_node_size);
    }
    let stack_extent = stack_space.into_option().unwrap_or(f32::INFINITY);
    let container_alignment_styles = InBothAbsAxis { horizontal: justify_items, vertical: align_items };
    let mut first_baseline: Option<f32> = None;
    for (index, (item, slot)) in items.iter_mut().zip(&slots).enumerate() {
        let (grid_start, grid_end) = track_edges(&grid_tracks, slot.start, slot.span, is_rtl && !rows_are_grid);
        let stack_line = if reversed {
            Line { start: stack_start - slot.position - stack_extent, end: stack_start - slot.position }
        } else {
            Line { start: stack_start + slot.position, end: stack_start + slot.position + stack_extent }
        };
        let grid_area = if rows_are_grid {
            Rect { left: stack_line.start, right: stack_line.end, top: grid_start, bottom: grid_end }
        } else {
            Rect { left: grid_start, right: grid_end, top: stack_line.start, bottom: stack_line.end }
        };
        let mut containing_block = Size { width: stack_size, height: stack_size };
        containing_block.set(grid_axis, Some(grid_end - grid_start));
        if rows_are_grid && containing_block.width.is_none() {
            containing_block.width = inline_basis;
        }
        let positioned = align_and_position_item(
            tree,
            item.node,
            index as u32,
            grid_area,
            containing_block,
            container_alignment_styles,
            Line { start: item.baseline_shim, end: item.last_baseline_shim },
            direction,
            Some(stack_abs),
            #[cfg(feature = "content_size")]
            padding_box_inset,
            #[cfg(feature = "content_size")]
            &overflow_container,
            &mut item.oof_candidates,
        );
        item.y_position = positioned.y_position;
        item.height = positioned.size.height;
        item.baseline = positioned.baseline;
        #[cfg(feature = "content_size")]
        {
            item_overflow_rect = item_overflow_rect.union(positioned.overflow);
        }
        // §6.5: the first baseline set comes from the items placed first in their tracks: in the block axis,
        // the highest of their baselines; in the inline axis, the first row's
        let baseline = positioned.y_position + positioned.baseline.unwrap_or(positioned.size.height);
        let first = if rows_are_grid { slot.start == first_used(&used) && slot.position == 0.0 } else { slot.position == 0.0 };
        if first {
            first_baseline = Some(match first_baseline {
                Some(current) if !rows_are_grid => current.min(baseline),
                Some(current) => current,
                None => baseline,
            });
        }
    }

    // Hidden and out-of-flow children, with the candidates bubbled out of the in-flow items (in child order)
    let mut oof_candidates = OofCandidates::new();
    let mut order = items.len() as u32;
    let mut in_flow_items = items.iter_mut().peekable();
    let (columns, rows) = by_abs(rows_are_grid, &mut grid_tracks, &mut stack_tracks);
    for index in 0..tree.child_count(node) {
        if let Some(item) = in_flow_items.next_if(|item| item.source_order as usize == index) {
            oof_candidates.append(&mut item.oof_candidates);
            continue;
        }
        let child = tree.get_child_id(node, index);
        let child_style = tree.get_grid_child_style(child);
        if child_style.box_generation_mode() == BoxGenerationMode::None {
            drop(child_style);
            tree.set_unrounded_layout(child, &Layout::with_order(order));
            tree.perform_child_layout(child, Size::NONE, Size::NONE, Size::MAX_CONTENT, SizingMode::InherentSize, Line::FALSE);
            order += 1;
            continue;
        }
        if !child_style.position().is_out_of_flow() {
            continue;
        }
        let position = child_style.position();
        let item_direction = child_style.direction();
        let justify_self =
            child_style.justify_self().unwrap_or(justify_items).resolve_self_relative(item_direction, direction, true);
        let align_self =
            child_style.align_self().unwrap_or(align_items).resolve_self_relative(item_direction, direction, false);
        let area = if containing_block_claims.for_position(position) {
            resolve_static_position_grid_area(
                &child_style,
                &name_resolver,
                row_counts,
                column_counts,
                rows,
                columns,
                direction,
                border,
                scrollbar_gutter,
                container_border_box,
            )
        } else {
            Rect {
                left: border.left + padding.left + if is_rtl { scrollbar_gutter.x } else { 0.0 },
                right: container_border_box.width - border.right - padding.right - if is_rtl { 0.0 } else { scrollbar_gutter.x },
                top: border.top + padding.top,
                bottom: container_border_box.height - border.bottom - padding.bottom - scrollbar_gutter.y,
            }
        };
        drop(child_style);
        oof_candidates.push(OofCandidate {
            node: child,
            order,
            position,
            static_position: Point {
                x: AxisStaticPosition::from_alignment(justify_self, Line { start: area.left, end: area.right }, is_rtl),
                y: AxisStaticPosition::from_alignment(align_self, Line { start: area.top, end: area.bottom }, false),
            },
        });
        order += 1;
    }
    drop(in_flow_items);

    let absolute_position_area = container_border_box - padding_box_inset.sum_axes();
    let absolute_position_offset = Point { x: padding_box_inset.left, y: padding_box_inset.top };
    let areas =
        name_resolver.populate_detailed_line_resolvers(&mut detailed_row_line_names, &mut detailed_column_line_names);
    resolve_item_track_indexes(&mut items, column_counts, row_counts);
    let (columns, rows) = if rows_are_grid { (stack_tracks, grid_tracks) } else { (grid_tracks, stack_tracks) };
    tree.set_detailed_grid_info(
        node,
        DetailedGridInfo {
            rows: DetailedGridTracksInfo::from_grid_tracks_and_track_count(row_counts, rows, detailed_row_line_names),
            columns: DetailedGridTracksInfo::from_grid_tracks_and_track_count(
                column_counts,
                columns,
                detailed_column_line_names,
            ),
            items: items.iter().map(DetailedGridItemsInfo::from_grid_item).collect(),
            areas,
        },
    );

    #[cfg(feature = "content_size")]
    let scrollable_overflow_rect = {
        let client_width = (container_border_box.width - border.horizontal_axis_sum() - scrollbar_gutter.x).max(0.0);
        let overflow_rect = if is_scroll_container {
            item_overflow_rect.union(Rect {
                left: if is_rtl { (client_width - padding.left).min(0.0) } else { 0.0 },
                right: if is_rtl { client_width } else { padding.right },
                top: 0.0,
                bottom: padding.bottom,
            })
        } else {
            item_overflow_rect.union(Rect { right: if is_rtl { client_width } else { 0.0 }, ..Rect::ZERO })
        };
        finalize_scrollable_overflow(
            overflow_rect,
            container_border_box - border.sum_axes() - Size { width: scrollbar_gutter.x, height: scrollbar_gutter.y },
            Point { x: is_rtl, y: false },
            is_scroll_container,
        )
    };
    #[cfg(not(feature = "content_size"))]
    let scrollable_overflow_rect = crate::tree::ScrollableOverflow::ZERO;

    let baseline = if contain.suppresses_baseline() { None } else { first_baseline };
    let mut output = LayoutOutput::from_sizes_and_baselines(
        container_border_box,
        scrollable_overflow_rect,
        Baselines::from_first(baseline),
    );
    output.oof_candidates = oof_candidates;
    output.oof_positioning_area =
        Some(OofPositioningArea { size: absolute_position_area, offset: absolute_position_offset });
    output
}

/// css-grid-3 §3.1.1: the hypothetical size of each track of the grid axis's auto-repeat listing, by index, when the
/// listing holds intrinsic tracks (`None` otherwise). The listing is repeated `2 + (largest span - 2) / (tracks in
/// it)` times, rounded down; no track is collapsed, every item is taken as auto-placed and contributes at every line
/// (§3.4), and each track of the listing is the largest of the expanded tracks at its index.
fn intrinsic_repeat_sizes<Tree: LayoutGridContainer>(
    tree: &mut Tree,
    node: NodeId,
    rows_are_grid: bool,
    (align_items, justify_items): (AlignItems, AlignItems),
    (inner_min_size, inner_max_size, inner_node_size): (Size<Option<f32>>, Size<Option<f32>>, Size<Option<f32>>),
    available_grid_space: Size<AvailableSpace>,
    stack_alignment: AlignContent,
) -> Option<Vec<f32>> {
    let (grid_axis, grid_abs) =
        if rows_are_grid { (AbstractAxis::Block, AbsoluteAxis::Vertical) } else { (AbstractAxis::Inline, AbsoluteAxis::Horizontal) };
    let stack_axis = grid_axis.other();
    let style = tree.get_grid_container_style(node);
    let template = match grid_abs {
        AbsoluteAxis::Horizontal => style.grid_template_columns(),
        AbsoluteAxis::Vertical => style.grid_template_rows(),
    }?;
    // The tracks before the listing, its length and whether it holds an intrinsic track, the tracks after it
    let mut before = 0usize;
    let mut after = 0usize;
    let mut listing: Option<(usize, bool)> = None;
    for def in template {
        let tracks = match def {
            GenericGridTemplateComponent::Single(_) => 1,
            GenericGridTemplateComponent::Repeat(repeat) => match repeat.count() {
                RepetitionCount::Count(count) => count as usize * repeat.track_count() as usize,
                RepetitionCount::AutoFill | RepetitionCount::AutoFit => {
                    let intrinsic = repeat.tracks().any(|track| !track.has_fixed_component());
                    listing = Some((repeat.track_count() as usize, intrinsic));
                    continue;
                }
            },
        };
        if listing.is_some() {
            after += tracks;
        } else {
            before += tracks;
        }
    }
    let (length, intrinsic) = listing?;
    if !intrinsic || length == 0 {
        return None;
    }

    // The largest span among the items (their explicit placement ignored)
    let explicit_once = (before + length + after).min(MAX_GRID_TRACKS as usize) as u16;
    let mut resolver =
        NamedLineResolver::new(&style, if rows_are_grid { 0 } else { 1 }, if rows_are_grid { 1 } else { 0 });
    if rows_are_grid {
        resolver.set_explicit_row_count(explicit_once);
        resolver.set_explicit_column_count(0);
    } else {
        resolver.set_explicit_column_count(explicit_once);
        resolver.set_explicit_row_count(0);
    }
    let mut children: Vec<(NodeId, u16, usize)> = Vec::new();
    for (index, child) in tree.child_ids(node).enumerate() {
        let child_style = tree.get_grid_child_style(child);
        if child_style.box_generation_mode() == BoxGenerationMode::None || child_style.position().is_out_of_flow() {
            continue;
        }
        let placement = if rows_are_grid {
            resolver.resolve_row_names(&child_style.grid_row()).into_origin_zero(explicit_once)
        } else {
            resolver.resolve_column_names(&child_style.grid_column()).into_origin_zero(explicit_once)
        };
        let span = if placement.is_definite() {
            let lines = placement.resolve_definite_grid_lines();
            (lines.end.0 - lines.start.0).max(1) as usize
        } else {
            placement.indefinite_span().clamp(1, MAX_GRID_TRACKS) as usize
        };
        children.push((child, index as u16, span));
    }
    let largest = children.iter().map(|&(_, _, span)| span).max().unwrap_or(1);
    let repetitions = (2 + largest.saturating_sub(2) / length).min(MAX_GRID_TRACKS as usize);
    let explicit = (before + repetitions * length + after).min(MAX_GRID_TRACKS as usize) as u16;
    let counts = TrackCounts::from_raw(0, explicit, (largest.min(MAX_GRID_TRACKS as usize) as u16).saturating_sub(explicit));
    let track_count = counts.len();
    let mut grid_tracks: Vec<GridTrack> = GridTrackVec::new();
    initialize_grid_tracks(&mut grid_tracks, counts, &style, grid_abs, repetitions as u16, |_| true);
    drop(style);

    let mut stack_tracks: Vec<GridTrack> = GridTrackVec::new();
    stack_tracks.push(GridTrack::gutter(LengthPercentage::length(0.0)));
    stack_tracks.push(GridTrack::new(MinTrackSizingFunction::AUTO, MaxTrackSizingFunction::AUTO));
    stack_tracks.push(GridTrack::gutter(LengthPercentage::length(0.0)));
    let stack_estimate = inner_node_size.get(stack_axis).or(match stack_axis {
        AbstractAxis::Inline => available_grid_space.width.into_option(),
        AbstractAxis::Block => None,
    });
    stack_tracks[1].base_size = stack_estimate.unwrap_or(0.0);
    stack_tracks[1].growth_limit = stack_estimate.unwrap_or(f32::INFINITY);

    let stack_counts = TrackCounts::from_raw(0, 1, 0);
    let (column_counts, row_counts) = if rows_are_grid { (stack_counts, counts) } else { (counts, stack_counts) };
    let mut sizing_items: Vec<GridItem> = Vec::new();
    for &(child, order, span) in &children {
        let span = span.min(track_count.max(1));
        for start in 0..=track_count.saturating_sub(span) {
            let child_style = tree.get_grid_child_style(child);
            let mut item = GridItem::new_with_style_and_order(child, child_style, align_items, justify_items, order);
            start_in_stacking_axis(&mut item, stack_axis);
            set_lines(&mut item, rows_are_grid, oz_lines(counts, start, span));
            sizing_items.push(item);
        }
    }
    resolve_item_track_indexes(&mut sizing_items, column_counts, row_counts);
    {
        let (columns, rows) = by_abs(rows_are_grid, &mut grid_tracks, &mut stack_tracks);
        determine_if_item_crosses_flexible_or_intrinsic_tracks(&mut sizing_items, columns, rows);
    }
    // (the hypothetical sizes are the tracks' own: content alignment does not stretch them)
    track_sizing_algorithm(
        tree,
        grid_axis,
        inner_min_size.get(grid_axis),
        inner_max_size.get(grid_axis),
        AlignContent::START,
        stack_alignment,
        available_grid_space,
        inner_node_size,
        &mut grid_tracks,
        &mut stack_tracks,
        &mut sizing_items,
        |track: &GridTrack, _, _| track.growth_limit.is_finite().then_some(track.base_size),
        false,
    );

    // (a track's size there is its growth limit once intrinsic sizes are resolved, css-grid-2 §12.5: an item's
    // max-content contribution, where its min-content one may be zero, as a percentage-sized image's is)
    let mut sizes: Vec<f32> = (0..length).map(|_| 0.0).collect();
    for k in 0..repetitions * length {
        if let Some(track) = grid_tracks.get(2 * (before + k) + 1) {
            let size = if track.growth_limit.is_finite() { f32_max(track.base_size, track.growth_limit) } else { track.base_size };
            sizes[k % length] = f32_max(sizes[k % length], size);
        }
    }
    Some(sizes)
}

/// Items are placed at the start of their slot in the stacking axis (css-grid-3 §6.4)
fn start_in_stacking_axis(item: &mut GridItem, stack_axis: AbstractAxis) {
    match stack_axis {
        AbstractAxis::Inline => item.justify_self = AlignSelf::START,
        AbstractAxis::Block => item.align_self = AlignSelf::START,
    }
}

/// Place an item at `lines` of the grid axis and in the one track of the stacking axis
fn set_lines(item: &mut GridItem, rows_are_grid: bool, lines: Line<OriginZeroLine>) {
    let stack = Line { start: OriginZeroLine(0), end: OriginZeroLine(1) };
    if rows_are_grid {
        item.row = lines;
        item.column = stack;
    } else {
        item.column = lines;
        item.row = stack;
    }
}

/// The lines of `span` tracks from track `start` (0 is the first track of the implicit grid)
fn oz_lines(counts: TrackCounts, start: usize, span: usize) -> Line<OriginZeroLine> {
    let start = counts.track_to_prev_oz_line(start as u16);
    Line { start, end: OriginZeroLine(start.0 + span as i16) }
}

/// Whether any of `span` tracks from `start` is collapsed (an empty `auto-fit` track takes no items, §3.3.1)
fn is_collapsed(tracks: &[GridTrack], start: usize, span: usize) -> bool {
    (start..start + span).any(|track| tracks.get(2 * track + 1).is_some_and(|track| track.is_collapsed))
}

/// The size of `span` tracks from `start`, with the gutters between them
fn track_area(tracks: &[GridTrack], start: usize, span: usize) -> f32 {
    tracks[2 * start + 1..2 * (start + span)].iter().map(|track| track.base_size).sum()
}

/// The start and end edges of `span` aligned tracks from `start`; `reversed` in a right-to-left inline axis
fn track_edges(tracks: &[GridTrack], start: usize, span: usize, reversed: bool) -> (f32, f32) {
    let end = start + span;
    if reversed {
        (tracks[2 * end - 1].offset, tracks[2 * start].offset)
    } else {
        (tracks[2 * start + 1].offset, tracks[2 * end].offset)
    }
}

/// The first track that holds an item
fn first_used(used: &[bool]) -> usize {
    used.iter().position(|used| *used).unwrap_or(0)
}

/// An item's outer size in the stacking axis when its grid area is `area` wide in the grid axis (css-grid-3 §4.4:
/// floored at zero)
fn stacking_outer_size(
    tree: &mut impl LayoutGridContainer,
    item: &mut GridItem,
    grid_axis: AbstractAxis,
    area: f32,
    stack_size: Option<f32>,
    stack_space: AvailableSpace,
    inline_basis: f32,
) -> f32 {
    let stack_axis = grid_axis.other();
    let mut area_size = Size::NONE;
    area_size.set(grid_axis, Some(area));
    area_size.set(stack_axis, stack_size);
    let margin = item.margin.map(|m| m.resolve_or_zero(Some(inline_basis), |val, basis| tree.calc(val, basis)));
    let (grid_margin, stack_margin) = match grid_axis {
        AbstractAxis::Inline => (margin.horizontal_axis_sum(), margin.vertical_axis_sum()),
        AbstractAxis::Block => (margin.vertical_axis_sum(), margin.horizontal_axis_sum()),
    };
    let known_dimensions = item.known_dimensions_cached(tree, area_size);
    let size = match known_dimensions.get(stack_axis) {
        Some(size) => size,
        None => {
            let mut available = Size { width: AvailableSpace::MaxContent, height: AvailableSpace::MaxContent };
            available.set(grid_axis, AvailableSpace::Definite(f32_max(0.0, area - grid_margin)));
            available.set(stack_axis, stack_space.map_definite_value(|space| f32_max(0.0, space - stack_margin)));
            // (a sizing keyword measures the item under the space it names, as for a grid item's contributions)
            let available = item.keyword_adjusted_available_space(area_size, available, tree);
            tree.measure_child_size(
                item.node,
                known_dimensions,
                area_size,
                available,
                SizingMode::InherentSize,
                stack_axis.as_abs_naive(),
                Line::FALSE,
            )
        }
    };
    f32_max(0.0, size + stack_margin)
}
