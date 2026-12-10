// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Text through DirectWrite: font matching, web fonts from memory, shaping with `IDWriteTextAnalyzer`
//! (script itemization, bidi levels, line-break opportunities, glyphs and placements with OpenType
//! features) and font fallback across scripts. Layout measures with what [`TextEngine::shape`]
//! returns and paints the same glyphs ([`ShapedText::paint`]), so measuring and drawing always agree.
//!
//! Thread safety: a `TextEngine` is `Send + Sync`. DirectWrite's shared factory, font collections,
//! font faces, the system fallback and the text analyzer are free-threaded (they hold no per-call
//! state); the engine's own registries (faces, font lists, web fonts) sit behind a lock. The COM
//! analysis source/sink is made per [`TextEngine::shape`] call and never leaves that call.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::{OnceLock, RwLock};

use windows::core::{implement, Interface, Result, PCWSTR};
use windows::Win32::Foundation::E_INVALIDARG;
use windows::Win32::Graphics::DirectWrite::*;
use windows_core::{ComObject, OutRef, Ref, BOOL};

pub use snowlark_graphics::text::*;

use crate::display_list::{FontId, GlyphOffset};
use crate::legacy_kern::LegacyKern;
use crate::raster::FontResolver;
use crate::raster_tables::{FontFile, FontSource};
use crate::system_fallback::{self, HanScript};
use crate::text_cache::{SharedTextCaches, WordCache};
use crate::web_font::FontLoadError;

/// A face the engine handed out an id for.
struct Face {
    face: IDWriteFontFace,
    /// Other objects DirectWrite made for the same face: held, so that no other face's object can
    /// come to sit at an address `by_pointer` maps to this id.
    aliases: Vec<IDWriteFontFace>,
    font: Option<IDWriteFont>,
    metrics: DWRITE_FONT_METRICS,
    color: bool,
    family: String,
    /// The `@font-face` face's `size-adjust` and metric overrides (none for other faces).
    adjust: FaceMetricsOverride,
    /// Whether it is used as an `@font-face` face (a web font, or an installed face `local()` names).
    web: bool,
    /// Its `kern` table pairs, read on first use (`None`: it has none).
    kern: OnceLock<Option<LegacyKern>>,
    /// For a face drawn with synthesized bold, the same face without it: glyphs are placed by its
    /// advances, so that synthesized bold thickens the strokes without spacing the text out.
    plain: Option<IDWriteFontFace>,
}

/// One family of a resolved list.
struct Family {
    collection: IDWriteFontCollection,
    /// NUL-terminated, as the collection names it.
    name: Vec<u16>,
    /// For a web font, its index in [`State::web`]: its faces are made as CSS resolves them for the
    /// list's request (axis values, synthesis), not as DirectWrite's matching made them.
    web: Option<usize>,
    /// The weight and width the family is matched at instead of the list's, when its name only
    /// matched with a weight or width suffix taken off ([ind_family](TextEngine::find_family)).
    weight: Option<DWRITE_FONT_WEIGHT>,
    stretch: Option<DWRITE_FONT_STRETCH>,
}

struct FontList {
    families: Vec<Family>,
    weight: DWRITE_FONT_WEIGHT,
    style: DWRITE_FONT_STYLE,
    stretch: DWRITE_FONT_STRETCH,
    /// What sets the faces of the list's web fonts ([`TextEngine::general_request`] of the query's).
    variation: Variation,
    primary: FontId,
    /// Whether text all of whose characters the primary font has may skip font mapping: the
    /// primary font is the first family's, and that family takes every character (no
    /// `unicode-range`) or `simple_range`'s.
    simple: bool,
    simple_range: Box<[(u32, u32)]>,
    /// The `@font-face` faces not loaded yet that the query named ([`PENDING_FACE_PREFIX`]).
    pending: Box<[PendingFace]>,
    /// The `unicode-range`s of the pending faces before the first family: text with a character
    /// in them is mapped (so that the faces it needs are asked for), never taken by `simple`.
    simple_avoid: Box<[(u32, u32)]>,
}

/// A face of a font list that is not loaded yet: it takes no characters, but text that reaches it
/// with a character of its `unicode-range` asks for it ([`TextEngine::take_face_requests`]).
struct PendingFace {
    /// The position in the list's families it stands at (the families before it come first).
    level: usize,
    name: Box<str>,
    range: Box<[(u32, u32)]>,
}

/// A pending face as font mapping takes it: its level, name and range ([`PendingFace`]).
type PendingEntry = (usize, Box<str>, Box<[(u32, u32)]>);

/// The prefix of the family names that stand for `@font-face` faces not loaded yet
/// ([`TextEngine::register_pending_face`]).
pub const PENDING_FACE_PREFIX: &str = "\u{1}pending-face:";

/// Whether `ranges` (a `unicode-range`, empty for every character) has `c`.
fn range_has(ranges: &[(u32, u32)], c: u32) -> bool {
    ranges.is_empty() || ranges.iter().any(|&(a, b)| a <= c && c <= b)
}

/// The characters of UTF-16 `text`, an unpaired surrogate as U+FFFD.
fn chars_of(text: &[u16]) -> impl Iterator<Item = char> + Clone + '_ {
    char::decode_utf16(text.iter().copied()).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
}

/// The code point at UTF-16 index `i` of `text` and its length in code units.
fn code_point_at(text: &[u16], i: usize) -> (u32, usize) {
    let u = text[i] as u32;
    if (0xD800..0xDC00).contains(&u) {
        if let Some(&low) = text.get(i + 1) {
            if (0xDC00..0xE000).contains(&low) {
                return (0x10000 + ((u - 0xD800) << 10) + (low as u32 - 0xDC00), 2);
            }
        }
    }
    (u, 1)
}

struct WebFont {
    collection: IDWriteFontCollection,
    family: Vec<u16>,
    /// Whether the font has variation axes.
    variable: bool,
    /// Its face's descriptors, as its axes are clamped to them and its synthesis decided.
    ranges: FaceRanges,
    /// Its face's `font-variation-settings` descriptor.
    settings: Box<[FontVariation]>,
    /// Its face's `size-adjust` and metric override descriptors.
    adjust: FaceMetricsOverride,
    /// Its face's `unicode-range` descriptor as inclusive ranges of code points (empty: all).
    unicode_range: Box<[(u32, u32)]>,
}

/// A face's file (loader and key), index in it, simulations, axis values (as bits), the
/// `@font-face` adjustments it is used with and whether it is used as an `@font-face` face.
type FaceIdentity = (usize, Vec<u8>, u32, i32, Vec<(u32, u32)>, [u32; 4], bool);

/// What decides the face CSS uses for a font of a list's family ([`TextEngine::css_face`]).
struct UsedFace<'a> {
    /// The family's web font, if it is one.
    web: Option<usize>,
    weight: f32,
    request: &'a FontVariationRequest<'a>,
}

/// A [`FontVariationRequest`] kept with a font list.
#[derive(Clone, Debug)]
struct Variation {
    /// The request but its settings.
    request: FontVariationRequest<'static>,
    settings: Box<[FontVariation]>,
}

impl Variation {
    fn of(request: &FontVariationRequest) -> Variation {
        Variation {
            request: FontVariationRequest {
                settings: &[],
                ..*request
            },
            settings: request.settings.into(),
        }
    }

    fn request(&self) -> FontVariationRequest<'_> {
        FontVariationRequest {
            settings: &self.settings,
            ..self.request
        }
    }
}

/// A [`FontQuery`] as a font list's key: family names compare ASCII case-insensitively.
struct ListKey {
    families: Box<[Box<str>]>,
    weight: u16,
    style: FontStyle,
    stretch: u8,
    variation: Variation,
}

impl ListKey {
    fn of(query: &FontQuery) -> ListKey {
        ListKey {
            families: query.families.iter().map(|f| (*f).into()).collect(),
            weight: query.weight,
            style: query.style,
            stretch: query.stretch.0,
            variation: Variation::of(&query.variation),
        }
    }

    fn hash_of(query: &FontQuery) -> u64 {
        use std::hash::{BuildHasher, Hasher};
        let mut h = rustc_hash::FxBuildHasher.build_hasher();
        for f in query.families {
            for b in f.bytes() {
                h.write_u8(b.to_ascii_lowercase());
            }
            h.write_u8(1);
        }
        h.write_u16(query.weight);
        h.write_u8(query.style as u8);
        h.write_u8(query.stretch.0);
        query.variation.hash_into(&mut h);
        h.finish()
    }

    fn matches(&self, query: &FontQuery) -> bool {
        self.weight == query.weight
            && self.style == query.style
            && self.stretch == query.stretch.0
            && self.variation.request().same(&query.variation)
            && self.families.len() == query.families.len()
            && self
                .families
                .iter()
                .zip(query.families)
                .all(|(a, b)| a.eq_ignore_ascii_case(b))
    }
}

#[derive(Default)]
struct State {
    faces: Vec<Face>,
    /// Faces by object address and the adjustments they are used with.
    by_pointer: HashMap<(usize, [u32; 4]), FontId>,
    /// A face's file (loader and key), index in it, simulations, and axis values (as bits).
    by_identity: HashMap<FaceIdentity, FontId>,
    lists: Vec<FontList>,
    /// The lists by [`ListKey::hash_of`] their query: layout asks for one per text, so a lookup
    /// allocates nothing.
    list_keys: rustc_hash::FxHashMap<u64, smallvec::SmallVec<[(ListKey, FontListId); 1]>>,
    web: Vec<WebFont>,
    /// The face a list uses for a font DirectWrite matched in one of its families, by the list, the
    /// family's position in it and that font's id (made once: a face made at axis values is a new
    /// object each time). The position matters: two families of a list can be one installed font
    /// used with different `@font-face` descriptors.
    instances: HashMap<(u32, u32, FontId), FontId>,
    /// Fonts registered as if installed on the system ([`TextEngine::add_local_font`]).
    local: Vec<IDWriteFontCollection>,
    /// The faces `src: local()` names were found to be, by the name in ASCII lowercase (`None`: no
    /// such face is installed).
    local_faces: HashMap<String, Option<LocalFace>>,
    memory_loader: Option<IDWriteInMemoryFontFileLoader>,
    /// The `unicode-range` of each face not loaded yet, by its name ([`PENDING_FACE_PREFIX`]).
    pending: HashMap<String, Box<[(u32, u32)]>>,
    /// The pending faces text asked for since they were last taken.
    face_requests: Vec<String>,
}

/// An installed face as a collection of that one face: the collection, its family name
/// (NUL-terminated) and whether the face has variation axes.
type LocalFace = (IDWriteFontCollection, Vec<u16>, bool);

/// The prefix of the internal family names given to web fonts.
const WEB_PREFIX: &str = "__snowlark_web_";

/// All the bytes of a font file.
fn font_file_bytes(stream: &IDWriteFontFileStream) -> Result<Vec<u8>> {
    // SAFETY: the fragment is the whole file, DirectWrite keeps it valid until it is released, and
    // it is copied before that.
    unsafe {
        let size = stream.GetFileSize()?;
        let mut start = std::ptr::null_mut();
        let mut context = std::ptr::null_mut();
        stream.ReadFileFragment(&mut start, 0, size, &mut context)?;
        let bytes = std::slice::from_raw_parts(start as *const u8, size as usize).to_vec();
        stream.ReleaseFileFragment(context);
        Ok(bytes)
    }
}

/// The error of the text engine's calls (an HRESULT with its message).
pub type TextEngineError = windows::core::Error;

/// DirectWrite text: see the module documentation.
pub struct TextEngine {
    factory: IDWriteFactory5,
    system: IDWriteFontCollection,
    fallback: IDWriteFontFallback,
    analyzer: IDWriteTextAnalyzer,
    state: RwLock<State>,
    /// DirectWrite's script analysis of Latin, Greek and Cyrillic (see [`crate::text_cache`]).
    pub(crate) simple_scripts: OnceLock<Option<[DWRITE_SCRIPT_ANALYSIS; 4]>>,
    pub(crate) shared_text: SharedTextCaches,
    /// The system fonts as `fontdb` lists them (for usvg's SVG and canvas text), loaded once.
    font_db: OnceLock<std::sync::Arc<fontdb::Database>>,
    /// Glyph outlines' extents in decoration bands (`text-decoration-skip-ink`).
    ink: crate::ink::InkCache,
}

// SAFETY: every COM object the engine holds comes from DirectWrite's *shared* factory, whose objects are
// documented free-threaded (factory, collections, font faces, IDWriteFont, the system font fallback and
// the stateless text analyzer). Mutable engine state is behind the RwLock.
unsafe impl Send for TextEngine {}
// SAFETY: as above; `&self` methods only call free-threaded DirectWrite methods or lock `state`.
unsafe impl Sync for TextEngine {}

impl FontResolver for TextEngine {
    fn factory(&self) -> &IDWriteFactory5 {
        self.factory()
    }

    fn face(&self, font: FontId) -> Option<(IDWriteFontFace, bool)> {
        self.face(font)
    }
}

impl TextEngine {
    pub fn new() -> Result<TextEngine> {
        // SAFETY: plain factory creation; the returned interfaces are owned and released on drop.
        unsafe {
            let factory: IDWriteFactory5 = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let mut system = None;
            factory
                .cast::<IDWriteFactory>()?
                .GetSystemFontCollection(&mut system, false)?;
            let system = system.ok_or_else(|| windows::core::Error::from(E_INVALIDARG))?;
            let fallback = factory.GetSystemFontFallback()?;
            let analyzer = factory.CreateTextAnalyzer()?;
            Ok(TextEngine {
                factory,
                system,
                fallback,
                analyzer,
                state: RwLock::new(State::default()),
                simple_scripts: OnceLock::new(),
                shared_text: Default::default(),
                font_db: OnceLock::new(),
                ink: Default::default(),
            })
        }
    }

    pub(crate) fn factory(&self) -> &IDWriteFactory5 {
        &self.factory
    }

    /// The system font database (fontdb's, with every file mapped once: see
    /// [`crate::font_files`]), loaded the first time it is asked for and shared by every user of this
    /// engine (it lists the system's fonts, which every page sees anyway).
    pub fn font_database(&self) -> std::sync::Arc<fontdb::Database> {
        self.font_db
            .get_or_init(|| {
                let mut db = fontdb::Database::new();
                db.load_system_fonts();
                crate::font_files::map_all(&mut db);
                std::sync::Arc::new(db)
            })
            .clone()
    }

    pub(crate) fn analyzer(&self) -> &IDWriteTextAnalyzer {
        &self.analyzer
    }

    /// Whether a face has a glyph for `ch` (a Unicode scalar value).
    pub(crate) fn has_character(&self, font: FontId, ch: u32) -> bool {
        let state = self.state.read().unwrap();
        let Some(f) = state
            .faces
            .get(font.0 as usize)
            .and_then(|f| f.font.as_ref())
        else {
            return false;
        };
        // SAFETY: IDWriteFont::HasCharacter has no preconditions.
        unsafe { f.HasCharacter(ch) }.is_ok_and(|b| b.as_bool())
    }

    /// Whether a face draws `ch`: it has a glyph for it, or for the character it draws `ch` with
    /// ([`fallback_char`]).
    pub(crate) fn covers(&self, font: FontId, ch: u32) -> bool {
        self.has_character(font, ch)
            || fallback_char(ch).is_some_and(|(other, _)| self.has_character(font, other.into()))
    }

    /// Changes when `font` comes to stand for another face: a raster side that holds its
    /// [`FontSource`] needs it again. An id stands for one face for the engine's life, so this is
    /// 0 for every id handed out.
    pub fn font_revision(&self, font: FontId) -> Option<u32> {
        let state = self.state.read().unwrap();
        state.faces.get(font.0 as usize).map(|_| 0)
    }

    /// What the raster side needs to find the face behind `font` by itself.
    pub fn font_source(&self, font: FontId) -> Result<FontSource> {
        let (face, _) = self.face(font).ok_or(E_INVALIDARG)?;
        // SAFETY: owned interfaces; GetFiles is called first for the count, then with a buffer of
        // exactly that many slots; the reference key pointer is valid while `file` lives.
        unsafe {
            let mut count = 0;
            face.GetFiles(&mut count, None)?;
            let mut files: Vec<Option<IDWriteFontFile>> = vec![None; count as usize];
            face.GetFiles(&mut count, Some(files.as_mut_ptr()))?;
            let [Some(file)] = files.as_slice() else {
                return Err(E_INVALIDARG.into());
            };
            let file = match crate::raster_tables::local_file(file)? {
                Some((path, time)) => FontFile::System {
                    path,
                    last_write: (time.dwHighDateTime as u64) << 32 | time.dwLowDateTime as u64,
                },
                None => {
                    let mut key = std::ptr::null_mut();
                    let mut size = 0;
                    file.GetReferenceKey(&mut key, &mut size)?;
                    let stream = file.GetLoader()?.CreateStreamFromKey(key, size)?;
                    FontFile::Data(font_file_bytes(&stream)?)
                }
            };
            let mut axes = Vec::new();
            if let Ok(face) = face.cast::<IDWriteFontFace5>() {
                if face.HasVariations().as_bool() {
                    let mut values = vec![
                        DWRITE_FONT_AXIS_VALUE::default();
                        face.GetFontAxisValueCount() as usize
                    ];
                    face.GetFontAxisValues(&mut values)?;
                    axes.extend(values.iter().map(|v| (v.axisTag.0, v.value)));
                }
            }
            Ok(FontSource {
                file,
                index: face.GetIndex(),
                simulations: face.GetSimulations().0 as u32,
                axes,
            })
        }
    }

    /// The face behind an id, and whether it has color glyphs.
    pub(crate) fn face(&self, font: FontId) -> Option<(IDWriteFontFace, bool)> {
        let state = self.state.read().unwrap();
        state
            .faces
            .get(font.0 as usize)
            .map(|f| (f.face.clone(), f.color))
    }

    /// The face whose advances place an id's glyphs: the face itself, or for synthesized bold the
    /// face without it (synthesized bold leaves the advances as they are).
    fn placement_face(&self, font: FontId) -> Option<IDWriteFontFace> {
        let state = self.state.read().unwrap();
        let f = state.faces.get(font.0 as usize)?;
        Some(f.plain.as_ref().unwrap_or(&f.face).clone())
    }

    /// CSS Text Decoration 4 §2.6 `text-decoration-skip-ink`: the leftmost and rightmost x, from the
    /// glyph's origin, of `glyph`'s outline at `size` between `top` and `bottom` (CSS px below the
    /// baseline), or `None` when the outline does not reach into that band. Cached.
    pub fn glyph_intercept(
        &self,
        font: FontId,
        size: f32,
        glyph: u16,
        top: f32,
        bottom: f32,
    ) -> Option<(f32, f32)> {
        self.ink.intercept(
            || self.face(font).map(|f| f.0),
            font,
            size,
            glyph,
            top,
            bottom,
        )
    }

    /// The family name of a face (for diagnostics and tests).
    pub fn family_name(&self, font: FontId) -> Option<String> {
        let state = self.state.read().unwrap();
        state.faces.get(font.0 as usize).map(|f| f.family.clone())
    }

    /// The face's weight as DirectWrite reports it (after matching), for tests and diagnostics.
    pub fn weight(&self, font: FontId) -> Option<u16> {
        let state = self.state.read().unwrap();
        let face = state.faces.get(font.0 as usize)?;
        // SAFETY: IDWriteFont::GetWeight has no preconditions.
        face.font
            .as_ref()
            .map(|f| unsafe { f.GetWeight().0 as u16 })
    }

