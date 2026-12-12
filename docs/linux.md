# Snowlark on Linux

Snowlark runs on Windows; on Linux it builds with its headless modes, and the window and the rest follow in the
stages below. This document maps every part of it that is tied to Windows, names the Linux
counterpart and the Rust options for each, and lays out the order of the port in stages. The engine crates stay
free of platform code; each platform part sits behind one interface with a Windows and a Linux half.

## Where it stands

**These crates check for Linux** (`cargo check --target x86_64-unknown-linux-gnu`, tests included), from
Windows: `snowlark-dom`, `snowlark-idl`, `snowlark-audio`, `snowlark-idb`, `snowlark-style`, `snowlark-net`,
`snowlark-js`, `snowlark-bindings`, `snowlark-graphics`, `snowlark-paint`, `snowlark-layout` and `snowlark-render`.
Keep them so:

```powershell
.\tools\linux\check.ps1
```

It needs the target once (`rustup target add x86_64-unknown-linux-gnu`). Build scripts compile C for the target
(`ring`, `zstd`, `mimalloc`) and Windows has no compiler for Linux; `cargo check` never links, so
`tools/linux/stub_cc.py` stands in for the compiler and archiver and writes empty outputs.

**Built and tested on Linux:** `snowlark-dom`, `snowlark-idl`, `snowlark-audio`, `snowlark-idb`, `snowlark-style`
and `snowlark-net` build natively and pass their tests there (11 test binaries, 588 tests, none failing).
`snowlark-graphics` and `snowlark-paint` build and pass their tests too (115 tests), except `snowlark-graphics`'s
six AVIF tests, which need the dav1d library (below). `snowlark-js` and `snowlark-bindings` build against the
Linux V8 library and pass their tests (69, among them the access check, streaming, code cache, object clone and
inline field tests that drive the mangled-name declarations through V8). `snowlark-paint` has the Linux text
engine (below) with its tests, and the Skia painter with its own. `snowlark-layout` and `snowlark-render` build
and pass their tests (`snowlark-render`'s GPU canvas tests are ignored there). `snowlark-page`, `snowlark-media`
and `snowlark-ipc` build and pass their tests; the page tests that need the GPU canvas (stage 5) or the PDF viewer
(stage 9) are ignored there, each with its reason.

**The binary** builds on Linux with its headless modes: `--eval`, `--render`, `--wpt`, `--reftest`, `--fetch`,
`--computed`, `--layout-demo`, `--media-types` and `--update-filters`. The window, the renderer and GPU processes
and the modes that need a GPU device or Windows' CPU counters (`--video`, `--render-demo`, `--bench`,
`--speedometer`) are compiled out until their stages. `snowlark [<url>]` without a `--` mode opens the browser
window (`snowlark-shell`) on Wayland, with its tabs in renderer processes (`--process-model=single` keeps them in
the browser's process; their WebGL runs in a GPU process, which runs nothing else there, so `--gpu-process` makes no
difference and `SNOWLARK_GPU_PROCESS=0` keeps WebGL in the renderers): tabs, toolbar, address bar,
menus and the internal pages, composited on the CPU. `snowlark-tab` and `snowlark-shell` build whole there and
pass their tests but those that need a Windows window, a GPU device, the password store's key or shared video
textures. The window has the desktop's clipboard (text and markup, both ways), the desktop's cursors and more
windows (new and Incognito windows, undocked developer tools, popups), input methods (text-input-v3) and drops
from other programs (files, links, text), the desktop's dark setting (the portal's, else GTK's) and the password store's
key from the Secret Service (without one no password is saved, and the prompt and the passwords page say why), and file
dialogs (the portal's, else `zenity` or `kdialog`). Not there yet in the window: drags out of the window, the input method's candidate position, updates (releases
there are not signed). The chrome's icons are Unicode symbols where Windows' icon font is missing. The profile is
`~/.config/snowlark` (`XDG_CONFIG_HOME`). `<video>` and `<audio>` play through the system's FFmpeg (loaded at run
time: releases 6.1, 7.1 and 8.0, whichever is installed; what its build decodes is what `canPlayType` says) with
sound through the desktop's sound server (PulseAudio, or PipeWire's PulseAudio service), and `decodeAudioData` and
AudioContexts use them too (below), as do Media Source Extensions with ISO BMFF (MP4) and WebM byte streams (MPEG
audio byte streams are not taken yet: `isTypeSupported` says no to them). What is missing behaves as on a system without it:
canvases draw on the CPU, and HTML's "PDF viewer supported" is false (so `navigator.pdfViewerEnabled` is
false and `navigator.plugins` empty); without FFmpeg a media element fails with `MEDIA_ERR_SRC_NOT_SUPPORTED`.

