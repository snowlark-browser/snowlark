// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! `text-transform` (CSS Text 3 §2.1; `math-auto` from CSS Text 4 §2.1 and MathML Core §3.2.1.1):
//! the transformed text and, for each of its characters, where in the source text it came from.
//!
//! The transforms apply in the spec's order: the case transform, then `full-width`, then
//! `full-size-kana`. Case mapping is Unicode's full mapping with its language tailorings
//! (SpecialCasing.txt: Turkish and Azeri dotted and dotless i, Lithuanian dots, Greek accents in
//! uppercase), titlecasing for `capitalize`, at the starts of words as UAX #29 finds them.

use std::borrow::Cow;

use icu_casemap::options::{LeadingAdjustment, TitlecaseOptions, TrailingCase};
use icu_casemap::{CaseMapper, TitlecaseMapper};
use icu_locale_core::LanguageIdentifier;
use icu_properties::props::GeneralCategory as Gc;
use icu_properties::CodePointMapData;
use icu_segmenter::options::WordBreakInvariantOptions;
use icu_segmenter::WordSegmenter;

use crate::style::{TextCase, TextTransform};

/// Transformed text, and where each of its characters came from in the source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Transformed<'a> {
    pub text: Cow<'a, str>,
    /// `(transformed byte offset, source byte offset)` at the start of every character, then the
    /// two ends; `None` when every character is where it was (the same byte offsets).
    pub map: Option<Vec<(u32, u32)>>,
}

impl Transformed<'_> {
    /// The source byte offset of a character boundary of the transformed text. A character that a
    /// source character became several of (`ß` uppercased) maps each of them to that source
    /// character's start.
    pub fn source_offset(&self, at: u32) -> u32 {
        match &self.map {
            None => at,
            Some(map) => {
                let i = map.partition_point(|&(t, _)| t <= at);
                if i == 0 {
                    return 0;
                }
                let (t, s) = map[i - 1];
                s + (at - t)
            }
        }
    }
}

/// `text-transform` `t` of `src`. `locale` is the content language (BCP 47) for the case
/// tailorings; `before` is the character before `src` in the same inline formatting context (it
/// decides whether `src` starts inside a word for `capitalize`); `spaces` says whether U+0020 is
/// put in its full-width form (only after white space collapsing, CSS Text 3 §2.1, so callers that
/// transform before collapsing leave spaces to it).
pub fn transform<'a>(
    src: &'a str,
    t: TextTransform,
    locale: &str,
    before: Option<char>,
    spaces: bool,
) -> Transformed<'a> {
    let unchanged = || Transformed {
        text: Cow::Borrowed(src),
        map: None,
    };
    if t.is_none() || src.is_empty() {
        return unchanged();
    }
    // `math-auto` stands alone: a text that is one character becomes its italic mathematical form.
    if t.math_auto {
        let mut chars = src.chars();
        return match (chars.next(), chars.next()) {
            (Some(c), None) => match italic_math(c) {
                Some(it) => {
                    let text = it.to_string();
                    let len = text.len() as u32;
                    Transformed {
                        text: Cow::Owned(text),
                        map: Some(vec![(0, 0), (len, src.len() as u32)]),
                    }
                }
                None => unchanged(),
            },
            _ => unchanged(),
        };
    }
    // Every output character with its source offset.
    let mut out: Vec<(char, u32)> = match t.case {
        TextCase::None => src.char_indices().map(|(i, c)| (c, i as u32)).collect(),
        TextCase::Uppercase => case_map(src, true, &langid(locale)),
        TextCase::Lowercase => case_map(src, false, &langid(locale)),
        TextCase::Capitalize => capitalize(src, &langid(locale), before),
    };
    if t.full_width {
        for (c, _) in out.iter_mut() {
            if *c != ' ' || spaces {
                *c = full_width(*c);
            }
        }
    }
    if t.full_size_kana {
        for (c, _) in out.iter_mut() {
            *c = full_size_kana(*c);
        }
    }
    let mut text = String::with_capacity(src.len());
    let mut map = Vec::with_capacity(out.len() + 1);
    let mut moved = false;
    for &(c, s) in &out {
        moved |= s != text.len() as u32;
        map.push((text.len() as u32, s));
        text.push(c);
    }
    moved |= text.len() != src.len();
    map.push((text.len() as u32, src.len() as u32));
    if text == src && !moved {
        return unchanged();
    }
    Transformed {
        text: Cow::Owned(text),
        map: moved.then_some(map),
    }
}

