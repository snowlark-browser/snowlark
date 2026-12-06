// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The installed families tried for a character that no family of a font list has, before the
//! system's own font fallback (CSS Fonts 4 §5.1 step 6 leaves the choice to the user agent).
//!
//! Windows browsers pick these by the character's script (or, for symbols, its Unicode block)
//! from a fixed table of the fonts each Windows version ships, and only then ask DirectWrite;
//! DirectWrite's own choice differs for several scripts (Thai, Georgian, Japanese kana, CJK
//! punctuation, symbols), and with it the advances of the text. [`choice`] gives the table's
//! answer for one character.

use icu_properties::props::{Emoji, EmojiPresentation, Script};
use icu_properties::{CodePointMapData, CodePointSetData};

/// Where a character falls back to: the first installed family of `first` if it has the
/// character, else the first family of `wide` that has it, else the system's fallback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Choice {
    pub first: &'static [&'static str],
    pub wide: &'static [&'static str],
}

/// The script Han characters are drawn for, from the content language.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HanScript {
    Simplified,
    Traditional,
    Japanese,
    Korean,
    /// No language that says: the user interface's, Simplified Chinese for an English one.
    Unknown,
}

impl HanScript {
    /// The Han script of a BCP 47 language tag.
    pub fn of_locale(locale: &str) -> HanScript {
        let tag = locale.to_ascii_lowercase();
        let mut subtags = tag.split(['-', '_']);
        match subtags.next() {
            Some("ja") => HanScript::Japanese,
            Some("ko") => HanScript::Korean,
            Some("zh") => {
                if subtags.any(|s| matches!(s, "hant" | "tw" | "hk" | "mo")) {
                    HanScript::Traditional
                } else {
                    HanScript::Simplified
                }
            }
            _ => HanScript::Unknown,
        }
    }
}

const COLOR_EMOJI: &[&str] = &["Segoe UI Emoji", "Segoe UI Symbol"];
const TEXT_EMOJI: &[&str] = &["Segoe UI Symbol", "Segoe UI Emoji"];
const SYMBOLS: &[&str] = &["Segoe UI Symbol"];
const MATH: &[&str] = &["Cambria Math", "Segoe UI Symbol", "Code2000"];
const HISTORIC: &[&str] = &["Segoe UI Historic"];
const HISTORIC_OR_SYMBOL: &[&str] = &["Segoe UI Historic", "Segoe UI Symbol"];
const SIMPLIFIED_HAN: &[&str] = &[
    "Noto Sans SC",
    "Noto Sans CJK SC",
    "Microsoft YaHei",
    "SimSun",
];
const TRADITIONAL_HAN: &[&str] = &[
    "Noto Sans TC",
    "Noto Sans CJK TC",
    "Microsoft JhengHei",
    "PMingLiU",
];
const KANA: &[&str] = &[
    "Noto Sans JP",
    "Noto Sans CJK JP",
    "Meiryo",
    "Yu Gothic",
    "MS PGothic",
    "Microsoft YaHei",
];
const HANGUL: &[&str] = &["Noto Sans KR", "Noto Sans CJK KR", "Malgun Gothic", "Gulim"];

/// Families with a wide repertoire, tried when the script's family lacks the character.
const WIDE: &[&str] = &[
    "Tahoma",
    "Arial Unicode MS",
    "Lucida Sans Unicode",
    "Microsoft Sans Serif",
    "Palatino Linotype",
    "DejaVu Serif",
    "DejaVu Sans",
    "FreeSerif",
    "FreeSans",
    "Gentium",
    "GentiumAlt",
    "MS PGothic",
    "SimSun",
    "Gulim",
    "PMingLiU",
    "Code2000",
];
/// The same for Han characters in text of no known language.
const WIDE_HAN: &[&str] = &[
    "Arial Unicode MS",
    "MS PGothic",
    "SimSun",
    "Gulim",
    "PMingLiU",
    "WenQuanYi Zen Hei",
    "AR PL ShanHeiSun Uni",
    "AR PL ZenKai Uni",
    "Han Nom A",
    "Code2000",
];

