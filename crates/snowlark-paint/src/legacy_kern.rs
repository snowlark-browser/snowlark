// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Kerning from a font's `kern` table, for the fonts whose `GPOS` table has no `kern` feature
//! for the script being shaped.
//!
//! OpenType shaping applies the `kern` feature from `GPOS`; a font may also carry the older
//! `kern` table (OpenType `kern`, format 0 subtables of horizontal pairs). The OpenType shaping
//! model applies that table when the font has no `GPOS` `kern` feature for the run's script
//! (Tahoma, Malgun Gothic, Microsoft YaHei and Segoe UI Italic carry `GPOS` for other scripts
//! only and kern Latin through the `kern` table). DirectWrite applies the table only to fonts
//! without `GPOS`, so the text engine adds those pairs itself.

/// A font's `kern` table, and the scripts its `GPOS` table has a `kern` feature for.
#[derive(Debug, Default)]
pub struct LegacyKern {
    /// The `kern` table.
    table: Vec<u8>,
    /// Its horizontal format 0 subtables: where their pairs start, how many there are, and
    /// whether the subtable replaces what the ones before it gave.
    subtables: Vec<(usize, usize, bool)>,
    /// The font's design units per em.
    pub units_per_em: u16,
    /// `None`: the font has no `GPOS` table. Otherwise its script tags, each with whether that
    /// script's default language system has a `kern` feature.
    gpos_scripts: Option<Vec<([u8; 4], bool)>>,
}

