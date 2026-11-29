# selectors 0.43.0, patched for Snowlark

This is selectors 0.43.0 from crates.io, used through `[patch.crates-io]` in the workspace `Cargo.toml`.
Every change is marked `Snowlark patch` in the source; `git log -p vendor/selectors` shows the diff.

1. **`:host-context()`** (`parser.rs`, `builder.rs`, `matching.rs`; CSS Scoping 1 §3.2): `Component::HostContext`
   holds the selector `:is(S, S *)` built from the compound selector S (`host_context_selector`) and is
   matched, ranked and visited like `:host(<that selector>)`: the host or one of its ancestors (the
   descendant combinator leaves a shadow tree for its host; slots are not followed) matches S. It
   serializes as `:host-context(S)`. Specificity is a pseudo-class's plus S's.
2. **`:has()` beside `:host`** (`matching.rs`, `compound_matches_featureless_host`, `Component::Has`): a
   compound with `:host` (or what stands for it: `:is()`, `:where()`, `:not()` with one) may also have
   `:has()`, which alone does not match a featureless element; the elements `:has()` looks at are not
   featureless (Selectors 4 §3.6, CSS Scoping 1 §3.2).