/// The language whose case rules apply. Language-specific rules are for text in the language's
/// usual script: a script subtag that says otherwise (`tr-Cyrl`) turns them off (CSS Text 3 §1.3).
fn langid(locale: &str) -> LanguageIdentifier {
    let Ok(lang) = locale.parse::<LanguageIdentifier>() else {
        return LanguageIdentifier::UNKNOWN;
    };
    // The languages with case tailorings, and the script each is written in.
    let usual = match lang.language.as_str() {
        "tr" | "az" | "lt" | "nl" => Some("Latn"),
        "el" => Some("Grek"),
        "hy" => Some("Armn"),
        _ => None,
    };
    match (lang.script, usual) {
        (Some(script), Some(usual)) if script.as_str() != usual => LanguageIdentifier::UNKNOWN,
        _ => lang,
    }
}

fn general_category(c: char) -> Gc {
    CodePointMapData::<Gc>::new().get(c)
}

/// A character and the combining marks after it: case mapping changes a unit as a whole
/// (Lithuanian adds or removes a dot above, Greek uppercase drops accents).
fn units(src: &str) -> Vec<(usize, usize)> {
    let mut units: Vec<(usize, usize)> = Vec::new();
    for (i, c) in src.char_indices() {
        let mark = matches!(general_category(c), Gc::NonspacingMark | Gc::EnclosingMark);
        match units.last_mut() {
            Some(last) if mark => last.1 = i + c.len_utf8(),
            _ => units.push((i, i + c.len_utf8())),
        }
    }
    units
}

/// Upper- or lowercase `src`. The whole text is mapped at once, as some mappings depend on the
/// characters around (a final sigma, a Greek accent moved to the next vowel); each unit's own
/// mapping says how many bytes of the result are its own, and where those disagree with the
/// whole (context changed a length), the units' own mappings are taken.
fn case_map(src: &str, upper: bool, lang: &LanguageIdentifier) -> Vec<(char, u32)> {
    let cm = CaseMapper::new();
    let map = |s: &str| -> String {
        if upper {
            cm.uppercase_to_string(s, lang).into_owned()
        } else {
            cm.lowercase_to_string(s, lang).into_owned()
        }
    };
    let whole = map(src);
    // Usually each character maps to one of the same length: it keeps its own offset.
    if whole.chars().count() == src.chars().count()
        && whole
            .chars()
            .zip(src.chars())
            .all(|(a, b)| a.len_utf8() == b.len_utf8())
    {
        return whole
            .chars()
            .zip(src.char_indices())
            .map(|(c, (i, _))| (c, i as u32))
            .collect();
    }
    let units = units(src);
    let pieces: Vec<String> = units.iter().map(|&(a, b)| map(&src[a..b])).collect();
    let mut out = Vec::with_capacity(whole.len());
    if pieces.iter().map(String::len).sum::<usize>() == whole.len() {
        let mut chars = whole.chars();
        for (&(a, _), piece) in units.iter().zip(&pieces) {
            let mut n = 0;
            while n < piece.len() {
                let Some(c) = chars.next() else { break };
                n += c.len_utf8();
                out.push((c, a as u32));
            }
        }
    } else {
        for (&(a, _), piece) in units.iter().zip(&pieces) {
            out.extend(piece.chars().map(|c| (c, a as u32)));
        }
    }
    out
}

