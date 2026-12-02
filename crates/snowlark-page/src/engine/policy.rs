// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Permissions Policy for the features the engine gates: each document's inherited policy, fixed
//! when it becomes its navigable's active document ("create a permissions policy for a navigable"),
//! from its container's `allow` attribute ("process permissions policy attributes") and each
//! feature's default allowlist; each document's declared policy (its `Permissions-Policy`
//! header); and "allowed to use".

use rustc_hash::FxHashMap;
use snowlark_dom::{local_name, ns, NodeId};

use super::Engine;

/// A policy-controlled feature the engine checks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Feature {
    /// Fullscreen API: default allowlist `'self'`; `allowfullscreen` on an iframe is `fullscreen *`.
    Fullscreen,
    /// Gamepad: default allowlist `*`.
    Gamepad,
    /// Keyboard Map: default allowlist `'self'`.
    KeyboardMap,
    /// Battery Status: default allowlist `'self'`.
    Battery,
    /// Geolocation: default allowlist `'self'`.
    Geolocation,
}

impl Feature {
    const ALL: [Feature; 5] = [
        Feature::Fullscreen,
        Feature::Gamepad,
        Feature::KeyboardMap,
        Feature::Battery,
        Feature::Geolocation,
    ];

    /// The feature's token in an `allow` attribute.
    fn token(self) -> &'static str {
        match self {
            Feature::Fullscreen => "fullscreen",
            Feature::Gamepad => "gamepad",
            Feature::KeyboardMap => "keyboard-map",
            Feature::Battery => "battery",
            Feature::Geolocation => "geolocation",
        }
    }

    /// The default allowlist is `*` (otherwise `'self'`).
    fn default_all(self) -> bool {
        matches!(self, Feature::Gamepad)
    }

    fn bit(self) -> u8 {
        1 << (self as u8)
    }
}

/// Each document's inherited policy: a bit per enabled feature.
#[derive(Default)]
pub struct PolicyState {
    enabled: FxHashMap<NodeId, u8>,
    /// Each document's declared policy (its `Permissions-Policy` header), for the features the
    /// engine checks: the allowlist of each feature the header names.
    declared: FxHashMap<NodeId, Vec<(Feature, Allowlist)>>,
}

/// An allowlist of a declared policy.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Allowlist {
    /// `*`: every origin.
    all: bool,
    /// `self`: the document's own origin.
    own: bool,
    /// The serialized origins listed.
    origins: Vec<String>,
}

impl Allowlist {
    /// "Matches": the allowlist allows `origin` in a document whose origin is `own`.
    fn matches(&self, origin: &str, own: &str) -> bool {
        self.all || (self.own && origin == own) || self.origins.iter().any(|o| o == origin)
    }
}

/// Permissions Policy §"Process response policy": a `Permissions-Policy` header (a Structured
/// Fields dictionary of feature names to an inner list or a single item of `*`, `self` and origin
/// strings) as the allowlists of the features the engine checks. A header that does not parse is
/// no policy at all.
pub(crate) fn parse_permissions_policy(value: &str) -> Vec<(Feature, Allowlist)> {
    let mut out = Vec::new();
    for member in value.split(',') {
        let member = member.trim();
        if member.is_empty() {
            continue;
        }
        let Some((key, value)) = member.split_once('=') else {
            // (a bare key is the boolean true, which is no allowlist)
            continue;
        };
        let value = value.trim();
        let items: Vec<&str> = match value.strip_prefix('(') {
            Some(inner) => {
                let Some(inner) = inner.split(')').next().filter(|_| inner.contains(')')) else {
                    return Vec::new();
                };
                inner.split_ascii_whitespace().collect()
            }
            None => vec![value.split(';').next().unwrap_or("").trim()],
        };
        let mut list = Allowlist::default();
        for item in items {
            match item {
                "*" => list.all = true,
                "self" => list.own = true,
                s if s.len() >= 2 && s.starts_with('"') && s.ends_with('"') => {
                    if let Ok(u) = url::Url::parse(&s[1..s.len() - 1]) {
                        let o = u.origin();
                        if o.is_tuple() {
                            list.origins.push(o.ascii_serialization());
                        }
                    }
                }
                _ => {}
            }
        }
        if let Some(f) = Feature::ALL.iter().find(|f| f.token() == key.trim()) {
            if !out.iter().any(|(g, _)| g == f) {
                out.push((*f, list));
            }
        }
    }
    out
}

impl Engine {
    /// Fixes the inherited policy of `doc`, the new active document of its navigable, for every
    /// feature ("define an inherited policy for feature in container at origin").
    pub(crate) fn define_inherited_policy(&self, doc: NodeId) {
        let bits = match self.container_of_document(doc) {
            None => u8::MAX,
            Some(container) if !self.dom().is_alive(container) => 0,
            Some(container) => {
                let parent = self.dom().node_document(container);
                let parent_bits = self.policy_bits(parent);
                let parent_origin = self.origin_of_document(parent);
                let origin = self.origin_of_document(doc);
                // (steps 2-3: the feature is enabled in the parent for its own origin and for
                // the child's)
                Feature::ALL
                    .iter()
                    .filter(|f| {
                        parent_bits & f.bit() != 0
                            && self.declared_allows(parent, **f, &parent_origin)
                            && self.declared_allows(parent, **f, &origin)
                            && self.container_allows(**f, container, parent, &origin)
                    })
                    .fold(0, |acc, f| acc | f.bit())
            }
        };
        self.permissions_policy
            .borrow_mut()
            .enabled
            .insert(doc, bits);
    }