    /// Registers a web font file (TrueType, OpenType, WOFF or WOFF 2.0) and returns the unique
    /// internal family name to use in [`FontQuery::families`]. The file is checked and written out
    /// again by OTS first ([`crate::web_font`]): DirectWrite only ever reads what OTS made of it. Names
    /// never collide with system families or with other web fonts, so pages can't shadow each other's
    /// fonts or system ones.
    pub fn add_font_data(&self, data: &[u8]) -> std::result::Result<String, FontLoadError> {
        let sfnt = crate::web_font::sanitize(data).map_err(FontLoadError::Rejected)?;
        let mut state = self.state.write().unwrap();
        let collection = self.collection_from_data(&mut state, &sfnt)?;
        // SAFETY: an owned collection with at least one family.
        let family = unsafe { family_name_w(&collection.GetFontFamily(0)?)? };
        // SAFETY: owned interfaces; the family has at least one font.
        let variable = unsafe {
            collection
                .GetFontFamily(0)
                .and_then(|f| f.GetFont(0))
                .and_then(|f| f.CreateFontFace())
                .and_then(|f| f.cast::<IDWriteFontFace5>())
                .is_ok_and(|f| f.HasVariations().as_bool())
        };
        Ok(Self::push_web(&mut state, collection, family, variable))
    }

    fn push_web(
        state: &mut State,
        collection: IDWriteFontCollection,
        family: Vec<u16>,
        variable: bool,
    ) -> String {
        let name = format!("{WEB_PREFIX}{}", state.web.len());
        state.web.push(WebFont {
            collection,
            family,
            variable,
            ranges: FaceRanges::default(),
            settings: Box::default(),
            adjust: FaceMetricsOverride::default(),
            unicode_range: Box::default(),
        });
        name
    }

    /// Registers the installed (or locally added) face whose full name or PostScript name is `name`
    /// (ASCII case-insensitively) as a web font of that one face, as an `@font-face` `src: local()`
    /// names it (CSS Fonts 4 §4.3.2: a single face, not a family), and returns the internal family
    /// name to use in [`FontQuery::families`]; `None` when no such face is installed.
    /// A standard font family (`ui-monospace` and the like, CSS Fonts 4 §4.2) that Windows has a
    /// font for names the whole family it maps to, its bold and italic faces too (as the system
    /// font families do where they are installed), and is returned as it is.
    pub fn add_local_face(&self, name: &str) -> Option<String> {
        let key = name.trim().to_ascii_lowercase();
        if key.starts_with("ui-") && generic_family(&key).is_some() {
            return Some(name.trim().to_owned());
        }
        let cached = self.state.read().unwrap().local_faces.get(&key).cloned();
        let found = match cached {
            Some(found) => found,
            None => {
                let found = self.find_local_face(name.trim());
                self.state
                    .write()
                    .unwrap()
                    .local_faces
                    .insert(key, found.clone());
                found
            }
        };
        let (collection, family, variable) = found?;
        let mut state = self.state.write().unwrap();
        Some(Self::push_web(&mut state, collection, family, variable))
    }

    /// The installed (or locally added) face whose full name or PostScript name is `name`, as a
    /// collection of that one face.
    fn find_local_face(&self, name: &str) -> Option<LocalFace> {
        let wide: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
        let empty = [0u16];
        let mut sets: Vec<IDWriteFontSet> = Vec::new();
        // SAFETY: owned interfaces.
        unsafe {
            sets.extend(self.factory.GetSystemFontSet().ok());
            let state = self.state.read().unwrap();
            for c in &state.local {
                if let Ok(c) = c.cast::<IDWriteFontCollection1>() {
                    sets.extend(c.GetFontSet().ok());
                }
            }
        }
        for set in &sets {
            for id in [
                DWRITE_FONT_PROPERTY_ID_FULL_NAME,
                DWRITE_FONT_PROPERTY_ID_POSTSCRIPT_NAME,
            ] {
                let property = DWRITE_FONT_PROPERTY {
                    propertyId: id,
                    propertyValue: PCWSTR(wide.as_ptr()),
                    localeName: PCWSTR(empty.as_ptr()),
                };
                // SAFETY: the strings are NUL-terminated and outlive the calls; owned interfaces.
                let made = unsafe {
                    let Ok(found) = set.GetMatchingFonts2(&[property]) else {
                        continue;
                    };
                    if found.GetFontCount() == 0 {
                        continue;
                    }
                    let Ok(reference) = found.GetFontFaceReference(0) else {
                        continue;
                    };
                    (|| -> Result<LocalFace> {
                        let builder: IDWriteFontSetBuilder1 =
                            self.factory.CreateFontSetBuilder()?.cast()?;
                        builder.AddFontFaceReference2(&reference)?;
                        let one = builder.CreateFontSet()?;
                        let collection: IDWriteFontCollection =
                            self.factory.CreateFontCollectionFromFontSet(&one)?.cast()?;
                        let family = collection.GetFontFamily(0)?;
                        let variable = family
                            .GetFont(0)
                            .and_then(|f| f.CreateFontFace())
                            .and_then(|f| f.cast::<IDWriteFontFace5>())
                            .is_ok_and(|f| f.HasVariations().as_bool());
                        Ok((collection, family_name_w(&family)?, variable))
                    })()
                };
                if let Ok(face) = made {
                    return Some(face);
                }
            }
        }
        None
    }

    /// Gives a web font ([`TextEngine::add_font_data`]'s or [`TextEngine::add_local_face`]'s name)
    /// the `font-weight`, `font-style`, `font-width`, `font-variation-settings`, `size-adjust` and
    /// metric override descriptors of the `@font-face` face it was loaded for: its synthesis is
    /// decided by them, a variable font's axes are clamped and set to them (CSS Fonts 4 §7.1-7.2),
    /// its glyphs and metrics are scaled and overridden (CSS Fonts 5 §4.9-4.10), and it is used
    /// for the characters of its `unicode-range` only (CSS Fonts 4 §4.5, §5). Font lists
    /// resolved with other descriptors are not found again. Other names are ignored.
    pub fn set_web_face_descriptors(
        &self,
        name: &str,
        ranges: FaceRanges,
        settings: &[FontVariation],
        adjust: FaceMetricsOverride,
        unicode_range: &[(u32, u32)],
    ) {
        let Some(n) = name
            .strip_prefix(WEB_PREFIX)
            .and_then(|n| n.parse::<usize>().ok())
        else {
            return;
        };
        let mut state = self.state.write().unwrap();
        let Some(web) = state.web.get_mut(n) else {
            return;
        };
        if web.ranges == ranges
            && *web.settings == *settings
            && web.adjust == adjust
            && *web.unicode_range == *unicode_range
        {
            return;
        }
        web.ranges = ranges;
        web.settings = settings.into();
        web.adjust = adjust;
        web.unicode_range = unicode_range.into();
        for keys in state.list_keys.values_mut() {
            keys.retain(|(k, _)| !k.families.iter().any(|f| f.eq_ignore_ascii_case(name)));
        }
    }

