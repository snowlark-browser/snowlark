# taffy 0.16.0, patched for Snowlark

This is taffy 0.16.0 from crates.io (the commit "taffy 0.16.0 from crates.io, unmodified" is the release),
used through `[patch.crates-io]` in the workspace `Cargo.toml`. Every change is marked `Snowlark patch` in
the source; `git log -p vendor/taffy` shows the diff.

1. **Flex container intrinsic main sizes** (`compute/flexbox.rs`, `determine_container_main_size`,
   `item_intrinsic_contribution`): CSS Flexbox 1 §9.9.1.1's ideal algorithm (each item's desired flex
   fraction, the line's chosen flex fraction, items flexed by it and clamped by their min/max main
   sizes) with §9.9.3's contributions (the larger of the min/max-content size and the preferred size,
   clamped by the min/max main size), and §9.9.1.3 for the min-content size of a multi-line container.
   Upstream computed a per-item fraction with scaled shrink factors of at least the flex base size and
   clamped neither by the min/max main sizes nor by the flex base size of an inflexible item.
2. **A min-content height is a max-content height** (`compute_flexbox_layout`): CSS Sizing 3 §5.1, the
   min-content block size of a box is its max-content block size.
3. **A column container's main size** (`determine_container_main_size`) is the longest line's
   hypothetical outer main sizes and gaps (§9.2 step 4: the block size its formatting context gives
   it), not §9.9.1's inline-axis algorithm.
4. (Dropped with 0.16.0, which has it: `stretch` falls back to unsafe `flex-start`, css-align-3 §3.3.)
5. **Overflowing flex lines stay reachable in a scroll container** (`compute/flexbox.rs`,
   `align_flex_lines_per_align_content`): with no overflow-position keyword, `align-content` is safe
   there (css-align-3 §4.4, the default overflow alignment keeps overflowing content reachable),
   unless the lines fall back to `flex-start` anyway: packed at cross-start, they overflow away from
   the scroll origin, which `wrap-reverse` flips to that side (css-overflow-3 §2.3), and `start`
   would move a `wrap-reverse` container's lines to the unreachable side.
6. **Collapsed flex items** (`style/mod.rs` `Style::item_is_collapsed`, `FlexboxItemStyle::is_collapsed`,
   `compute/flexbox.rs` `collapsed_item_struts`): `visibility: collapse` per css-flexbox-1 §4.4 and
   §9.4 step 10 (a first round for the struts, then layout without the collapsed items, each line at
   least as tall as its collapsed items' struts). Upstream had a TODO.
7. **A measured item's cross size is definite only when §9.8 says so** (`compute/flexbox.rs`,
   `measure_item_main_size`): the flex base size and content size suggestion measurements pass
   whether the known (stretched) cross size is definite; `measure_child_size` called every known size
   definite, so percentages in an item would resolve against a stretched size in a multi-line or
   auto-height container.
8. **Flexible grid tracks of an indefinite axis are sized again** (`compute/grid/mod.rs`, agent/grid) once
   the grid container's size is known, as percentage tracks are (css-grid-2 §11.7 with a definite free
   space; Chrome and Firefox agree): `minmax(0, .5fr)` rows of an auto-height grid end at half its height.
   WPT css-grid/layout-algorithm/flex-sizing-rows-indefinite-height*.

9. **`last baseline` alignment of flex and grid items** (`style/alignment.rs`, `compute/flexbox.rs`,
   `compute/grid`): a keyword
   of its own. The items of a line's last-baseline group sit at the line's end with their last baselines
   lined up, and count towards its cross size (css-align-3 §9.3, css-flexbox-1 §9.4).

10. **A single-line column container's intrinsic width takes no item layout** (`compute/flexbox.rs`,
    `column_intrinsic_cross_size`): §9.9.2, "the min-content/max-content cross size of a single-line
    flex container is the largest min-content contribution/max-content contribution (respectively)
    of its flex items", as Blink's `ComputeMinMaxSizes`. Upstream ran the whole algorithm for it,
    laying out every item at its min-content or max-content width for a flex base size it then
    dropped. Items with an aspect ratio and collapsed items keep the full algorithm.
