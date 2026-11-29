// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! How a renderer gets its link to the GPU process for WebGL ([`crate::webgl_link`]): it asks the
//! browser, which makes a link between the two, gives the GPU process its end and answers with the
//! renderer's. Asked again after a link ends (the GPU process was started again), up to
//! [`MAX_LINKS`] times in the renderer's life.
//!
//! A canvas of such contexts presents into shared textures the compositor draws, as one whose
//! contexts run in the renderer does (`snowlark_page`'s `webgl_shared`): the browser makes them as
//! for a video of the renderer's ([`super::video::VideoHost`], under its limits) and gives them to
//! the GPU process for the renderer's newest link instead of to the renderer, which names them on
//! that link by the canvas's id and the pool's generation ([`Up::Pool`]). A renderer can so name
//! only textures made for it.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use snowlark_ipc::{Error, LinkEnd, Replier};

use super::{answer, ask, BrowserPort, RendererPort};
use crate::webgl_link::EstablishLink;

/// How many links one renderer may ask for in its life.
pub const MAX_LINKS: u32 = 64;

/// Renderer to browser.
#[derive(Debug, Serialize, Deserialize)]
pub enum Up {
    /// A link to the GPU process for the renderer's WebGL contexts (a call): its end, or none when
    /// there is no GPU process (the renderer then has no WebGL).
    Establish,
    /// New shared textures for `width` × `height` frames of the renderer's canvas `id` (an id among
    /// its videos; a call), given to the GPU process for the renderer's link: the pool's
    /// generation, or none (the canvas reads its frames back). The canvas's previous ones are let
    /// go; its frames are told as a video's ([`super::video::Up::Frame`]).
    Pool { id: u32, width: u32, height: u32 },
}

/// The renderer's end.
pub struct RemoteWebGl {
    port: RendererPort,
}

impl RemoteWebGl {
    pub fn new(port: RendererPort) -> RemoteWebGl {
        RemoteWebGl { port }
    }
}

impl EstablishLink for RemoteWebGl {
    fn establish(&self) -> Option<LinkEnd> {
        let end: Option<LinkEnd> = ask(&self.port, &super::Up::WebGl(Up::Establish))?;
        end
    }
}

/// Where the browser makes a renderer's link to the GPU process.
pub trait WebGlLinks: Send + Sync {
    /// A link between the renderer at `renderer` and the GPU process, once one is ready (a while
    /// at most), whose end the GPU process is given: the browser's number for the link and the
    /// renderer's end. `None` without a GPU process.
    fn link(&self, renderer: &BrowserPort) -> Option<(u32, LinkEnd)>;
    /// Gives the GPU process a copy of each of `handles`, the shared textures of pool `generation`
    /// of canvas `id` on link `link` (in place of the canvas's earlier pool there), and waits
    /// until it has them. False when they did not reach it.
    #[cfg(windows)]
    fn give_pool(
        &self,
        link: u32,
        id: u32,
        generation: u32,
        handles: &[std::os::windows::io::OwnedHandle],
    ) -> bool;
}

/// The browser's end for one renderer.
pub struct WebGlHost {
    port: BrowserPort,
    links: Option<Arc<dyn WebGlLinks>>,
    asked: AtomicU32,
    /// The renderer's newest link: its canvases' textures go to the GPU process for it.
    newest: Mutex<Option<u32>>,
}

impl WebGlHost {
    pub fn new(port: BrowserPort, links: Option<Arc<dyn WebGlLinks>>) -> WebGlHost {
        WebGlHost {
            port,
            links,
            asked: AtomicU32::new(0),
            newest: Mutex::new(None),
        }
    }

    /// Serves `message`; a canvas's textures are made by `videos`, the renderer's videos' host.
    pub fn serve(
        &self,
        message: Up,
        replier: Option<Replier>,
        videos: &super::video::VideoHost,
    ) -> Result<(), Error> {
        match message {
            Up::Establish => {
                let n = self.asked.fetch_add(1, Ordering::Relaxed);
                let made = match &self.links {
                    // (past the cap the renderer has no more WebGL: an honest one asks again only
                    // after the GPU process ended)
                    Some(l) if n < MAX_LINKS => l.link(&self.port),
                    _ => None,
                };
                let end = made.map(|(link, end)| {
                    *self.newest.lock().unwrap_or_else(|e| e.into_inner()) = Some(link);
                    end
                });
                answer(&self.port, replier, &end)
            }
            Up::Pool { id, width, height } => {
                // (one not sent as a call breaks a rule before anything is made for it)
                let generation = match replier {
                    Some(_) => self.pool(id, width, height, videos),
                    None => None,
                };
                answer(&self.port, replier, &generation)
            }
        }
    }

    /// Makes canvas `id`'s textures and gives them to the GPU process for the renderer's newest
    /// link: their generation. `None` without a link, past the renderer's limits, or when they did
    /// not reach the GPU process.
    #[cfg(windows)]
    fn pool(
        &self,
        id: u32,
        width: u32,
        height: u32,
        videos: &super::video::VideoHost,
    ) -> Option<u32> {
        let links = self.links.as_ref()?;
        let link = (*self.newest.lock().unwrap_or_else(|e| e.into_inner()))?;
        let pool = videos.make_pool(id, width, height)?;
        links
            .give_pool(link, id, pool.generation, &pool.handles)
            .then_some(pool.generation)
    }

    /// (only Windows' compositor draws a canvas's shared textures)
    #[cfg(not(windows))]
    fn pool(&self, _: u32, _: u32, _: u32, _: &super::video::VideoHost) -> Option<u32> {
        None
    }
}