fn u16_at(data: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(data.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

impl LegacyKern {
    /// Takes the `kern` table (`None` when it has no horizontal pairs) and, when it has some,
    /// reads the script list of the `GPOS` table that `gpos` gives (`None`: the font has none).
    pub fn parse(
        kern: Vec<u8>,
        gpos: impl FnOnce() -> Option<Vec<([u8; 4], bool)>>,
        units_per_em: u16,
    ) -> Option<LegacyKern> {
        let subtables = horizontal_subtables(&kern)?;
        if subtables.is_empty() || units_per_em == 0 {
            return None;
        }
        Some(LegacyKern {
            table: kern,
            subtables,
            units_per_em,
            gpos_scripts: gpos(),
        })
    }

    /// Whether the table kerns text of the script whose OpenType tags (best first) are `tags`:
    /// when the `GPOS` table has no `kern` feature in the script it selects for them (the first
    /// of `tags` it has, else `DFLT`, `dflt`, then `latn`; a font with none of those has no
    /// `GPOS` features for the text at all).
    pub fn applies(&self, tags: &[[u8; 4]]) -> bool {
        let Some(scripts) = &self.gpos_scripts else {
            return true;
        };
        let find = |tag: &[u8; 4]| scripts.iter().find(|(t, _)| t == tag).map(|(_, k)| *k);
        let chosen = tags
            .iter()
            .chain([b"DFLT", b"dflt", b"latn"])
            .find_map(find);
        !chosen.unwrap_or(false)
    }

    /// The kerning between glyphs `left` and `right`, in font units: the sum over the
    /// subtables (an override subtable replaces what the ones before it gave). Each subtable's
    /// pairs are sorted by their glyph pair, as the format requires, and searched in place.
    pub fn pair(&self, left: u16, right: u16) -> i32 {
        let key = (u32::from(left) << 16) | u32::from(right);
        let mut sum = 0;
        for &(start, count, replace) in &self.subtables {
            let (mut lo, mut hi) = (0, count);
            while lo < hi {
                let mid = (lo + hi) / 2;
                let at = start + mid * 6;
                let Some(k) = u32_at(&self.table, at) else {
                    break;
                };
                match k.cmp(&key) {
                    std::cmp::Ordering::Less => lo = mid + 1,
                    std::cmp::Ordering::Greater => hi = mid,
                    std::cmp::Ordering::Equal => {
                        let value = i32::from(u16_at(&self.table, at + 4).unwrap_or(0) as i16);
                        sum = if replace { value } else { sum + value };
                        break;
                    }
                }
            }
        }
        sum
    }
}

/// The horizontal format 0 subtables of a `kern` table (where their pairs start, how many,
/// whether they replace); `None` when it is no `kern` table of the OpenType (Windows) version.
fn horizontal_subtables(kern: &[u8]) -> Option<Vec<(usize, usize, bool)>> {
    if u16_at(kern, 0)? != 0 {
        // (version 1, Apple's layout, is read by no Windows shaper)
        return None;
    }
    let tables = u16_at(kern, 2)?;
    let mut out = Vec::new();
    let mut at = 4usize;
    for _ in 0..tables {
        let length = usize::from(u16_at(kern, at + 2)?);
        let coverage = u16_at(kern, at + 4)?;
        let format = coverage >> 8;
        let horizontal = coverage & 1 != 0;
        let minimum = coverage & 2 != 0;
        let cross_stream = coverage & 4 != 0;
        let replace = coverage & 8 != 0;
        let body = at + 6;
        if format == 0 {
            let count = usize::from(u16_at(kern, body)?);
            let start = body + 8;
            // (pairs past the table's end are not read)
            let count = count.min(kern.len().saturating_sub(start) / 6);
            if horizontal && !minimum && !cross_stream && count > 0 {
                out.push((start, count, replace));
            }
            // (a large format 0 subtable overflows its 16-bit length: its pairs say its size)
            at = start + count * 6;
        } else {
            if length < 6 {
                break;
            }
            at += length;
        }
    }
    Some(out)
}

/// Each script of a `GPOS` table's script list, with whether its default language system has a
/// `kern` feature.
pub fn gpos_kern_scripts(gpos: &[u8]) -> Option<Vec<([u8; 4], bool)>> {
    let scripts = usize::from(u16_at(gpos, 4)?);
    let features = usize::from(u16_at(gpos, 6)?);
    let feature_count = usize::from(u16_at(gpos, features)?);
    let is_kern = |index: usize| {
        index < feature_count
            && gpos.get(features + 2 + index * 6..features + 6 + index * 6) == Some(b"kern")
    };
    let count = usize::from(u16_at(gpos, scripts)?);
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let record = scripts + 2 + i * 6;
        let tag: [u8; 4] = gpos.get(record..record + 4)?.try_into().ok()?;
        let script = scripts + usize::from(u16_at(gpos, record + 4)?);
        let default = usize::from(u16_at(gpos, script)?);
        let mut kern = false;
        if default != 0 {
            let lang = script + default;
            let required = usize::from(u16_at(gpos, lang + 2)?);
            let n = usize::from(u16_at(gpos, lang + 4)?);
            kern = (required != 0xFFFF && is_kern(required))
                || (0..n)
                    .any(|j| u16_at(gpos, lang + 6 + j * 2).is_some_and(|f| is_kern(f.into())));
        }
        out.push((tag, kern));
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Pairs of a subtable: (left, right, value).
    type Pairs<'a> = &'a [(u16, u16, i16)];

    /// A `kern` table of format 0 subtables, each (coverage, pairs).
    fn kern_table(subtables: &[(u16, Pairs)]) -> Vec<u8> {
        let mut t = vec![0, 0];
        t.extend((subtables.len() as u16).to_be_bytes());
        for (coverage, pairs) in subtables {
            t.extend(0u16.to_be_bytes());
            t.extend(((14 + pairs.len() * 6) as u16).to_be_bytes());
            t.extend(coverage.to_be_bytes());
            t.extend((pairs.len() as u16).to_be_bytes());
            t.extend([0; 6]);
            for (l, r, v) in *pairs {
                t.extend(l.to_be_bytes());
                t.extend(r.to_be_bytes());
                t.extend(v.to_be_bytes());
            }
        }
        t
    }

    /// A `GPOS` table with `scripts`, each with whether its default language system has the
    /// `kern` feature (the feature list: `liga`, then `kern`).
    fn gpos_table(scripts: &[(&[u8; 4], bool)]) -> Vec<u8> {
        // header (10) | script list | feature list
        let script_list = 10usize;
        let list_len = 2 + scripts.len() * 6;
        // each script table: default offset (4) + record count 0 = 4 bytes, then its LangSys:
        // lookupOrder, required, count, index = 8 bytes
        let script_len = 4 + 8;
        let feature_list = script_list + list_len + scripts.len() * script_len;
        let mut t = vec![0, 1, 0, 0];
        t.extend((script_list as u16).to_be_bytes());
        t.extend((feature_list as u16).to_be_bytes());
        t.extend(0u16.to_be_bytes());
        t.extend((scripts.len() as u16).to_be_bytes());
        for (i, (tag, _)) in scripts.iter().enumerate() {
            t.extend(*tag);
            t.extend(((list_len + i * script_len) as u16).to_be_bytes());
        }
        for (_, kern) in scripts {
            t.extend(4u16.to_be_bytes());
            t.extend(0u16.to_be_bytes());
            t.extend(0u16.to_be_bytes());
            t.extend(0xFFFFu16.to_be_bytes());
            t.extend(1u16.to_be_bytes());
            t.extend((if *kern { 1u16 } else { 0 }).to_be_bytes());
        }
        t.extend(2u16.to_be_bytes());
        t.extend(*b"liga");
        t.extend(0u16.to_be_bytes());
        t.extend(*b"kern");
        t.extend(0u16.to_be_bytes());
        t
    }

    #[test]
    fn horizontal_format_0_pairs_are_read_and_summed() {
        let k = kern_table(&[(1, &[(36, 57, -80), (57, 36, -70)]), (1, &[(36, 57, -10)])]);
        let kern = LegacyKern::parse(k.clone(), || None, 2048).unwrap();
        assert_eq!(kern.pair(36, 57), -90);
        assert_eq!(kern.pair(57, 36), -70);
        assert_eq!(kern.pair(36, 36), 0);
        // cross-stream and minimum subtables are not kerning along the line
        let k = kern_table(&[(1 | 4, &[(1, 2, 5)]), (1 | 2, &[(1, 2, 5)])]);
        assert!(LegacyKern::parse(k.clone(), || None, 2048).is_none());
    }

    #[test]
    fn it_applies_where_gpos_has_no_kern_feature_for_the_script() {
        let k = kern_table(&[(1, &[(36, 57, -80)])]);
        // no GPOS: always
        assert!(LegacyKern::parse(k.clone(), || None, 2048)
            .unwrap()
            .applies(&[*b"latn"]));
        // GPOS kerns Arabic only (Tahoma): Latin text takes the kern table
        let g = gpos_table(&[(b"arab", true), (b"latn", false)]);
        let kern = LegacyKern::parse(k.clone(), || gpos_kern_scripts(&g), 2048).unwrap();
        assert!(kern.applies(&[*b"latn"]));
        assert!(!kern.applies(&[*b"arab"]));
        // a script the font does not list takes DFLT, then latn
        assert!(kern.applies(&[*b"cyrl"]));
        let g = gpos_table(&[(b"latn", true)]);
        let kern = LegacyKern::parse(k.clone(), || gpos_kern_scripts(&g), 2048).unwrap();
        assert!(!kern.applies(&[*b"latn"]));
        assert!(!kern.applies(&[*b"grek"]));
    }
}
