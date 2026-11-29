# stylo_malloc_size_of 0.24.0, patched for Snowlark

This is stylo_malloc_size_of 0.24.0 from crates.io, used through `[patch.crates-io]` in the workspace `Cargo.toml`.
Every change is marked `Snowlark patch` in the source; `git log -p vendor/stylo_malloc_size_of` shows the diff.

1. **`Component::HostContext`** (`lib.rs`): counted like `Host(Some(..))` (the selectors patch).