/// `capitalize`: the first typographic letter unit of each word in titlecase, the rest as it is.
/// Words are UAX #29's, found with the character before `src` as context.
fn capitalize(src: &str, lang: &LanguageIdentifier, before: Option<char>) -> Vec<(char, u32)> {
    let mut text = String::with_capacity(src.len() + 4);
    if let Some(c) = before {
        text.push(c);
    }
    let offset = text.len();
    text.push_str(src);
    let segmenter =
        WordSegmenter::new_for_non_complex_scripts(WordBreakInvariantOptions::default());
    let tm = TitlecaseMapper::new();
    let mut options = TitlecaseOptions::default();
    options.trailing_case = Some(TrailingCase::Unchanged);
    options.leading_adjustment = Some(LeadingAdjustment::None);
    let mut out = Vec::with_capacity(src.len());
    let mut breaks = segmenter.segment_str(&text).iter_with_word_type();
    let mut prev = 0;
    let mut segments = Vec::new();
    for (b, kind) in breaks.by_ref() {
        if b > prev {
            segments.push((prev, b, kind.is_word_like()));
        }
        prev = b;
    }
    for (a, b, word) in segments {
        if b <= offset {
            continue;
        }
        let a0 = a.max(offset);
        let seg = &text[a0..b];
        // The first typographic letter unit: a letter or a digit (a digit has no titlecase).
        // Symbols before it are skipped (an enclosed letter ⓐ is a symbol, not a letter).
        let first = seg.char_indices().find(|&(_, c)| {
            matches!(
                general_category(c),
                Gc::UppercaseLetter
                    | Gc::LowercaseLetter
                    | Gc::TitlecaseLetter
                    | Gc::ModifierLetter
                    | Gc::OtherLetter
                    | Gc::DecimalNumber
                    | Gc::LetterNumber
                    | Gc::OtherNumber
            )
        });
        let titled = match first {
            Some((i, _)) if word && a >= offset => {
                let rest = tm.titlecase_segment_to_string(&seg[i..], lang, options);
                match rest {
                    Cow::Borrowed(_) => Cow::Borrowed(seg),
                    Cow::Owned(r) => Cow::Owned(format!("{}{}", &seg[..i], r)),
                }
            }
            _ => Cow::Borrowed(seg),
        };
        let base = (a0 - offset) as u32;
        if titled == seg {
            out.extend(seg.char_indices().map(|(i, c)| (c, base + i as u32)));
            continue;
        }
        // Titlecasing changed a prefix: the rest (the longest common suffix) maps to itself.
        let common = seg
            .chars()
            .rev()
            .zip(titled.chars().rev())
            .take_while(|(x, y)| x == y)
            .map(|(x, _)| x.len_utf8())
            .sum::<usize>();
        let (sp, tp) = (seg.len() - common, titled.len() - common);
        out.extend(titled[..tp].chars().map(|c| (c, base)));
        out.extend(
            seg[sp..]
                .char_indices()
                .map(|(i, c)| (c, base + (sp + i) as u32)),
        );
    }
    out
}

