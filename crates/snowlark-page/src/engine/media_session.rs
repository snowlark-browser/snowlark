// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The Media Session API (w3c.github.io/mediasession/): `navigator.mediaSession` and its
//! `MediaMetadata`. The page's metadata, playback state, position state and action handlers are
//! kept as the spec's "media session" holds them; the media controls and media keys that would
//! show the metadata and call the handlers are not wired up yet, so nothing calls a handler.

use snowlark_bindings::generated::{
    ChapterInformationImpl, MediaImage, MediaMetadataImpl, MediaMetadataInit, MediaPositionState,
    MediaSessionAction, MediaSessionActionHandler, MediaSessionImpl, MediaSessionPlaybackState,
};
use snowlark_bindings::rt::{self, Cx, DomStr, Error, Handle, JsObject, JsPromise, ToJs};

use super::{Engine, Object};

/// A `MediaSession` (§5): one per window.
pub struct MediaSessionData {
    pub metadata: Option<Handle>,
    pub playback_state: MediaSessionPlaybackState,
    /// "Supported media session actions": the handler of each action that has one.
    pub handlers: Vec<(MediaSessionAction, MediaSessionActionHandler)>,
    /// "Position state": duration, position and playback rate, once set.
    pub position_state: Option<(f64, f64, f64)>,
}

/// A `MediaMetadata` (§6): its fields, the artwork as the frozen objects `artwork` returns, and
/// its chapters.
pub struct MediaMetadataData {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub artwork: Vec<JsObject>,
    pub chapters: Vec<Handle>,
}

/// A `ChapterInformation` (§6.1).
pub struct ChapterData {
    pub title: String,
    pub start_time: f64,
    pub artwork: Vec<MediaImage>,
}

impl Engine {
    /// `navigator.mediaSession`: one per window.
    pub(super) fn navigator_media_session(&self, navigator: Handle) -> Handle {
        let window = self.navigator_window(navigator);
        self.window_singleton(window, "mediaSession", || {
            Object::MediaSession(Box::new(MediaSessionData {
                metadata: None,
                playback_state: MediaSessionPlaybackState::None,
                handlers: Vec::new(),
                position_state: None,
            }))
        })
    }

    fn metadata_data<R>(&self, h: Handle, f: impl FnOnce(&MediaMetadataData) -> R) -> Option<R> {
        match &*self.obj(h) {
            Object::MediaMetadata(m) => Some(f(m)),
            _ => None,
        }
    }

    fn media_metadata_mut<R>(
        &self,
        h: Handle,
        f: impl FnOnce(&mut MediaMetadataData) -> R,
    ) -> Option<R> {
        match &mut *self.obj_mut(h) {
            Object::MediaMetadata(m) => Some(f(m)),
            _ => None,
        }
    }

    fn media_session_mut<R>(
        &self,
        h: Handle,
        f: impl FnOnce(&mut MediaSessionData) -> R,
    ) -> Option<R> {
        match &mut *self.obj_mut(h) {
            Object::MediaSession(s) => Some(f(s)),
            _ => None,
        }
    }

    /// §6 "convert `image` ...": the image's `src` resolved against the API base URL (a URL that
    /// does not parse is a TypeError).
    fn resolve_media_image(
        &self,
        base: &url::Url,
        mut image: MediaImage,
    ) -> rt::Result<MediaImage> {
        let url = base.join(&image.src).map_err(|_| {
            Error::Type(format!("'{}' can't be resolved to a valid URL", image.src).into())
        })?;
        image.src = url.into();
        Ok(image)
    }

    /// A `MediaImage` dictionary value read from a script object (Web IDL §3.2.18), as the
    /// `FrozenArray<object>` setter hands it over.
    fn media_image_from_object(&self, cx: &mut Cx, object: &JsObject) -> rt::Result<MediaImage> {
        let scope = cx.scope();
        let obj = v8::Local::new(scope, object.global());
        static SIZES: rt::Name = rt::Name::new("sizes");
        static SRC: rt::Name = rt::Name::new("src");
        static TYPE: rt::Name = rt::Name::new("type");
        let sizes = rt::get_named_member(scope, obj, &SIZES).ok_or(Error::Pending)?;
        let src = rt::get_named_member(scope, obj, &SRC).ok_or(Error::Pending)?;
        let type_ = rt::get_named_member(scope, obj, &TYPE).ok_or(Error::Pending)?;
        if src.is_undefined() {
            return Err(Error::Type(
                "Failed to read the 'src' property from 'MediaImage': Required member is undefined."
                    .into(),
            ));
        }
        let string =
            |scope: &v8::PinScope<'_, '_>, v: v8::Local<v8::Value>| -> rt::Result<String> {
                if v.is_undefined() {
                    return Ok(String::new());
                }
                rt::to_dom_string(scope, v).ok_or(Error::Pending)
            };
        Ok(MediaImage {
            sizes: string(scope, sizes)?,
            src: rt::to_usv_string(scope, src).ok_or(Error::Pending)?,
            type_: string(scope, type_)?,
        })
    }