11. **Subgrids** (`compute/grid/subgrid.rs`, `compute/grid/mod.rs`, `track_sizing.rs`, `types/grid_item.rs`,
    `style/mod.rs`, `style/grid.rs`, `tree/traits.rs`): css-grid-2 §9. `Style::subgrid` marks
    `grid-template-columns`/`-rows: subgrid` (the `<line-name-list>` in the line names). A subgrid's own
    items, and those of subgrids nested in it in the same axis, take part in its parent's track sizing in
    the subgridded axes as items of the parent (`GridItem::sizing`, `is_subgrid_item`), with the subgrid's
    margin, border and padding and half the gutter difference as extra margin (`extra_margin`); in an axis
    the subgrid has tracks of its own, their extra margin is the space outside the item's area in them. The
    subgrid itself takes no part there and is stretched. The parent then hands the subgrid its used tracks
    (`LayoutGridContainer::set_subgrid_tracks`), and the tree lays it out with `Style::subgrid_view`: those
    tracks at fixed sizes, the parent's line names before its own, its gutter (its gap, or the parent's for
    `normal`), and its items clamped to that explicit grid. In a subgridded axis the explicit grid is the
    subgrid's span: its `grid-template-areas` names lines but adds no tracks. Upstream had no subgrid.
12. **An item's percentage padding counts in its flex base size** (`compute/flexbox.rs`,
    `determine_flex_base_size`): the item is measured without a main-axis parent size, so its own
    percentage padding and border resolved to zero there in a row container. css-flexbox-1 §4.2 resolves
    them against the container's inner width, as `FlexItem::padding` is; the difference is added to the
    measured base size and min-content size (`pb_correction`). Upstream measured them as zero.
13. **Percentage heights in a row container whose height is not definite** (`compute/flexbox.rs`,
    `AlgoConstants::percent_basis`): a height its parent imposed without making it definite (a flex item
    that is not stretched, sized from its contents, css-flexbox-1 §9.8) is not a basis for the items'
    percentage heights and min/max heights, nor the parent size their own layout resolves against; they
    behave as `auto` (CSS2 §10.5). Upstream resolved them against that height.
14. **A container's height from its aspect ratio and a known width** (`compute/flexbox.rs`
    `compute_flexbox_layout`, `compute/grid/mod.rs` `compute_grid_layout`): a flex or grid container
    handed a width but no height, whose own height is `auto`, is the width through its preferred aspect
    ratio tall (CSS Sizing 4 §2.2, on the `box-sizing` box, clamped by its min/max heights), with its
    content height as the automatic minimum unless it is a scroll container or `min-height` is not
    `auto` (§5.1); that height is definite when the width is. Upstream sized it by its content alone,
    so a flex item that is a flex or grid container measured for its hypothetical cross size (§9.4)
    took no height from its ratio.
