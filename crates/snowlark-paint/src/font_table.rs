// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The raster side's fonts on DirectWrite: a face per [`FontId`], from installed files only.

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;
use std::time::Instant;

use windows::core::{Error, Interface, Result, PCWSTR};
use windows::Win32::Foundation::{E_ACCESSDENIED, E_INVALIDARG, FILETIME};
use windows::Win32::Graphics::DirectWrite::*;

use super::{FontFile, FontSource, MAX_FONTS, MAX_FONT_BYTES, REREAD_FONT_FILES_AFTER};
use crate::display_list::FontId;
use crate::raster::FontResolver;

/// The files of this machine's installed fonts, as DirectWrite names them in its system font set
/// (which has the user's own installed fonts too): the only files a renderer may have a raster
/// side open. A path is taken only exactly as DirectWrite gives it, so no other spelling of a file
/// (`..`, another case, a link, a terminator inside) names one through it.
pub struct SystemFontFiles {
    paths: HashSet<Vec<u16>>,
    read: Instant,
}

impl SystemFontFiles {
    /// Reads the list from `factory`'s system font set.
    pub fn read(factory: &IDWriteFactory5) -> Result<SystemFontFiles> {
        let mut paths = HashSet::new();
        // SAFETY: DirectWrite calls with owned interfaces and an index below the set's count.
        unsafe {
            let set = factory.GetSystemFontSet()?;
            for i in 0..set.GetFontCount() {
                // (a face with no file on this machine, such as a downloadable one, is left out)
                let Ok(file) = set.GetFontFaceReference(i).and_then(|r| r.GetFontFile()) else {
                    continue;
                };
                if let Ok(Some((path, _))) = local_file(&file) {
                    paths.insert(path);
                }
            }
        }
        Ok(SystemFontFiles {
            paths,
            read: Instant::now(),
        })
    }

    /// Whether `path` is one of the files.
    pub fn contains(&self, path: &[u16]) -> bool {
        self.paths.contains(path)
    }

    /// How many files there are.
    pub fn len(&self) -> usize {
        self.paths.len()
    }

    pub fn is_empty(&self) -> bool {
        self.paths.is_empty()
    }
}

/// The path (UTF-16, no terminator) and last write time of a font file on disk; `None` for one that
/// is not (a font in memory).
pub(crate) fn local_file(file: &IDWriteFontFile) -> Result<Option<(Vec<u16>, FILETIME)>> {
    // SAFETY: the reference key pointer is valid while `file` lives; the path buffer has room for
    // the length the loader gives and its terminator.
    unsafe {
        let mut key = std::ptr::null_mut();
        let mut size = 0;
        file.GetReferenceKey(&mut key, &mut size)?;
        let Ok(local) = file.GetLoader()?.cast::<IDWriteLocalFontFileLoader>() else {
            return Ok(None);
        };
        let length = local.GetFilePathLengthFromKey(key, size)? as usize;
        let mut path = vec![0u16; length + 1];
        local.GetFilePathFromKey(key, size, &mut path)?;
        path.truncate(length);
        let time = local.GetLastWriteTimeFromKey(key, size)?;
        Ok(Some((path, time)))
    }
}

/// A renderer's fonts on the raster side: a face per [`FontId`], resolved by this table's own
/// DirectWrite factory.
pub struct FontTable {
    factory: IDWriteFactory5,
    /// Holds the fonts that came as bytes.
    memory: Option<IDWriteInMemoryFontFileLoader>,
    /// The files a face may be in, read when the first one is named.
    installed: Option<SystemFontFiles>,
    faces: Vec<Option<(IDWriteFontFace, bool)>>,
}