Media (`snowlark-media` `linux/`): `ffmpeg.rs` loads `libavformat`, `libavcodec`, `libavutil`, `libswscale` and
`libswresample` by their versioned names and reads FFmpeg's structures only at the offsets
`ffmpeg_layout.rs` lists per release (printed from each release's headers by `tools/ffmpeg/layout.sh`; a new
release is a new entry there). `player.rs` runs a decoder thread (the container read through the media resource,
the first video and audio streams decoded in software, pictures to BGRA, sound to 48 kHz stereo), a clock thread
(pictures shown in the element's `VideoSlot` when due, the element's events and status) and a sound thread (to
the page's output when it has one, which in a renderer is the browser's, through messages; else `pulse.rs`:
PulseAudio's simple API; else a null sink that keeps time). The clock is the wall clock and the sound
follows it; at a rate other than 1 the sound is silent. `VideoSlot` frames are in memory; a renderer's go to the
browser through pools of shared memory (`memfd`) passed as descriptors, as Windows' shared textures are.
`mse.rs` is MSE's media side: each `SourceBuffer`'s appends parsed into coded frames (`fmp4.rs` for ISO BMFF,
`webm.rs` for WebM: clusters block by block, no lacing, durations from Opus packets, `BlockDuration`,
`DefaultDuration` or the next block; the next initialization segment of the other format switches the parser, as
`changeType()` needs), placed by the
coded frame processing algorithm in one track buffer per track (timestamp offset, append window, sequence mode,
overlaps), with removal, eviction past a quota and `buffered`. `mse_player.rs` gives the player its decoders from
each buffer's initialization segment (FFmpeg's demuxer over the `moov`, or over the EBML header, `Info` and `Tracks`)
and reads the track buffers in decode order
from the random access point before a seek's time; with nothing buffered at the position the decoder waits for an
append (the element is then waiting), and the end comes after `endOfStream()`.

**Processes:** `snowlark-ipc`'s `posix/` half gives the process boundary the same names and rules as on
Windows, and its tests (a real second process, links between children, the loopback) run on both systems. The
channel to a child is a pair of Unix stream sockets (`socketpair`, never named), read by one epoll thread per
process. A descriptor crosses as a `Handle` frame whose first byte carries it as `SCM_RIGHTS`; the receiver
keeps it under the value the sender chose until a message names it (a child in its process's table, the
browser with that child's connection, so a child can only ever name its own). Sections are `memfd_create`
files sealed against shrinking and growing, and a mapping is refused for a file that is smaller than asked or
not sealed. A child starts from one long-lived launcher thread (the parent-death signal follows the thread that
forked) with its channel as descriptor 3 and every other descriptor marked close-on-exec, the parent-death
signal set before exec, its environment on an allow-list, and `JobLimits::commit` as its `RLIMIT_DATA`. A child
launched with crash dumps on gets a `SOCK_SEQPACKET` socket as descriptor 4: its signal handler for the crash
signals (`crash-handler`) lets the browser trace it, sends the crashing thread's context and waits; the browser
writes the minidump with `minidump-writer` (through `ptrace`), answers, and the child ends with its signal, so a
crash's exit code is the signal's number (11 for a segmentation fault, 6 for an abort). Not there yet:
`JobLimits::no_children` (it needs a system call filter) and a fork server (each launch
forks the browser itself, which copies its page tables); `Process::set_background` lowers every thread's
priority, and raising it again needs a privilege the browser may lack.

**Identity:** the default User-Agent carries the platform token of the family's reduced strings for Linux,
`X11; Linux x86_64` (Windows keeps `Windows NT 10.0; Win64; x64`); `navigator.platform` (`Linux x86_64`),
`navigator.userAgentData.platform` and `Sec-CH-UA-Platform` (`Linux`) follow it. The platform version hint is
empty there. Per-site User-Agents are the same on both systems.

**Fonts:** the CSS generic families resolve as on other systems' defaults: `serif` to Times New Roman,
`sans-serif` to Arial, `cursive` to Comic Sans MS and `fantasy` to Impact, through fontconfig's rules (which
bind them to metric-compatible faces such as Liberation's where those fonts are absent), with fontconfig's own
generic as the next choice; `monospace` and `system-ui` are fontconfig's. The font database of SVG text and CPU
canvases (fontdb) knows the same families: its generic families are the text engine's choices, and Arial,
Helvetica, Times New Roman, Times, Courier New, Courier, Comic Sans MS and Impact, where not installed, name
the faces fontconfig binds them to.

### A Linux machine for building

Any x86-64 Linux with a recent distribution works; WSL 2 with Ubuntu on Windows is enough for the engine crates
and the headless modes (its window and GPU are not representative of a Linux desktop). Keep the checkout and its
`target` on the Linux file system: a checkout under `/mnt/<drive>` (the Windows drives) builds several times
slower.

```sh
apt-get install -y build-essential clang lld pkg-config curl ca-certificates git python3 cmake ninja-build \
    libfontconfig-dev libfreetype-dev libharfbuzz-dev libwayland-dev libxkbcommon-dev libdbus-1-dev \
    fonts-liberation fonts-dejavu-core fonts-noto-core fonts-noto-cjk fonts-noto-color-emoji
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal \
    --default-toolchain stable -c rustfmt -c clippy
git clone <the repository> snowlark && cd snowlark
cargo test --profile iter --no-fail-fast -p snowlark-dom -p snowlark-idl -p snowlark-audio -p snowlark-idb \
    -p snowlark-style -p snowlark-net -p snowlark-graphics -p snowlark-paint
```

fontconfig and HarfBuzz are the text engine's libraries (FreeType comes with them and is the rasterizer's);
the fonts are the ones the text engine's tests expect (Liberation for the metric-compatible Arial, Times New
Roman and Courier New, DejaVu, Noto for other scripts, CJK and color emoji). Add `-j <n>` on a machine other work
shares. `dev.ps1` is Windows-only; on Linux cargo runs directly.