15. **Sizing keywords as min and max sizes of flex items** (`style/mod.rs` `Style::min_size_keyword`,
    `max_size_keyword`, `style/flex.rs`, `geometry.rs` `Size::set_abs`, `compute/flexbox.rs`
    `resolve_min_max_keywords`, `determine_flex_base_size`, `determine_hypothetical_cross_size`,
    `determine_used_cross_size`): `min-content`, `max-content`, `fit-content`, `fit-content(...)` and
    `stretch` as `min-width`/`max-width`/`min-height`/`max-height` (CSS Sizing 3 §3.2, Sizing 4 §6.1).
    `min_size`/`max_size` stay lengths; the keyword travels beside them and replaces them in flex
    layout once resolved: widths from the item's measured intrinsic widths (fit-content against the
    container's inner width less the margins), heights as the content height measured at the width
    the item has then (the flex base size's in a column container, the resolved main size in a row
    one), `stretch` as the container's inner size less the margins floored at the padding and border,
    and in the cross axis against the flex line once its size is known (css-flexbox-1 §9.8: the line
    is the item's available cross size). A `stretch` main size is the specified size suggestion of the
    automatic minimum (§4.5). Grid and block layout ignore the keyword fields. Upstream took lengths
    only, so the keywords behaved as `auto`.
16. **A size from the aspect ratio is no specified size suggestion** (`compute/flexbox.rs`,
    `FlexItem::specified_size`, `determine_flex_base_size`): css-flexbox-1 §4.5's specified size
    suggestion is the item's own definite preferred main size. `FlexItem::size` also holds a main
    size transferred from a definite cross size through the aspect ratio, so an item `height: 75px;
    aspect-ratio: 1` with a child wider than 75px had 75px as its automatic minimum width instead
    of its content's min-content width.
17. **A zero contribution sets a track's growth limit** (`compute/grid/track_sizing.rs`,
    `resolve_intrinsic_track_sizes`, the span-1 step): css-grid-2 §12.5 step 2 sets an intrinsic
    track's growth limit to the largest max-content (or min-content) contribution of its span-1 items.
    Upstream applied it only when that was above zero, so a track holding only empty items kept an
    infinite growth limit and took an equal share of a spanning item's space, which §12.5.1 gives
    "up to limits" to the tracks that can still grow (rows `auto auto` with an empty item in the
    first and an item spanning both: 0px and the item's height, not half each).
18. **Grid lanes containers** (`compute/grid/lanes.rs`, `style/grid.rs` `GridLanes`,
    `GridContainerStyle::grid_lanes`, `Style::grid_lanes`): css-grid-3's grid lanes layout. The grid
    axis's tracks are formed and sized as grid tracks, with each auto-placed item contributing as if
    placed at every line it could start at (§3.4) and the auto-fit heuristic of §3.3.1; items are
    placed one by one at the tracks whose running positions are lowest within `fit-tolerance` (§4.4)
    and stacked; the stacking range sizes the container (§5) and is aligned by the stacking axis's
    content alignment (§6.3). `align_and_position_item` takes the stacking axis (items start their
    slot there, the area may be unbounded) and an indefinite percentage basis, and returns the item's
    size and margins. An auto-repeat listing with intrinsic tracks (§3.1.1) is sized hypothetically
    first (`intrinsic_repeat_sizes`: the listing expanded `2 + (largest span - 2) / length` times, no
    collapse, explicit placement ignored, tracks not stretched) and the repetitions counted with those
    sizes (`explicit_grid.rs` `compute_explicit_grid_size_in_axis_with`; a regular grid repeats such a
    listing once). A sizing keyword on an item measures it under the space it names
    (`GridItem::keyword_adjusted_available_space`, now `pub(crate)`). The auto-fit heuristic counts its N
    tracks from the first track of the grid, occupied or not (the reading WPT's auto-fit tests take). An
    empty container with rows as its grid axis takes no block size from its tracks, unless it is measured
    without its children for size containment (`LayoutGridContainer::children_ignored`). With rows as the
    grid axis, items that start in the same row share a baseline (§6.5) and their shims add to their
    contributions to the rows' sizes (§3.4.2), through grid's `resolve_item_baselines` (now `pub(super)`),
    once for the sizing items and once for the placed ones. Not yet: dense packing, stacking-axis
    self-alignment, baselines with columns as the grid axis, fragmentation. A subgrid item (§3.2) is
    subgridded in the grid axis only: its items take part in the grid axis's track sizing from each place it
    could have (`subgrid::collect_lanes_subgrids`), and once placed it is told the tracks it spans
    (`subgrid::set_lanes_subgrid_tracks`); an auto-placed one takes none of the container's line names, its
    place being unknown when they would be mapped.
19. **Auto repetitions floor each track at 1px** (`explicit_grid.rs`
    `compute_explicit_grid_size_in_axis_with`): css-grid-2 §7.2.3.2 has the UA floor each repeated track's
    size when counting repetitions, suggesting 1px. Upstream divided by the gaps alone, so zero-sized
    tracks (or intrinsic tracks measured at zero) gave a repetition per gap.
20. **Baseline-sharing groups of flex items, in columns too** (`style/alignment.rs` `CrossBaseline`,
    `Style::item_cross_baseline`, `FlexboxItemStyle::cross_baseline`, `tree/layout.rs`
    `Baselines::x_first`/`x_last`, `compute/flexbox.rs` `calculate_children_base_lines`, `line_ascents`,
    `calculate_cross_size`, `align_flex_items_along_cross_axis`): css-align-3 §9.1 and §9.3, css-flexbox-1
    §8.3 and §9.4 step 8. Each participating item's baseline is read along the cross axis in its baseline
    writing mode; the tree says which side that mode's block starts at, where its synthesized baseline
    is, and whether the item has baselines in that axis (in a column container the alignment axis is
    x: an item whose own block axis is x reports its baselines as x offsets, `Baselines::x_first`). An
    item without one synthesizes it without a layout. The item's group aligns at the block-start side
    of that mode (block-end for `last baseline`, swapped again by `wrap-reverse`), so a line holds up to
    two groups, one at each side, each from its largest ascent to its largest descent: in a row
    container, items whose block axis runs against the container's (`vertical-lr` in `vertical-rl`)
    align at the line's far side. Upstream aligned baselines in rows only, every item from the top,
    synthesized from the bottom edge, and treated `baseline` as `flex-start` in a column.

To move to a newer taffy: replace this directory with the new release, re-apply the changes that upstream
still lacks, and run `.\dev.ps1 test --release --package snowlark-layout`.