impl FontTable {
    pub fn new() -> Result<FontTable> {
        // SAFETY: plain factory creation; the returned interface is owned and released on drop.
        let factory = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)? };
        Ok(FontTable {
            factory,
            memory: None,
            installed: None,
            faces: Vec::new(),
        })
    }

    /// Refuses a file that is not one of the installed fonts. A file not in the list read at
    /// first is looked for again in a list read anew, at most every [`REREAD_FONT_FILES_AFTER`].
    fn check_installed(&mut self, path: &[u16]) -> Result<()> {
        let listed =
            |files: &Option<SystemFontFiles>| files.as_ref().is_some_and(|f| f.contains(path));
        if listed(&self.installed) {
            return Ok(());
        }
        let stale = self
            .installed
            .as_ref()
            .is_none_or(|f| f.read.elapsed() >= REREAD_FONT_FILES_AFTER);
        if stale {
            self.installed = Some(SystemFontFiles::read(&self.factory)?);
        }
        if listed(&self.installed) {
            Ok(())
        } else {
            Err(E_ACCESSDENIED.into())
        }
    }

    /// Makes `id` stand for the face `source` says, in place of any face it stood for. A source
    /// that is refused leaves `id` standing for none: the renderer's glyph ids are for the font it
    /// named, never to be drawn with the face the id named before.
    pub fn add(&mut self, id: FontId, source: &FontSource) -> Result<()> {
        if id.0 >= MAX_FONTS {
            return Err(E_INVALIDARG.into());
        }
        let face = self.make_face(source);
        let index = id.0 as usize;
        if self.faces.len() <= index {
            if face.is_err() {
                return face.map(|_| ());
            }
            self.faces.resize(index + 1, None);
        }
        match face {
            Ok(face) => {
                self.faces[index] = Some(face);
                Ok(())
            }
            Err(e) => {
                self.faces[index] = None;
                Err(e)
            }
        }
    }

    /// The face `source` says, and whether it is a color font.
    fn make_face(&mut self, source: &FontSource) -> Result<(IDWriteFontFace, bool)> {
        let file = self.file(&source.file)?;
        let simulations = DWRITE_FONT_SIMULATIONS(source.simulations as i32);
        // SAFETY: DirectWrite calls with owned interfaces and slices that outlive each call; the
        // out-parameters of Analyze are locals.
        let face: IDWriteFontFace = unsafe {
            if source.axes.is_empty() {
                let mut supported = Default::default();
                let mut kind = DWRITE_FONT_FILE_TYPE_UNKNOWN;
                let mut face_kind = DWRITE_FONT_FACE_TYPE_UNKNOWN;
                let mut faces = 0;
                file.Analyze(&mut supported, &mut kind, Some(&mut face_kind), &mut faces)?;
                if !supported.as_bool() {
                    return Err(E_INVALIDARG.into());
                }
                let files = [Some(file)];
                self.factory
                    .CreateFontFace(face_kind, &files, source.index, simulations)?
            } else {
                let axes: Vec<DWRITE_FONT_AXIS_VALUE> = source
                    .axes
                    .iter()
                    .map(|&(tag, value)| DWRITE_FONT_AXIS_VALUE {
                        axisTag: DWRITE_FONT_AXIS_TAG(tag),
                        value,
                    })
                    .collect();
                self.factory
                    .cast::<IDWriteFactory6>()?
                    .CreateFontResource(&file, source.index)?
                    .CreateFontFace(simulations, &axes)?
                    .cast()?
            }
        };
        // SAFETY: IDWriteFontFace2::IsColorFont has no preconditions.
        let color = face
            .cast::<IDWriteFontFace2>()
            .is_ok_and(|f| unsafe { f.IsColorFont() }.as_bool());
        Ok((face, color))
    }

    fn file(&mut self, file: &FontFile) -> Result<IDWriteFontFile> {
        match file {
            FontFile::System { path, last_write } => {
                // (a file this process's token cannot open, read before it was lowered)
                if let Some(file) = KEPT.get().and_then(|k| k.get(path, *last_write)) {
                    return Ok(file);
                }
                self.check_installed(path)?;
                let mut wide = Vec::with_capacity(path.len() + 1);
                wide.extend_from_slice(path);
                wide.push(0);
                let time = FILETIME {
                    dwLowDateTime: *last_write as u32,
                    dwHighDateTime: (*last_write >> 32) as u32,
                };
                // SAFETY: the path is terminated and it and the time outlive the call.
                unsafe {
                    self.factory
                        .CreateFontFileReference(PCWSTR(wide.as_ptr()), Some(&time))
                }
            }
            FontFile::Data(bytes) => {
                if bytes.len() > MAX_FONT_BYTES {
                    return Err(E_INVALIDARG.into());
                }
                // The renderer sends what OTS made of a web font, but a renderer is not trusted:
                // the bytes go through OTS again here before DirectWrite reads them.
                let bytes =
                    crate::web_font::sanitize(bytes).map_err(|_| Error::from(E_INVALIDARG))?;
                // SAFETY: DirectWrite calls with owned interfaces; the bytes are copied by
                // CreateInMemoryFontFileReference (no owner object is passed), so they need not
                // outlive the call.
                unsafe {
                    if self.memory.is_none() {
                        let loader = self.factory.CreateInMemoryFontFileLoader()?;
                        self.factory.RegisterFontFileLoader(&loader)?;
                        self.memory = Some(loader);
                    }
                    let loader = self.memory.as_ref().unwrap();
                    loader.CreateInMemoryFontFileReference(
                        &self.factory,
                        bytes.as_ptr().cast(),
                        bytes.len() as u32,
                        None,
                    )
                }
            }
        }
    }
}