/// The full-width form of a character (CSS Text 3 §2.1 `full-width`): the reverse of Unicode's
/// `<wide>` compatibility mappings, and its `<narrow>` ones (halfwidth forms to their usual form).
pub fn full_width(c: char) -> char {
    // (first, last, the first one's full-width form), from UnicodeData.txt.
    const RANGES: &[(u32, u32, u32)] = &[
        (0x0020, 0x0020, 0x3000),
        (0x0021, 0x007E, 0xFF01),
        (0x00A2, 0x00A3, 0xFFE0),
        (0x00A5, 0x00A5, 0xFFE5),
        (0x00A6, 0x00A6, 0xFFE4),
        (0x00AC, 0x00AC, 0xFFE2),
        (0x00AF, 0x00AF, 0xFFE3),
        (0x20A9, 0x20A9, 0xFFE6),
        (0x2985, 0x2986, 0xFF5F),
        (0xFF61, 0xFF61, 0x3002),
        (0xFF62, 0xFF63, 0x300C),
        (0xFF64, 0xFF64, 0x3001),
        (0xFF65, 0xFF65, 0x30FB),
        (0xFF66, 0xFF66, 0x30F2),
        (0xFF67, 0xFF67, 0x30A1),
        (0xFF68, 0xFF68, 0x30A3),
        (0xFF69, 0xFF69, 0x30A5),
        (0xFF6A, 0xFF6A, 0x30A7),
        (0xFF6B, 0xFF6B, 0x30A9),
        (0xFF6C, 0xFF6C, 0x30E3),
        (0xFF6D, 0xFF6D, 0x30E5),
        (0xFF6E, 0xFF6E, 0x30E7),
        (0xFF6F, 0xFF6F, 0x30C3),
        (0xFF70, 0xFF70, 0x30FC),
        (0xFF71, 0xFF71, 0x30A2),
        (0xFF72, 0xFF72, 0x30A4),
        (0xFF73, 0xFF73, 0x30A6),
        (0xFF74, 0xFF74, 0x30A8),
        (0xFF75, 0xFF76, 0x30AA),
        (0xFF77, 0xFF77, 0x30AD),
        (0xFF78, 0xFF78, 0x30AF),
        (0xFF79, 0xFF79, 0x30B1),
        (0xFF7A, 0xFF7A, 0x30B3),
        (0xFF7B, 0xFF7B, 0x30B5),
        (0xFF7C, 0xFF7C, 0x30B7),
        (0xFF7D, 0xFF7D, 0x30B9),
        (0xFF7E, 0xFF7E, 0x30BB),
        (0xFF7F, 0xFF7F, 0x30BD),
        (0xFF80, 0xFF80, 0x30BF),
        (0xFF81, 0xFF81, 0x30C1),
        (0xFF82, 0xFF82, 0x30C4),
        (0xFF83, 0xFF83, 0x30C6),
        (0xFF84, 0xFF84, 0x30C8),
        (0xFF85, 0xFF8A, 0x30CA),
        (0xFF8B, 0xFF8B, 0x30D2),
        (0xFF8C, 0xFF8C, 0x30D5),
        (0xFF8D, 0xFF8D, 0x30D8),
        (0xFF8E, 0xFF8E, 0x30DB),
        (0xFF8F, 0xFF93, 0x30DE),
        (0xFF94, 0xFF94, 0x30E4),
        (0xFF95, 0xFF95, 0x30E6),
        (0xFF96, 0xFF9B, 0x30E8),
        (0xFF9C, 0xFF9C, 0x30EF),
        (0xFF9D, 0xFF9D, 0x30F3),
        (0xFF9E, 0xFF9F, 0x3099),
        (0xFFA0, 0xFFA0, 0x3164),
        (0xFFA1, 0xFFBE, 0x3131),
        (0xFFC2, 0xFFC7, 0x314F),
        (0xFFCA, 0xFFCF, 0x3155),
        (0xFFD2, 0xFFD7, 0x315B),
        (0xFFDA, 0xFFDC, 0x3161),
        (0xFFE8, 0xFFE8, 0x2502),
        (0xFFE9, 0xFFEC, 0x2190),
        (0xFFED, 0xFFED, 0x25A0),
        (0xFFEE, 0xFFEE, 0x25CB),
    ];
    map_ranges(c, RANGES)
}

/// The full-size form of a small kana (CSS Text 3 Appendix G).
pub fn full_size_kana(c: char) -> char {
    const RANGES: &[(u32, u32, u32)] = &[
        (0x3041, 0x3041, 0x3042),
        (0x3043, 0x3043, 0x3044),
        (0x3045, 0x3045, 0x3046),
        (0x3047, 0x3047, 0x3048),
        (0x3049, 0x3049, 0x304A),
        (0x3063, 0x3063, 0x3064),
        (0x3083, 0x3083, 0x3084),
        (0x3085, 0x3085, 0x3086),
        (0x3087, 0x3087, 0x3088),
        (0x308E, 0x308E, 0x308F),
        (0x3095, 0x3095, 0x304B),
        (0x3096, 0x3096, 0x3051),
        (0x30A1, 0x30A1, 0x30A2),
        (0x30A3, 0x30A3, 0x30A4),
        (0x30A5, 0x30A5, 0x30A6),
        (0x30A7, 0x30A7, 0x30A8),
        (0x30A9, 0x30A9, 0x30AA),
        (0x30C3, 0x30C3, 0x30C4),
        (0x30E3, 0x30E3, 0x30E4),
        (0x30E5, 0x30E5, 0x30E6),
        (0x30E7, 0x30E7, 0x30E8),
        (0x30EE, 0x30EE, 0x30EF),
        (0x30F5, 0x30F5, 0x30AB),
        (0x30F6, 0x30F6, 0x30B1),
        (0x31F0, 0x31F0, 0x30AF),
        (0x31F1, 0x31F1, 0x30B7),
        (0x31F2, 0x31F2, 0x30B9),
        (0x31F3, 0x31F3, 0x30C8),
        (0x31F4, 0x31F4, 0x30CC),
        (0x31F5, 0x31F5, 0x30CF),
        (0x31F6, 0x31F6, 0x30D2),
        (0x31F7, 0x31F7, 0x30D5),
        (0x31F8, 0x31F8, 0x30D8),
        (0x31F9, 0x31F9, 0x30DB),
        (0x31FA, 0x31FA, 0x30E0),
        (0x31FB, 0x31FD, 0x30E9),
        (0x31FE, 0x31FE, 0x30EC),
        (0x31FF, 0x31FF, 0x30ED),
        (0xFF67, 0xFF6B, 0xFF71),
        (0xFF6C, 0xFF6E, 0xFF94),
        (0xFF6F, 0xFF6F, 0xFF82),
        (0x1B132, 0x1B132, 0x3053),
        (0x1B150, 0x1B151, 0x3090),
        (0x1B152, 0x1B152, 0x3092),
        (0x1B155, 0x1B155, 0x30B3),
        (0x1B164, 0x1B165, 0x30F0),
        (0x1B166, 0x1B167, 0x30F2),
    ];
    map_ranges(c, RANGES)
}