    /// The part of `request` a list of these families depends on: the axes only matter for
    /// variable web fonts, the slant for web fonts' synthesis; whether synthesis is allowed for
    /// every font. (So a list of installed fonts is one list across sizes.)
    fn general_request<'a>(
        request: &FontVariationRequest<'a>,
        web: bool,
        variable: bool,
    ) -> FontVariationRequest<'a> {
        if variable {
            return *request;
        }
        FontVariationRequest {
            slope: if web { request.slope } else { 0.0 },
            synthesize_weight: request.synthesize_weight,
            synthesize_style: request.synthesize_style,
            size_adjust_basis: if web { request.size_adjust_basis } else { None },
            variant_emoji: request.variant_emoji,
            ..Default::default()
        }
    }

    /// Registers a font (TrueType/OpenType bytes) as if it were installed on the system: its family
    /// is then found by its own name, after the system's families (test harnesses install fonts
    /// this way, such as web-platform-tests' Ahem). Returns the family name. The bytes are copied.
    /// Font lists resolved before the call keep their families: register local fonts first.
    pub fn add_local_font(&self, data: &[u8]) -> Result<String> {
        let mut state = self.state.write().unwrap();
        let collection = self.collection_from_data(&mut state, data)?;
        // SAFETY: an owned collection with at least one family.
        let family = unsafe { family_name_w(&collection.GetFontFamily(0)?)? };
        state.local.push(collection);
        state.local_faces.clear();
        Ok(String::from_utf16_lossy(
            &family[..family.len().saturating_sub(1)],
        ))
    }

    /// A font collection of one font file's bytes (in memory, copied).
    fn collection_from_data(
        &self,
        state: &mut State,
        data: &[u8],
    ) -> Result<IDWriteFontCollection> {
        // SAFETY: DirectWrite calls with owned interfaces; `data` is copied by
        // CreateInMemoryFontFileReference (no owner object is passed), so it need not outlive the call.
        unsafe {
            if state.memory_loader.is_none() {
                let loader = self.factory.CreateInMemoryFontFileLoader()?;
                self.factory.RegisterFontFileLoader(&loader)?;
                state.memory_loader = Some(loader);
            }
            let loader = state.memory_loader.as_ref().unwrap();
            let file = loader.CreateInMemoryFontFileReference(
                &self.factory,
                data.as_ptr().cast(),
                data.len() as u32,
                None,
            )?;
            let builder: IDWriteFontSetBuilder1 = self.factory.CreateFontSetBuilder()?.cast()?;
            builder.AddFontFile(&file)?;
            let set = builder.CreateFontSet()?;
            let collection: IDWriteFontCollection =
                self.factory.CreateFontCollectionFromFontSet(&set)?.cast()?;
            if collection.GetFontFamilyCount() == 0 {
                return Err(E_INVALIDARG.into());
            }
            Ok(collection)
        }
    }

    /// Whether a font family of this name is installed (or loaded from a file with `--font`).
    pub fn has_family(&self, name: &str) -> bool {
        matches!(self.find_family(name), Ok(Some(_)))
    }

    /// Resolves a font query to a font list: the families that exist, in order, and the first one's
    /// matching face as the primary font. When no family exists, Segoe UI stands in.
    pub fn font_list(&self, query: &FontQuery) -> Result<FontListId> {
        let hash = ListKey::hash_of(query);
        let find = |state: &State, hash: u64, query: &FontQuery| {
            state
                .list_keys
                .get(&hash)?
                .iter()
                .find(|(k, _)| k.matches(query))
                .map(|(_, id)| *id)
        };
        if let Some(id) = find(&self.state.read().unwrap(), hash, query) {
            return Ok(id);
        }
        let weight = DWRITE_FONT_WEIGHT(query.weight.clamp(1, 999) as i32);
        let style = match query.style {
            FontStyle::Normal => DWRITE_FONT_STYLE_NORMAL,
            FontStyle::Italic => DWRITE_FONT_STYLE_ITALIC,
            FontStyle::Oblique => DWRITE_FONT_STYLE_OBLIQUE,
        };
        let stretch = DWRITE_FONT_STRETCH(query.stretch.0.clamp(1, 9) as i32);
        let mut families = Vec::new();
        let mut pending = Vec::new();
        for name in query.families {
            if name.starts_with(PENDING_FACE_PREFIX) {
                if let Some(range) = self.state.read().unwrap().pending.get(*name) {
                    pending.push(PendingFace {
                        level: families.len(),
                        name: (*name).into(),
                        range: range.clone(),
                    });
                }
                continue;
            }
            if let Some(f) = self.find_family(name)? {
                families.push(f);
            }
        }
        if families.is_empty() {
            if let Some(f) = self.find_family("Segoe UI")? {
                families.push(f);
            }
        }
        if families.is_empty() {
            return Err(E_INVALIDARG.into());
        }
        // The first available font (CSS Fonts 4 §5): of the first family whose `unicode-range`
        // has the space character.
        let (level, first_range) = {
            let state = self.state.read().unwrap();
            let range = |f: &Family| f.web.map(|w| state.web[w].unicode_range.clone());
            let level = families
                .iter()
                .position(|f| range(f).is_none_or(|r| range_has(&r, 0x20)))
                .unwrap_or(0);
            (level, range(&families[0]).unwrap_or_default())
        };
        let first = &families[level];
        // SAFETY: owned interfaces; the name is NUL-terminated.
        let font = unsafe {
            let mut index = 0;
            let mut exists = BOOL(0);
            first.collection.FindFamilyName(
                PCWSTR(first.name.as_ptr()),
                &mut index,
                &mut exists,
            )?;
            first
                .collection
                .GetFontFamily(index)?
                .GetFirstMatchingFont(
                    first.weight.unwrap_or(weight),
                    first.stretch.unwrap_or(stretch),
                    style,
                )?
        };
        let base = self.intern(&font)?;
        let any_web = families.iter().any(|f| f.web.is_some());
        let any_variable = {
            let state = self.state.read().unwrap();
            families
                .iter()
                .any(|f| f.web.is_some_and(|w| state.web[w].variable))
        };
        // What the list depends on: one list of installed fonts stands for every size, so its
        // fonts and their caches are shared.
        let general;
        let key_query = {
            let request = Self::general_request(&query.variation, any_web, any_variable);
            if request.same(&query.variation) {
                query
            } else {
                general = FontQuery {
                    variation: request,
                    ..*query
                };
                &general
            }
        };
        let used = |level: usize| UsedFace {
            web: families[level].web,
            weight: families[level].weight.unwrap_or(weight).0 as f32,
            request: &key_query.variation,
        };
        let primary = self.css_face(&font, &used(level))?.unwrap_or(base);
        let key_hash = ListKey::hash_of(key_query);
        let id = {
            let mut state = self.state.write().unwrap();
            if let Some(id) = find(&state, hash, query) {
                return Ok(id);
            }
            if let Some(id) = find(&state, key_hash, key_query) {
                state
                    .list_keys
                    .entry(hash)
                    .or_default()
                    .push((ListKey::of(query), id));
                return Ok(id);
            }
            let id = FontListId(state.lists.len() as u32);
            // CSS Fonts 4 §5: the first available font is the first face whose range has U+0020;
            // finding it starts the loads of the pending faces it passes that may be it.
            for p in pending
                .iter()
                .filter(|p| p.level <= level && range_has(&p.range, 0x20))
            {
                if !state.face_requests.iter().any(|r| **r == *p.name) {
                    state.face_requests.push(p.name.to_string());
                }
            }
            state.lists.push(FontList {
                families,
                weight,
                style,
                stretch,
                variation: Variation::of(&key_query.variation),
                primary,
                // (a pending face before the first family that may take any character: every
                // text is mapped, so that it asks for the face)
                simple: level == 0 && !pending.iter().any(|p| p.level == 0 && p.range.is_empty()),
                simple_range: first_range,
                simple_avoid: pending
                    .iter()
                    .filter(|p| p.level == 0)
                    .flat_map(|p| p.range.iter().copied())
                    .collect(),
                pending: pending.into(),
            });
            state
                .list_keys
                .entry(key_hash)
                .or_default()
                .push((ListKey::of(key_query), id));
            if !std::ptr::eq(key_query, query) {
                state
                    .list_keys
                    .entry(hash)
                    .or_default()
                    .push((ListKey::of(query), id));
            }
            state.instances.insert((id.0, level as u32, base), primary);
            id
        };
        Ok(id)
    }

    /// The face list `list` uses for `font` (whose id is `base`), found in the list's family
    /// `level`: the face CSS resolves for the list's request ([`TextEngine::css_face`]), made once
    /// per list and font.
    fn used_face(
        &self,
        list: FontListId,
        level: usize,
        font: &IDWriteFont,
        base: FontId,
    ) -> Result<FontId> {
        let (web, weight, variation) = {
            let state = self.state.read().unwrap();
            if let Some(id) = state.instances.get(&(list.0, level as u32, base)) {
                return Ok(*id);
            }
            let l = &state.lists[list.0 as usize];
            (
                l.families.get(level).and_then(|f| f.web),
                l.families
                    .get(level)
                    .and_then(|f| f.weight)
                    .unwrap_or(l.weight)
                    .0,
                l.variation.clone(),
            )
        };
        let request = variation.request();
        let id = self
            .css_face(
                font,
                &UsedFace {
                    web,
                    weight: weight as f32,
                    request: &request,
                },
            )?
            .unwrap_or(base);
        self.state
            .write()
            .unwrap()
            .instances
            .insert((list.0, level as u32, base), id);
        Ok(id)
    }

    /// Whether faces of a family of a list with this request may differ from DirectWrite's match.
    fn needs_css_face(web: bool, request: &FontVariationRequest) -> bool {
        web || !request.synthesize_weight || !request.synthesize_style
    }

    /// The face CSS uses for `font`, DirectWrite's match in its family, or `None` when that is
    /// it. For a web font (CSS Fonts 4 §7.1-7.2): a variable font at the axis values the weight,
    /// the request and the face's descriptors resolve to, and bold or slanted as the face's
    /// descriptors say it must be made. For an installed font: without the synthesis
    /// `font-synthesis` does not allow.
    fn css_face(&self, font: &IDWriteFont, used: &UsedFace) -> Result<Option<FontId>> {
        if !Self::needs_css_face(used.web.is_some(), used.request) {
            return Ok(None);
        }
        let descriptors = used.web.map(|w| {
            let state = self.state.read().unwrap();
            (state.web[w].ranges, state.web[w].settings.clone())
        });
        let mut adjust = used.web.map_or_else(FaceMetricsOverride::default, |w| {
            self.state.read().unwrap().web[w].adjust
        });
        // (CSS Fonts 5 §2.5: with `font-size-adjust`, `size-adjust` has no effect)
        if used.request.size_adjust_basis.is_some() {
            adjust.size_adjust = 1.0;
        }
        // SAFETY: owned interfaces; each buffer has exactly the count DirectWrite reports for it.
        unsafe {
            let face = font.CreateFontFace()?;
            let Ok(face5) = face.cast::<IDWriteFontFace5>() else {
                return Ok(None);
            };
            let resource = face5.GetFontResource()?;
            let variable = face5.HasVariations().as_bool();
            let mut current = Vec::new();
            if variable {
                let mut values =
                    vec![DWRITE_FONT_AXIS_VALUE::default(); face5.GetFontAxisValueCount() as usize];
                face5.GetFontAxisValues(&mut values)?;
                current.extend(values.iter().map(|v| FontVariation {
                    tag: v.axisTag.0.to_le_bytes(),
                    value: v.value,
                }));
            }
            let own = face.GetSimulations();
            let mut simulations = own;
            let mut values = current.clone();
            match &descriptors {
                Some((ranges, settings)) => {
                    // CSS Fonts 4 §4.4-4.5: an `auto` descriptor is the font's own weight or
                    // style (a variable font's is its axis range, which resolution clamps to).
                    let mut ranges = *ranges;
                    if !variable {
                        // (the file's one font, not the match, which may be simulated)
                        let own = font.GetFontFamily()?.GetFont(0)?;
                        let w = own.GetWeight().0 as f32;
                        ranges.weight.get_or_insert((w, w));
                        let slanted = own.GetStyle() != DWRITE_FONT_STYLE_NORMAL;
                        let s = if slanted { 14.0 } else { 0.0 };
                        ranges.slope.get_or_insert((s, s));
                    }
                    let ranges = &ranges;
                    let mut axes = Vec::new();
                    if variable {
                        let count = resource.GetFontAxisCount() as usize;
                        let mut axis_ranges = vec![DWRITE_FONT_AXIS_RANGE::default(); count];
                        resource.GetFontAxisRanges(&mut axis_ranges)?;
                        let mut defaults = vec![DWRITE_FONT_AXIS_VALUE::default(); count];
                        resource.GetDefaultFontAxisValues(&mut defaults)?;
                        axes.extend(axis_ranges.iter().map(|r| {
                            FontAxis {
                                tag: r.axisTag.0.to_le_bytes(),
                                min: r.minValue,
                                max: r.maxValue,
                                default: defaults
                                    .iter()
                                    .find(|d| d.axisTag == r.axisTag)
                                    .map_or(r.minValue, |d| d.value),
                            }
                        }));
                    }
                    let synthesis = resolve_variations(
                        &axes,
                        used.weight,
                        used.request,
                        ranges,
                        settings,
                        &mut values,
                    );
                    simulations = DWRITE_FONT_SIMULATIONS_NONE;
                    if synthesis.bold {
                        simulations |= DWRITE_FONT_SIMULATIONS_BOLD;
                    }
                    if synthesis.oblique {
                        simulations |= DWRITE_FONT_SIMULATIONS_OBLIQUE;
                    }
                }
                None => {
                    if !used.request.synthesize_weight {
                        simulations &= !DWRITE_FONT_SIMULATIONS_BOLD;
                    }
                    if !used.request.synthesize_style {
                        simulations &= !DWRITE_FONT_SIMULATIONS_OBLIQUE;
                    }
                }
            }
            let same_values = values.len() == current.len()
                && values.iter().all(|v| {
                    current
                        .iter()
                        .any(|c| c.tag == v.tag && c.value.to_bits() == v.value.to_bits())
                });
            // (an `@font-face` face always has an id of its own: an installed face that
            // `local()` names is sized as one under `font-size-adjust`)
            if same_values && simulations == own && adjust.is_none() && used.web.is_none() {
                return Ok(None);
            }
            let values: Vec<DWRITE_FONT_AXIS_VALUE> = values
                .iter()
                .map(|v| DWRITE_FONT_AXIS_VALUE {
                    axisTag: DWRITE_FONT_AXIS_TAG(u32::from_le_bytes(v.tag)),
                    value: v.value,
                })
                .collect();
            let made: IDWriteFontFace = resource.CreateFontFace(simulations, &values)?.cast()?;
            self.intern_face(font, made, false, adjust, used.web.is_some())
                .map(Some)
        }
    }

    /// The primary font, when it is the list's first family's and that family takes every one of
    /// `units` (code units of the BMP) by its `unicode-range`: text the font has then needs no
    /// font mapping.
    pub(crate) fn simple_primary(&self, list: FontListId, units: &[u16]) -> Option<FontId> {
        let state = self.state.read().unwrap();
        let l = &state.lists[list.0 as usize];
        // (`font-variant-emoji` may give even a digit another font)
        (l.simple
            && l.variation.request.variant_emoji == VariantEmoji::Normal
            && (l.simple_range.is_empty()
                || units.iter().all(|&u| range_has(&l.simple_range, u as u32)))
            && (l.simple_avoid.is_empty()
                || !units.iter().any(|&u| range_has(&l.simple_avoid, u as u32))))
        .then_some(l.primary)
    }

    /// Registers a family name ([`PENDING_FACE_PREFIX`] and the caller's own key) that stands for
    /// an `@font-face` face not loaded yet, with the face's `unicode-range` (empty: every
    /// character). In a font list it takes no characters; text that reaches it with a character
    /// of its range (no family before it took the character) asks for it, as CSS Fonts 4 §4.5
    /// loads a face when text first needs it.
    pub fn register_pending_face(&self, name: &str, unicode_range: &[(u32, u32)]) {
        let mut state = self.state.write().unwrap();
        if let Some(old) = state.pending.get(name) {
            if **old == *unicode_range {
                return;
            }
            for keys in state.list_keys.values_mut() {
                keys.retain(|(k, _)| !k.families.iter().any(|f| f.eq_ignore_ascii_case(name)));
            }
        }
        state.pending.insert(name.to_owned(), unicode_range.into());
    }

    /// Forgets a name [`TextEngine::register_pending_face`] registered (its face loaded or went).
    pub fn forget_pending_face(&self, name: &str) {
        let mut state = self.state.write().unwrap();
        state.pending.remove(name);
        state.face_requests.retain(|r| r != name);
    }

    /// Takes the pending faces that text asked for, of the names that start with `prefix`.
    pub fn take_face_requests(&self, prefix: &str) -> Vec<String> {
        let mut state = self.state.write().unwrap();
        if state.face_requests.is_empty() {
            return Vec::new();
        }
        let (mine, rest) = std::mem::take(&mut state.face_requests)
            .into_iter()
            .partition(|r| r.starts_with(prefix));
        state.face_requests = rest;
        mine
    }

    /// The list's first available font (the one CSS takes line metrics from).
    pub fn primary_font(&self, list: FontListId) -> FontId {
        self.state.read().unwrap().lists[list.0 as usize].primary
    }

    /// The size a face is used at for a font size of `size` CSS px: scaled by its `@font-face`
    /// face's `size-adjust` (CSS Fonts 5 §4.10). Shaped runs are at this size; [`TextEngine::metrics`]
    /// and [`TextEngine::char_advance`] take it.
    pub fn used_size(&self, font: FontId, size: f32) -> f32 {
        let state = self.state.read().unwrap();
        state
            .faces
            .get(font.0 as usize)
            .map_or(size, |f| size * f.adjust.size_adjust)
    }

    /// The size the list's `font` is used at for its font size `size`: scaled by an `@font-face`
    /// face's `size-adjust` or, where the list's request has a `font-size-adjust` basis (which
    /// `size` already applies for the first available font), by that face's own ratio of the
    /// basis metric to the font size against the first available font's (CSS Fonts 5 §2.5).
    fn run_size(&self, list: FontListId, font: FontId, size: f32) -> f32 {
        let (basis, primary, web) = {
            let state = self.state.read().unwrap();
            let l = &state.lists[list.0 as usize];
            let web = state.faces.get(font.0 as usize).is_some_and(|f| f.web);
            (l.variation.request.size_adjust_basis, l.primary, web)
        };
        match basis {
            Some(basis) if web && font != primary => {
                let (a, b) = (self.aspect(primary, basis), self.aspect(font, basis));
                if a > 0.0 && b > 0.0 {
                    size * a / b
                } else {
                    size
                }
            }
            _ => self.used_size(font, size),
        }
    }

    /// A face's ratio of a `font-size-adjust` metric to the font size, with the fallbacks
    /// `from-font` takes where the face lacks it.
    fn aspect(&self, font: FontId, basis: SizeAdjustBasis) -> f32 {
        let m = self.metrics(font, 1.0);
        let positive = |v: f32| (v > 0.0).then_some(v);
        match basis {
            SizeAdjustBasis::ExHeight => positive(m.x_height).unwrap_or(0.5),
            SizeAdjustBasis::CapHeight => positive(m.cap_height).unwrap_or(m.ascent),
            SizeAdjustBasis::ChWidth => positive(self.char_advance(font, 1.0, '0')).unwrap_or(0.5),
            SizeAdjustBasis::IcWidth => {
                positive(self.char_advance(font, 1.0, '\u{6C34}')).unwrap_or(1.0)
            }
            SizeAdjustBasis::IcHeight => 1.0,
        }
    }

    /// A face's metrics at `size` CSS px (the size it is used at, [`TextEngine::used_size`]), with
    /// its `@font-face` face's metric overrides applied (CSS Fonts 5 §4.9).
    pub fn metrics(&self, font: FontId, size: f32) -> FontMetrics {
        let state = self.state.read().unwrap();
        let Some(face) = state.faces.get(font.0 as usize) else {
            return FontMetrics::default();
        };
        let m = &face.metrics;
        let s = size / m.designUnitsPerEm.max(1) as f32;
        let metrics = FontMetrics {
            ascent: m.ascent as f32 * s,
            descent: m.descent as f32 * s,
            line_gap: m.lineGap as f32 * s,
            x_height: m.xHeight as f32 * s,
            cap_height: m.capHeight as f32 * s,
            underline_offset: -(m.underlinePosition as f32) * s,
            underline_thickness: m.underlineThickness as f32 * s,
            strikeout_offset: -(m.strikethroughPosition as f32) * s,
            strikeout_thickness: m.strikethroughThickness as f32 * s,
            units_per_em: m.designUnitsPerEm,
        };
        face.adjust.apply(metrics, size)
    }

    /// The advance of a face's space glyph at `size` CSS px (0 when it has none).
    pub fn space_advance(&self, font: FontId, size: f32) -> f32 {
        self.char_advance(font, size, ' ')
    }

    /// The advance of a face's glyph for `c` at `size` CSS px (0 when it has none).
    pub fn char_advance(&self, font: FontId, size: f32, c: char) -> f32 {
        let Some(face) = self.placement_face(font) else {
            return 0.0;
        };
        let mut glyph = [0u16; 1];
        // SAFETY: one code point in, one glyph index out, both arrays of length one.
        if unsafe { face.GetGlyphIndices([c as u32].as_ptr(), 1, glyph.as_mut_ptr()) }.is_err()
            || glyph[0] == 0
        {
            return 0.0;
        }
        let mut m = [DWRITE_GLYPH_METRICS::default()];
        // SAFETY: one glyph index in, one metrics record out, both arrays of length one.
        if unsafe { face.GetDesignGlyphMetrics(glyph.as_ptr(), 1, m.as_mut_ptr(), false) }.is_err()
        {
            return 0.0;
        }
        let units = self.metrics(font, size).units_per_em.max(1);
        m[0].advanceWidth as f32 * size / units as f32
    }

    /// The width of `text` in one line (shapes it; for a quick measurement).
    pub fn measure(&self, text: &str, list: FontListId, size: f32) -> Result<f32> {
        let mut out = ShapedText::default();
        self.shape(
            text,
            list,
            &ShapeOptions {
                size,
                ..Default::default()
            },
            &mut out,
        )?;
        Ok(out.width())
    }

    fn find_family(&self, name: &str) -> Result<Option<Family>> {
        if let Some(n) = name.strip_prefix(WEB_PREFIX) {
            let state = self.state.read().unwrap();
            return Ok(n
                .parse::<usize>()
                .ok()
                .and_then(|n| Some((n, state.web.get(n)?)))
                .map(|(n, w)| Family {
                    collection: w.collection.clone(),
                    name: w.family.clone(),
                    web: Some(n),
                    weight: None,
                    stretch: None,
                }));
        }
        let name = generic_family(name).unwrap_or(name);
        if let Some(f) = self.find_installed(name)? {
            return Ok(Some(f));
        }
        if let Some(other) = alternate_family(name) {
            return self.find_installed(other);
        }
        // A name of one face of a family, as GDI listed them ("Segoe UI Semibold", "Arial
        // Narrow"): the family without its weight or width word, at that weight or width.
        if let Some((family, weight)) = weight_suffix(name) {
            return Ok(self.find_installed(family)?.map(|f| Family {
                weight: Some(DWRITE_FONT_WEIGHT(weight)),
                ..f
            }));
        }
        if let Some((family, stretch)) = stretch_suffix(name) {
            return Ok(self.find_installed(family)?.map(|f| Family {
                stretch: Some(DWRITE_FONT_STRETCH(stretch)),
                ..f
            }));
        }
        Ok(None)
    }

    /// The installed (or locally added) family `name`.
    fn find_installed(&self, name: &str) -> Result<Option<Family>> {
        let wide: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
        // SAFETY: `wide` is NUL-terminated and outlives the call.
        unsafe {
            let mut index = 0;
            let mut exists = BOOL(0);
            self.system
                .FindFamilyName(PCWSTR(wide.as_ptr()), &mut index, &mut exists)?;
            if !exists.as_bool() {
                let state = self.state.read().unwrap();
                for collection in &state.local {
                    collection.FindFamilyName(PCWSTR(wide.as_ptr()), &mut index, &mut exists)?;
                    if exists.as_bool() {
                        return Ok(Some(Family {
                            collection: collection.clone(),
                            name: family_name_w(&collection.GetFontFamily(index)?)?,
                            web: None,
                            weight: None,
                            stretch: None,
                        }));
                    }
                }
                return Ok(None);
            }
            let canonical = family_name_w(&self.system.GetFontFamily(index)?)?;
            Ok(Some(Family {
                collection: self.system.clone(),
                name: canonical,
                web: None,
                weight: None,
                stretch: None,
            }))
        }
    }

    /// The id for a font, registering its face the first time.
    fn intern(&self, font: &IDWriteFont) -> Result<FontId> {
        // SAFETY: an owned interface.
        let face = unsafe { font.CreateFontFace()? };
        self.intern_face(font, face, true, FaceMetricsOverride::default(), false)
    }

    /// The id for `face` used with `adjust`, registering it the first time: `font`'s own face
    /// (`own`), or one made from it at other axis values or for an `@font-face` face.
    fn intern_face(
        &self,
        font: &IDWriteFont,
        face: IDWriteFontFace,
        own: bool,
        adjust: FaceMetricsOverride,
        web: bool,
    ) -> Result<FontId> {
        // SAFETY: owned interfaces; GetFiles is called first for the count, then with a buffer of
        // exactly that many slots; the reference key pointer is valid while `file` lives, and is copied.
        unsafe {
            let pointer = face.as_raw() as usize;
            let pointer = (pointer, adjust.bits());
            if let Some(id) = self.state.read().unwrap().by_pointer.get(&pointer) {
                return Ok(*id);
            }
            let mut count = 0;
            face.GetFiles(&mut count, None)?;
            let mut files: Vec<Option<IDWriteFontFile>> = vec![None; count as usize];
            face.GetFiles(&mut count, Some(files.as_mut_ptr()))?;
            let mut key_bytes = Vec::new();
            let mut loader = 0usize;
            if let Some(Some(file)) = files.first() {
                let mut key = std::ptr::null_mut();
                let mut size = 0;
                file.GetReferenceKey(&mut key, &mut size)?;
                key_bytes = std::slice::from_raw_parts(key as *const u8, size as usize).to_vec();
                loader = file.GetLoader()?.as_raw() as usize;
            }
            // Instances of one variable font file are different faces: their axis values tell
            // them apart.
            let mut axes = Vec::new();
            if let Ok(face) = face.cast::<IDWriteFontFace5>() {
                if face.HasVariations().as_bool() {
                    let mut values = vec![
                        DWRITE_FONT_AXIS_VALUE::default();
                        face.GetFontAxisValueCount() as usize
                    ];
                    face.GetFontAxisValues(&mut values)?;
                    axes.extend(values.iter().map(|v| (v.axisTag.0, v.value.to_bits())));
                }
            }
            let simulations = face.GetSimulations();
            let plain = if simulations.0 & DWRITE_FONT_SIMULATIONS_BOLD.0 != 0 {
                unbolded(&face, simulations)
            } else {
                None
            };
            let identity = (
                loader,
                key_bytes,
                face.GetIndex(),
                simulations.0,
                axes,
                adjust.bits(),
                web,
            );
            let mut state = self.state.write().unwrap();
            if let Some(id) = state.by_pointer.get(&pointer).copied() {
                return Ok(id);
            }
            if let Some(id) = state.by_identity.get(&identity).copied() {
                // Another object for a face the id already stands for. It is held as long as the
                // id is: the address is a key of `by_pointer`, and an object let go of could be
                // replaced at that address by another font's face.
                state.faces[id.0 as usize].aliases.push(face);
                state.by_pointer.insert(pointer, id);
                return Ok(id);
            }
            let mut metrics = DWRITE_FONT_METRICS::default();
            if own {
                font.GetMetrics(&mut metrics);
            } else {
                // (an instance's own metrics: variable fonts can vary them)
                face.GetMetrics(&mut metrics);
            }
            let color = font
                .cast::<IDWriteFont2>()
                .map(|f| f.IsColorFont().as_bool())
                .unwrap_or(false);
            let family = font
                .GetFontFamily()
                .and_then(|f| family_name_w(&f))
                .map(|w| String::from_utf16_lossy(&w[..w.len() - 1]))
                .unwrap_or_default();
            let id = FontId(state.faces.len() as u32);
            state.faces.push(Face {
                face,
                aliases: Vec::new(),
                font: Some(font.clone()),
                metrics,
                color,
                family,
                adjust,
                web,
                kern: OnceLock::new(),
                plain,
            });
            state.by_pointer.insert(pointer, id);
            state.by_identity.insert(identity, id);
            Ok(id)
        }
    }

    /// The advance of `text` set upright in a vertical line.
    pub fn measure_upright(&self, text: &str, list: FontListId, size: f32) -> Result<f32> {
        let mut out = ShapedText::default();
        self.shape(
            text,
            list,
            &ShapeOptions {
                size,
                vertical: VerticalText::Upright,
                ..Default::default()
            },
            &mut out,
        )?;
        Ok(out.width())
    }

    /// Shapes `text` with the list's fonts (falling back per character to other families in the list,
    /// then to the system fallback for scripts none of them cover) into `out`, which is cleared first.
    pub fn shape(
        &self,
        text: &str,
        list: FontListId,
        options: &ShapeOptions,
        out: &mut ShapedText,
    ) -> Result<()> {
        self.shape_cached(text, list, options, None, out)
    }

    /// [`TextEngine::shape`] through a [`WordCache`]: runs of simple scripts are shaped per word
    /// (see [`crate::text_cache`]), so words shaped before with the same font, size, script, locale and
    /// features are copied from the cache instead of shaped again. The result is the same as without
    /// the cache.
    pub fn shape_cached(
        &self,
        text: &str,
        list: FontListId,
        options: &ShapeOptions,
        mut cache: Option<&mut WordCache>,
        out: &mut ShapedText,
    ) -> Result<()> {
        out.clear();
        if text.is_empty() {
            return Ok(());
        }
        // UTF-16 for DirectWrite, with each code unit's byte offset in `text` (plus the end).
        let mut wide: Vec<u16> = Vec::with_capacity(text.len());
        let mut byte_of: Vec<u32> = Vec::with_capacity(text.len() + 1);
        if text.is_ascii() {
            wide.extend(text.bytes().map(u16::from));
            byte_of.extend(0..text.len() as u32);
        } else {
            for (i, ch) in text.char_indices() {
                let mut buf = [0u16; 2];
                for unit in ch.encode_utf16(&mut buf) {
                    wide.push(*unit);
                    byte_of.push(i as u32);
                }
            }
        }
        byte_of.push(text.len() as u32);
        let len = wide.len() as u32;
        let n = len as usize;
        out.glyphs.reserve(n);
        out.advances.reserve(n);
        out.offsets.reserve(n);
        out.clusters.reserve(n);
        let locale: Vec<u16> = options.locale.encode_utf16().chain(Some(0)).collect();

        let orient = orientations(text, options.vertical);
        // Text of one simple script in a left-to-right paragraph, all of it in the list's first font:
        // one run whose script, level (0) and font are known without DirectWrite's analyses.
        let simple = match cache.as_deref_mut() {
            Some(c)
                if options.direction == Direction::Ltr
                    && orient.is_none()
                    && options.levels.is_none() =>
            {
                self.simple_run(c, &wide, list)
            }
            _ => None,
        };

        let analysis = ComObject::new(Analysis {
            text: wide,
            locale,
            rtl: options.direction == Direction::Rtl,
            scripts: RefCell::new(Vec::new()),
            levels: RefCell::new(Vec::new()),
            breaks: RefCell::new(vec![DWRITE_LINE_BREAKPOINT::default(); n]),
        });
        let source: IDWriteTextAnalysisSource = analysis.to_interface();
        let sink: IDWriteTextAnalysisSink = analysis.to_interface();
        // SAFETY: the source and sink are our COM object, alive for the whole call; DirectWrite calls
        // back into it synchronously on this thread.
        unsafe {
            if simple.is_none() {
                self.analyzer.AnalyzeScript(&source, 0, len, &sink)?;
                if options.levels.is_none() {
                    self.analyzer.AnalyzeBidi(&source, 0, len, &sink)?;
                }
            }
            self.analyzer
                .AnalyzeLineBreakpoints(&source, 0, len, &sink)?;
        }
        let runs = match simple {
            Some(run) => vec![run],
            None => self.itemize(&analysis, &source, list, options, orient.as_deref())?,
        };

        // The features, applied to each run whole (upright runs also take the vertical forms).
        let feature_list = shaping_features(options.features, false);
        let upright_features = shaping_features(options.features, true);

        let breaks = analysis.breaks.borrow();
        let wide = &analysis.text;
        let mut scratch = GlyphScratch::default();
        // Per code unit of the current run: the index of its cluster's first glyph in the run.
        let mut run_map: Vec<u32> = Vec::with_capacity(n);
        for run in runs {
            let RunSpec {
                start,
                end,
                font,
                level,
                script,
                upright,
            } = run;
            let (face, color) = self
                .face(font)
                .ok_or_else(|| windows::core::Error::from(E_INVALIDARG))?;
            let rtl = level % 2 == 1;
            let g0 = out.glyphs.len();
            run_map.clear();
            let size = self.run_size(list, font, options.size);
            // (right to left, the simulation's glyphs are drawn where its own placements put
            // them: marks would leave their bases under the plain face's)
            let placement = match rtl {
                false => self.placement_face(font).unwrap_or_else(|| face.clone()),
                true => face.clone(),
            };
            // The characters the font has no glyph for, shaped as the ones it draws them with
            // ([`fallback_char`]).
            let mut spaces: Vec<(usize, FallbackWidth)> = Vec::new();
            let mut spaced: Vec<u16> = Vec::new();
            if wide[start..end]
                .iter()
                .any(|&u| fallback_char(u.into()).is_some())
            {
                for (i, &u) in wide[start..end].iter().enumerate() {
                    if let Some((other, w)) = fallback_char(u.into()) {
                        if !self.has_character(font, u.into())
                            && self.has_character(font, other.into())
                        {
                            if spaced.is_empty() {
                                spaced = wide[start..end].to_vec();
                            }
                            spaced[i] = other;
                            spaces.push((i, w));
                        }
                    }
                }
            }
            let shape = RunShape {
                units: if spaces.is_empty() {
                    &wide[start..end]
                } else {
                    &spaced
                },
                font,
                face: &face,
                placement: &placement,
                script,
                rtl,
                locale: &analysis.locale,
                features: if upright {
                    &upright_features
                } else {
                    &feature_list
                },
                size,
                upright,
            };
            let by_words = match cache.as_deref_mut() {
                Some(c) if !rtl && !upright => {
                    c.shape_run(self, &shape, &mut scratch, out, &mut run_map)?
                }
                _ => false,
            };
            if !by_words {
                self.shape_units(&shape, &mut scratch, out, &mut run_map)?;
            }
            let count = out.glyphs.len() - g0;
            for &(i, width) in &spaces {
                let Some(&g) = run_map.get(i) else {
                    continue;
                };
                let g = g0 + g as usize;
                if g >= out.advances.len() {
                    continue;
                }
                out.advances[g] = match width {
                    FallbackWidth::Own => continue,
                    FallbackWidth::Em(n) => size / n,
                    FallbackWidth::Half => out.advances[g] / 2.0,
                    FallbackWidth::Figure | FallbackWidth::Punctuation => {
                        let like: &[char] = match width {
                            FallbackWidth::Figure => {
                                &['0', '1', '2', '3', '4', '5', '6', '7', '8', '9']
                            }
                            _ => &['.', ','],
                        };
                        match like
                            .iter()
                            .map(|&c| self.char_advance(font, size, c))
                            .find(|&a| a > 0.0)
                        {
                            Some(a) => a,
                            None => continue,
                        }
                    }
                };
            }
            hide_default_ignorables(&wide[start..end], &face, &run_map, g0, count, out);

            // Clusters: a new one starts wherever the cluster map moves on.
            let run_len = end - start;
            let c0 = out.clusters.len();
            let mut i = 0usize;
            while i < run_len {
                let mut j = i + 1;
                while j < run_len && run_map[j] == run_map[i] {
                    j += 1;
                }
                let first_glyph = run_map[i] as usize;
                let last_glyph = if j < run_len {
                    run_map[j] as usize
                } else {
                    count
                };
                let advance: f32 = out.advances[g0 + first_glyph..g0 + last_glyph].iter().sum();
                let (unit_a, unit_b) = (start + i, start + j);
                let after = (breaks[unit_b - 1]._bitfield >> 2) & 3;
                let before_next = if unit_b < n {
                    breaks[unit_b]._bitfield & 3
                } else {
                    0
                };
                let first = breaks[unit_a]._bitfield;
                // (between printable ASCII characters the tailored rules decide, not UAX #14)
                let ascii = if unit_b < n {
                    ascii_soft_wrap(
                        unit_b.checked_sub(2).map_or(0, |k| wide[k] as u32),
                        wide[unit_b - 1] as u32,
                        wide[unit_b] as u32,
                    )
                } else {
                    None
                };
                out.clusters.push(Cluster {
                    text: (byte_of[unit_a], byte_of[unit_b]),
                    glyphs: ((g0 + first_glyph) as u32, (g0 + last_glyph) as u32),
                    advance,
                    break_after: match ascii {
                        Some(true) => BreakAfter::Allowed,
                        Some(false) => BreakAfter::Never,
                        None => combine_breaks(after, before_next, unit_b == n),
                    },
                    whitespace: first & 0x10 != 0,
                    soft_hyphen: first & 0x20 != 0,
                });
                i = j;
            }
            let advance = out.advances[g0..].iter().sum();
            out.runs.push(ShapedRun {
                font,
                size,
                text: (byte_of[start], byte_of[end]),
                glyphs: (g0 as u32, out.glyphs.len() as u32),
                clusters: (c0 as u32, out.clusters.len() as u32),
                bidi_level: level,
                script: script.script,
                advance,
                color,
                upright,
            });
        }
        Ok(())
    }

    /// Splits analyzed text into runs of one font, script and bidi level (DirectWrite's script and
    /// bidi analyses must have run).
    fn itemize(
        &self,
        analysis: &Analysis,
        source: &IDWriteTextAnalysisSource,
        list: FontListId,
        options: &ShapeOptions,
        orient: Option<&[CharOrientation]>,
    ) -> Result<Vec<RunSpec>> {
        // Per code unit: the font, the script run, the bidi level.
        let n = analysis.text.len();
        let mut font_of = vec![FontId(0); n];
        // A space or non-breaking hyphen a font has no glyph for is drawn with the glyph of another
        // character ([`fallback_char`]): the fonts are mapped as if the text had that one there.
        if analysis
            .text
            .iter()
            .any(|&u| fallback_char(u.into()).is_some())
        {
            let spaced = ComObject::new(Analysis {
                text: analysis
                    .text
                    .iter()
                    .map(|&u| match fallback_char(u.into()) {
                        Some((other, _)) => other,
                        None => u,
                    })
                    .collect(),
                locale: analysis.locale.clone(),
                rtl: analysis.rtl,
                scripts: RefCell::new(Vec::new()),
                levels: RefCell::new(Vec::new()),
                breaks: RefCell::new(Vec::new()),
            });
            // (DirectWrite reads the substitutes; `unicode-range` and the rest see the text itself)
            let spaced_source: IDWriteTextAnalysisSource = spaced.to_interface();
            self.map_fonts(
                &spaced_source,
                &analysis.text,
                &analysis.locale,
                list,
                &mut font_of,
            )?;
        } else {
            self.map_fonts(source, &analysis.text, &analysis.locale, list, &mut font_of)?;
        }
        let base_level = if options.direction == Direction::Rtl {
            1
        } else {
            0
        };
        let mut level_of = vec![base_level; n];
        // (`text-orientation: upright` treats every character as strong left-to-right, §5.1)
        if let Some(levels) = options.levels.filter(|l| l.len() == n) {
            level_of.copy_from_slice(levels);
        } else if options.vertical != VerticalText::Upright {
            for &(pos, l, level) in analysis.levels.borrow().iter() {
                for v in &mut level_of[pos as usize..(pos + l) as usize] {
                    *v = level;
                }
            }
        }
        // Whether each unit is set upright in its font.
        let mut upright_of = vec![false; n];
        if let Some(orient) = orient {
            let mut variants: HashMap<u32, bool> = HashMap::new();
            for (i, o) in orient.iter().enumerate() {
                upright_of[i] = match o {
                    CharOrientation::Rotated => false,
                    CharOrientation::Upright => true,
                    CharOrientation::UprightIfVariant => {
                        *variants.entry(font_of[i].0).or_insert_with(|| {
                            self.face(font_of[i]).is_some_and(|(f, _)| {
                                f.cast::<IDWriteFontFace1>()
                                    // SAFETY: a plain query on an owned interface.
                                    .is_ok_and(|f| {
                                        unsafe { f.HasVerticalGlyphVariants() }.as_bool()
                                    })
                            })
                        })
                    }
                };
            }
        }
        let scripts = analysis.scripts.borrow();
        let mut script_of = vec![usize::MAX; n];
        for (k, &(pos, l, _)) in scripts.iter().enumerate() {
            for v in &mut script_of[pos as usize..(pos + l) as usize] {
                *v = k;
            }
        }
        let mut runs = Vec::new();
        let mut start = 0usize;
        while start < n {
            let mut end = start + 1;
            while end < n
                && font_of[end] == font_of[start]
                && level_of[end] == level_of[start]
                && script_of[end] == script_of[start]
                && upright_of[end] == upright_of[start]
            {
                end += 1;
            }
            runs.push(RunSpec {
                start,
                end,
                font: font_of[start],
                level: level_of[start],
                script: scripts
                    .get(script_of[start])
                    .map(|s| s.2)
                    .unwrap_or_default(),
                upright: upright_of[start],
            });
            start = end;
        }
        Ok(runs)
    }

    /// Shapes one run with DirectWrite: appends its glyphs, advances and offsets to `out`'s glyph
    /// arrays and, per code unit, the index of its cluster's first glyph (relative to the run) to
    /// `map`.
    pub(crate) fn shape_units(
        &self,
        run: &RunShape,
        scratch: &mut GlyphScratch,
        out: &mut ShapedText,
        map: &mut Vec<u32>,
    ) -> Result<()> {
        let run_len = run.units.len() as u32;
        if run_len == 0 {
            return Ok(());
        }
        let typographic = DWRITE_TYPOGRAPHIC_FEATURES {
            // DirectWrite only reads the features (the field is not const in the header).
            features: run.features.as_ptr() as *mut DWRITE_FONT_FEATURE,
            featureCount: run.features.len() as u32,
        };
        let typographic_ptr: *const DWRITE_TYPOGRAPHIC_FEATURES = &typographic;
        let range_lengths = [run_len];
        let (features, lengths, ranges) = if run.features.is_empty() {
            (None, None, 0)
        } else {
            (
                Some(&typographic_ptr as *const *const DWRITE_TYPOGRAPHIC_FEATURES),
                Some(range_lengths.as_ptr()),
                1,
            )
        };
        let GlyphScratch {
            cluster_map,
            text_props,
            glyph_ids,
            glyph_props,
        } = scratch;
        let mut max_glyphs = run_len * 3 / 2 + 16;
        let mut count = 0u32;
        cluster_map.resize(run_len as usize, 0);
        text_props.resize(run_len as usize, Default::default());
        loop {
            glyph_ids.resize(max_glyphs as usize, 0);
            glyph_props.resize(max_glyphs as usize, Default::default());
            // SAFETY: every output buffer has the length passed for it (run_len for the per-character
            // arrays, max_glyphs for the per-glyph ones); the text pointer covers run_len units; the
            // locale is NUL-terminated; `features` points at one DWRITE_TYPOGRAPHIC_FEATURES covering
            // the run, whose feature array outlives the call and is only read.
            let r = unsafe {
                self.analyzer.GetGlyphs(
                    PCWSTR(run.units.as_ptr()),
                    run_len,
                    run.face,
                    run.upright,
                    run.rtl,
                    &run.script,
                    PCWSTR(run.locale.as_ptr()),
                    None,
                    features,
                    lengths,
                    ranges,
                    max_glyphs,
                    cluster_map.as_mut_ptr(),
                    text_props.as_mut_ptr(),
                    glyph_ids.as_mut_ptr(),
                    glyph_props.as_mut_ptr(),
                    &mut count,
                )
            };
            match r {
                Ok(()) => break,
                // E_NOT_SUFFICIENT_BUFFER
                Err(e) if e.code().0 as u32 == 0x8007_007A && max_glyphs < 1 << 20 => {
                    max_glyphs *= 2
                }
                Err(e) => return Err(e),
            }
        }
        let g0 = out.glyphs.len();
        out.glyphs.extend_from_slice(&glyph_ids[..count as usize]);
        out.advances.resize(g0 + count as usize, 0.0);
        out.offsets
            .resize(g0 + count as usize, GlyphOffset::default());
        // SAFETY: as for GetGlyphs; the advance and offset outputs have `count` slots each, and
        // GlyphOffset has DWRITE_GLYPH_OFFSET's layout (two f32, repr(C); checked below).
        unsafe {
            const _: () = assert!(
                std::mem::size_of::<GlyphOffset>() == std::mem::size_of::<DWRITE_GLYPH_OFFSET>()
            );
            self.analyzer.GetGlyphPlacements(
                PCWSTR(run.units.as_ptr()),
                cluster_map.as_ptr(),
                text_props.as_mut_ptr(),
                run_len,
                glyph_ids.as_ptr(),
                glyph_props.as_ptr(),
                count,
                run.placement,
                run.size,
                run.upright,
                run.rtl,
                &run.script,
                PCWSTR(run.locale.as_ptr()),
                features,
                lengths,
                ranges,
                out.advances.as_mut_ptr().add(g0),
                out.offsets
                    .as_mut_ptr()
                    .add(g0)
                    .cast::<DWRITE_GLYPH_OFFSET>(),
            )?;
        }
        if !run.upright && !run.rtl && count > 1 && !kerning_off(run.features) {
            self.apply_legacy_kern(
                run,
                &glyph_ids[..count as usize],
                &glyph_props[..count as usize],
                &mut out.advances[g0..],
            );
        }
        map.extend(cluster_map.iter().map(|&g| u32::from(g)));
        Ok(())
    }

    /// Adds the pairs of the run's font's `kern` table to the advances of a horizontal
    /// left-to-right run, where shaping applies that table ([`LegacyKern`]): to the first glyph
    /// of each pair, marks skipped.
    fn apply_legacy_kern(
        &self,
        run: &RunShape,
        glyphs: &[u16],
        props: &[DWRITE_SHAPING_GLYPH_PROPERTIES],
        advances: &mut [f32],
    ) {
        let state = self.state.read().unwrap();
        let Some(face) = state.faces.get(run.font.0 as usize) else {
            return;
        };
        let kern = face
            .kern
            .get_or_init(|| read_legacy_kern(&face.face, face.metrics.designUnitsPerEm));
        let Some(kern) = kern else {
            return;
        };
        if !kern.applies(&self.script_tags(run.script)) {
            return;
        }
        let scale = run.size / f32::from(kern.units_per_em);
        let mut previous: Option<usize> = None;
        for (i, &glyph) in glyphs.iter().enumerate() {
            // (isDiacritic)
            if (props[i]._bitfield >> 5) & 1 != 0 {
                continue;
            }
            if let Some(p) = previous {
                let value = kern.pair(glyphs[p], glyph);
                if value != 0 {
                    advances[p] += value as f32 * scale;
                }
            }
            previous = Some(i);
        }
    }

    /// The OpenType script tag of a script DirectWrite's analysis found (none for the common and
    /// inherited scripts, which a font's `DFLT` script stands for).
    fn script_tags(&self, script: DWRITE_SCRIPT_ANALYSIS) -> smallvec::SmallVec<[[u8; 4]; 1]> {
        let mut tags = smallvec::SmallVec::new();
        let mut properties = DWRITE_SCRIPT_PROPERTIES::default();
        // SAFETY: a plain query on the stateless analyzer, writing one struct it is given.
        let found = self
            .analyzer
            .cast::<IDWriteTextAnalyzer1>()
            .and_then(|a| unsafe { a.GetScriptProperties(script, &mut properties) });
        if found.is_err() {
            return tags;
        }
        let mut tag = properties.isoScriptCode.to_le_bytes();
        tag.make_ascii_lowercase();
        match &tag {
            b"zyyy" | b"zinh" | b"zzzz" => {}
            b"hira" => tags.push(*b"kana"),
            b"hans" | b"hant" => tags.push(*b"hani"),
            _ => tags.push(tag),
        }
        tags
    }

    /// Fills `font_of` (one entry per UTF-16 unit) with the font for each character of text in
    /// the content language `locale` (NUL-terminated).
    fn map_fonts(
        &self,
        source: &IDWriteTextAnalysisSource,
        text: &[u16],
        locale: &[u16],
        list: FontListId,
        font_of: &mut [FontId],
    ) -> Result<()> {
        let locale = String::from_utf16_lossy(locale.split(|&u| u == 0).next().unwrap_or(&[]));
        let (families, weight, style, stretch, primary, css_faces, variant_emoji, pending) = {
            let state = self.state.read().unwrap();
            let l = &state.lists[list.0 as usize];
            let pending: Vec<PendingEntry> = l
                .pending
                .iter()
                .map(|p| (p.level, p.name.clone(), p.range.clone()))
                .collect();
            let families: Vec<MapFamily> = l
                .families
                .iter()
                .map(|f| MapFamily {
                    collection: f.collection.clone(),
                    name: f.name.clone(),
                    web: f.web.is_some(),
                    weight: f.weight,
                    stretch: f.stretch,
                    range: f
                        .web
                        .map(|w| state.web[w].unicode_range.clone())
                        .unwrap_or_default(),
                })
                .collect();
            let css_faces = Self::needs_css_face(false, &l.variation.request());
            let variant_emoji = l.variation.request.variant_emoji;
            (
                families,
                l.weight,
                l.style,
                l.stretch,
                l.primary,
                css_faces,
                variant_emoji,
                pending,
            )
        };
        let ctx = MapContext {
            source,
            text,
            list,
            css_faces,
            families: &families,
            weight,
            style,
            stretch,
            primary,
            variant_emoji,
            han: HanScript::of_locale(&locale),
            levels: RefCell::new(if pending.is_empty() {
                Vec::new()
            } else {
                vec![u16::MAX; text.len()]
            }),
        };
        self.map_range(&ctx, 0, font_of.len() as u32, 0, font_of)?;
        if !pending.is_empty() {
            // CSS Fonts 4 §4.5, §5: a face not loaded yet is loaded once text needs it, when a
            // character of its range reaches it (no family before it took the character).
            let levels = ctx.levels.borrow();
            let mut asked: Vec<usize> = Vec::new();
            let mut i = 0;
            while i < text.len() {
                let (c, n) = code_point_at(text, i);
                let reached = levels.get(i).copied().unwrap_or(u16::MAX) as usize;
                for (k, (level, _, range)) in pending.iter().enumerate() {
                    if reached >= *level && range_has(range, c) && !asked.contains(&k) {
                        asked.push(k);
                    }
                }
                i += n;
            }
            if !asked.is_empty() {
                let mut state = self.state.write().unwrap();
                for k in asked {
                    let name = &pending[k].1;
                    if !state.face_requests.iter().any(|r| **r == **name) {
                        state.face_requests.push(name.to_string());
                    }
                }
            }
        }
        self.map_presentation(&ctx, font_of)
    }

    /// UTS #51 §4, CSS Fonts 4 §5.3: an emoji sequence that a presentation is asked for (by
    /// U+FE0F, U+FE0E or `font-variant-emoji`) is drawn by a font that draws it so, where one of
    /// [`TextEngine::presentation_font`]'s does. Otherwise the mapping by the characters alone
    /// stands.
    fn map_presentation(&self, ctx: &MapContext, font_of: &mut [FontId]) -> Result<()> {
        let text = ctx.text;
        if ctx.variant_emoji == VariantEmoji::Normal
            && !text.iter().any(|&u| matches!(u, 0xFE0E | 0xFE0F))
        {
            return Ok(());
        }
        let mut pos = 0;
        while pos < text.len() {
            let chars = chars_of(&text[pos..]);
            let Some(sequence) = presentation_sequence(chars.clone(), ctx.variant_emoji) else {
                pos += code_point_at(text, pos).1;
                continue;
            };
            let end = pos
                + chars
                    .take(sequence.chars)
                    .map(char::len_utf16)
                    .sum::<usize>();
            if let Some(font) =
                self.presentation_font(ctx, pos..end, sequence.presentation, font_of[pos])?
            {
                font_of[pos..end].fill(font);
            }
            pos = end;
        }
        Ok(())
    }

    /// The font that draws the emoji sequence at `units` in `presentation`: the one mapped for it
    /// (`mapped`), else the first family of the list, else the system's emoji or symbol font,
    /// whichever first has every character of the sequence, with color glyphs for emoji
    /// presentation and without them for text.
    fn presentation_font(
        &self,
        ctx: &MapContext,
        units: Range<usize>,
        presentation: Presentation,
        mapped: FontId,
    ) -> Result<Option<FontId>> {
        let color = presentation == Presentation::Emoji;
        let suits = |font: FontId| {
            self.face(font).is_some_and(|(_, c)| c == color)
                && chars_of(&ctx.text[units.clone()])
                    .filter(|&c| {
                        // (selectors, joiners and tags need no glyph of their own)
                        !u16::try_from(u32::from(c)).is_ok_and(is_default_ignorable)
                            && !('\u{E0000}'..='\u{E007F}').contains(&c)
                    })
                    .all(|c| self.has_character(font, c.into()))
        };
        if suits(mapped) {
            return Ok(Some(mapped));
        }
        for (level, family) in ctx.families.iter().enumerate() {
            if let Some(font) = self.family_font(ctx, family, level, units.start)? {
                if suits(font) {
                    return Ok(Some(font));
                }
            }
        }
        let name = if color {
            "Segoe UI Emoji"
        } else {
            "Segoe UI Symbol"
        };
        let Some(family) = self.find_installed(name)? else {
            return Ok(None);
        };
        let family = MapFamily {
            collection: family.collection,
            name: family.name,
            web: false,
            weight: None,
            stretch: None,
            range: Box::default(),
        };
        let font = self.family_font(ctx, &family, ctx.families.len(), units.start)?;
        Ok(font.filter(|&f| suits(f)))
    }

    /// The face `family`, at `level` of the list, gives the code point at UTF-16 index `pos`, if
    /// the family has it (and a web font's `unicode-range` takes it).
    fn family_font(
        &self,
        ctx: &MapContext,
        family: &MapFamily,
        level: usize,
        pos: usize,
    ) -> Result<Option<FontId>> {
        let (c, len) = code_point_at(ctx.text, pos);
        if !range_has(&family.range, c) {
            return Ok(None);
        }
        let mut mapped_len = 0u32;
        let mut mapped: Option<IDWriteFont> = None;
        let mut scale = 1.0f32;
        // SAFETY: as in `map_range`: the source covers the code point at `pos`, the family name is
        // NUL-terminated and the outputs are locals.
        unsafe {
            self.fallback.MapCharacters(
                ctx.source,
                pos as u32,
                len as u32,
                Some(&family.collection),
                PCWSTR(family.name.as_ptr()),
                family.weight.unwrap_or(ctx.weight),
                ctx.style,
                family.stretch.unwrap_or(ctx.stretch),
                &mut mapped_len,
                &mut mapped,
                &mut scale,
            )?;
        }
        let Some(font) = mapped.filter(|f| is_family(f, &family.name)) else {
            return Ok(None);
        };
        let mut id = self.intern(&font)?;
        if ctx.css_faces || family.web {
            id = self.used_face(ctx.list, level, &font, id)?;
        }
        Ok(Some(id))
    }

    fn map_range(
        &self,
        ctx: &MapContext,
        start: u32,
        end: u32,
        level: usize,
        font_of: &mut [FontId],
    ) -> Result<()> {
        let Some(b) = ctx.families.get(level) else {
            return self.map_system(ctx, start as usize, end as usize, font_of);
        };
        let mut pos = start;
        while pos < end {
            let mut mapped_len = 0u32;
            let mut mapped: Option<IDWriteFont> = None;
            let mut scale = 1.0f32;
            // SAFETY: the source covers [0, len); the family name is NUL-terminated; outputs are
            // locals.
            unsafe {
                self.fallback.MapCharacters(
                    ctx.source,
                    pos,
                    end - pos,
                    &b.collection,
                    PCWSTR(b.name.as_ptr()),
                    b.weight.unwrap_or(ctx.weight),
                    ctx.style,
                    b.stretch.unwrap_or(ctx.stretch),
                    &mut mapped_len,
                    &mut mapped,
                    &mut scale,
                )?;
            }
            let mapped_len = mapped_len.clamp(1, end - pos);
            let piece = pos..pos + mapped_len;
            match &mapped {
                // The list's family itself covers these characters.
                Some(font) if is_family(font, &b.name) => {
                    let mut id = self.intern(font)?;
                    if ctx.css_faces || b.web {
                        id = self.used_face(ctx.list, level, font, id)?;
                    }
                    if b.range.is_empty() {
                        font_of[piece.start as usize..piece.end as usize].fill(id);
                        ctx.mark(piece.start as usize..piece.end as usize, level);
                    } else {
                        // CSS Fonts 4 §4.5: a face is used for the characters of its
                        // `unicode-range` only; the list's next family is tried for the others.
                        let mut i = piece.start as usize;
                        while i < piece.end as usize {
                            let (c, n) = code_point_at(ctx.text, i);
                            let inside = range_has(&b.range, c);
                            let mut j = i + n;
                            while j < piece.end as usize {
                                let (c, n) = code_point_at(ctx.text, j);
                                if range_has(&b.range, c) != inside {
                                    break;
                                }
                                j += n;
                            }
                            let j = j.min(piece.end as usize);
                            if inside {
                                font_of[i..j].fill(id);
                                ctx.mark(i..j, level);
                            } else {
                                self.map_range(ctx, i as u32, j as u32, level + 1, font_of)?;
                            }
                            i = j;
                        }
                    }
                }
                // Another family of the list may: CSS tries them in order before system fallback.
                _ => self.map_range(ctx, piece.start, piece.end, level + 1, font_of)?,
            }
            pos = piece.end;
        }
        Ok(())
    }

    /// Maps text no family of the list has (CSS Fonts 4 §5.1 step 6, system font fallback), as
    /// Windows browsers do: in runs of one script, the font for the run's first character with a
    /// script of its own (or its first character) takes every character of the run it has
    /// ([`system_fallback::choice`]); the rest is mapped the same way again, and what the table
    /// has no installed font for goes to DirectWrite's fallback.
    fn map_system(
        &self,
        ctx: &MapContext,
        start: usize,
        end: usize,
        font_of: &mut [FontId],
    ) -> Result<()> {
        let mut pos = start;
        while pos < end {
            // Control characters must show a visible glyph (CSS Text 3 §4.1): the system's
            // fallback has pictures of them, where the table's fonts have blank glyphs.
            let mut stop = pos;
            while stop < end {
                let (c, n) = code_point_at(ctx.text, stop);
                if !is_control(c) {
                    break;
                }
                stop += n;
            }
            if stop > pos {
                self.map_by_system(ctx, pos as u32, stop as u32, font_of)?;
                pos = stop;
                continue;
            }
            let mut run_end = script_run_end(ctx.text, pos, end);
            let mut i = pos;
            while i < run_end {
                let (c, n) = code_point_at(ctx.text, i);
                if is_control(c) {
                    run_end = i;
                    break;
                }
                i += n;
            }
            self.map_system_run(ctx, pos, run_end, font_of)?;
            pos = run_end;
        }
        Ok(())
    }

    fn map_system_run(
        &self,
        ctx: &MapContext,
        start: usize,
        end: usize,
        font_of: &mut [FontId],
    ) -> Result<()> {
        let mut placed = vec![false; end - start];
        while let Some(first) = placed.iter().position(|p| !p) {
            let first = start + first;
            // The hint: the first unplaced character with a script of its own, else the first.
            let mut hint = first;
            let mut i = first;
            while i < end {
                let (c, n) = code_point_at(ctx.text, i);
                if !placed[i - start]
                    && char::from_u32(c).is_some_and(system_fallback::has_likely_script)
                {
                    hint = i;
                    break;
                }
                i += n;
            }
            let Some(font) = self.table_font(ctx, hint)? else {
                // (the rest of this unplaced stretch, to the system's own fallback)
                let stop = (first..end).find(|&i| placed[i - start]).unwrap_or(end);
                self.map_by_system(ctx, first as u32, stop as u32, font_of)?;
                placed[first - start..stop - start].fill(true);
                continue;
            };
            let mut i = first;
            while i < end {
                let (c, n) = code_point_at(ctx.text, i);
                if !placed[i - start] && (i == hint || self.covers(font, c)) {
                    font_of[i..i + n].fill(font);
                    placed[i - start..i - start + n].fill(true);
                }
                i += n;
            }
        }
        Ok(())
    }

    /// The font [`system_fallback::choice`] gives the character at UTF-16 index `pos`: its first
    /// installed family if that has the character, else the first of its wide families that has
    /// it.
    fn table_font(&self, ctx: &MapContext, pos: usize) -> Result<Option<FontId>> {
        let (c, _) = code_point_at(ctx.text, pos);
        let Some(c) = char::from_u32(c) else {
            return Ok(None);
        };
        let choice = system_fallback::choice(c, ctx.han);
        let mut first = None;
        for name in choice.first {
            if let Some(family) = self.find_installed(name)? {
                first = Some(family);
                break;
            }
        }
        if let Some(family) = first {
            if let Some(font) = self.system_family_font(ctx, family, pos)? {
                return Ok(Some(font));
            }
        }
        for name in choice.wide {
            if let Some(family) = self.find_installed(name)? {
                if let Some(font) = self.system_family_font(ctx, family, pos)? {
                    return Ok(Some(font));
                }
            }
        }
        Ok(None)
    }

    /// The face of the installed `family` for the character at `pos`, if it has it.
    fn system_family_font(
        &self,
        ctx: &MapContext,
        family: Family,
        pos: usize,
    ) -> Result<Option<FontId>> {
        let family = MapFamily {
            collection: family.collection,
            name: family.name,
            web: false,
            weight: None,
            stretch: None,
            range: Box::default(),
        };
        self.family_font(ctx, &family, ctx.families.len(), pos)
    }

    /// Maps `[start, end)` by DirectWrite's system font fallback alone.
    fn map_by_system(
        &self,
        ctx: &MapContext,
        start: u32,
        end: u32,
        font_of: &mut [FontId],
    ) -> Result<()> {
        let level = ctx.families.len();
        let mut pos = start;
        while pos < end {
            let mut mapped_len = 0u32;
            let mut mapped: Option<IDWriteFont> = None;
            let mut scale = 1.0f32;
            // SAFETY: the source covers [0, len); outputs are locals. A null base family asks for
            // pure system fallback.
            unsafe {
                self.fallback.MapCharacters(
                    ctx.source,
                    pos,
                    end - pos,
                    None,
                    PCWSTR::null(),
                    ctx.weight,
                    ctx.style,
                    ctx.stretch,
                    &mut mapped_len,
                    &mut mapped,
                    &mut scale,
                )?;
            }
            let mapped_len = mapped_len.clamp(1, end - pos);
            let piece = pos as usize..(pos + mapped_len) as usize;
            match &mapped {
                Some(font) => {
                    let mut id = self.intern(font)?;
                    if ctx.css_faces {
                        id = self.used_face(ctx.list, level, font, id)?;
                    }
                    font_of[piece].fill(id);
                }
                // No font has them: the primary font's .notdef boxes.
                None => font_of[piece].fill(ctx.primary),
            }
            pos += mapped_len;
        }
        Ok(())
    }
}