impl Drop for FontTable {
    fn drop(&mut self) {
        // The shared factory would otherwise keep the fonts' bytes for the life of the process.
        if let Some(loader) = &self.memory {
            // SAFETY: the loader was registered with this factory and is owned here.
            let _ = unsafe { self.factory.UnregisterFontFileLoader(loader) };
        }
    }
}

/// The installed font files this process's own token cannot open, read while one of its threads
/// still could ([`keep_closed_fonts`]): in a sandboxed GPU process, the fonts installed for the user
/// alone, whose files only the user's own SID may read.
static KEPT: OnceLock<KeptFonts> = OnceLock::new();

/// The most bytes of such files kept.
const MAX_KEPT_BYTES: usize = 256 << 20;

/// Files by path, each with its last write time and DirectWrite's reference to its bytes in memory.
struct KeptFonts {
    files: HashMap<Vec<u16>, (u64, IDWriteFontFile)>,
}

// SAFETY: the references are made once, by the shared factory, and then only read: DirectWrite has
// no apartments, and its font file objects are immutable and may be used from any thread (each
// raster thread's font table makes faces from them).
unsafe impl Send for KeptFonts {}
// SAFETY: as for Send: nothing changes them after `keep_closed_fonts`.
unsafe impl Sync for KeptFonts {}

impl KeptFonts {
    /// The kept file at `path`, if it was kept with this last write time.
    fn get(&self, path: &[u16], last_write: u64) -> Option<IDWriteFontFile> {
        self.files
            .get(path)
            .filter(|(time, _)| *time == last_write)
            .map(|(_, file)| file.clone())
    }
}

/// Every installed font file with its last write time (`FILETIME` as one number), as DirectWrite's
/// system font set names them.
fn installed_files(factory: &IDWriteFactory5) -> Result<Vec<(Vec<u16>, u64)>> {
    let mut seen = HashSet::new();
    let mut files = Vec::new();
    // SAFETY: as in `SystemFontFiles::read`.
    unsafe {
        let set = factory.GetSystemFontSet()?;
        for i in 0..set.GetFontCount() {
            let Ok(file) = set.GetFontFaceReference(i).and_then(|r| r.GetFontFile()) else {
                continue;
            };
            if let Ok(Some((path, time))) = local_file(&file) {
                if seen.insert(path.clone()) {
                    let time =
                        (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime);
                    files.push((path, time));
                }
            }
        }
    }
    Ok(files)
}

/// Reads into memory the installed font files that this process's own token cannot open and the
/// calling thread can (a sandboxed process's thread impersonating its initial token, before the
/// lockdown), so that font tables resolve them from memory afterwards: how many were kept. Files
/// in the Windows folder are open to every token that can draw, and are not tried. Once per process;
/// a font installed later is not among them.
pub fn keep_closed_fonts() -> Result<usize> {
    // SAFETY: plain factory creation; the returned interface is owned.
    let factory: IDWriteFactory5 = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)? };
    let windows = std::env::var("SystemRoot")
        .map(|s| format!("{}\\", s.to_lowercase()))
        .unwrap_or_else(|_| r"c:\windows\".into());
    let candidates: Vec<(Vec<u16>, u64)> = installed_files(&factory)?
        .into_iter()
        .filter(|(path, _)| {
            !String::from_utf16_lossy(path)
                .to_lowercase()
                .starts_with(&windows)
        })
        .collect();
    let closed = closed_to_process_token(candidates.iter().map(|(p, _)| p.clone()).collect());
    let kept = keep(&factory, candidates, |path| closed.contains(path))?;
    let count = kept.files.len();
    let _ = KEPT.set(kept);
    Ok(count)
}