    /// The inherited policy of `doc`: as fixed, or, for a document never given one, enabled
    /// for a top-level document only.
    fn policy_bits(&self, doc: NodeId) -> u8 {
        let known = self.permissions_policy.borrow().enabled.get(&doc).copied();
        known.unwrap_or_else(|| {
            if self.container_of_document(doc).is_none() {
                u8::MAX
            } else {
                0
            }
        })
    }

    /// "Allowed to use": `doc` is fully active and its policy enables `feature` for its origin.
    pub(crate) fn allowed_to_use(&self, doc: NodeId, feature: Feature) -> bool {
        self.is_fully_active(doc)
            && self.policy_bits(doc) & feature.bit() != 0
            && self.declared_allows(doc, feature, &self.origin_of_document(doc))
    }

    /// Steps 3-4 of "Is feature enabled in document for origin?": a feature the declared policy
    /// names is enabled for the origins its allowlist matches; one it does not name, for all.
    fn declared_allows(&self, doc: NodeId, feature: Feature, origin: &str) -> bool {
        let list = {
            let p = self.permissions_policy.borrow();
            let Some(declared) = p.declared.get(&doc) else {
                return true;
            };
            match declared.iter().find(|(f, _)| *f == feature) {
                Some((_, list)) => list.clone(),
                None => return true,
            }
        };
        list.matches(origin, &self.origin_of_document(doc))
    }

    /// The declared policy of `doc`, from its response's `Permissions-Policy` headers (their
    /// values combined, as one Structured Fields dictionary).
    pub(crate) fn declare_permissions_policy(
        &self,
        doc: NodeId,
        headers: &snowlark_net::HeaderList,
    ) {
        let values = headers.get_all("permissions-policy");
        if values.is_empty() {
            return;
        }
        let joined = values.join(",");
        let declared = parse_permissions_policy(&joined);
        if !declared.is_empty() {
            self.permissions_policy
                .borrow_mut()
                .declared
                .insert(doc, declared);
        }
    }

    /// Steps 4-8 of "define an inherited policy": the container policy (the `allow` attribute,
    /// then `allowfullscreen` as `fullscreen *`), else the feature's default allowlist.
    fn container_allows(
        &self,
        feature: Feature,
        container: NodeId,
        parent: NodeId,
        origin: &str,
    ) -> bool {
        let dom = self.dom();
        let parent_origin = self.origin_of_document(parent);
        // ("the declared origin": the `src` URL's origin; without one, or for an `about:` URL,
        // the parent's. A `src` whose origin is opaque, a `data:` URL, matches the opaque origin
        // of the document it brings.)
        let src_matches = || {
            let src = dom
                .attr(container, &ns!(), &local_name!("src"))
                .and_then(|s| url::Url::parse(dom.document_url(parent)).ok()?.join(s).ok())
                .filter(|u| u.scheme() != "about");
            match src {
                Some(u) if matches!(u.scheme(), "http" | "https") => {
                    origin == u.origin().ascii_serialization()
                }
                Some(u) if !u.origin().is_tuple() => origin.starts_with("opaque:"),
                _ => origin == parent_origin,
            }
        };
        if let Some(allow) = dom.attr(container, &ns!(), &local_name!("allow")) {
            for directive in allow.split(';') {
                let mut tokens = directive.split_ascii_whitespace();
                if tokens.next() != Some(feature.token()) {
                    continue;
                }
                let list: Vec<&str> = tokens.collect();
                // (an empty allowlist in an `allow` attribute is `'src'`)
                let list = if list.is_empty() { vec!["'src'"] } else { list };
                return list.iter().any(|item| match *item {
                    "*" => true,
                    "'none'" => false,
                    "'self'" => origin == parent_origin,
                    "'src'" => src_matches(),
                    url => url::Url::parse(url)
                        .is_ok_and(|u| u.origin().ascii_serialization() == origin),
                });
            }
        }
        if feature == Feature::Fullscreen
            && dom.is_html_element_named(container, &local_name!("iframe"))
            && dom
                .attr(container, &ns!(), &local_name!("allowfullscreen"))
                .is_some()
        {
            return true;
        }
        feature.default_all() || origin == parent_origin
    }

    /// Documents that are gone lose their policies.
    pub(crate) fn policy_forget(&self, docs: &[NodeId]) {
        let mut p = self.permissions_policy.borrow_mut();
        p.enabled.retain(|d, _| !docs.contains(d));
        p.declared.retain(|d, _| !docs.contains(d));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_permissions_policy_header_gives_each_feature_its_allowlist() {
        let p = parse_permissions_policy(
            "geolocation=(), fullscreen=(self \"https://a.example:8443/x\"), gamepad=*, camera=(self)",
        );
        assert_eq!(p.len(), 3);
        assert_eq!(p[0], (Feature::Geolocation, Allowlist::default()));
        assert_eq!(
            p[1],
            (
                Feature::Fullscreen,
                Allowlist {
                    all: false,
                    own: true,
                    origins: vec!["https://a.example:8443".into()],
                }
            )
        );
        assert!(p[2].1.all);
        let own = &parse_permissions_policy("geolocation=(self)")[0].1;
        assert!(own.matches("https://a.test", "https://a.test"));
        assert!(!own.matches("https://b.test", "https://a.test"));
        assert!(!p[0].1.matches("https://a.test", "https://a.test"));
        // (an inner list left open: no policy)
        assert!(parse_permissions_policy("geolocation=(self").is_empty());
    }
}