/// Whether `c` is a control character (general category Cc).
fn is_control(c: u32) -> bool {
    c < 0x20 || (0x7F..=0x9F).contains(&c)
}

/// The width a character is drawn at by a font that has no glyph for it, with the glyph of
/// another ([`fallback_char`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum FallbackWidth {
    /// The other glyph's own advance.
    Own,
    /// The em divided by this.
    Em(f32),
    /// The advance of the font's digits.
    Figure,
    /// The advance of the font's full stop.
    Punctuation,
    /// Half the other glyph's advance.
    Half,
}

/// The characters that a font without a glyph of their own draws with its glyph of another, at
/// the width each one stands for, as the OpenType shaping engines of browsers do, rather than
/// leaving them to another font. The space characters (general category Zs) take U+0020's glyph:
/// U+00A0 NO-BREAK SPACE at its own width, the en, em and thin spaces at fractions of the em,
/// U+2007 FIGURE SPACE at a digit's width. U+2011 NON-BREAKING HYPHEN takes U+2010 HYPHEN's.
pub(crate) fn fallback_char(c: u32) -> Option<(u16, FallbackWidth)> {
    let width = match c {
        0x2011 => return Some((0x2010, FallbackWidth::Own)),
        0x00A0 => FallbackWidth::Own,
        0x2001 | 0x2003 | 0x3000 => FallbackWidth::Em(1.0),
        0x2000 | 0x2002 => FallbackWidth::Em(2.0),
        0x2004 => FallbackWidth::Em(3.0),
        0x2005 => FallbackWidth::Em(4.0),
        0x205F => FallbackWidth::Em(4.5),
        0x2009 => FallbackWidth::Em(5.0),
        0x2006 => FallbackWidth::Em(6.0),
        0x200A => FallbackWidth::Em(16.0),
        0x2007 => FallbackWidth::Figure,
        0x2008 => FallbackWidth::Punctuation,
        0x202F => FallbackWidth::Half,
        _ => return None,
    };
    Some((0x20, width))
}

