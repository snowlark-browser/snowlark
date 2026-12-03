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
3. **A pseudo-element that takes a selector argument** (`parser.rs`, `Parser::pseudo_element_with_selector_argument`,
   `PseudoElement::takes_selector_argument`; WebVTT §8.2.1 `::cue(<compound-selector-list>)`): the argument is
   parsed as a list of compound selectors and kept as an `:is()` right after the pseudo-element in its compound,
   so it is matched against the element that stands for the pseudo-element; it serializes back as the
   function's argument.
4. **A hypothetical originating element** (`context.rs` `MatchingContext::hypothetical_originating`, `matching.rs`
   `matches_hypothetical_element`; WebVTT §7.4): with the flag set, the part of a selector left of a pseudo-element
   is matched against the only, empty element of a document of its own (no name, namespace, attributes, state,
   parent or siblings: `*`, `|*`, `:root`, `:empty`, `:not()` of what it is not), not the element's own
   originating element. The style sheets of a WebVTT file are matched so.