/// The family list for `c`, a character no family of the list has, in text of `han`'s language.
/// (Windows browsers' table also names Courier New for Arabic and Hebrew in monospace text, but
/// they are not seen to use it: a `monospace` list falls back as any other.)
pub(crate) fn choice(c: char, han: HanScript) -> Choice {
    let first = first_families(c, han);
    // (a language that names a Han script picks a font for it; without one, Han characters try
    // the CJK fonts with the widest repertoires)
    let wide = if han == HanScript::Unknown && !is_symbol(c) && fallback_script(c) == Script::Han {
        WIDE_HAN
    } else {
        WIDE
    };
    Choice { first, wide }
}

/// Whether `c` is chosen a font by its emoji property or block rather than its script.
fn is_symbol(c: char) -> bool {
    CodePointSetData::new::<Emoji>().contains(c) || block_families(c).is_some()
}

fn first_families(c: char, han: HanScript) -> &'static [&'static str] {
    // Emoji: the color font for those shown as emoji by default, the monochrome one for the rest.
    if CodePointSetData::new::<EmojiPresentation>().contains(c) {
        return COLOR_EMOJI;
    }
    if CodePointSetData::new::<Emoji>().contains(c) {
        return TEXT_EMOJI;
    }
    if let Some(families) = block_families(c) {
        return families;
    }
    let script = fallback_script(c);
    if (c as u32) <= 0xFFFF {
        if let Some(families) = script_families(script, han) {
            return families;
        }
    }
    match c as u32 >> 16 {
        1 => &["Code2001"],
        2 if (0x2EBF0..=0x2EE5F).contains(&(c as u32)) => &["SimSun-ExtG"],
        2 => {
            if han == HanScript::Traditional {
                &["PMingLiU-ExtB"]
            } else {
                &["SimSun-ExtB"]
            }
        }
        3 => &["SimSun-ExtG"],
        _ => &["Lucida Sans Unicode"],
    }
}

/// Symbols that are drawn from a symbol or math font whatever their script.
fn block_families(c: char) -> Option<&'static [&'static str]> {
    Some(match c as u32 {
        // Emoticons; Enclosed Alphanumeric Supplement.
        0x1F600..=0x1F64F | 0x1F100..=0x1F1FF => TEXT_EMOJI,
        // Playing Cards; Miscellaneous Symbols; Miscellaneous Symbols and Arrows; Miscellaneous
        // Symbols and Pictographs; Transport and Map Symbols; Alchemical Symbols; Dingbats; Gothic.
        0x1F0A0..=0x1F0FF
        | 0x2600..=0x26FF
        | 0x2B00..=0x2BFF
        | 0x1F300..=0x1F5FF
        | 0x1F680..=0x1F6FF
        | 0x1F700..=0x1F77F
        | 0x2700..=0x27BF
        | 0x10330..=0x1034F => SYMBOLS,
        // Arrows; Mathematical Operators; Miscellaneous Technical; Geometric Shapes; Miscellaneous
        // Mathematical Symbols-A and -B; Supplemental Arrows-A and -B; Supplemental Mathematical
        // Operators; Mathematical Alphanumeric Symbols; Arabic Mathematical Alphabetic Symbols;
        // Geometric Shapes Extended.
        0x2190..=0x21FF
        | 0x2200..=0x22FF
        | 0x2300..=0x23FF
        | 0x25A0..=0x25FF
        | 0x27C0..=0x27EF
        | 0x27F0..=0x27FF
        | 0x2900..=0x297F
        | 0x2980..=0x29FF
        | 0x2A00..=0x2AFF
        | 0x1D400..=0x1D7FF
        | 0x1EE00..=0x1EEFF
        | 0x1F780..=0x1F7FF => MATH,
        _ => return None,
    })
}

/// The character's script, with the common and inherited ones read from its block where that
/// names a script (punctuation of a script's own block goes with that script).
pub(crate) fn fallback_script(c: char) -> Script {
    let u = c as u32;
    // Fullwidth ASCII goes with the Han fonts, which all have it.
    if 0xFF00 < u && u < 0xFF5F {
        return Script::Han;
    }
    let script = CodePointMapData::<Script>::new().get(c);
    if script != Script::Common && script != Script::Inherited {
        return script;
    }
    script_of_block(c)
}