/// The end of the run of one script that starts at `start` in `text`: characters of the common
/// and inherited scripts go with the run they are in.
fn script_run_end(text: &[u16], start: usize, end: usize) -> usize {
    let mut script = None;
    let mut i = start;
    while i < end {
        let (c, n) = code_point_at(text, i);
        if let Some(c) = char::from_u32(c).filter(|&c| system_fallback::has_likely_script(c)) {
            let s = system_fallback::fallback_script(c);
            match script {
                None => script = Some(s),
                Some(t) if t != s => return i,
                Some(_) => {}
            }
        }
        i += n;
    }
    end
}

/// One run to shape: text of one font, script and direction.
pub(crate) struct RunShape<'a> {
    pub units: &'a [u16],
    pub font: FontId,
    pub face: &'a IDWriteFontFace,
    /// The face that places the glyphs ([`TextEngine::placement_face`]).
    pub placement: &'a IDWriteFontFace,
    pub script: DWRITE_SCRIPT_ANALYSIS,
    pub rtl: bool,
    /// NUL-terminated.
    pub locale: &'a [u16],
    pub features: &'a [DWRITE_FONT_FEATURE],
    pub size: f32,
    /// Shaped for vertical layout (DirectWrite's `isSideways`).
    pub upright: bool,
}

/// A run found by itemization: code units `start..end`, their font, bidi level and script.
pub(crate) struct RunSpec {
    pub start: usize,
    pub end: usize,
    pub font: FontId,
    pub level: u8,
    pub script: DWRITE_SCRIPT_ANALYSIS,
    pub upright: bool,
}

/// Whether a UTF-16 code unit is a Default_Ignorable_Code_Point of the BMP (Unicode
/// DerivedCoreProperties): the soft hyphen, format and bidi controls, joiners, variation selectors...
/// (Layout adds the hyphen where a line breaks at a soft hyphen, CSS Text 3 §6.1.)
pub(crate) fn is_default_ignorable(u: u16) -> bool {
    matches!(
        u,
        0x00AD
            | 0x034F
            | 0x061C
            | 0x115F..=0x1160
            | 0x17B4..=0x17B5
            | 0x180B..=0x180F
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x206F
            | 0x3164
            | 0xFE00..=0xFE0F
            | 0xFEFF
            | 0xFFA0
            | 0xFFF0..=0xFFF8
    )
}

/// Unicode §5.21: default-ignorable code points are rendered invisibly. A cluster made only of them
/// (a bidi isolate's FSI/PDI, a zero-width space) gets the font's space glyph and no advance, rather
/// than the notdef box or a fallback font's visible control picture. (Clusters where a font uses
/// them, a base character with a variation selector, keep their glyphs.)
fn hide_default_ignorables(
    units: &[u16],
    face: &IDWriteFontFace,
    map: &[u32],
    g0: usize,
    count: usize,
    out: &mut ShapedText,
) {
    if !units.iter().any(|&u| is_default_ignorable(u)) {
        return;
    }
    let mut space = [0u16; 1];
    // SAFETY: one code point in, one glyph index out, both arrays of length one.
    let _ = unsafe { face.GetGlyphIndices([32u32].as_ptr(), 1, space.as_mut_ptr()) };
    let n = units.len();
    let mut i = 0;
    while i < n {
        let mut j = i + 1;
        while j < n && map[j] == map[i] {
            j += 1;
        }
        if units[i..j].iter().all(|&u| is_default_ignorable(u)) {
            let first = map[i] as usize;
            let last = if j < n { map[j] as usize } else { count };
            for g in g0 + first..g0 + last.max(first) {
                out.glyphs[g] = space[0];
                out.advances[g] = 0.0;
            }
        }
        i = j;
    }
}

/// Buffers `GetGlyphs` writes into, kept across runs.
#[derive(Default)]
pub(crate) struct GlyphScratch {
    cluster_map: Vec<u16>,
    text_props: Vec<DWRITE_SHAPING_TEXT_PROPERTIES>,
    glyph_ids: Vec<u16>,
    glyph_props: Vec<DWRITE_SHAPING_GLYPH_PROPERTIES>,
}