/// The italic mathematical form of a character (MathML Core §3.2.1.1 italic mappings), if any.
pub fn italic_math(c: char) -> Option<char> {
    const RANGES: &[(u32, u32, u32)] = &[
        (0x0041, 0x005A, 0x1D434),
        (0x0061, 0x0067, 0x1D44E),
        (0x0068, 0x0068, 0x210E),
        (0x0069, 0x007A, 0x1D456),
        (0x0131, 0x0131, 0x1D6A4),
        (0x0237, 0x0237, 0x1D6A5),
        (0x0391, 0x03A1, 0x1D6E2),
        (0x03A3, 0x03A9, 0x1D6F4),
        (0x03B1, 0x03C9, 0x1D6FC),
        (0x03D1, 0x03D1, 0x1D717),
        (0x03D5, 0x03D5, 0x1D719),
        (0x03D6, 0x03D6, 0x1D71B),
        (0x03F0, 0x03F0, 0x1D718),
        (0x03F1, 0x03F1, 0x1D71A),
        (0x03F4, 0x03F4, 0x1D6F3),
        (0x03F5, 0x03F5, 0x1D716),
        (0x2202, 0x2202, 0x1D715),
        (0x2207, 0x2207, 0x1D6FB),
    ];
    let m = map_ranges(c, RANGES);
    (m != c).then_some(m)
}