fn script_of_block(c: char) -> Script {
    match c as u32 {
        0x3000..=0x303F => Script::Han,
        0x3040..=0x30FF => Script::Hiragana,
        0x0600..=0x06FF => Script::Arabic,
        0x0E00..=0x0E7F => Script::Thai,
        0x0370..=0x03FF => Script::Greek,
        0x0900..=0x097F => Script::Devanagari,
        0x0530..=0x058F => Script::Armenian,
        0x10A0..=0x10FF => Script::Georgian,
        0x0C80..=0x0CFF => Script::Kannada,
        0x10330..=0x1034F => Script::Gothic,
        _ => Script::Common,
    }
}

/// Whether `c` has a script of its own, so that the font chosen for it suits the characters
/// around it (a run's first such character chooses the run's fallback font).
pub(crate) fn has_likely_script(c: char) -> bool {
    let s = fallback_script(c);
    s != Script::Common && s != Script::Inherited && s != Script::Unknown
}

fn script_families(script: Script, han: HanScript) -> Option<&'static [&'static str]> {
    Some(match script {
        Script::Bopomofo => TRADITIONAL_HAN,
        Script::Han => match han {
            HanScript::Simplified | HanScript::Unknown => SIMPLIFIED_HAN,
            HanScript::Traditional => TRADITIONAL_HAN,
            HanScript::Japanese => KANA,
            HanScript::Korean => HANGUL,
        },
        Script::Hiragana | Script::Katakana => KANA,
        Script::Hangul => HANGUL,
        Script::Arabic => &["Tahoma", "Segoe UI"],
        Script::Armenian => &["Segoe UI", "Sylfaen"],
        Script::Bengali => &["Nirmala UI", "Vrinda"],
        Script::Brahmi => HISTORIC,
        Script::Braille => SYMBOLS,
        Script::Buginese => &["Leelawadee UI"],
        Script::CanadianAboriginal => &["Gadugi", "Euphemia"],
        Script::Carian => HISTORIC,
        Script::Cherokee => &["Gadugi", "Plantagenet"],
        Script::Coptic => SYMBOLS,
        Script::Cuneiform => HISTORIC,
        Script::Cypriot => HISTORIC,
        Script::Cyrillic => &["Times New Roman"],
        Script::Deseret => SYMBOLS,
        Script::Devanagari => &["Nirmala UI", "Mangal"],
        Script::EgyptianHieroglyphs => HISTORIC,
        Script::Ethiopic => &[
            "Nyala",
            "Abyssinica SIL",
            "Ethiopia Jiret",
            "Visual Geez Unicode",
            "GF Zemen Unicode",
            "Ebrima",
        ],
        Script::Georgian => &["Sylfaen", "Segoe UI"],
        Script::Glagolitic => HISTORIC_OR_SYMBOL,
        Script::Gothic => HISTORIC_OR_SYMBOL,
        Script::Greek => &["Times New Roman"],
        Script::Gujarati => &["Nirmala UI", "Shruti"],
        Script::Gurmukhi => &["Nirmala UI", "Raavi"],
        Script::Hebrew => &["David", "Segoe UI"],
        Script::ImperialAramaic => HISTORIC,
        Script::InscriptionalPahlavi => HISTORIC,
        Script::InscriptionalParthian => HISTORIC,
        Script::Javanese => &["Javanese Text"],
        Script::Kannada => &["Tunga", "Nirmala UI"],
        Script::Kharoshthi => HISTORIC,
        Script::Khmer => &[
            "Leelawadee UI",
            "Khmer UI",
            "Khmer OS",
            "MoolBoran",
            "DaunPenh",
        ],
        Script::Lao => &[
            "Leelawadee UI",
            "Lao UI",
            "DokChampa",
            "Saysettha OT",
            "Phetsarath OT",
            "Code2000",
        ],
        Script::Latin => &["Times New Roman"],
        Script::Lisu => &["Segoe UI"],
        Script::Lycian => HISTORIC,
        Script::Lydian => HISTORIC,
        Script::Malayalam => &["Nirmala UI", "Kartika"],
        Script::MeeteiMayek => &["Nirmala UI"],
        Script::MeroiticCursive => HISTORIC_OR_SYMBOL,
        Script::Mongolian => &["Mongolian Baiti"],
        Script::Myanmar => &["Myanmar Text", "Padauk", "Parabaik", "Myanmar3", "Code2000"],
        Script::NewTaiLue => &["Microsoft New Tai Lue"],
        Script::Nko => &["Ebrima"],
        Script::Ogham => HISTORIC_OR_SYMBOL,
        Script::OlChiki => &["Nirmala UI"],
        Script::OldItalic => HISTORIC_OR_SYMBOL,
        Script::OldPersian => HISTORIC,
        Script::OldSouthArabian => HISTORIC,
        Script::Oriya => &["Kalinga", "ori1Uni", "Lohit Oriya", "Nirmala UI"],
        Script::OldTurkic => HISTORIC_OR_SYMBOL,
        Script::Osmanya => &["Ebrima"],
        Script::PhagsPa => &["Microsoft PhagsPa"],
        Script::Runic => HISTORIC_OR_SYMBOL,
        Script::Shavian => HISTORIC,
        Script::Sinhala => &["Iskoola Pota", "AksharUnicode", "Nirmala UI"],
        Script::SoraSompeng => &["Nirmala UI"],
        Script::Syriac => &["Estrangelo Edessa", "Estrangelo Nisibin", "Code2000"],
        Script::TaiLe => &["Microsoft Tai Le"],
        Script::Tamil => &["Nirmala UI", "Latha"],
        Script::Telugu => &["Nirmala UI", "Gautami"],
        Script::Thaana => &["MV Boli"],
        Script::Thai => &["Tahoma", "Leelawadee UI", "Leelawadee"],
        Script::Tibetan => &["Microsoft Himalaya", "Jomolhari", "Tibetan Machine Uni"],
        Script::Tifinagh => &["Ebrima"],
        Script::Vai => &["Ebrima"],
        Script::Yi => &["Microsoft Yi Baiti", "Nuosu SIL", "Code2000"],
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripts_choose_the_windows_families() {
        let first = |c, han| choice(c, han).first;
        assert_eq!(first('ไ', HanScript::Unknown)[0], "Tahoma");
        assert_eq!(first('ქ', HanScript::Unknown)[0], "Sylfaen");
        assert_eq!(first('ひ', HanScript::Unknown), KANA);
        assert_eq!(first('、', HanScript::Unknown), SIMPLIFIED_HAN);
        assert_eq!(first('中', HanScript::Japanese), KANA);
        assert_eq!(first('中', HanScript::Traditional), TRADITIONAL_HAN);
        assert_eq!(first('Ａ', HanScript::Korean), HANGUL);
        assert_eq!(first('ő', HanScript::Unknown), &["Times New Roman"]);
        assert_eq!(choice('א', HanScript::Unknown).first[0], "David");
    }

    #[test]
    fn symbols_choose_by_emoji_property_then_block() {
        let first = |c| choice(c, HanScript::Unknown).first;
        assert_eq!(first('😀'), COLOR_EMOJI);
        assert_eq!(first('⌚'), COLOR_EMOJI);
        assert_eq!(first('♥'), TEXT_EMOJI);
        assert_eq!(first('↔'), TEXT_EMOJI);
        assert_eq!(first('★'), SYMBOLS);
        assert_eq!(first('→'), MATH);
        assert_eq!(first('∑'), MATH);
        assert_eq!(first('①'), &["Lucida Sans Unicode"]);
    }

    #[test]
    fn han_without_a_language_tries_the_cjk_fonts_next() {
        assert_eq!(choice('中', HanScript::Unknown).wide, WIDE_HAN);
        assert_eq!(choice('中', HanScript::Simplified).wide, WIDE);
        assert_eq!(choice('ไ', HanScript::Unknown).wide, WIDE);
    }

    #[test]
    fn language_tags_give_the_han_script() {
        assert_eq!(HanScript::of_locale("ja-JP"), HanScript::Japanese);
        assert_eq!(HanScript::of_locale("zh-Hant-HK"), HanScript::Traditional);
        assert_eq!(HanScript::of_locale("zh_TW"), HanScript::Traditional);
        assert_eq!(HanScript::of_locale("zh"), HanScript::Simplified);
        assert_eq!(HanScript::of_locale("ko"), HanScript::Korean);
        assert_eq!(HanScript::of_locale("en-US"), HanScript::Unknown);
        assert_eq!(HanScript::of_locale(""), HanScript::Unknown);
    }
}