struct MapContext<'a> {
    source: &'a IDWriteTextAnalysisSource,
    /// The text, UTF-16.
    text: &'a [u16],
    list: FontListId,
    /// Whether installed fonts' faces may differ from DirectWrite's match (`font-synthesis`).
    css_faces: bool,
    families: &'a [MapFamily],
    weight: DWRITE_FONT_WEIGHT,
    style: DWRITE_FONT_STYLE,
    stretch: DWRITE_FONT_STRETCH,
    primary: FontId,
    /// The list's `font-variant-emoji`.
    variant_emoji: VariantEmoji,
    /// The Han script of the content language, for [`system_fallback::choice`].
    han: HanScript,
    /// Per UTF-16 unit, the position of the family that took it (`u16::MAX`: system fallback),
    /// kept only for a list with pending faces (empty otherwise).
    levels: RefCell<Vec<u16>>,
}

impl MapContext<'_> {
    /// Notes that the list's family `level` took the units `range`.
    fn mark(&self, range: std::ops::Range<usize>, level: usize) {
        let mut levels = self.levels.borrow_mut();
        if let Some(l) = levels.get_mut(range) {
            l.fill(level.min(u16::MAX as usize - 1) as u16);
        }
    }
}

/// A family of a list as font mapping sees it.
struct MapFamily {
    collection: IDWriteFontCollection,
    /// NUL-terminated.
    name: Vec<u16>,
    /// Whether it is a web font.
    web: bool,
    /// As [Family::weight] and [Family::stretch].
    weight: Option<DWRITE_FONT_WEIGHT>,
    stretch: Option<DWRITE_FONT_STRETCH>,
    /// A web font's `unicode-range` (empty: every character).
    range: Box<[(u32, u32)]>,
}

/// The family looked for when a named family is not installed: the names a page uses for the
/// same design on other systems (CSS Fonts 4 §5.1 lets a user agent match a family name by such
/// aliases). Courier New for Courier (not the other way: Windows' Courier is a bitmap font),
/// Times and Times New Roman, Helvetica and Arial, as Windows browsers do.
fn alternate_family(name: &str) -> Option<&'static str> {
    Some(match name.to_ascii_lowercase().as_str() {
        "courier" => "Courier New",
        "times" => "Times New Roman",
        "times new roman" => "Times",
        "helvetica" => "Arial",
        "arial" => "Helvetica",
        _ => return None,
    })
}

/// `face` without its synthesized bold (the same file, index, other simulations and axis values).
fn unbolded(
    face: &IDWriteFontFace,
    simulations: DWRITE_FONT_SIMULATIONS,
) -> Option<IDWriteFontFace> {
    let face5 = face.cast::<IDWriteFontFace5>().ok()?;
    // SAFETY: owned interfaces; the axis value buffer has the count the face gives.
    unsafe {
        let mut values =
            vec![DWRITE_FONT_AXIS_VALUE::default(); face5.GetFontAxisValueCount() as usize];
        face5.GetFontAxisValues(&mut values).ok()?;
        let without = DWRITE_FONT_SIMULATIONS(simulations.0 & !DWRITE_FONT_SIMULATIONS_BOLD.0);
        let made = face5
            .GetFontResource()
            .ok()?
            .CreateFontFace(without, &values)
            .ok()?;
        made.cast().ok()
    }
}

/// The features on by default in OpenType shaping (the required ones, and the optional ones a
/// font's text uses unless they are turned off: CSS Fonts 4 §6.4, §6.5, §7.1).
const DEFAULT_FEATURES: [&[u8; 4]; 14] = [
    b"abvm", b"blwm", b"ccmp", b"locl", b"mark", b"mkmk", b"rlig", b"calt", b"clig", b"curs",
    b"dist", b"kern", b"liga", b"rclt",
];

/// The features DirectWrite is to shape with, for `features` (later settings of a tag replace
/// earlier ones): none when there are none, which leaves DirectWrite its defaults. A feature list
/// replaces those defaults rather than adding to them, so a non-empty one starts from
/// [`DEFAULT_FEATURES`] (and, for upright text, the vertical forms), and holds each tag once.
fn shaping_features(features: &[FontFeature], upright: bool) -> Vec<DWRITE_FONT_FEATURE> {
    if features.is_empty() {
        return Vec::new();
    }
    let vertical: &[&[u8; 4]] = if upright { &[b"vert", b"vrt2"] } else { &[] };
    let mut list: Vec<DWRITE_FONT_FEATURE> = Vec::with_capacity(DEFAULT_FEATURES.len() + 4);
    let defaults = DEFAULT_FEATURES
        .iter()
        .chain(vertical)
        .map(|&&tag| (tag, 1));
    for (tag, value) in defaults.chain(features.iter().map(|f| (f.tag, f.value))) {
        let tag = DWRITE_FONT_FEATURE_TAG(u32::from_le_bytes(tag));
        match list.iter_mut().find(|f| f.nameTag == tag) {
            Some(f) => f.parameter = value,
            None => list.push(DWRITE_FONT_FEATURE {
                nameTag: tag,
                parameter: value,
            }),
        }
    }
    list
}

/// Whether the features turn kerning off (`font-kerning: none`, or `"kern" 0`; the last setting
/// of a tag wins).
fn kerning_off(features: &[DWRITE_FONT_FEATURE]) -> bool {
    let kern = DWRITE_FONT_FEATURE_TAG(u32::from_le_bytes(*b"kern"));
    features
        .iter()
        .rev()
        .find(|f| f.nameTag == kern)
        .is_some_and(|f| f.parameter == 0)
}

/// A face's `kern` table, when it has one of horizontal pairs (its `GPOS` script list read only
/// then, in place).
fn read_legacy_kern(face: &IDWriteFontFace, units_per_em: u16) -> Option<LegacyKern> {
    let kern = with_font_table(face, b"kern", <[u8]>::to_vec)?;
    let gpos = || {
        with_font_table(face, b"GPOS", |g| {
            crate::legacy_kern::gpos_kern_scripts(g).unwrap_or_default()
        })
    };
    LegacyKern::parse(kern, gpos, units_per_em)
}

/// What `read` makes of a face's OpenType table `tag`, if it has one.
fn with_font_table<T>(
    face: &IDWriteFontFace,
    tag: &[u8; 4],
    read: impl FnOnce(&[u8]) -> T,
) -> Option<T> {
    let mut data = std::ptr::null_mut();
    let mut size = 0u32;
    let mut context = std::ptr::null_mut();
    let mut exists = BOOL(0);
    // SAFETY: DirectWrite keeps the table's `size` bytes valid until the context is released,
    // and `read` sees them only before that.
    unsafe {
        face.TryGetFontTable(
            u32::from_le_bytes(*tag),
            &mut data,
            &mut size,
            &mut context,
            &mut exists,
        )
        .ok()?;
        if !exists.as_bool() {
            return None;
        }
        let out = read(std::slice::from_raw_parts(data as *const u8, size as usize));
        face.ReleaseFontTable(context);
        Some(out)
    }
}

/// `name` without a trailing weight word, and the weight it names (DirectWrite's weight names,
/// as GDI named the faces of a family: "Segoe UI Light", "Arial Black"). "Bold" is not among
/// them: GDI never listed a style-linked bold face apart.
fn weight_suffix(name: &str) -> Option<(&str, i32)> {
    const SUFFIXES: [(&str, i32); 12] = [
        (" thin", 100),
        (" extralight", 200),
        (" ultralight", 200),
        (" light", 300),
        (" regular", 400),
        (" medium", 500),
        (" demibold", 600),
        (" semibold", 600),
        (" extrabold", 800),
        (" ultrabold", 800),
        (" black", 900),
        (" heavy", 900),
    ];
    strip_suffix(name, &SUFFIXES)
}

/// `name` without a trailing width word, and the `DWRITE_FONT_STRETCH` it names ("Narrow" is
/// condensed, as in Arial Narrow).
fn stretch_suffix(name: &str) -> Option<(&str, i32)> {
    const SUFFIXES: [(&str, i32); 9] = [
        (" ultracondensed", 1),
        (" extracondensed", 2),
        (" condensed", 3),
        (" narrow", 3),
        (" semicondensed", 4),
        (" semiexpanded", 6),
        (" expanded", 7),
        (" extraexpanded", 8),
        (" ultraexpanded", 9),
    ];
    strip_suffix(name, &SUFFIXES)
}

fn strip_suffix<'a>(name: &'a str, suffixes: &[(&str, i32)]) -> Option<(&'a str, i32)> {
    suffixes.iter().find_map(|&(suffix, value)| {
        let cut = name.len().checked_sub(suffix.len())?;
        let tail = name.get(cut..)?;
        (cut > 0 && tail.eq_ignore_ascii_case(suffix)).then(|| (&name[..cut], value))
    })
}

/// The CSS generic families, as Windows browsers map them, and the standard font families
/// (CSS Fonts 4 §4.2) Windows has a system font for: its UI font for `ui-sans-serif` and
/// `ui-rounded`, its console font for `ui-monospace`. `ui-serif` "is not expected to map to any
/// font on platforms without an appropriate system font", and Windows has no serif UI font: like
/// any family name that is not installed it is skipped, as are other systems' names for their
/// UI font (`-apple-system`, `BlinkMacSystemFont`), which are no CSS keywords.
fn generic_family(name: &str) -> Option<&'static str> {
    Some(match name.to_ascii_lowercase().as_str() {
        "serif" => "Times New Roman",
        "sans-serif" => "Arial",
        "monospace" | "ui-monospace" => "Consolas",
        "cursive" => "Comic Sans MS",
        "fantasy" => "Impact",
        "system-ui" | "ui-sans-serif" | "ui-rounded" => "Segoe UI",
        "emoji" => "Segoe UI Emoji",
        "math" => "Cambria Math",
        "fangsong" => "FangSong",
        _ => return None,
    })
}

/// Combines DirectWrite's break conditions after one unit and before the next (`last`: end of text).
fn combine_breaks(after: u8, before_next: u8, last: bool) -> BreakAfter {
    const CAN: u8 = 1;
    const MAY_NOT: u8 = 2;
    const MUST: u8 = 3;
    if after == MUST || before_next == MUST {
        BreakAfter::Mandatory
    } else if last {
        BreakAfter::Allowed
    } else if after == MAY_NOT || before_next == MAY_NOT {
        BreakAfter::Never
    } else if after == CAN || before_next == CAN {
        BreakAfter::Allowed
    } else {
        BreakAfter::Never
    }
}

/// A family's name (en-us, else the first), NUL-terminated.
fn family_name_w(family: &IDWriteFontFamily) -> Result<Vec<u16>> {
    // SAFETY: the buffer has room for the reported length plus the NUL.
    unsafe {
        let names = family.GetFamilyNames()?;
        let mut index = 0;
        let mut exists = BOOL(0);
        let en: Vec<u16> = "en-us".encode_utf16().chain(Some(0)).collect();
        names.FindLocaleName(PCWSTR(en.as_ptr()), &mut index, &mut exists)?;
        if !exists.as_bool() {
            index = 0;
        }
        let len = names.GetStringLength(index)?;
        let mut buf = vec![0u16; len as usize + 1];
        names.GetString(index, &mut buf)?;
        Ok(buf)
    }
}

fn is_family(font: &IDWriteFont, name: &[u16]) -> bool {
    // SAFETY: owned interfaces.
    let mapped = unsafe { font.GetFontFamily() }.and_then(|f| family_name_w(&f));
    match mapped {
        Ok(m) => {
            let a = String::from_utf16_lossy(&m);
            let b = String::from_utf16_lossy(name);
            a.eq_ignore_ascii_case(&b)
        }
        Err(_) => false,
    }
}

/// The text DirectWrite analyzes, and what its analyses report back.
#[implement(IDWriteTextAnalysisSource, IDWriteTextAnalysisSink)]
pub(crate) struct Analysis {
    text: Vec<u16>,
    /// NUL-terminated.
    locale: Vec<u16>,
    rtl: bool,
    pub(crate) scripts: RefCell<Vec<(u32, u32, DWRITE_SCRIPT_ANALYSIS)>>,
    levels: RefCell<Vec<(u32, u32, u8)>>,
    breaks: RefCell<Vec<DWRITE_LINE_BREAKPOINT>>,
}

impl Analysis {
    pub(crate) fn new(text: Vec<u16>, locale: &str, rtl: bool) -> Analysis {
        let n = text.len();
        Analysis {
            text,
            locale: locale.encode_utf16().chain(Some(0)).collect(),
            rtl,
            scripts: RefCell::new(Vec::new()),
            levels: RefCell::new(Vec::new()),
            breaks: RefCell::new(vec![DWRITE_LINE_BREAKPOINT::default(); n]),
        }
    }
}

impl IDWriteTextAnalysisSource_Impl for Analysis_Impl {
    fn GetTextAtPosition(
        &self,
        position: u32,
        text: *mut *mut u16,
        length: *mut u32,
    ) -> Result<()> {
        // SAFETY: DirectWrite passes valid out pointers; the returned pointer stays valid while this
        // object lives (the text is never modified).
        unsafe {
            if position as usize >= self.text.len() {
                *text = std::ptr::null_mut();
                *length = 0;
            } else {
                *text = self.text.as_ptr().add(position as usize) as *mut u16;
                *length = self.text.len() as u32 - position;
            }
        }
        Ok(())
    }

    fn GetTextBeforePosition(
        &self,
        position: u32,
        text: *mut *mut u16,
        length: *mut u32,
    ) -> Result<()> {
        // SAFETY: as above.
        unsafe {
            if position == 0 || position as usize > self.text.len() {
                *text = std::ptr::null_mut();
                *length = 0;
            } else {
                *text = self.text.as_ptr() as *mut u16;
                *length = position;
            }
        }
        Ok(())
    }

    fn GetParagraphReadingDirection(&self) -> DWRITE_READING_DIRECTION {
        if self.rtl {
            DWRITE_READING_DIRECTION_RIGHT_TO_LEFT
        } else {
            DWRITE_READING_DIRECTION_LEFT_TO_RIGHT
        }
    }

    fn GetLocaleName(&self, position: u32, length: *mut u32, locale: *mut *mut u16) -> Result<()> {
        // SAFETY: valid out pointers; the locale buffer lives as long as this object.
        unsafe {
            *length = (self.text.len() as u32).saturating_sub(position);
            *locale = self.locale.as_ptr() as *mut u16;
        }
        Ok(())
    }

    fn GetNumberSubstitution(
        &self,
        position: u32,
        length: *mut u32,
        substitution: OutRef<IDWriteNumberSubstitution>,
    ) -> Result<()> {
        // SAFETY: valid out pointer.
        unsafe {
            *length = (self.text.len() as u32).saturating_sub(position);
        }
        substitution.write(None)
    }
}

impl IDWriteTextAnalysisSink_Impl for Analysis_Impl {
    fn SetScriptAnalysis(
        &self,
        position: u32,
        length: u32,
        analysis: *const DWRITE_SCRIPT_ANALYSIS,
    ) -> Result<()> {
        // SAFETY: DirectWrite passes a valid pointer for the duration of the call.
        let a = unsafe { *analysis };
        self.scripts.borrow_mut().push((position, length, a));
        Ok(())
    }

    fn SetLineBreakpoints(
        &self,
        position: u32,
        length: u32,
        breakpoints: *const DWRITE_LINE_BREAKPOINT,
    ) -> Result<()> {
        let mut breaks = self.breaks.borrow_mut();
        let end = (position + length) as usize;
        if end > breaks.len() {
            return Err(E_INVALIDARG.into());
        }
        // SAFETY: DirectWrite passes `length` breakpoints.
        let src = unsafe { std::slice::from_raw_parts(breakpoints, length as usize) };
        breaks[position as usize..end].copy_from_slice(src);
        Ok(())
    }

    fn SetBidiLevel(&self, position: u32, length: u32, _explicit: u8, resolved: u8) -> Result<()> {
        if (position + length) as usize > self.text.len() {
            return Err(E_INVALIDARG.into());
        }
        self.levels.borrow_mut().push((position, length, resolved));
        Ok(())
    }

    fn SetNumberSubstitution(
        &self,
        _position: u32,
        _length: u32,
        _substitution: Ref<IDWriteNumberSubstitution>,
    ) -> Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::display_list::DisplayListBuilder;
    use crate::geom::{Color, Point};

    fn engine() -> TextEngine {
        TextEngine::new().expect("DirectWrite")
    }

    fn list(e: &TextEngine, families: &[&str], weight: u16) -> FontListId {
        e.font_list(&FontQuery {
            families,
            weight,
            style: FontStyle::Normal,
            stretch: FontStretch::NORMAL,
            variation: Default::default(),
        })
        .unwrap()
    }

    /// A family that is not installed under its name is found under its alias: Courier as
    /// Courier New, Helvetica as Arial, Times as Times New Roman, ahead of the generic family
    /// that follows it in the list.
    #[test]
    fn aliased_families_match_their_installed_names() {
        let e = engine();
        let width = |families: &[&str]| {
            e.measure("charge (s) Wiggly", list(&e, families, 400), 20.0)
                .unwrap()
        };
        assert_eq!(width(&["Courier", "monospace"]), width(&["Courier New"]));
        assert_ne!(width(&["Courier New"]), width(&["monospace"]));
        assert_eq!(width(&["Helvetica", "serif"]), width(&["Arial"]));
        assert_ne!(width(&["Arial"]), width(&["serif"]));
        assert_eq!(width(&["Times", "sans-serif"]), width(&["Times New Roman"]));
        // (a family with no alias still falls through to the next)
        assert_eq!(
            width(&["No Such Family", "monospace"]),
            width(&["monospace"])
        );
    }

    /// Text no family of the list has falls back by script as Windows browsers' table has it
    /// (Thai to Tahoma, Georgian to Sylfaen, CJK punctuation to the Chinese UI font, symbols that
    /// are emoji only with U+FE0F to the monochrome symbol font), not to DirectWrite's own choice.
    #[test]
    fn system_fallback_follows_the_script_table() {
        let e = engine();
        let width =
            |text: &str, families: &[&str]| e.measure(text, list(&e, families, 400), 20.0).unwrap();
        let thai = "ภาษาไทย";
        assert_eq!(width(thai, &["Consolas"]), width(thai, &["Tahoma"]));
        assert_ne!(width(thai, &["Tahoma"]), width(thai, &["Leelawadee UI"]));
        let georgian = "ქართული";
        assert_eq!(
            width(georgian, &["Consolas"]),
            width(georgian, &["Sylfaen"])
        );
        assert_eq!(
            width("、。「」", &["Consolas"]),
            width("、。「」", &["Microsoft YaHei"])
        );
        let symbols = "☀☂✂✔";
        assert_eq!(
            width(symbols, &["Consolas"]),
            width(symbols, &["Segoe UI Symbol"])
        );
        assert_ne!(
            width(symbols, &["Segoe UI Symbol"]),
            width(symbols, &["Segoe UI Emoji"])
        );
    }

    /// A family name that names one face of a family by a weight or width word, as GDI listed
    /// faces ("Segoe UI Semibold", "Arial Black", "Arial Narrow"), is that family at that weight
    /// or width, whatever weight the list asks for.
    #[test]
    fn face_names_with_a_weight_or_width_word_match_their_family() {
        let e = engine();
        let width = |families: &[&str], weight: u16| {
            e.measure("charge (s) Wiggly", list(&e, families, weight), 20.0)
                .unwrap()
        };
        assert_eq!(
            width(&["Segoe UI Semibold"], 400),
            width(&["Segoe UI"], 600)
        );
        assert_eq!(
            width(&["Segoe UI Light", "serif"], 700),
            width(&["Segoe UI"], 300)
        );
        assert_eq!(width(&["arial black"], 400), width(&["Arial"], 900));
        let narrow = width(&["Arial Narrow"], 400);
        assert!(narrow < width(&["Arial"], 400) - 5.0, "{narrow}");
        assert_ne!(narrow, width(&["serif"], 400));
        // (a word alone is no family name)
        assert_eq!(width(&[" Light", "serif"], 400), width(&["serif"], 400));
        assert_eq!(
            width(&["No Such Black", "serif"], 400),
            width(&["serif"], 400)
        );
    }