`snowlark-js`, `snowlark-bindings` and every crate above them need a V8 library to link, and none is published
for Linux at the V8 version the workspace pins (`vendor/v8`, with pointer compression): `tools/linux/build-v8.sh`
builds it from the crate's source, as the Windows library is built, and `tools/linux/cargo.sh` runs cargo with it
(`docs/v8-build.md`, "Linux"):

```sh
tools/linux/cargo.sh test --profile iter -p snowlark-js -p snowlark-bindings
```

The V8 entry points the `v8` crate does not expose (the access check with interceptors, the accessor cache,
consuming a code cache on a worker, streamed compilation, object clones, global handles) are declared by their
MSVC names on Windows and their Itanium names on Linux, checked against each library (`docs/v8-upgrade.md`), so
they work the same on both.

The window can be checked without a desktop on weston's headless backend (`apt-get install weston`), which
shows nothing on any screen and takes no one's focus; `--debug` lets `weston-screenshooter` save what it shows
as a PNG in the current folder:

```sh
weston --backend=headless --renderer=pixman --width=1400 --height=950 --socket=wl-check --debug &
WAYLAND_DISPLAY=wl-check SNOWLARK_PROFILE_DIR=/tmp/profile target/iter/snowlark https://example.com &
sleep 10 && WAYLAND_DISPLAY=wl-check weston-screenshooter
```

Input, the clipboard and cursors need a desktop that takes virtual input: a wlroots one such as labwc on its
headless backend (`WLR_BACKENDS=headless WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 labwc`), where `wtype`
types, `wlrctl` moves the pointer and lists the windows with their titles, `wl-copy` and `wl-paste` use the
clipboard and `grim` saves what it shows. Each `wtype` makes a keyboard of its own and the window binds it only
once the seat announces it, so keys sent in the same run as the first ones can be lost: send a whole sequence
from one `wtype` (`-s <ms>` waits between keys). `WAYLAND_DEBUG=1` shows the requests the window makes (the
cursor shapes it sets, its selection).

`snowlark-js` has two Windows-only pieces, each with a fallback elsewhere:

- The native sampling profiler (`native_profile.rs`, `SNOWLARK_PROFILE=1`) suspends the thread and unwinds with the
  Windows unwind tables. Elsewhere `NativeSampler::start` returns `None`; the V8 profile and the binding counts
  still work. The Linux design: the sampler sends a signal to the profiled thread, whose handler copies its
  registers and stack into a preallocated buffer (only async-signal-safe code there), and the copy is unwound with
  the DWARF call frame information afterwards; names come from the ELF symbols.
- The C runtime's heap on mimalloc (`crt_heap.rs`) is only for the static MSVC runtime; on Linux the allocator is
  set in the binary as on Windows.

**Painting: `snowlark-graphics` and `snowlark-paint`.** What no platform API is behind is in `snowlark-graphics`:
geometry, the display list, filters, layer animations, scroll curves, a canvas's operations as data, the text types
every text engine fills in (font queries, shaping options, shaped runs and clusters) and the cache of shaped runs,
the image decoders written in Rust (PNG, JPEG, GIF, WebP, AVIF) with colour profiles and animation, the image
store, and `Ticks` (the performance counter on Windows, `CLOCK_MONOTONIC` on Linux). Its errors are its own
(`snowlark_graphics::Error`). `snowlark-paint` re-exports all of it under the same paths and keeps the platform's
half; a module with a Linux half has it in `src/linux/<module>.rs` under the same name, with the same items:

- `text`: `TextEngine` with the Windows engine's methods, on fontconfig and HarfBuzz (both linked dynamically,
  declared in `linux/ffi.rs`). A family is matched through fontconfig's rules and counts as present only when
  the face is that family or one fontconfig binds strongly to it (Liberation Sans for Arial), so a CSS family
  list falls through missing families as on Windows; a character none of the list's faces has falls back to the
  first font of fontconfig's sorted list for the text's language that has it (cached per language). HarfBuzz
  shapes each run of one font, script (UAX #24, `unicode-script`), bidi level (UAX #9, `unicode-bidi`) and
  orientation, gives the metrics (OS/2 and hhea, as HarfBuzz reads them) and the outlines for
  `text-decoration-skip-ink`; line-break opportunities are UAX #14's (`icu_segmenter`). Web fonts pass OTS
  first, as on Windows. `font_data` gives the raster side a face's bytes, index, variation values and
  synthesized bold or oblique. `text_cache`'s per-word cache (whose segments follow DirectWrite's script
  analysis) is not used: whole runs are shaped and cached.