    /// The frozen object `artwork` returns for an image.
    fn media_image_object(&self, cx: &mut Cx, image: &MediaImage) -> rt::Result<JsObject> {
        let scope = cx.scope();
        let value = image.to_js(scope).ok_or(Error::Pending)?;
        let object: v8::Local<v8::Object> = value.try_into().map_err(|_| Error::Pending)?;
        object
            .set_integrity_level(scope, v8::IntegrityLevel::Frozen)
            .ok_or(Error::Pending)?;
        Ok(JsObject::new(scope, object))
    }

    fn media_artwork(
        &self,
        cx: &mut Cx,
        base: &url::Url,
        images: Vec<MediaImage>,
    ) -> rt::Result<Vec<JsObject>> {
        images
            .into_iter()
            .map(|i| {
                let i = self.resolve_media_image(base, i)?;
                self.media_image_object(cx, &i)
            })
            .collect()
    }
}

impl MediaSessionImpl for Engine {
    fn metadata(&self, this: Handle) -> Option<Handle> {
        self.media_session_mut(this, |s| s.metadata).flatten()
    }

    /// §5 "metadata": the page's MediaMetadata (or none).
    fn set_metadata(&self, _cx: &mut Cx, this: Handle, value: Option<Handle>) -> rt::Result<()> {
        self.media_session_mut(this, |s| s.metadata = value);
        Ok(())
    }

    fn playback_state(&self, this: Handle) -> MediaSessionPlaybackState {
        self.media_session_mut(this, |s| s.playback_state)
            .unwrap_or(MediaSessionPlaybackState::None)
    }

    fn set_playback_state(
        &self,
        _cx: &mut Cx,
        this: Handle,
        value: MediaSessionPlaybackState,
    ) -> rt::Result<()> {
        self.media_session_mut(this, |s| s.playback_state = value);
        Ok(())
    }

    /// §5.1 `setActionHandler()`: the action's handler is the one given, or none for null.
    fn set_action_handler(
        &self,
        _cx: &mut Cx,
        this: Handle,
        action: MediaSessionAction,
        handler: Option<MediaSessionActionHandler>,
    ) -> rt::Result<()> {
        self.media_session_mut(this, |s| {
            s.handlers.retain(|(a, _)| *a != action);
            if let Some(h) = handler {
                s.handlers.push((action, h));
            }
        });
        Ok(())
    }

    /// §5.2 `setPositionState()`: validated, then kept as the session's position state.
    fn set_position_state(
        &self,
        _cx: &mut Cx,
        this: Handle,
        state: MediaPositionState,
    ) -> rt::Result<()> {
        // "If the state is empty, clear the position state."
        if state.duration.is_none() && state.position.is_none() && state.playback_rate.is_none() {
            self.media_session_mut(this, |s| s.position_state = None);
            return Ok(());
        }
        // "If the duration is not present or is negative, throw a TypeError."
        let duration = match state.duration {
            Some(d) if d >= 0.0 => d,
            _ => {
                return Err(Error::Type(
                    "The duration must be present and not negative".into(),
                ))
            }
        };
        // "If the position is not present, set it to zero." It lies within the duration.
        let position = state.position.unwrap_or(0.0);
        if !(0.0..=duration).contains(&position) {
            return Err(Error::Type(
                "The position must not be negative or greater than the duration".into(),
            ));
        }
        // "If the playback rate is not present, set it to 1.0." Zero is no rate.
        let rate = state.playback_rate.unwrap_or(1.0);
        if rate == 0.0 {
            return Err(Error::Type("The playback rate must not be zero".into()));
        }
        self.media_session_mut(this, |s| {
            s.position_state = Some((duration, position, rate))
        });
        Ok(())
    }

    /// §5.3: no capture is active in the page's name that the user agent has to tell the page of;
    /// the call has no effect.
    fn set_microphone_active(
        &self,
        cx: &mut Cx,
        _this: Handle,
        _active: bool,
    ) -> rt::Result<JsPromise> {
        self.media_session_resolved(cx)
    }

    fn set_camera_active(
        &self,
        cx: &mut Cx,
        _this: Handle,
        _active: bool,
    ) -> rt::Result<JsPromise> {
        self.media_session_resolved(cx)
    }

