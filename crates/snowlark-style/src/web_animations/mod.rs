// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Web Animations 1 (https://drafts.csswg.org/web-animations-1/) on the style side: the timing model's
//! calculations ([`timing`]), easing functions ([`easing`]), keyframe processing ([`keyframes`]) and
//! script animations' place in the cascade ([`effects`]). The animation objects and their play state
//! machine belong to the page (`snowlark-page`'s `engine::animation`).

pub mod css;
pub mod easing;
pub mod effects;
pub mod keyframes;
pub mod timing;

pub use css::{
    object_events, CssAnimationEvent, CssAxis, CssDriven, CssEventKind, CssInset, CssKey,
    CssScroller, CssTimeline, CssTiming, RangeName, RangeOffset,
};
pub use easing::Easing;
pub use effects::{CompositorTiming, EffectSample, ScriptAnimations, ScriptCandidate};
pub use keyframes::{process_sequence, CompositeOperation, Keyframe, PropertyIndexed, RawKeyframe};
pub use timing::{ComputedTiming, FillMode, Phase, PlaybackDirection, Timing};

/// The pseudo-element an effect's target pseudo-selector names (§4.5.2, already parsed to its
/// two-colon form), when its animated values reach the cascade: `::before` and `::after`.
pub fn cascaded_pseudo_element(selector: &str) -> Option<style::selector_parser::PseudoElement> {
    use style::selector_parser::PseudoElement;
    match selector {
        "::before" => Some(PseudoElement::Before),
        "::after" => Some(PseudoElement::After),
        _ => None,
    }
}