    /// Other systems' names for their UI fonts, and `ui-serif` (Windows has no serif UI font),
    /// are family names that are not installed: the list goes on to the next family
    /// (`-apple-system, Georgia` is Georgia, not Segoe UI).
    #[test]
    fn other_systems_ui_font_names_are_skipped() {
        let e = engine();
        let width = |families: &[&str]| {
            e.measure("charge (s) Wiggly", list(&e, families, 400), 20.0)
                .unwrap()
        };
        let georgia = width(&["Georgia"]);
        assert_ne!(georgia, width(&["system-ui"]));
        assert_ne!(georgia, width(&["serif"]));
        for name in ["-apple-system", "BlinkMacSystemFont", "ui-serif"] {
            assert_eq!(width(&[name, "Georgia"]), georgia, "{name}");
        }
        assert_eq!(width(&["ui-sans-serif", "Georgia"]), width(&["system-ui"]));
    }

    /// Splitting the shaping of "AVA" after "A" keeps the "AV" kerning in the first part (narrower
    /// than "A" shaped alone), gives each part clusters, runs and glyphs of its own with text offsets
    /// from its start and a wrap opportunity at its end, and loses no advance; a cluster across a
    /// boundary (a ligature) cannot be split.
    #[test]
    fn a_shaping_splits_into_the_parts_of_its_text() {
        let e = engine();
        let arial = list(&e, &["Arial"], 400);
        let options = ShapeOptions {
            size: 100.0,
            ..Default::default()
        };
        let mut whole = ShapedText::default();
        e.shape("AVA", arial, &options, &mut whole).unwrap();
        let mut alone = ShapedText::default();
        e.shape("A", arial, &options, &mut alone).unwrap();
        let parts = whole.split(&[1, 3]).unwrap();
        assert_eq!(parts.len(), 2);
        assert!(
            parts[0].width() < alone.width() - 1.0,
            "{} {}",
            parts[0].width(),
            alone.width()
        );
        assert!((parts[0].width() + parts[1].width() - whole.width()).abs() < 0.001);
        assert_eq!(parts[1].clusters.len(), 2);
        assert_eq!(parts[1].clusters[0].text, (0, 1));
        assert_eq!(parts[1].clusters[0].glyphs.0, 0);
        assert_eq!(parts[1].runs[0].text, (0, 2));
        assert_eq!(parts[1].glyphs.len(), 2);
        assert_eq!(parts[0].clusters[0].break_after, BreakAfter::Allowed);

        let mut ligature = whole.clone();
        ligature.clusters[0].text.1 = 2;
        ligature.clusters[1].text.0 = 2;
        assert!(ligature.split(&[1, 3]).is_none());
    }

    /// A query resolves to the same list whatever the case of its family names (CSS Fonts 4 §5.1:
    /// family names match ASCII case-insensitively), and to another list when a family, its order,
    /// or a descriptor differs.
    #[test]
    fn font_lists_are_found_by_their_query() {
        let e = engine();
        let a = list(&e, &["Nonexistent Family", "Arial", "Georgia"], 400);
        assert_eq!(
            list(&e, &["NONEXISTENT family", "arial", "GEORGIA"], 400),
            a
        );
        assert_ne!(
            list(&e, &["Nonexistent Family", "Georgia", "Arial"], 400),
            a
        );
        assert_ne!(list(&e, &["Nonexistent Family", "Arial"], 400), a);
        assert_ne!(
            list(&e, &["Nonexistent Family", "Arial", "Georgia"], 700),
            a
        );
        // (the separator between names is part of the key: "a b" + "c" is not "a" + "b c")
        assert_ne!(
            list(&e, &["Arial Black", "Georgia"], 400),
            list(&e, &["Arial", "Black Georgia"], 400)
        );
        let italic = e
            .font_list(&FontQuery {
                families: &["arial", "Georgia", "nonexistent family"],
                weight: 400,
                style: FontStyle::Italic,
                stretch: FontStretch::NORMAL,
                variation: Default::default(),
            })
            .unwrap();
        assert_ne!(
            italic,
            list(&e, &["Arial", "Georgia", "Nonexistent Family"], 400)
        );
        // A list of installed fonts is one list whatever sets variable axes.
        let sized = e
            .font_list(&FontQuery {
                families: &["Arial", "Georgia"],
                weight: 400,
                style: FontStyle::Normal,
                stretch: FontStretch::NORMAL,
                variation: FontVariationRequest {
                    optical_size: Some(31.0),
                    ..Default::default()
                },
            })
            .unwrap();
        assert_eq!(sized, list(&e, &["Arial", "Georgia"], 400));
    }

    /// CSS Fonts 4 §7.2: a variable web font is used at the axis values its weight, the size
    /// (`font-optical-sizing: auto`) and `font-variation-settings` give, clamped to the face's
    /// descriptors, not as the nearest named instance; text in it is as wide as at those values.
    #[test]
    fn variable_web_fonts_take_the_requested_axis_values() {
        let Ok(bytes) = std::fs::read(r"C:\Windows\Fonts\SegUIVar.ttf") else {
            return;
        };
        let e = engine();
        let name = e.add_font_data(&bytes).unwrap();
        let query = |weight: u16, size: Option<f32>, settings: &[FontVariation]| {
            e.font_list(&FontQuery {
                families: &[name.as_str()],
                weight,
                style: FontStyle::Normal,
                stretch: FontStretch::NORMAL,
                variation: FontVariationRequest {
                    optical_size: size,
                    settings,
                    ..Default::default()
                },
            })
            .unwrap()
        };
        let axes = |l: FontListId| e.font_source(e.primary_font(l)).unwrap().axes;
        let tag = |t: &[u8; 4]| u32::from_le_bytes(*t);
        let value =
            |l: FontListId, t: &[u8; 4]| axes(l).iter().find(|a| a.0 == tag(t)).map(|a| a.1);
        let medium = query(450, Some(16.0), &[]);
        assert_eq!(value(medium, b"wght"), Some(450.0));
        assert_eq!(value(medium, b"opsz"), Some(16.0));
        let big = query(450, Some(30.0), &[]);
        assert_eq!(value(big, b"opsz"), Some(30.0));
        // Optical sizing makes small text wider, per em, than large text.
        let width = |l: FontListId, size: f32| e.measure("Handgloves", l, size).unwrap() / size;
        assert!(width(medium, 16.0) > width(big, 30.0) + 0.01);
        let set = query(400, Some(16.0), &[FontVariation::new(b"wght", 700.0)]);
        assert_eq!(value(set, b"wght"), Some(700.0));
        assert!(width(set, 16.0) > width(medium, 16.0));
        // The face's descriptors clamp the weight; a request beyond them is made bold.
        e.set_web_face_descriptors(
            &name,
            FaceRanges {
                weight: Some((300.0, 500.0)),
                ..Default::default()
            },
            &[],
            Default::default(),
            &[],
        );
        let clamped = query(800, Some(16.0), &[]);
        assert_eq!(value(clamped, b"wght"), Some(500.0));
        let source = e.font_source(e.primary_font(clamped)).unwrap();
        assert_eq!(
            source.simulations & DWRITE_FONT_SIMULATIONS_BOLD.0 as u32,
            DWRITE_FONT_SIMULATIONS_BOLD.0 as u32
        );
        // Text shaped in the list uses the same face as its primary font.
        let shaped = shape(&e, "Handgloves", medium, 16.0);
        assert!(shaped.runs.iter().all(|r| r.font == e.primary_font(medium)));
    }

    /// CSS Fonts 4 §4.3.2: `src: local()` names one installed face by its full or PostScript
    /// name, ASCII case-insensitively, not a family.
    #[test]
    fn local_faces_are_one_face_found_by_full_or_postscript_name() {
        let e = engine();
        if e.find_family("Arial").unwrap().is_none() {
            return;
        }
        let face = |name: &str| e.add_local_face(name).unwrap();
        let width = |l: FontListId| e.measure("Handgloves", l, 20.0).unwrap();
        let sims = |l: FontListId| e.font_source(e.primary_font(l)).unwrap().simulations;
        let arial_bold = width(list(&e, &["Arial"], 700));
        // By full name and by PostScript name, ASCII case-insensitively: the bold face, whatever
        // weight is asked for.
        for name in ["Arial Bold", "Arial-BoldMT", "arial bold", "ARIAL-BOLDMT"] {
            let l = list(&e, &[face(name).as_str()], 400);
            assert_eq!(width(l), arial_bold, "{name}");
            assert_eq!(sims(l), 0, "{name}");
        }
        // The regular face alone: bold is made from it (CSS Fonts 4 §7.1), not Arial Bold.
        let regular = face("Arial");
        assert_eq!(
            sims(list(&e, &[regular.as_str()], 700)),
            DWRITE_FONT_SIMULATIONS_BOLD.0 as u32
        );
        assert_eq!(
            width(list(&e, &[regular.as_str()], 400)),
            width(list(&e, &["Arial"], 400))
        );
        assert!(e.add_local_face("Arial No Such Face").is_none());
        // A standard font family names the family it maps to; one Windows has no font for, and
        // a generic family, nothing.
        assert_eq!(
            width(list(&e, &[face("ui-monospace").as_str()], 400)),
            width(list(&e, &["Consolas"], 400))
        );
        assert!(e.add_local_face("ui-serif").is_none());
        assert!(e.add_local_face("monospace").is_none());
    }

    /// CSS Fonts 5 §4.9-4.10: `size-adjust` scales a face's glyphs and metrics, the metric
    /// overrides replace its ascent, descent and line gap; an installed font used plainly in the
    /// same document keeps its own.
    #[test]
    fn size_adjust_and_metric_overrides_apply_to_their_face_only() {
        let e = engine();
        let ahem = include_bytes!("../../snowlark-layout/tests/fixtures/Ahem.ttf");
        let adjust = FaceMetricsOverride {
            size_adjust: 1.5,
            ascent: Some(1.0),
            descent: Some(0.5),
            line_gap: Some(0.25),
        };
        let plain = e.add_font_data(ahem).unwrap();
        let adjusted = e.add_font_data(ahem).unwrap();
        e.set_web_face_descriptors(&adjusted, FaceRanges::default(), &[], adjust, &[]);
        let (lp, la) = (
            list(&e, &[plain.as_str()], 400),
            list(&e, &[adjusted.as_str()], 400),
        );
        assert_eq!(e.measure("XX", lp, 20.0).unwrap(), 40.0);
        assert_eq!(e.measure("XX", la, 20.0).unwrap(), 60.0);
        let (fp, fa) = (e.primary_font(lp), e.primary_font(la));
        assert_eq!(e.used_size(fp, 20.0), 20.0);
        assert_eq!(e.used_size(fa, 20.0), 30.0);
        let m = e.metrics(fa, 30.0);
        assert_eq!((m.ascent, m.descent, m.line_gap), (30.0, 15.0, 7.5));
        let m = e.metrics(fp, 20.0);
        assert_eq!((m.ascent, m.descent), (16.0, 4.0));
        let mut shaped = ShapedText::default();
        e.shape(
            "X",
            la,
            &ShapeOptions {
                size: 20.0,
                ..Default::default()
            },
            &mut shaped,
        )
        .unwrap();
        assert_eq!(shaped.runs[0].size, 30.0);

        // One installed face, adjusted through `local()` and plain beside it in one list.
        if e.find_family("Arial").unwrap().is_none() {
            return;
        }
        let arial = |l: FontListId| e.measure("Handgloves", l, 20.0).unwrap();
        let before = arial(list(&e, &["Arial"], 400));
        let local = e.add_local_face("Arial").unwrap();
        e.set_web_face_descriptors(
            &local,
            FaceRanges::default(),
            &[],
            FaceMetricsOverride {
                size_adjust: 2.0,
                ..Default::default()
            },
            &[],
        );
        let both = list(&e, &[local.as_str(), "Arial"], 400);
        assert!((arial(both) - 2.0 * before).abs() < 0.01);
        assert_eq!(arial(list(&e, &["Arial"], 400)), before);
        assert_ne!(
            e.primary_font(both),
            e.primary_font(list(&e, &["Arial"], 400))
        );
    }

    /// CSS Fonts 4 §4.5 and §5: a face is used for the characters of its `unicode-range` only, the
    /// next family for the others, and the first available font is the first family whose range
    /// has the space character; with or without the word cache.
    #[test]
    fn unicode_range_limits_a_face_to_its_characters() {
        let e = engine();
        if e.find_family("Arial").unwrap().is_none() {
            return;
        }
        let ahem = include_bytes!("../../snowlark-layout/tests/fixtures/Ahem.ttf");
        let upper = e.add_font_data(ahem).unwrap();
        e.set_web_face_descriptors(
            &upper,
            FaceRanges::default(),
            &[],
            Default::default(),
            &[(0x41, 0x5A)],
        );
        let both = list(&e, &[upper.as_str(), "Arial"], 400);
        let arial = list(&e, &["Arial"], 400);
        let w = |text: &str, l: FontListId, cached: bool| {
            let mut out = ShapedText::default();
            let mut cache = crate::text_cache::WordCache::new();
            let options = ShapeOptions {
                size: 20.0,
                ..Default::default()
            };
            e.shape_cached(text, l, &options, cached.then_some(&mut cache), &mut out)
                .unwrap();
            out.width()
        };
        for cached in [false, true] {
            assert_eq!(w("ABC", both, cached), 60.0, "cached: {cached}");
            assert_eq!(w("abc", both, cached), w("abc", arial, cached), "{cached}");
            assert_eq!(
                w("aBc", both, cached),
                w("a", arial, cached) + 20.0 + w("c", arial, cached),
                "cached: {cached}"
            );
        }
        // (the space is not in the range: Arial's face is the first available font)
        assert_eq!(e.primary_font(both), e.primary_font(arial));
    }

    /// CSS Fonts 5 §2.5: with a `font-size-adjust` basis, `size-adjust` has no effect, and each
    /// `@font-face` face other than the first available font is used at the size that gives it
    /// that font's ratio of the metric to the font size.
    #[test]
    fn font_size_adjust_sizes_each_web_face_by_its_own_metric() {
        let e = engine();
        if e.find_family("Arial").unwrap().is_none() {
            return;
        }
        let ahem = include_bytes!("../../snowlark-layout/tests/fixtures/Ahem.ttf");
        let upper = e.add_font_data(ahem).unwrap();
        e.set_web_face_descriptors(
            &upper,
            FaceRanges::default(),
            &[],
            FaceMetricsOverride {
                size_adjust: 1.5,
                ..Default::default()
            },
            &[(0x20, 0x20), (0x41, 0x5A)],
        );
        let arial = e.add_local_face("Arial").unwrap();
        let shaped = |text: &str, basis: Option<SizeAdjustBasis>| {
            let l = e
                .font_list(&FontQuery {
                    families: &[upper.as_str(), arial.as_str()],
                    weight: 400,
                    style: FontStyle::Normal,
                    stretch: FontStretch::NORMAL,
                    variation: FontVariationRequest {
                        size_adjust_basis: basis,
                        ..Default::default()
                    },
                })
                .unwrap();
            let mut out = ShapedText::default();
            let options = ShapeOptions {
                size: 20.0,
                ..Default::default()
            };
            e.shape(text, l, &options, &mut out).unwrap();
            out
        };
        let basis = Some(SizeAdjustBasis::ExHeight);
        assert_eq!(shaped("A", None).runs[0].size, 30.0);
        assert_eq!(shaped("A", basis).runs[0].size, 20.0);
        assert_eq!(shaped("a", None).runs[0].size, 20.0);
        let run = shaped("a", basis).runs[0];
        let x = e.metrics(run.font, 1.0).x_height;
        // (Ahem's x-height is 0.8em)
        assert!((run.size - 20.0 * 0.8 / x).abs() < 0.01, "{} {x}", run.size);
    }

    /// CSS Fonts 4 §7.1: a web font face is made bold or slanted when its descriptors (or, where
    /// they are `auto`, the font itself) do not provide what is asked for, and `font-synthesis`
    /// allows it; not as DirectWrite's matching within the file would.
    #[test]
    fn web_faces_are_synthesized_as_their_descriptors_say() {
        let e = engine();
        let ahem = include_bytes!("../../snowlark-layout/tests/fixtures/Ahem.ttf");
        let name = e.add_font_data(ahem).unwrap();
        let sims = |weight: u16, style: FontStyle, allowed: bool| {
            let l = e
                .font_list(&FontQuery {
                    families: &[name.as_str()],
                    weight,
                    style,
                    stretch: FontStretch::NORMAL,
                    variation: FontVariationRequest {
                        slope: if style == FontStyle::Normal {
                            0.0
                        } else {
                            14.0
                        },
                        italic: style == FontStyle::Italic,
                        synthesize_weight: allowed,
                        synthesize_style: allowed,
                        ..Default::default()
                    },
                })
                .unwrap();
            e.font_source(e.primary_font(l)).unwrap().simulations
        };
        let bold = DWRITE_FONT_SIMULATIONS_BOLD.0 as u32;
        let oblique = DWRITE_FONT_SIMULATIONS_OBLIQUE.0 as u32;
        assert_eq!(sims(700, FontStyle::Normal, true), bold);
        assert_eq!(sims(700, FontStyle::Italic, true), bold | oblique);
        assert_eq!(sims(500, FontStyle::Normal, true), 0);
        assert_eq!(
            sims(700, FontStyle::Italic, false),
            0,
            "font-synthesis: none"
        );
        // A face that says it is bold and italic is used as it is.
        e.set_web_face_descriptors(
            &name,
            FaceRanges {
                weight: Some((700.0, 700.0)),
                slope: Some((14.0, 14.0)),
                width: None,
            },
            &[],
            Default::default(),
            &[],
        );
        assert_eq!(sims(700, FontStyle::Italic, true), 0);
    }

    fn shape(e: &TextEngine, text: &str, l: FontListId, size: f32) -> ShapedText {
        let mut out = ShapedText::default();
        e.shape(
            text,
            l,
            &ShapeOptions {
                size,
                ..Default::default()
            },
            &mut out,
        )
        .unwrap();
        out
    }

    /// Instances of one variable font file are different faces, each with an id of its own, and
    /// an id is only ever found again through a face object the engine still holds: a face object
    /// let go of may have its address reused by another font's face, whose glyphs would then be
    /// drawn with the wrong face (empty boxes but for the glyphs both happen to share).
    #[test]
    fn variable_instances_have_ids_of_their_own() {
        let e = engine();
        if e.find_family("Bahnschrift").unwrap().is_none() {
            return;
        }
        let ids: Vec<FontId> = [300, 400, 700, 400, 300]
            .iter()
            .map(|&w| e.primary_font(list(&e, &["Bahnschrift"], w)))
            .collect();
        assert_eq!(ids[1], ids[3]);
        assert_eq!(ids[0], ids[4]);
        assert!(
            ids[0] != ids[1] && ids[1] != ids[2] && ids[0] != ids[2],
            "{ids:?}"
        );
        let weight = |id| {
            e.font_source(id)
                .unwrap()
                .axes
                .iter()
                .find(|a| a.0 == u32::from_le_bytes(*b"wght"))
                .map(|a| a.1)
        };
        assert!(weight(ids[0]) < weight(ids[2]));
        let state = e.state.read().unwrap();
        let held: std::collections::HashSet<usize> = state
            .faces
            .iter()
            .flat_map(|f| std::iter::once(&f.face).chain(&f.aliases))
            .map(|f| f.as_raw() as usize)
            .collect();
        for (pointer, _) in state.by_pointer.keys() {
            assert!(held.contains(pointer), "{pointer:#x} is not held");
        }
    }