- `raster`: a painter over a Skia canvas (`skia-safe`), and `HeadlessRenderer` on Skia's CPU backend. Each group of
  the list is a Skia save or layer (an opacity group a layer with that alpha, a filter group a layer whose paint
  carries the filters as an image filter, a mask a layer the mask is composited onto with destination-in, a
  backdrop filter a layer with a backdrop filter and mirrored edges); filter functions and SVG filter primitives
  are Skia's image filters (`raster_filters.rs`, `raster_svg.rs`); box edges snap to device pixels as on Windows;
  text is drawn with typefaces made from the text engine's `font_data`. Skia links the system's FreeType (no
  copy of its own), the one fontconfig and HarfBuzz load. `canvas_thread`: the GPU canvas, which cannot be made,
  so `snowlark-render` draws canvases on its CPU backend (its GPU canvas tests are ignored on Linux).
- `image`: of the formats Windows decodes through WIC, BMP, ICO and WBMP go through Skia's codecs and TIFF is
  refused (`Error::Unsupported`); rendered pixmaps are written as PNG with the `png` crate.

`skia-safe`'s build downloads Skia's prebuilt library for the target and features once (from the project's
releases; a machine without network access builds it from source, which needs `python3`, `ninja` and `clang`).

- `gpu`: tiles. `TileRasterizer` paints a display list into 512 px tiles on Skia's CPU backend (premultiplied BGRA
  in memory) under the Windows half's damage rules (`tiling.rs`, shared): a tile whose items hash as in the last
  frame is copied, not painted. A list with a backdrop filter is painted whole once and cut into tiles. Tiles are
  painted on the CPU with either device. The software device (`Driver::Warp`) is the default; the hardware one
  (`Driver::Hardware`) is OpenGL ES through EGL (`egl.rs`: the system's `libEGL.so.1` loaded at run time, one Mesa
  surfaceless display per process, a GLES 3 context per thread with no surface), named by its `GL_RENDERER`;
  `Gpu::new()` makes it only with `SNOWLARK_GPU=gl` until the window shows GL frames itself.
- `window`: a Wayland client (`smithay-client-toolkit`) with the Windows half's `Window`, `Event`,
  `WindowHandler` and `WindowProxy`: pointer, wheel (high-resolution steps), keys as Windows virtual-key codes
  through xkbcommon (with repeat), focus, timers, maximize, fullscreen and close, and pixels shown from the CPU in
  `wl_shm` buffers (`Window::present`). The frame is the owner's (client-side decorations): the client area's
  outer pixels resize the window and the caption the handler names moves it, both carried out by the desktop
  (`xdg_toplevel` move and resize). One loop serves every window of the browser (`open`, `open_browser_window`,
  as on Windows): events go to the window whose surface they name, keys to the one with the keyboard focus,
  and the loop ends with the last browser window. A window `open` makes asks the desktop for its frame; on a
  desktop that draws none, its edges still resize it. Cursors are the desktop's: its cursor shapes
  (cursor-shape-v1) where it has them, else the cursor theme's images (`XCURSOR_THEME`, `XCURSOR_SIZE`), named
  as CSS names them, else (no theme, or one without that cursor) the browser's own drawings (`cursors.rs`: the
  set Windows draws for the cursors it lacks, and the system ones: arrow, hand, I-beam, wait, progress,
  crosshair, move, not-allowed, help, the resize arrows); a resize edge shows its resize arrow. The clipboard is the keyboard seat's selection
  (`wl_data_device`): a copy offers `text/plain;charset=utf-8` (and the other names of text other programs ask
  for) and `text/html`, set with the newest key or button press's serial; a paste of another program's
  selection reads its pipe from whichever thread asks, for at most a second, while the browser's own copy is
  answered from memory. Input methods: the seat's `zwp_text_input_v3` is enabled while a window has the
  keyboard focus (as the Windows window keeps its input context), and each batch the input method ends with
  `done` is applied in the protocol's order (commit string, then the new preedit string, only when it changed)
  as `ImeEvent`s; no surrounding text or cursor rectangle is sent yet. Drops (`drag.rs`): on enter the offer's
  `text/uri-list` (`file:` URIs as files, others as text) and text are read at once and the type read is
  accepted; the handler's `set_drop_effect` is the offer's action, and a drop the desktop chose an action for is
  finished. The rest of the Windows half's API is there with what Linux has (sizes and the
  maximized state kept, no position; the downloads folder from the user directories; local time from the C
  library) or says what is missing. Not yet: drags out (no platform has them yet), fractional scales, an EGL
  surface for the compositor's GL frames.