    fn set_screenshare_active(
        &self,
        cx: &mut Cx,
        _this: Handle,
        _active: bool,
    ) -> rt::Result<JsPromise> {
        self.media_session_resolved(cx)
    }
}

impl Engine {
    fn media_session_resolved(&self, cx: &mut Cx) -> rt::Result<JsPromise> {
        let p = JsPromise::new(cx).ok_or(Error::Pending)?;
        p.resolve(cx, ());
        Ok(p)
    }
}

impl MediaMetadataImpl for Engine {
    /// §6 `new MediaMetadata(init)`: the init's fields, its images' URLs resolved against the API
    /// base URL.
    fn constructor(&self, cx: &mut Cx, init: MediaMetadataInit) -> rt::Result<Handle> {
        let base = self.current_base_url(cx)?;
        let artwork = self.media_artwork(cx, &base, init.artwork)?;
        let mut chapters = Vec::with_capacity(init.chapter_info.len());
        for c in init.chapter_info {
            let artwork = c
                .artwork
                .into_iter()
                .map(|i| self.resolve_media_image(&base, i))
                .collect::<rt::Result<Vec<_>>>()?;
            chapters.push(self.alloc(Object::ChapterInformation(Box::new(ChapterData {
                title: c.title,
                start_time: c.start_time,
                artwork,
            }))));
        }
        Ok(
            self.alloc(Object::MediaMetadata(Box::new(MediaMetadataData {
                title: init.title,
                artist: init.artist,
                album: init.album,
                artwork,
                chapters,
            }))),
        )
    }

    fn title(&self, this: Handle) -> DomStr<'_> {
        DomStr::Owned(
            self.metadata_data(this, |m| m.title.clone())
                .unwrap_or_default(),
        )
    }
    fn set_title(&self, _cx: &mut Cx, this: Handle, value: &str) -> rt::Result<()> {
        self.media_metadata_mut(this, |m| m.title = value.to_owned());
        Ok(())
    }
    fn artist(&self, this: Handle) -> DomStr<'_> {
        DomStr::Owned(
            self.metadata_data(this, |m| m.artist.clone())
                .unwrap_or_default(),
        )
    }
    fn set_artist(&self, _cx: &mut Cx, this: Handle, value: &str) -> rt::Result<()> {
        self.media_metadata_mut(this, |m| m.artist = value.to_owned());
        Ok(())
    }
    fn album(&self, this: Handle) -> DomStr<'_> {
        DomStr::Owned(
            self.metadata_data(this, |m| m.album.clone())
                .unwrap_or_default(),
        )
    }
    fn set_album(&self, _cx: &mut Cx, this: Handle, value: &str) -> rt::Result<()> {
        self.media_metadata_mut(this, |m| m.album = value.to_owned());
        Ok(())
    }

    fn artwork(&self, _cx: &mut Cx, this: Handle) -> rt::Result<Vec<JsObject>> {
        Ok(self
            .metadata_data(this, |m| m.artwork.clone())
            .unwrap_or_default())
    }

    /// §6 "artwork" setter: each image converted to a `MediaImage` (a `src` that does not parse
    /// is a TypeError), then kept as a frozen copy.
    fn set_artwork(&self, cx: &mut Cx, this: Handle, value: Vec<JsObject>) -> rt::Result<()> {
        let base = self.current_base_url(cx)?;
        let mut images = Vec::with_capacity(value.len());
        for object in &value {
            images.push(self.media_image_from_object(cx, object)?);
        }
        let artwork = self.media_artwork(cx, &base, images)?;
        self.media_metadata_mut(this, |m| m.artwork = artwork);
        Ok(())
    }

    fn chapter_info(&self, this: Handle) -> Vec<Handle> {
        self.metadata_data(this, |m| m.chapters.clone())
            .unwrap_or_default()
    }
}

impl ChapterInformationImpl for Engine {
    fn title(&self, this: Handle) -> DomStr<'_> {
        match &*self.obj(this) {
            Object::ChapterInformation(c) => DomStr::Owned(c.title.clone()),
            _ => DomStr::Borrowed(""),
        }
    }
    fn start_time(&self, this: Handle) -> f64 {
        match &*self.obj(this) {
            Object::ChapterInformation(c) => c.start_time,
            _ => 0.0,
        }
    }
    fn artwork(&self, this: Handle) -> Vec<MediaImage> {
        match &*self.obj(this) {
            Object::ChapterInformation(c) => c.artwork.clone(),
            _ => Vec::new(),
        }
    }
}