    /// A local font is found by its family name, as an installed one is (and a web font is not).
    #[test]
    fn local_fonts_are_found_by_family_name() {
        let e = engine();
        let ahem = include_bytes!("../../snowlark-layout/tests/fixtures/Ahem.ttf");
        let web = e.add_font_data(ahem).unwrap();
        assert_ne!(web, "Ahem");
        if e.find_family("Ahem").unwrap().is_none() {
            assert_eq!(e.add_local_font(ahem).unwrap(), "Ahem");
        }
        let l = list(&e, &["ahem", "Arial"], 400);
        let primary = e.state.read().unwrap().lists[l.0 as usize].primary;
        assert_eq!(e.family_name(primary).as_deref(), Some("Ahem"));
        // Ahem's glyphs are 1em squares.
        let shaped = shape(&e, "XX", l, 20.0);
        assert!((shaped.width() - 40.0).abs() < 0.01, "{}", shaped.width());
    }

    /// A space a font has no glyph for is drawn with its U+0020 glyph at the width that space
    /// stands for, not taken from the list's next family: Ahem has no U+202F NARROW NO-BREAK
    /// SPACE (half its 1em space) nor U+2007 FIGURE SPACE (a digit's 1em), the Noto Sans subset no
    /// U+2003 EM SPACE. Ahem's U+2010 HYPHEN draws its missing U+2011 NON-BREAKING HYPHEN.
    #[test]
    fn spaces_a_font_lacks_are_drawn_with_its_space() {
        let e = engine();
        let ahem = e
            .add_font_data(include_bytes!(
                "../../snowlark-layout/tests/fixtures/Ahem.ttf"
            ))
            .unwrap();
        let noto = e
            .add_font_data(include_bytes!(
                "../tests/fixtures/noto-sans-latin-400.woff2"
            ))
            .unwrap();
        let a = list(&e, &[ahem.as_str(), "Arial"], 400);
        assert_eq!(e.measure("X\u{202F}X", a, 20.0).unwrap(), 50.0);
        assert_eq!(e.measure("X\u{2007}X", a, 20.0).unwrap(), 60.0);
        assert_eq!(e.measure("X\u{2011}X", a, 20.0).unwrap(), 60.0);
        let n = list(&e, &[noto.as_str(), "Arial"], 400);
        let xx = e.measure("xx", n, 20.0).unwrap();
        let spaced = e.measure("x\u{2003}x", n, 20.0).unwrap();
        assert!((spaced - xx - 20.0).abs() < 0.01, "{spaced} {xx}");
    }

    /// Bidi isolates (Reddit's search placeholder wraps the community name in FSI...PDI) and other
    /// default-ignorable characters draw nothing and take no room.
    #[test]
    fn default_ignorables_are_invisible() {
        let e = engine();
        let l = list(&e, &["Segoe UI"], 400);
        let plain = shape(&e, "in r/videos", l, 16.0);
        let isolated = shape(&e, "in \u{2068}r/videos\u{2069}\u{200B}", l, 16.0);
        assert!(
            (plain.width() - isolated.width()).abs() < 0.01,
            "{} {}",
            plain.width(),
            isolated.width()
        );
        let space = shape(&e, " ", l, 16.0).glyphs[0];
        let hidden: Vec<_> = isolated
            .clusters
            .iter()
            .filter(|c| c.advance == 0.0)
            .collect();
        assert_eq!(hidden.len(), 3);
        for c in hidden {
            for g in c.glyphs.0..c.glyphs.1 {
                assert_eq!(isolated.glyphs[g as usize], space);
            }
        }
        assert!(is_default_ignorable(0x2068));
        assert!(is_default_ignorable(0x00AD) && !is_default_ignorable(0x41));
    }

    #[test]
    fn visual_order_reverses_rtl_runs() {
        assert_eq!(visual_order(&[0, 1, 1, 0]), vec![0, 2, 1, 3]);
        assert_eq!(visual_order(&[1, 1, 2, 2, 1]), vec![4, 2, 3, 1, 0]);
        assert_eq!(visual_order(&[0, 0]), vec![0, 1]);
    }

    #[test]
    fn family_list_skips_missing_families_and_matches_weight() {
        let e = engine();
        let l = list(&e, &["No Such Font 123", "Georgia", "serif"], 700);
        let font = e.primary_font(l);
        assert_eq!(e.family_name(font).as_deref(), Some("Georgia"));
        assert_eq!(e.weight(font), Some(700));
        // the same query is the same list
        assert_eq!(list(&e, &["No Such Font 123", "Georgia", "serif"], 700), l);
        let mono = e.primary_font(list(&e, &["monospace"], 400));
        assert_eq!(e.family_name(mono).as_deref(), Some("Consolas"));
    }

    #[test]
    fn metrics_scale_with_size() {
        let e = engine();
        let font = e.primary_font(list(&e, &["Segoe UI"], 400));
        let m = e.metrics(font, 20.0);
        let m2 = e.metrics(font, 40.0);
        assert!(m.ascent > 15.0 && m.ascent < 25.0, "{m:?}");
        assert!((m2.ascent - 2.0 * m.ascent).abs() < 1e-3);
        assert!(m.x_height > 0.0 && m.x_height < m.cap_height && m.cap_height < m.ascent);
    }

    #[test]
    fn shaping_gives_clusters_breaks_and_widths() {
        let e = engine();
        let l = list(&e, &["Segoe UI"], 400);
        let s = shape(&e, "Hello wide world", l, 16.0);
        assert_eq!(s.runs.len(), 1);
        assert_eq!(s.clusters.len(), 16);
        let total: f32 = s.clusters.iter().map(|c| c.advance).sum();
        assert!((total - s.width()).abs() < 1e-3 && s.width() > 80.0);
        // breaks after the spaces, not inside words
        assert_eq!(s.clusters[5].break_after, BreakAfter::Allowed);
        assert!(s.clusters[5].whitespace);
        assert_eq!(s.clusters[2].break_after, BreakAfter::Never);
        assert_eq!(s.clusters[0].text, (0, 1));
        let newline = shape(&e, "a\nb", l, 16.0);
        assert_eq!(newline.clusters[1].break_after, BreakAfter::Mandatory);
    }

    #[test]
    fn ligatures_and_kerning_follow_features() {
        let e = engine();
        let l = list(&e, &["Calibri"], 400);
        let mut with = ShapedText::default();
        e.shape("ffi AV", l, &ShapeOptions::default(), &mut with)
            .unwrap();
        let mut without = ShapedText::default();
        let off = [FontFeature::new(b"liga", 0), FontFeature::new(b"kern", 0)];
        e.shape(
            "ffi AV",
            l,
            &ShapeOptions {
                features: &off,
                ..Default::default()
            },
            &mut without,
        )
        .unwrap();
        // Calibri ligates "ffi" into one glyph: one cluster for three characters
        assert!(with.glyphs.len() < without.glyphs.len());
        assert_eq!(with.clusters[0].text, (0, 3));
        // kerning pulls "AV" together
        assert!(with.width() < without.width());
    }

    /// Fonts that kern Latin through their `kern` table, their `GPOS` table having no `kern`
    /// feature for it (Tahoma, Segoe UI Italic), or having no `GPOS` table (Bell MT), are kerned
    /// as shaping applies that table; `font-kerning: none` turns it off.
    #[test]
    fn the_kern_table_kerns_where_gpos_has_no_kern_feature() {
        let e = engine();
        let kerned = |family: &str, style: FontStyle, features: &[FontFeature]| {
            let l = e
                .font_list(&FontQuery {
                    families: &[family],
                    weight: 400,
                    style,
                    stretch: FontStretch::NORMAL,
                    variation: Default::default(),
                })
                .unwrap();
            let mut out = ShapedText::default();
            let options = ShapeOptions {
                features,
                size: 32.0,
                ..Default::default()
            };
            e.shape("AVAWATo", l, &options, &mut out).unwrap();
            let pairs = out.width();
            e.shape("A V A W A T o", l, &options, &mut out).unwrap();
            let space = e.measure(" ", l, 32.0).unwrap();
            pairs - (out.width() - 6.0 * space)
        };
        let off = [FontFeature::new(b"kern", 0)];
        // (Arial kerns through its GPOS table, as before.)
        for (family, style, least) in [
            ("Tahoma", FontStyle::Normal, 4.0),
            ("Segoe UI", FontStyle::Italic, 4.0),
            ("Arial", FontStyle::Normal, 2.0),
        ] {
            let on = kerned(family, style, &[]);
            let none = kerned(family, style, &off);
            assert!(on < -least, "{family}: {on}");
            assert!(none.abs() < 0.01, "{family}: {none}");
        }
        if e.has_family("Bell MT") {
            assert!(kerned("Bell MT", FontStyle::Normal, &[]) < -4.0);
        }
    }

    /// Synthesized bold thickens the glyphs without spacing them out: Impact has no bold face, so
    /// at 700 it is drawn with the bold simulation and placed by its regular advances.
    #[test]
    fn synthesized_bold_keeps_the_regular_advances() {
        let e = engine();
        let regular = list(&e, &["Impact"], 400);
        let bold = list(&e, &["Impact"], 700);
        let text = "Hamburgefonstiv 0123 AVATAR";
        let source = e.font_source(e.primary_font(bold)).unwrap();
        assert_ne!(
            source.simulations & DWRITE_FONT_SIMULATIONS_BOLD.0 as u32,
            0
        );
        let width = |l| shape(&e, text, l, 32.0).width();
        assert!((width(bold) - width(regular)).abs() < 0.01);
        let space = e.space_advance(e.primary_font(bold), 32.0);
        assert!((space - e.space_advance(e.primary_font(regular), 32.0)).abs() < 0.01);
    }

    /// Setting one feature leaves the others at their defaults: `font-kerning: none` keeps the
    /// ligatures, and a later setting of a tag replaces an earlier one.
    #[test]
    fn a_feature_setting_keeps_the_default_features() {
        let e = engine();
        let l = list(&e, &["Calibri"], 400);
        let glyphs = |features: &[FontFeature]| {
            let mut out = ShapedText::default();
            let options = ShapeOptions {
                features,
                size: 32.0,
                ..Default::default()
            };
            e.shape("office fifty flow", l, &options, &mut out).unwrap();
            out.glyphs.len()
        };
        let ligated = glyphs(&[]);
        let plain = "office fifty flow".chars().count();
        assert!(ligated < plain);
        assert_eq!(glyphs(&[FontFeature::new(b"kern", 0)]), ligated);
        assert_eq!(glyphs(&[FontFeature::new(b"ss01", 1)]), ligated);
        assert_eq!(glyphs(&[FontFeature::new(b"liga", 0)]), plain);
        let on_then_off = [FontFeature::new(b"liga", 1), FontFeature::new(b"liga", 0)];
        assert_eq!(glyphs(&on_then_off), plain);
        let off_then_on = [FontFeature::new(b"liga", 0), FontFeature::new(b"liga", 1)];
        assert_eq!(glyphs(&off_then_on), ligated);
    }

    /// UTS #51 §4: U+FE0F asks for the color emoji of a character the page's font has a text
    /// glyph for, U+FE0E for the text glyph of one shown as emoji, and neither is ever drawn as a
    /// missing glyph.
    #[test]
    fn variation_selectors_choose_emoji_or_text_presentation() {
        let e = engine();
        let l = list(&e, &["Arial"], 400);
        let family = |s: &ShapedText, r: usize| e.family_name(s.runs[r].font).unwrap();

        // (Arial has U+2665 and U+263A; it lacks U+2764)
        for text in [
            "\u{2665}\u{FE0F}",
            "\u{263A}\u{FE0F}",
            "\u{2764}\u{FE0F}",
            // A keycap, and a joined sequence.
            "1\u{FE0F}\u{20E3}",
            "\u{26F9}\u{FE0F}\u{200D}\u{2640}\u{FE0F}",
        ] {
            let s = shape(&e, text, l, 16.0);
            assert_eq!(s.runs.len(), 1, "{text:?}");
            assert_eq!(family(&s, 0), "Segoe UI Emoji", "{text:?}");
            assert!(s.runs[0].color, "{text:?}");
        }
        // Only the sequence moves to the emoji font.
        let s = shape(&e, "a \u{2665}\u{FE0F} 1", l, 16.0);
        let families: Vec<String> = (0..s.runs.len()).map(|r| family(&s, r)).collect();
        assert_eq!(families, ["Arial", "Segoe UI Emoji", "Arial"]);
        // Without a selector, the page's font draws what it has.
        for text in ["\u{2665}", "\u{263A}", "1"] {
            let s = shape(&e, text, l, 16.0);
            assert_eq!(family(&s, 0), "Arial", "{text:?}");
        }

        // Text presentation: the page's text glyph, or a symbol font's for a character that is
        // an emoji by default.
        for text in ["\u{263A}\u{FE0E}", "\u{1F600}\u{FE0E}", "\u{231A}\u{FE0E}"] {
            let s = shape(&e, text, l, 16.0);
            assert_eq!(s.runs.len(), 1, "{text:?}");
            assert!(!s.runs[0].color, "{text:?}: {}", family(&s, 0));
        }
        // (and a color font the page lists is passed over for it)
        let emoji_first = list(&e, &["Segoe UI Emoji", "Arial"], 400);
        let s = shape(&e, "\u{263A}\u{FE0E}", emoji_first, 16.0);
        assert_eq!(family(&s, 0), "Arial");

        // A selector draws nothing of its own, whatever precedes it.
        let width = |s: &ShapedText| s.advances.iter().sum::<f32>();
        for (with, without) in [
            ("a\u{FE0F}b", "ab"),
            ("a\u{FE0E}b", "ab"),
            ("\u{4E00}\u{FE0F}", "\u{4E00}"),
            ("a \u{FE0F}", "a "),
        ] {
            let (s, plain) = (shape(&e, with, l, 16.0), shape(&e, without, l, 16.0));
            assert!((width(&s) - width(&plain)).abs() < 0.01, "{with:?}");
            for (&g, &advance) in s.glyphs.iter().zip(&s.advances) {
                assert!(g != 0 || advance == 0.0, "{with:?}: {:?}", s.glyphs);
            }
        }
    }

    /// CSS Fonts 4 `font-variant-emoji`: the presentation of the emoji that no selector asks one
    /// for.
    #[test]
    fn font_variant_emoji_presents_emoji_without_a_selector() {
        let e = engine();
        let colors = |variant_emoji: VariantEmoji, text: &str| -> Vec<bool> {
            let list = e
                .font_list(&FontQuery {
                    families: &["Arial"],
                    weight: 400,
                    style: FontStyle::Normal,
                    stretch: FontStretch::NORMAL,
                    variation: FontVariationRequest {
                        variant_emoji,
                        ..Default::default()
                    },
                })
                .unwrap();
            // (through a word cache, whose simple text path must not pass fallback by)
            let mut words = WordCache::new();
            let mut out = ShapedText::default();
            e.shape_cached(
                text,
                list,
                &ShapeOptions::default(),
                Some(&mut words),
                &mut out,
            )
            .unwrap();
            out.runs.iter().map(|r| r.color).collect()
        };
        use VariantEmoji::{Emoji, Normal, Text, Unicode};
        assert_eq!(colors(Normal, "\u{263A}"), [false]);
        assert_eq!(colors(Emoji, "\u{263A}"), [true]);
        assert_eq!(colors(Emoji, "1"), [true]);
        assert_eq!(colors(Emoji, "a"), [false]);
        assert_eq!(colors(Text, "\u{1F600}"), [false]);
        assert_eq!(colors(Unicode, "\u{263A}"), [false]);
        assert_eq!(colors(Unicode, "\u{1F600}"), [true]);
        // A selector says otherwise.
        assert_eq!(colors(Emoji, "\u{263A}\u{FE0E}"), [false]);
        assert_eq!(colors(Text, "\u{263A}\u{FE0F}"), [true]);
    }

    #[test]
    fn fallback_covers_cjk_arabic_and_emoji() {
        let e = engine();
        let l = list(&e, &["Segoe UI"], 400);
        let s = shape(&e, "Hi 你好 مرحبا 😀", l, 16.0);
        let families: Vec<String> = s
            .runs
            .iter()
            .map(|r| e.family_name(r.font).unwrap())
            .collect();
        assert!(families.iter().any(|f| f != "Segoe UI"), "{families:?}");
        assert!(s.runs.iter().any(|r| r.bidi_level == 1), "Arabic is RTL");
        let emoji = s.runs.last().unwrap();
        assert!(emoji.color, "{:?}", families);
        // no .notdef glyphs
        assert!(s.glyphs.iter().all(|g| *g != 0));
        // the clusters cover the text in order
        assert_eq!(
            s.clusters.last().unwrap().text.1 as usize,
            "Hi 你好 مرحبا 😀".len()
        );
    }

    #[test]
    fn family_list_fallback_prefers_later_families() {
        let e = engine();
        // Consolas has no CJK; the list's next family (Yu Gothic) must supply it before system fallback
        let l = list(&e, &["Consolas", "Yu Gothic"], 400);
        let s = shape(&e, "ab日本", l, 16.0);
        let names: Vec<String> = s
            .runs
            .iter()
            .map(|r| e.family_name(r.font).unwrap())
            .collect();
        assert_eq!(names, vec!["Consolas", "Yu Gothic"]);
    }

    #[test]
    fn paint_emits_runs_in_visual_order() {
        let e = engine();
        let l = list(&e, &["Segoe UI"], 400);
        let s = shape(&e, "abc مرحبا def", l, 16.0);
        let mut b = DisplayListBuilder::new();
        let w = s.paint(
            0..s.clusters.len(),
            Point::new(10.0, 50.0),
            Color::BLACK,
            &mut b,
        );
        assert!((w - s.width()).abs() < 1e-3);
        let list = b.build();
        let xs: Vec<f32> = list
            .items
            .iter()
            .filter_map(|i| match i {
                crate::Item::Text(t) => Some(t.origin.x),
                _ => None,
            })
            .collect();
        assert!(xs.windows(2).all(|p| p[0] < p[1]), "{xs:?}");
        assert_eq!(xs[0], 10.0);
    }

    #[test]
    fn web_fonts_get_unique_names() {
        let e = engine();
        let path = std::path::Path::new(r"C:\Windows\Fonts\georgia.ttf");
        let data = std::fs::read(path).expect("Georgia is installed with Windows");
        let a = e.add_font_data(&data).unwrap();
        let b = e.add_font_data(&data).unwrap();
        assert_ne!(a, b);
        assert!(a.starts_with(WEB_PREFIX));
        let font = e.primary_font(list(&e, &[a.as_str()], 400));
        assert_eq!(e.family_name(font).as_deref(), Some("Georgia"));
        let s = shape(&e, "Web font", list(&e, &[a.as_str()], 400), 20.0);
        assert!(s.width() > 50.0);
        assert!(e.add_font_data(b"not a font").is_err());
    }
}