- `vsync`: begin frames from a timer at the refresh interval on a fixed timebase (the window's own frames
  follow the desktop's frame callbacks); `os_crypt`: a secret the Secret Service keeps (an item of the default
  collection, `application: snowlark`, `purpose: safe-storage`, made once with 32 random bytes; the collection
  unlocked or made through the keyring's prompt) seals data with AES-256-GCM under its SHA-256; without a
  Secret Service nothing is protected and `available()` says why; `drop_target`: the drag types (the window's
  `drag` module takes drops). The session bus is reached through the system's libdbus-1 (`dbus` crate,
  `desktop_bus.rs`); the dark setting is the desktop portal's `org.freedesktop.appearance` `color-scheme`,
  followed through `SettingChanged` on a thread of its own, else GTK's (`GTK_THEME`, `settings.ini`). File
  dialogs (`pick_folder_dialog`, `save_file_dialog`) are the portal's `FileChooser` (`OpenFile` with
  `directory`, `SaveFile`; the request's `Response` listened for before the call), else `zenity` or `kdialog`;
  they block the window's loop until answered, as Windows' modal dialog does, and have no parent window yet
  (xdg-foreign).

- `compositor`: the window's compositor, with the Windows half's `Compositor` and `ContentPass`: each frame is the
  whole client area (the chrome in its top rows), drawn (tiles copied, tiles through a layer's clips, transforms,
  opacity and color filters, backdrop filters, display lists) and handed to the window's thread, which shows it
  and asks the desktop for a frame callback; the next frame waits for it, so the compositor draws at the display's
  pace. With the software device it draws with Skia's CPU backend into memory; with the hardware device, with
  Skia's GL backend into a render target on the compositor thread's own context, read back when the frame is
  presented (a device that gives it no context leaves it on the CPU). Next: the window's own EGL surface
  (`wl_egl_window`), which needs libwayland's display (wayland-backend's system backend), so frames are no longer
  read back, and tile textures kept from frame to frame. No protected pictures under the content, no surfaces of
  another process.
- `raster_tables`: the raster side's `FontTable` takes installed font files fontconfig lists, or bytes that pass
  OTS, as on Windows (`TextEngine::font_source` gives a face's path or bytes).

The rest of `snowlark-paint` (video, cursors, the PDF viewer) is Windows-only and compiled out elsewhere; its
integration tests too. `video` has a
Linux half that hands out slots no frame reaches, and `pdf` one that renders nothing (`AVAILABLE` false).

**WebGL** runs on ANGLE built for Linux (`tools/angle/build.sh`; `docs/webgl.md`): its OpenGL back end on the
system's EGL with no window system, in the window and headless, WebGL 1 and 2. On a machine without a graphics
card the system's software driver draws (Mesa's llvmpipe in WSL). WPT's `webgl/` passes as on Windows (4249
subtests in both).

**Packaging:** `tools/release/package.sh` makes the preview `.tar.gz` (stage 9's first package, decision 6): a
`--release` build, its debug information and symbols moved into a `.debug` file kept beside the archive (about 50
MB packed, the program 134 MB unpacked), ANGLE's two
libraries (checked against `pin.txt`), `THIRD-PARTY-NOTICES.txt` (`notices.py --platform linux`: the Linux crate
set, V8's Linux library, ANGLE's Linux link list, Skia and the libraries its prebuilt library carries, whose
licence files are kept in `tools/release/skia`) and `README-linux.txt`, one top-level folder, with its SHA-256
beside it. The build has no release name, so it never checks for updates (Linux releases are not signed); the
system's own libraries (fontconfig, FreeType, HarfBuzz, xkbcommon, Wayland, EGL) are not shipped. Publishing a
release is a separate decision.

`snowlark-gl` (ANGLE), `snowlark-ipc` (pipes, sections, process launch), `snowlark-media` (Media Foundation,
PlayReady, WASAPI) and the window half of `snowlark-paint` are platform halves by nature: each gets a Linux half.

`snowlark-graphics`'s AVIF decoder needs the dav1d library as on Windows (`SNOWLARK_DAV1D_DIR` naming a folder that
holds `libdav1d.a`); without it AVIF images are refused on Linux, where there is no system decoder to fall back on.

## The map

Sizes: **S** is days, **M** one to two weeks, **L** several weeks of work.