fn map_ranges(c: char, ranges: &[(u32, u32, u32)]) -> char {
    let cp = c as u32;
    let i = ranges.partition_point(|&(first, _, _)| first <= cp);
    if i == 0 {
        return c;
    }
    let (first, last, to) = ranges[i - 1];
    if cp > last {
        return c;
    }
    char::from_u32(to + (cp - first)).unwrap_or(c)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(case: TextCase) -> TextTransform {
        TextTransform::case(case)
    }

    fn text(src: &str, tt: TextTransform, locale: &str) -> String {
        transform(src, tt, locale, None, true).text.into_owned()
    }

    #[test]
    fn case_mapping_is_full_and_tailored() {
        assert_eq!(text("straße", t(TextCase::Uppercase), "de"), "STRASSE");
        assert_eq!(text("istanbul", t(TextCase::Uppercase), "tr"), "İSTANBUL");
        assert_eq!(text("istanbul", t(TextCase::Uppercase), "en"), "ISTANBUL");
        // A script other than the language's usual one turns its rules off.
        assert_eq!(
            text("istanbul", t(TextCase::Uppercase), "tr-Latn"),
            "İSTANBUL"
        );
        assert_eq!(text("I", t(TextCase::Lowercase), "tr-Cyrl"), "i");
        assert_eq!(
            text("DIYARBAKIR", t(TextCase::Lowercase), "tr"),
            "dıyarbakır"
        );
        // SpecialCasing's unconditional mapping keeps the dot of U+0130 as U+0307.
        assert_eq!(text("İ", t(TextCase::Lowercase), "en"), "i\u{307}");
        assert_eq!(text("İ", t(TextCase::Lowercase), "tr"), "i");
        // Final sigma takes its context from the whole text.
        assert_eq!(text("ΟΔΟΣ ΟΔΟΣ", t(TextCase::Lowercase), "el"), "οδος οδος");
        // Greek uppercase drops the accents (SpecialCasing, `el`).
        assert_eq!(text("άλφα", t(TextCase::Uppercase), "el"), "ΑΛΦΑ");
        assert_eq!(text("άλφα", t(TextCase::Uppercase), "en"), "ΆΛΦΑ");
    }

    #[test]
    fn capitalize_titlecases_the_first_letter_of_each_word() {
        let c = t(TextCase::Capitalize);
        assert_eq!(text("hello world", c, "en"), "Hello World");
        assert_eq!(text("foo-bar", c, "en"), "Foo-Bar");
        assert_eq!(text("john's apple", c, "en"), "John's Apple");
        assert_eq!(text("foo_bar", c, "en"), "Foo_bar");
        assert_eq!(
            text("({[-\"«'.<?!transform", c, "en"),
            "({[-\"«'.<?!Transform"
        );
        assert_eq!(text("mIxEd", c, "en"), "MIxEd");
        assert_eq!(text("3rd ⓐⓑ", c, "en"), "3rd ⓐⓑ");
        // Titlecase, not uppercase: the digraph letters.
        assert_eq!(text("ǆungla", c, "en"), "ǅungla");
        assert_eq!(text("ﬁsh", c, "en"), "Fish");
        assert_eq!(text("ijssel", c, "nl"), "IJssel");
        // Not at a word start: the character before continues the word.
        assert_eq!(transform("bc", c, "en", Some('a'), true).text, "bc");
        assert_eq!(transform("bc", c, "en", Some(' '), true).text, "Bc");
    }

    #[test]
    fn full_width_and_full_size_kana() {
        let fw = TextTransform {
            full_width: true,
            ..TextTransform::NONE
        };
        assert_eq!(text("Ab1 !", fw, "en"), "Ａｂ１\u{3000}！");
        assert_eq!(transform("a b", fw, "en", None, false).text, "ａ ｂ");
        assert_eq!(text("ｶﾀｶﾅ", fw, "ja"), "カタカナ");
        let kana = TextTransform {
            full_size_kana: true,
            ..TextTransform::NONE
        };
        assert_eq!(text("ぁァㇰ\u{1B132}ｧ", kana, "ja"), "あアクこｱ");
        // Case first, then full-width.
        let both = TextTransform {
            case: TextCase::Uppercase,
            full_width: true,
            ..TextTransform::NONE
        };
        assert_eq!(text("ab", both, "en"), "ＡＢ");
    }

    #[test]
    fn math_auto_italicizes_a_lone_character() {
        let m = TextTransform {
            math_auto: true,
            ..TextTransform::NONE
        };
        assert_eq!(text("x", m, "en"), "\u{1D465}");
        assert_eq!(text("h", m, "en"), "\u{210E}");
        assert_eq!(text("sin", m, "en"), "sin");
        assert_eq!(text("1", m, "en"), "1");
    }

    #[test]
    fn offsets_map_back_to_the_source() {
        // ß (2 bytes) becomes SS (2 bytes): both map to ß's start; the rest to itself.
        let r = transform("aßb", t(TextCase::Uppercase), "de", None, true);
        assert_eq!(r.text, "ASSB");
        assert_eq!(r.source_offset(0), 0);
        assert_eq!(r.source_offset(1), 1);
        assert_eq!(r.source_offset(2), 1);
        assert_eq!(r.source_offset(3), 3);
        assert_eq!(r.source_offset(4), 4);
        // Full-width: every character grows from 1 to 3 bytes.
        let fw = TextTransform {
            full_width: true,
            ..TextTransform::NONE
        };
        let r = transform("ab", fw, "en", None, true);
        assert_eq!(r.source_offset(3), 1);
        assert_eq!(r.source_offset(6), 2);
        // A length-preserving case change needs no map.
        assert_eq!(
            transform("abc", t(TextCase::Uppercase), "en", None, true).map,
            None
        );
    }
}