/// Which of `paths` a thread on this process's own token (a new thread, impersonating nothing)
/// cannot open.
fn closed_to_process_token(paths: Vec<Vec<u16>>) -> HashSet<Vec<u16>> {
    use std::os::windows::ffi::OsStringExt;
    std::thread::spawn(move || {
        paths
            .into_iter()
            .filter(|p| std::fs::File::open(std::ffi::OsString::from_wide(p)).is_err())
            .collect()
    })
    .join()
    .unwrap_or_default()
}

/// Reads the files among `candidates` that `closed` names, on this thread, into references of an
/// in-memory loader registered with `factory` (kept for the process's life), up to
/// [`MAX_KEPT_BYTES`] in all; a file this thread cannot read either is left out.
fn keep(
    factory: &IDWriteFactory5,
    candidates: Vec<(Vec<u16>, u64)>,
    closed: impl Fn(&[u16]) -> bool,
) -> Result<KeptFonts> {
    use std::os::windows::ffi::OsStringExt;
    let mut files = HashMap::new();
    let mut loader: Option<IDWriteInMemoryFontFileLoader> = None;
    let mut total = 0usize;
    for (path, time) in candidates {
        if !closed(&path) {
            continue;
        }
        let Ok(bytes) = std::fs::read(std::ffi::OsString::from_wide(&path)) else {
            continue;
        };
        if bytes.len() > MAX_FONT_BYTES || total + bytes.len() > MAX_KEPT_BYTES {
            continue;
        }
        total += bytes.len();
        // SAFETY: DirectWrite calls with owned interfaces; the bytes are copied by
        // CreateInMemoryFontFileReference (no owner object), so they need not outlive the call.
        let file = unsafe {
            if loader.is_none() {
                let l = factory.CreateInMemoryFontFileLoader()?;
                factory.RegisterFontFileLoader(&l)?;
                loader = Some(l);
            }
            loader.as_ref().unwrap().CreateInMemoryFontFileReference(
                factory,
                bytes.as_ptr().cast(),
                bytes.len() as u32,
                None,
            )?
        };
        files.insert(path, (time, file));
    }
    Ok(KeptFonts { files })
}

impl FontResolver for FontTable {
    fn factory(&self) -> &IDWriteFactory5 {
        &self.factory
    }

    fn face(&self, font: FontId) -> Option<(IDWriteFontFace, bool)> {
        self.faces.get(font.0 as usize)?.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file the process's token is closed to is read on the calling thread and resolves from
    /// memory under the time it was kept with; one that is open is left to its path.
    #[test]
    fn a_closed_font_file_is_kept_in_memory() {
        // SAFETY: plain factory creation.
        let factory: IDWriteFactory5 =
            unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED) }.unwrap();
        let files = installed_files(&factory).unwrap();
        let (closed, time) = files[0].clone();
        let (open, _) = files[1].clone();
        let kept = keep(&factory, files, |p| p == closed.as_slice()).unwrap();
        assert_eq!(kept.files.len(), 1);
        assert!(kept.get(&open, 0).is_none());
        assert!(
            kept.get(&closed, time + 1).is_none(),
            "another last write time"
        );
        let file = kept.get(&closed, time).unwrap();
        let (mut supported, mut kind, mut face_kind, mut faces) = (
            Default::default(),
            DWRITE_FONT_FILE_TYPE_UNKNOWN,
            DWRITE_FONT_FACE_TYPE_UNKNOWN,
            0,
        );
        // SAFETY: out-parameters are locals.
        unsafe { file.Analyze(&mut supported, &mut kind, Some(&mut face_kind), &mut faces) }
            .unwrap();
        assert!(supported.as_bool() && faces >= 1);
        // SAFETY: a face of the kept bytes, made as a font table makes one.
        let face = unsafe {
            factory.CreateFontFace(face_kind, &[Some(file)], 0, DWRITE_FONT_SIMULATIONS_NONE)
        };
        assert!(face.is_ok());
    }
}