| Part | Today (crate, module) | Windows API | Linux counterpart in the established design | Rust options and what they cost | Size |
|---|---|---|---|---|---|
| Display list raster | `snowlark-paint` `raster.rs`, `effects.rs`, `svg_effects.rs`, `raster_tables.rs` | Direct2D (WIC bitmaps headless) | a 2D library with a CPU and a GPU backend (GL or Vulkan) | **Skia** (`skia-safe`: the most complete, GPU and CPU, C++ library of about 20 MB, prebuilt binaries per target); **Vello** (Rust, GPU compute, young; its CPU renderer is younger still); **tiny-skia** (Rust, CPU only, already linked through `resvg`; no GPU, slower on large areas); Cairo (C, CPU, old) | L |
| GPU tiles and canvas | `gpu.rs`, `canvas.rs`, `canvas_thread.rs` | Direct3D 11, Direct2D on DXGI surfaces | GL or Vulkan textures through the 2D library | follows the raster choice | M |
| Compositor | `compositor.rs`, `layer_animation.rs` (platform-free), `video.rs` | DirectComposition, D3D11 shared textures | the compositor draws layers with GL or Vulkan into the window's surface (EGL on Wayland or X11); video frames as dma-buf textures | `glow` or `ash` with EGL (`khronos-egl`); `wgpu` (one API over Vulkan and GL, some overhead and less control of presentation) | L |
| Text: fonts, shaping, metrics, glyph outlines | `text.rs`, `text_cache.rs`, `ink.rs`, `web_font.rs`, `font_files.rs` | DirectWrite | fontconfig for matching and fallback, FreeType for outlines and rasterization, HarfBuzz for shaping, ICU for breaks; web fonts sanitized before loading (OTS, as now) | **fontconfig** (C, on every desktop; `fontconfig` or `yeslogic-fontconfig-sys`) with **harfrust** or `rustybuzz` (HarfBuzz in Rust) and **skrifa** (outlines, metrics; `swash` for glyph rasterization); or the C FreeType and HarfBuzz; `fontdb` alone (already linked) finds fonts but has no fallback rules or aliases | L |
| Images: other formats | `image.rs` | WIC (BMP, ICO, TIFF and others) | the engine's own decoders | `image` crate's `bmp`, `ico`, `tiff` features (Rust); PNG, JPEG, GIF, WebP and AVIF are already decoded in Rust | S |
| Window, input, cursors | `window.rs`, `input.rs`, `cursors.rs`, `placement.rs`, `autoscroll_cursor.rs` | HWND, window messages, raw input | a platform window interface with Wayland and X11 halves; input from the compositor protocol (`wl_seat`, XInput2) | **direct**: `smithay-client-toolkit` (Wayland) and `x11rb` (X11): full control of frames, scale, IME, drag and drop, more code; **winit**: one crate for both, less control (IME and frame timing are coarse, no drag and drop on Wayland yet) | L |
| IME | `window.rs`, `ImeEvent` | IMM32 / TSF | `zwp_text_input_v3` on Wayland, XIM or IBus on X11 | with the toolkit above | M |
| Clipboard, drag and drop | `window.rs`, `drop_target.rs` | OLE clipboard, OLE drop target | `wl_data_device`, X11 selections and XDND | `smithay-clipboard`, `x11rb`; `arboard` for the clipboard only | M |
| Vsync, frame timing | `vsync.rs`, `ticks.rs`, `timer_resolution.rs` | DXGI `WaitForVBlank`, QPC, `timeBeginPeriod` | Wayland frame callbacks and `wp_presentation` feedback; X11 Present; `CLOCK_MONOTONIC` (no timer resolution to raise) | std `Instant`; the toolkit's frame callbacks | S |
| Display scale | `window.rs` | per-monitor DPI | `wp_fractional_scale_v1`, `Xft.dpi` | with the toolkit | S |
| Media playback | `snowlark-media` `win/player.rs`, `mse.rs`, `decode.rs`, `encode.rs`, `probe.rs`, `bytestream.rs` | Media Foundation | FFmpeg for demuxing and software decoding, VA-API for hardware decoding | **FFmpeg** (`ffmpeg-next` or own bindings; loaded from the system so its codecs are the distribution's); **GStreamer** (`gstreamer-rs`: whole pipelines, less control of timing and MSE) | L |
| Audio output | `win/wasapi.rs` | WASAPI | PulseAudio or PipeWire (ALSA beneath) | `cpal` (ALSA, PulseAudio through ALSA, PipeWire through JACK or ALSA); `libpulse-binding`; `pipewire-rs` | M |
| DRM | `win/playready.rs`, `playready_service.rs`, `protected_source.rs`, shell `cdm.rs` | PlayReady | none on Linux without a third-party CDM | none: no DRM on Linux until that is decided | — |
| WebGL | `snowlark-gl` `ffi.rs` | ANGLE on Direct3D 11 (`libEGL.dll`, `libGLESv2.dll`) | ANGLE on Vulkan or desktop GL, or the system's GL ES through EGL | the same ANGLE build for Linux (`.so`), loaded the same way | S |
| IPC: pipes, handles, sections | `snowlark-ipc` `win/pipe.rs`, `io.rs`, `handle.rs`, `section.rs` | named pipes, IOCP, `DuplicateHandle`, file mappings | Unix domain sockets (`socketpair`) with file descriptors passed by `SCM_RIGHTS`, an epoll IO thread, `memfd_create` shared memory sealed against growth | `rustix` or `nix`; `mio` for the IO loop | M |
| Process launch, lifetime | `win/launch.rs`, `processes.rs`, `cpu.rs` | `CreateProcess`, job objects | a fork server started at launch (forks renderers from one prepared image, so an updated binary on disk never mixes versions), `prctl(PR_SET_PDEATHSIG)`, cgroups | `rustix` | M |
| Sandbox | `snowlark-sandbox` (Linux only; M6 of `docs/process-isolation.md`: Windows not started) | restricted token, job, mitigations | user, PID and network namespaces plus a seccomp-bpf syscall filter on every renderer; files and fonts reach the renderer only as descriptors from the browser | `seccompiler` (Firecracker's BPF compiler), `rustix` for namespaces; the font path needs a broker | L |
| Crash dumps | `win/crash_dump.rs` | `MiniDumpWriteDump` | minidumps written by a handler process through `ptrace` | `minidump-writer` and `crash-handler` (Rust, from the Sentry/Mozilla crash tooling) | M |
| Profile folder | `snowlark-shell` `profile.rs` | `%LOCALAPPDATA%` | `$XDG_CONFIG_HOME/snowlark` for settings, `$XDG_DATA_HOME`, `$XDG_CACHE_HOME` for caches | `dirs` or a few lines of std | S |
| Password store key | `snowlark-paint` `os_crypt.rs` | DPAPI | the Secret Service over D-Bus (GNOME Keyring, KWallet); without one, no password is saved, said so in the UI | the `dbus` crate over the system's libdbus-1 (chosen) | S |
| Files written in place | shell `restore.rs`, `profile.rs` (`OpenOptionsExt`) | share modes | `rename` over the old file; `flock` | std | S |
| Open a download | shell `downloads_ui.rs` (`CommandExt`) | `ShellExecute`, Explorer | `xdg-open`, the FileManager1 D-Bus interface to show it in its folder | std `Command`; `zbus` | S |
| PDF viewer | `snowlark-paint` `pdf.rs` | `Windows.Data.Pdf` | PDFium | `pdfium-render` (PDFium as a shared library); `hayro` (Rust, young) | M |
| Updater and signing | shell `update/`, `snowlark-ipc` `win/signing.rs`, `tools/release/` | Authenticode, a zip | distribution packages (deb, rpm) from signed repositories, or Flatpak; the browser does not replace itself | packaging scripts; no in-browser updater | M |
| Native profiler | `snowlark-js` `native_profile.rs` | `SuspendThread`, `RtlVirtualUnwind`, dbghelp | a signal handler copies the stack; DWARF unwinding and ELF symbols afterwards | `framehop` (unwinder), `addr2line`, `object` | M |
| V8 | `dev.ps1`, `tools/v8-pgo/pin.txt` | a pinned `rusty_v8.lib` built with pointer compression | the same V8 version built for Linux with the same arguments | the `v8` crate's source build (`V8_FROM_SOURCE`), published and pinned beside the Windows library; no prebuilt exists for this version | M |
| The binary | `snowlark` `main.rs` | Windows subsystem plus `snowlark-cli.exe` | one ELF; no console subsystem to split | — | S |

## Interfaces each part sits behind

The engine sees a platform part through one Rust interface with a Windows and a Linux implementation chosen at
compile time (a module per platform under one name, not a `dyn` trait on hot paths: text and raster calls are hot).

| Interface | Today | Needed |
|---|---|---|
| Text engine: font lists, shaping, metrics, outlines | `TextEngine` in `snowlark-paint` `text.rs`; the text types and the run cache in `snowlark-graphics` | done: `linux/text.rs` on fontconfig and HarfBuzz |
| Raster: a display list into pixels | `raster.rs` painter over a Direct2D device context | `linux/raster.rs` has `HeadlessRenderer`'s methods and no backend yet: a painter over Skia, `HeadlessRenderer` first (headless modes and reftests) |
| Tiles and the compositor | `gpu.rs` `TileRasterizer`, `compositor.rs` `Compositor` | tiles and the compositor on Skia's CPU backend done (`linux/gpu.rs`, `linux/compositor.rs`); both over Skia's GPU backend (GL or Vulkan) |
| Window | `snowlark-paint` `window.rs` `Window`, `Event`, `WindowProxy` | started: `linux/window.rs` on Wayland (X11 desktops through XWayland) |
| Process boundary | `snowlark-ipc`'s `Link`, `Section`, `RemoteHandle`, `launch` | done: the `posix/` half under the same names |
| Media player | `snowlark-media` `win/` (`Player`, MSE) | started: `linux/` (`player.rs` on the system's FFmpeg, `pulse.rs`, `probe.rs`, `decode.rs`), MSE (`mse.rs`, `mse_player.rs`, `webm.rs`: MP4 and WebM byte streams), frames across processes; MPEG audio byte streams in MSE and hardware decoding to do |
| ANGLE | `snowlark-gl` `ffi.rs` loads two libraries by name | done: the `.so` names, a surfaceless EGL display |
| OS services | `os_crypt.rs`, shell `profile.rs`, `downloads_ui.rs` | a function each behind `cfg` |

## Stages

| Stage | What | Size | Ends with |
|---|---|---|---|
| 1 | The map, the Linux check of the platform-free crates, this plan | S | done: `tools/linux/check.ps1` green for eight crates; six of them built and tested on Linux |
| 2 | **Split `snowlark-paint`**: the platform-free modules (geometry, display list, layer animation, filters, scroll curves, colour profiles, the Rust image decoders, the text types and shape cache, a canvas's operations) into `snowlark-graphics` with its own error type; the Windows half keeps Direct2D, DirectWrite and the window. Linux halves of the text engine, the headless renderer and the GPU canvas with the same methods and nothing behind them | M | done: `snowlark-graphics`, `-paint`, `-layout` and `-render` in `check.ps1`; nothing changes on Windows (WPT gate) |
| 3 | **Headless on Linux**: V8 for Linux; the Itanium declarations in `snowlark-js`; the Linux text engine (fontconfig, FreeType, HarfBuzz); Skia behind `HeadlessRenderer`; WIC formats in Rust. `--eval`, `--render`, `--wpt` and reftests run on Linux | L | WPT on Linux within a known distance of the Windows counts, read per area. Done so far: V8 for Linux and the Itanium declarations (`snowlark-js` and `snowlark-bindings` tested on Linux), the text engine, Skia behind `HeadlessRenderer` (`snowlark-render`'s tests pass on Linux but its GPU canvas ones) |
| 4 | **Processes**: the `posix/` half of `snowlark-ipc` (sockets, descriptor passing, memfd sections, launch, a fork server), crash dumps | M | the renderer process model on Linux; IPC tests green there. Done so far: the `posix/` half of `snowlark-ipc` and crash dumps (no fork server yet), its tests and `snowlark-tab`'s renderer process tests green on Linux |
| 5 | **The window**: Wayland (X11 desktops through XWayland), input and IME, clipboard, drag and drop, cursors, display scale, frame timing; GPU tiles and the compositor on Skia's GPU backend | L | a usable window on a Linux desktop. Done so far: tiles and the compositor on the CPU, the Wayland window (input, keys, integer scale, CPU pixels, frame callbacks, moves and resizes from its own frame, the clipboard, cursors, several windows), `snowlark-tab` and the browser window (`snowlark-shell`) on Linux |
| 6 | **WebGL** on ANGLE for Linux | S | done: the WebGL conformance areas as on Windows (WPT `webgl/` 4249 subtests on both) |
| 7 | **Media**: playback and MSE on FFmpeg, audio output; hardware decoding later | L | `<video>`, `<audio>`, MSE sites play |
| 8 | **Sandbox**: namespaces and seccomp-bpf for renderers, a font broker | L | a renderer that cannot open a file or a socket. Done so far: `snowlark-sandbox` (user and network namespaces from the launcher, the renderer's seccomp-bpf filter after its warm-up; `docs/process-isolation.md` §7), fonts from files mapped before it, media sound played by the browser, WebGL in the GPU process (renderers open no graphics device), the GPU process in namespaces too and under the same filter once WebGL's device is open and has drawn once (no shader cache on disk there); on by default (`SNOWLARK_SANDBOX=0`: off) |
| 9 | **OS integration and distribution**: profile folders, the password store's key, PDF, opening downloads, packages and their signing | M | a package a user can install. Done so far: profile folder, opening downloads, the preview `.tar.gz` (`tools/release/package.sh`) |

Stages 2 and 3 need no window; stage 3 builds on the painting backend and the text stack decided below. Stages 4
and 5 can go side by side; 6 follows 5. The sandbox (8) comes
before Linux builds are offered to users, as on Windows.

## Decisions

1. **Painting: Skia on Linux** (through the `skia-safe` bindings). The web's painting model (filters, blend modes,
   paths, GPU raster) is what Skia was built for; Vello is not complete enough for a browser yet, and tiny-skia
   draws on the CPU only. **Windows stays on Direct2D** behind the same interface; moving Windows to Skia is a
   later decision, made with measurements.
2. **Text: fontconfig, FreeType and HarfBuzz** (the C libraries). Font matching, fallback and shaping must match
   what pages expect across scripts and OpenType features, and these are the proven libraries for it; Skia
   already uses FreeType. The text engine itself needs only fontconfig and HarfBuzz (HarfBuzz reads metrics and
   outlines from the font's own tables); FreeType draws the glyphs, under Skia.
3. **Window: Wayland directly** (`smithay-client-toolkit` or an equivalent), not winit: a browser needs IME, the
   clipboard, drag and drop, popups and fractional scaling under its own control. X11 desktops run it through
   XWayland at first; a native X11 half only if measurements show it is needed.
4. **Media: FFmpeg** from the system's libraries (linked dynamically), with VA-API for hardware decoding later.
   Snowlark ships no codecs of its own on Linux.
5. **Test machine: WSL with Ubuntu** for stages 2 to 4 and the first window (WSLg is a Wayland compositor).
   Performance and real-desktop checks need a Linux machine or a virtual machine with its own GPU.
6. **Packaging: a `.tar.gz` preview first** (unpack and run, with the same signed update check as the Windows
   zip), Flatpak after it, distribution packages (deb, rpm) later.
7. **DRM on Linux: none** for now.
8. **D-Bus through the system's libdbus-1** (the `dbus` crate), for the desktop portal and the Secret Service:
   every Linux desktop has it, and it is what other browsers link. A password store with no Secret Service saves no
   passwords (and says why) rather than keep its key where any program of the user could read it.

Each new large dependency these bring (Skia, FreeType, HarfBuzz, fontconfig, FFmpeg) is added in the stage that
needs it.
