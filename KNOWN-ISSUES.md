# Known issues

These are the known open problems in Snowlark, grouped by area. Some entries are partly fixed: the bullet describes
what is still wrong. Please report new problems on the issue tracker at
https://github.com/snowlark-browser/snowlark/issues. The reference number at the end of each bullet is stable; it is not an issue number on the tracker.

## Layout

- **Flexbox gaps.** A column flex item with an explicit height and `min-height: auto` does not shrink to its automatic
  minimum when the items overflow (in the vendored flex algorithm). `flex-wrap: balance` and `flex-line-count` are
  not implemented. (ref 42)
- **Flex items with `aspect-ratio`.** A `max-height` narrows an item's width through its ratio where it should not
  (ref 792), and a stretched item's automatic minimum width does not follow the height it is stretched to (ref 793).
- **Pages that time out or never finish their content.** Some sites' bot checks stop at a challenge page (ref 776),
  and some reveals never happen: a background
  video that a lazily loaded player draws into a WebGL canvas, an animated hero that stays hidden (ref 778), and
  tiles and sections a page's script keeps at opacity 0 (ref 779).
- A point over an `svg` with `pointer-events: none` but none of its shapes still targets the `svg` instead of what
  is beneath it (ref 839).
- Dragging a selection beside an inline `svg` heading extends it to the next line's text (ref 840).
- **Grid lanes.** `display: grid-lanes` lays out, but dense packing, stacking-axis self-alignment, breaking across
  columns or pages, gap decorations and `grid-lanes-direction` are missing, and a subgrid nested in an auto-placed
  subgrid is measured before its rows are known. (ref 42)
- **Grid gaps.** Subgrids in another writing mode or direction than their parent are laid out as ordinary grids, a
  subgrid's items share baselines only within it, and its `repeat(auto-fill, ...)` line names are taken once. Baseline
  alignment does not add to a grid's intrinsic size. (ref 42)
- Grid items do not always share baselines where a baseline group overflows its track or holds flex containers. (ref 85)
- **Writing modes.** Vertical modes work in block, inline, float, table, flex, grid and positioned layout, but several
  pieces are missing: ideographic baseline metrics (`text-box-edge`), `text-group-align`, `chws`/`halt` in vertical
  runs, emphasis marks, collapsed borders in right-to-left tables, `:dir()` after an ancestor's `dir` changes, and native form-control
  looks under vertical `appearance: none`. (ref 37)
- **Positioned layout.** Missing: bidi reordering of absolutely positioned
  placeholders, single-axis scroll containers (`overflow-x` and `overflow-y` computed to different values),
  sticky positioning inside a split inline, and 3D transforms in client rects. A sticky box with room to move inside
  another sticky box is painted again at each scroll position instead of being moved by the compositor, as is fixed
  or sticky content inside a sticky box's opacity or clip, and a sticky box with a backdrop filter inside a rounded
  clip. (ref 48, 645, 1117)
- **Multi-column layout.** Columns, balancing, spanners, column rules, intrinsic sizes, `break-*` properties, orphans
  and widows work. Open: a spanner inside a nested multi-column container, `display: flow-root` blocks (and other blocks with a formatting context of
  their own, such as `align-content: center` ones) breaking across columns (they stay whole), and tables with collapsed borders across columns. (ref 217)
- **Tables.** Missing: `baseline-table` handling, merged colspan tracks in auto tables, percentage handling in quirks
  mode and fixed-layout min/max cases, percentage heights of cell content against the final row height, and some
  collapsed-border painting order. (ref 68)
- **Scroll containers.** Elements use overlay scroll bars, so `scrollbar-gutter` reserves nothing. Also open:
  `text-overflow` while scrolled and in form controls, scroll markers and buttons, and `scrollParent` (it is null).
  (ref 50)
- **`content-visibility`.** `content-visibility: hidden` and `<details>` work, but `content-visibility: auto` is not
  implemented, skipped content is still laid out eagerly, and find-in-page and `hidden=until-found` do not reveal
  closed content. (ref 106)
- **Inline-level and block-in-inline details.** `ruby`, `initial-letter` and `hanging-punctuation` are not
  implemented. A right-to-left word whose first letter is styled by `::first-letter` is shaped in two pieces, so
  Arabic loses its joining form there (ref 876). `alignment-baseline` and `dominant-baseline` values beyond what
  `vertical-align` offers are open. (ref 36)
- **Buttons.** `ruby-*` and `run-in` displays are not parsed. (ref 216)
- **Geometry under transforms.** For Intersection Observer, a frame's container is placed by its untransformed content
  box. (ref 99)
- **Geometry reads near split inlines.** An inline box split around a block still walks the tree on geometry reads,
  which costs time on large pages. (ref 97)
- **Block details.** `align-content` on block containers that are not independent formatting contexts is not applied,
  and hit testing treats rounded clips as rectangles. (ref 41)

## CSS and style

- **`calc-size()`.** A keyword basis in `flex-basis` sizes the item by the keyword alone, intrinsic size
  contributions (a shrink-to-fit parent) ignore the calculation, and the Typed OM does not reify it. (ref 901)
- **CSS Shapes.** Lines wrap around `shape-outside` shapes, images and gradients, but text beside a rounded shape
  can end at a fraction of a pixel and leave a hairline gap, and a `path()` in `shape-outside` reads back with
  relative commands where other browsers make them absolute. (ref 760)
- **CSS Typed OM, the rest.** The style property maps and `CSSStyleValue` objects work, but properties the style
  system does not have yet (`text-emphasis-color`, `counter-set`, `page` and a few more) are not
  in the maps, a percentage `opacity` reads back as a number, `step-start` as `steps(1, start)`, and a
  computed `column-rule-width` as a length instead of a `CSSStyleValue`. (ref 754)
- **Anchor positioning and scrolling.** An anchored box follows its anchor as the containers between them scroll,
  but not yet when the anchor is in or under a sticky box or is itself an anchored box, and not in every case
  where scrolling switches it to another position option; scrolling to an anchored fixed box and the scrollable
  containing block of a box in a scroll container are not done. (ref 756)
- **Anchor positioning, the rest.** `position-visibility` parses but hides nothing; `anchor-scope` does not
  apply on `display: contents` elements or across shadow trees; `@position-try` rules in shadow trees are not
  found. (ref 757)
- **Custom scroll bars.** `::-webkit-scrollbar` and its thumb and track style a box's scroll bars (hidden, thinner,
  colored) and take layout space beside the content, and `:horizontal`/`:vertical` style each bar, but their
  `:hover` and `:active` rules do not apply and the buttons and track pieces are not drawn. The spin, search,
  slider and date parts of form controls parse but style nothing. (ref 627)
- **Scroll anchoring, the rest.** The page and the scrollable boxes in it keep what the reader sees in place
  when content above it grows or shrinks, with a focused editable element preferred as the anchor. Not yet:
  the find-in-page match as the preferred anchor, restoring the anchor on back/forward and fragment
  navigation, a page whose scrolling starts at the right or bottom edge (right-to-left or `vertical-rl`
  documents), and an absolutely positioned box whose containing block is outside the scrollable box.
  (ref 622)
- **Wheel scrolling.** A high-resolution or free-spinning wheel, and a touchpad, scroll by each step they send,
  without the smooth animation a standard wheel's notches have. (ref 686)
- **Scroll-driven animations.** CSS animations follow `animation-timeline` (`scroll()`, `view()`, named
  timelines) and `animation-range`, and script animations follow `ScrollTimeline` and `ViewTimeline`; script
  animations cannot set a range yet (`rangeStart`/`rangeEnd`), and keyframes cannot name a timeline range
  (`entry 10%`). (ref 1074)
- **Scroll snap.** Script scrolls, mouse wheel notches and the arrow and page keys come to rest on snap positions.
  Not done: a touchpad's scrolls and autoscroll do not snap when they end, Home, End and the scroll bar do not
  snap, a container does not snap again after its layout changes, and the Level 2 snap events are missing.
  (ref 640)
- **Filters.** `filter` functions and `backdrop-filter` work. Not done: `filter: url()` pointing to an external SVG
  document, `linearRGB` interpolation in SVG filters, `filter` on the root element, `will-change: filter` as a
  compositing reason, and running filter animations on the compositor. (ref 40)
- **Backgrounds and borders.** Open: `background-clip: border-area`, `text` layers drawn above the box's other
  layers whatever their order and not on the root's canvas, border images from SVGs without a natural
  size, box-shadow and background slicing across fragments, backgrounds on `::first-line`, and
  gradient interpolation color spaces for some cases. (ref 35)
- **CSS images.** Open: `object`/`embed` showing an SVG document under `object-fit`, `image-resolution`,
  `object-fit: contain scale-down`, `image()` orientation tags, and `conic-gradient` stops that mix angles and
  percentages inside `calc()`. (ref 69)
- **Fonts.** Several `@font-face` faces that name the same font URL fetch it once each rather than sharing one
  fetch, so their fonts can come later than they should. Request modifiers on a `src` URL are not parsed. (ref 68)
- **`font-size-adjust` details.** `font-size-adjust: ic-height` sizes every fallback face as 1em tall, and a few
  cases (length units, `0` with `line-height: normal`) differ. (ref 1078)
- **Animations.** A CSS transition whose effect script replaced or cleared, or which script canceled and
  re-used, does not always show or reverse as it should, and clearing its timeline gives a wrong
  `transitioncancel` time. Script animations on pseudo-elements other than `::before` and `::after` apply
  nothing. (ref 115, 33)
- **Transitions under a transitioning parent.** An element that inherits a value its parent is transitioning
  transitions toward the parent's current, intermediate value instead of its new one, and so does an entry
  transition (`@starting-style`) inside a transitioning parent. (ref 1077)
- **Highlight pseudo-elements.** A `text-decoration` declared on `::selection` is not painted, and a selected
  image or other replaced element that is positioned gets no highlight.
  `::highlight()` and `::search-text` are not parsed. (ref 502)
- **`clip-path`.** `margin-box` takes percentage and `auto` margins wrongly; `url()` does not clip a pseudo-element,
  ignores a `clip-path` on a shape inside a `<clipPath>`, and names nothing in another document. (ref 63)
- **Masks.** A `mask-image` on SVG shapes ignores its position, size, repeat and boxes; `url(#id)` to a `<mask>`
  covers the border box only and names nothing in another document; `-webkit-mask-clip: text` and `mask-border`
  are not supported. (ref 1015)
- **Backdrop filter over scrolling content.** Content that scrolls over a fixed layer does not blur that layer with its
  `backdrop-filter`, because the filter only sees its own raster piece. (ref 495)
- **CSS Scoping details.** Tree-scoped `@font-face` and `@keyframes` names in shadow trees,
  `@import` through `insertRule()`, a `<style>`'s `error` event, and the `CSSScopeRule` interface are not
  implemented. (ref 45)



## Painting and compositing

- **System-font text is not byte-stable between runs.** The same frames can differ by a few bytes from one run to the
  next. The cause is not established. (ref 87)
- **Canvas 2D.** `ctx.filter` applies filter functions, but a `url()` to an SVG `<filter>` filters nothing and
  a length in `em` is refused. (ref 499) Text drawn on an `OffscreenCanvas`
  inside a worker does not appear, and `getContext('bitmaprenderer')` is not supported. (ref 735)
- **Canvas animations can show every other frame.** When a page's frames take longer than one refresh of the
  display, or its canvas takes long to draw, the window shows only about half of the frames a 2D canvas draws.
  (ref 1007)
- **Radial gradients on a 2D canvas are slow.** Each fill with a radial gradient costs about 5 ms, whatever its
  size, so a few per frame are enough to slow an animation. (ref 1008)
- **Large animated SVG scenes with blend modes cost a lot per frame.** Each element with `mix-blend-mode` paints
  what is under it again on every frame it changes; a full-size scene with blurred images under several of them
  takes about 19 ms per frame. (ref 1172)
- **Pixel snapping inside transforms.** Box edges inside a scale or rotate transform are not snapped to device pixels.
  (ref 34)
- **Unpainted areas while scrolling fast.** A page whose main thread is busy can show its background where the view
  outruns the painted band. (ref 52)
- **Autoscroll cursor.** With middle-button autoscroll, circling the origin marker quickly makes the cursor icon draw
  wrongly. (ref 88)

## Text and fonts

- **Ideographic baselines.** OpenType `BASE` tables are not read, which affects `text-box-trim` with ideographic edges
  and vertical text metrics. (ref 37)
- **Variable fonts with `avar` version 2.** Their axes are mapped as `avar` version 1 describes, so text in them is
  drawn with the wrong shapes away from the default instance. (ref 963)
- **Web fonts on Linux.** A variable web font is used as its nearest named instance (no `opsz`, in-between weights or
  `font-variation-settings`), `font-synthesis` has no effect, `src: local()` names a family rather than one face, and
  `size-adjust`, the metric overrides and `unicode-range` are ignored. (ref 964)
- **Text emphasis marks.** `text-emphasis` and its longhands (and their `-webkit-` names) are not supported: no
  emphasis marks are drawn. (ref 971)
- **Text in a `textarea`.** A textarea lays its text out by its own simple rules: `text-align`, `white-space`
  (spaces hanging at line ends, `break-spaces`) and `word-break` have no effect inside it. (ref 1108)
- **Synthesized subscripts and superscripts.** `font-variant-position: sub | super` turns on the font's `subs` /
  `sups` glyphs only; where the font has none, the text is drawn at its normal size and position. (ref 1120)
- **Text widths in a few system fonts.** Synthesized bold of SimSun and MS PGothic is not widened, right-to-left text
  in synthesized bold is set slightly wide, and Cambria Math (the `math` generic) differs in width. (ref 1121)

## DOM and HTML

- **Selection across shadow trees.** A selection cannot keep its two ends in different trees, so dragging across a
  shadow boundary and `getComposedRanges()` crossing ranges do not work as in other browsers. (ref 62)
- **Google's sign-in button.** The "Continue with Google" button that Google's sign-in script builds can stay empty
  (seen on reddit). (ref 46)
- **Permissions Policy header.** The `Permissions-Policy` response header is not applied (an iframe's `allow`
  attribute is), and there is no `autoplay` policy feature. (ref 888)
- **Preloads from `Link:` headers.** A header's `imagesrcset`/`imagesizes` are ignored, a header's
  `modulepreload` in a frame is not used, and `Link:` headers on subresource responses are not processed. (ref 1098)
- **Broken images.** An image shown as its alt text has no broken-image icon beside the text. (ref 1080)
- **A tab crash on bing.com.** The tab has been seen to stop on a stale node reference while bing.com loads in the
  window; the cause is not known yet. (ref 1118)

## Scripting and bindings

- A `File` made without a `lastModified` (as `FormData` makes from a `Blob`) can carry a time a millisecond after
  what `Date.now()` returns right after it. (ref 920)
- A `fetch()` or XMLHttpRequest whose header value holds a control byte (other than tab) fails instead of sending it.
  (ref 902)
- **Service workers.** A page can register a service worker, which installs, activates, claims its clients and
  imports scripts (classic and module), but it does not intercept the fetches of the pages it controls yet, and
  `postMessage` to and from it, `clients.matchAll()` and `clients.get()`, and `InstallEvent.addRoutes()` are
  missing. The Cache API (`caches`) works in windows and workers, but its storage is per origin (not
  partitioned by the top-level site), it does not count towards `navigator.storage.estimate()`, and a cache name with
  an unpaired surrogate is stored with U+FFFD. (ref 770)
- **Cross-origin objects.** `[[SetPrototypeOf]]` and `[[PreventExtensions]]` on a cross-origin object throw a
  `SecurityError` instead of returning false. A receiver that is not the object itself is not detected for
  `CrossOriginGet`/`Set`. Same-origin `Location` is an ordinary object (it lacks the specified default properties),
  `<iframe csp>` is not implemented, and the `Origin` interface is missing. On
  non-Windows-x64 targets V8's token check refuses all cross-origin access. (ref 77)
- **Cross-origin review findings.** Two documents at the same `file:` URL compare as same origin, an `about:` document
  with no browsing context takes the top-level document's origin, and callbacks other than event listeners (timers,
  observers, animation frames) do not check that their document is still fully active. (ref 78)
- **Credential Management and Battery details.** Early rejections in Credential Management run in the queued task,
  `getBattery()` creates a fresh rejected promise per call in a cross-origin frame, `parse*OptionsFromJSON` rejects with
  the wrong error, and a truncated body over TLS has no test. (ref 83)
- **Missing or partial APIs.** `LargestContentfulPaint`, `performance.eventCounts` and Trusted Types on the
  attribute-node paths are not implemented. Frames share the top-level document's time origin. (ref 33)
- **XPath resolvers from another realm.** When a namespace resolver made in another frame is not callable, the
  `TypeError` is created and reported in the calling frame instead of the resolver's. (ref 661)
- **WebGL without video textures or a few extensions; no WebGPU.**
  `getContext('webgl')` and `getContext('webgl2')` give WebGL 1 and WebGL 2 contexts (`docs/webgl.md`), also on
  an `OffscreenCanvas` and in a worker, with the registry's extensions the graphics stack supports, but not yet
  EXT_disjoint_timer_query or WEBGL_debug_shaders; textures do not load from video, and
  `navigator.gpu` is absent. WebGL 2 does not yet upload compressed textures from a pixel unpack buffer, an
  image source into more than one layer of a 3D texture, or a sub-rectangle of an image source
  (`UNPACK_ROW_LENGTH`, `UNPACK_SKIP_*`). WebGL objects are freed only with the page. (ref 117, 700,
  732, 734)
- **IndexedDB.** Names with lone surrogates are not supported, there is no storage partitioning by top-level site,
  no quota and no `close` event, a database's contents are read into memory on first use, and transactions,
  connections and cursors are not garbage collected. (ref 49)
- **WebAssembly modules through message ports.** A `WebAssembly.Module` crosses to a worker or a same-site window
  with `postMessage`, but not through a `MessagePort` or a `BroadcastChannel` (a `DataCloneError`), and a
  `WebAssembly.Memory` or `Module` in a transfer list does not throw a `DataCloneError`. (ref 752)
- **Web Audio: no AudioWorklet or media element sources.** `audioWorklet` and `createMediaElementSource()` are
  missing, so games and players that feed their own sound into Web Audio through an AudioWorklet (newer Emscripten
  builds) or route a media element through it stop with a `TypeError` while starting. `createScriptProcessor()`,
  which older Emscripten builds use, works. (ref 1061)
- **Web Audio output device change.** An `AudioContext` stops with an `error` event when the default output device
  changes or is removed, instead of moving to the new device. (ref 125)

- **Web Cryptography's newer algorithms, the rest.** AES-OCB, ChaCha20-Poly1305, the SHA-3 family, ML-KEM,
  MLKEM768-X25519, ML-DSA, KMAC and Argon2 work, with `encapsulateKey`, `encapsulateBits`, `decapsulateKey` and
  `decapsulateBits`. The hybrid KEMs MLKEM768-P256 and MLKEM1024-P384 are not there yet (refused with a
  NotSupportedError). AES-OCB takes initialization vectors of 6 to 15 bytes; Argon2 takes at most 1 GiB of memory.
  (ref 762)
- **Web Locks.** A worker's locks are not released when the page that started it goes, and a lock name with
  an unpaired surrogate comes back changed. (ref 1091)
- **Media Session, ReportingObserver.** The APIs exist but nothing is behind them in the browser: no media key
  or control calls a Media Session handler, and only Content Security Policy violations are reported to a
  `ReportingObserver`. (ref 1087)
- **Geolocation.** A worker's `navigator.permissions.query()` for "geolocation" says "denied";
  `PositionOptions.accuracyMode` is not supported; on Linux there is no location service, so every request fails
  with `POSITION_UNAVAILABLE`. (ref 1094)

## SVG

- **SVG images.** `#svgView` and `#xywh` fragments on SVG images are not implemented. (ref 67)
- **Inline SVG painting.** Inline SVG is drawn as paint operations; what those do not cover yet (`foreignObject`,
  `vector-effect`, markers, stroked text, `mix-blend-mode: plus-lighter`, `zoom`, a `use` of another document)
  makes the whole `svg` fall back to a slower path that draws it in software. That path does not support
  `foreignObject`, `vector-effect`, text beyond what the rasterizer supports (`inline-size`, `shape-inside`,
  `textLength` on lists), percentage dashes and `context-fill` corners. (ref 67)
- **Blend modes.** `mix-blend-mode: plus-lighter` is drawn as `normal`. `isolation: isolate` groups blending only
  in SVG: on a box, a blend reads up to the nearest element with an opacity, filter, mask, clip path or blend
  mode of its own, and only those isolate it.
- **Patterns inside patterns.** An inline `svg` whose `<pattern>` tile itself uses a pattern is rasterized whole
  again each time it changes, on the page's thread: a large one that animates every frame slows the page.
- **SVG DOM details.** `:target` inside a resource document, SMIL animation of `d` where path arithmetic differs,
  focus inside hidden SVG containers, `getScreenCTM()` through CSS transforms of HTML ancestors,
  `attributeStyleMap` on SVG elements, and listeners added to an original that should reach its `<use>` instances are
  open. (ref 67)
- **Motion path.** `corner-shape` on the `<coord-box>` path and `rect()` radii in `offset-path` are not supported, and
  a containing block is known only for boxes laid out by a block, flex or grid parent. (ref 43)

## Media

- **DRM.** Encrypted Media Extensions offer Clear Key and, in the window on Windows 10 2004 or later with hardware
  DRM, PlayReady (`com.microsoft.playready.recommendation.3000`, or the name without `.3000` with robustness
  `"3000"`); Widevine is not offered, so services that need it cannot play. Netflix asks for Widevine only and shows
  error D7701-1003. Protected video does not play: PlayReady is offered (through Media Source Extensions only, with
  temporary sessions only), but its picture stays black. Clear Key decrypts `cenc` and `cbcs` MP4 through Media Source
  Extensions only (not a `src` file or WebM). (ref 548)
- **Spotify does not play.** Its web player asks only for Widevine's robustness levels, which PlayReady does not
  recognize, so its player reports that no key system is supported. With the Default user agent Spotify also serves
  its phone layout; the Chrome preset gets the desktop player, which then shows "Playback of protected content is not
  enabled". Answering PlayReady for those levels does not help: Spotify's licence service gives no PlayReady licence
  for its music. (ref 665, 666)
- **HBO Max reads the browser from its user agent string.** It offers PlayReady only to a browser it reads as Edge,
  so with the Default user agent its domains get the Edge preset's string (`EDGE_SITES` in
  `crates/snowlark-net/src/ua.rs`). HBO Max keeps the browser it read in the page's local storage for up to 7 days:
  after an earlier visit with another string, run `localStorage.removeItem('clientInformation')` in the devtools
  Console on play.hbomax.com, or wait. A user agent chosen in Settings is sent as chosen. (ref 580)
- **HBO Max shows no frames.** Its protected playback gets a licence and starts, but no video frame is shown: the page
  stays black with a spinner. Protected playback whose audio is still streaming does not start: the media engine
  takes every encrypted audio sample it is given and waits for more (it starts once the audio stream has ended, or
  without an audio track). This happens at the hardware security level (SL3000) only. There the protected pipeline
  runs in the browser's process, and the system's audio decrypter passes on mostly zeroed buffers instead of clear
  audio, so the decoder has nothing to decode. The same content plays with sound at SL2000. The audio key's licence
  asks for SL2000 or lower in both the HBO Max and the reference streams. Microsoft Edge on the same system plays
  the reference stream at SL3000 with no audio as well, so this is the platform's hardware audio decryption; the engine
  keeps offering SL3000. Fixed on the way: playback
  that starts after the first frame was shown, and a seek in an ended `MediaSource`. (ref 597)
- **`changeType()` to a different decoder.** Media Source Extensions `changeType()` cannot switch a set-up
  `SourceBuffer` to a stream that needs another decoder. Dolby AC-3 and E-AC-3 are not offered through MSE for that
  reason. (ref 150)
- **Intermittent downgrade at stream start.** On some YouTube 4K runs the first format picked is 720p and stays there.
  (ref 146)
- **YouTube attestation.** On some runs YouTube stops serving media after about a minute because its player attestation
  does not complete. The cause has not been found. (ref 72)
- **YouTube load time.** Watch pages load slower than they could, mostly in script before `DOMContentLoaded`.
  The first `isTypeSupported()` call still starts Media Foundation and one VP9 decoder, and VP9 profiles 1 and 3
  and 12-bit VP9 are reported as unsupported. (ref 98)
- **Slow main script on return visits.** From the third visit on, YouTube's main script runs slowly because cached code
  still takes a path that recollects source positions. (ref 220)
- **Caption details.** Captions are drawn over the video and styled by the page's `::cue` rules and the subtitle
  file's own style blocks, but some cue text sits one pixel row off, some cue styles (outlines, text decoration,
  text shadow, white space) are not applied as they should be, and cues from several tracks can overlap.
  (ref 1112, 1113, 1114, 1115)
- **Media pseudo-classes.** `:playing`, `:paused`, `:muted` and the other media state pseudo-classes do not parse, so
  a rule that names one is dropped; page rules for the `::-webkit-media-controls` parts do nothing. (ref 1085)
- **Long lines in some text areas.** Text typed into some text areas (GitHub's comment box) runs off the
  right edge instead of wrapping. (ref 723)

## Editing and input

- **Pointer and focus path.** Touch and pen input are not implemented. Autofocus, `inert` on non-HTML elements and in
  iframes, and `:focus-visible` after a click are partly missing, and `elementsFromPoint()` does not list the HTML
  content of an SVG `foreignObject`. (ref 126)
- **Wheel scrolling picks its box by geometry.** The box a wheel turn scrolls is the smallest scroll container
  under the pointer, not the nearest scrollable ancestor of the element hit there: a scroller with
  `pointer-events: none`, or one covered by another element, still scrolls. (ref 979)
- **3D transforms.** Planes that intersect are not split (they are ordered by the depth of their centres); 3D
  animations and client rects are flattened, and so is all 3D drawing on Linux. (ref 980)
- **Hover after a layout change.** When content moves under a pointer that stays still, the new element's
  `mouseover` comes before its `:hover` style applies. (ref 981)

## Browser UI

- **Scroll bar details.** A classic scroll bar is drawn for the page, but frames keep overlay bars (none drawn) and
  `scrollbar-gutter` is not implemented. (ref 8)
- **Downloads.** The toolbar's downloads button opens the downloads page; it has no bubble listing the recent
  downloads. A download cannot be paused or resumed (Retry starts it again), and files are not checked for danger
  before they are saved. (ref 542)
- **Incognito windows are not finished.** They keep nothing on disk, but open the settings, history and bookmark
  pages in themselves rather than in a regular window, and lose bookmarks added in them when they close. (ref 540)
- Selected text in a page cannot be dragged, within the page or out of it (ref 933).
- **Certificate viewer.** It shows the certificates the server sent, without the root certificate the system's
  store supplied; a certificate cannot be exported, and a certificate error page cannot show the refused
  certificate. (ref 845)
- **The Windows renderer sandbox is not yet at its strictest.** Media playback needs a weaker token than the rest of
  the renderer, so a sandboxed renderer can still read the user's files outside the profile that low-integrity
  processes may read and the user's registry hive (ref 1165), and it can still open sockets (ref 1166). The GPU
  process has no token sandbox yet.
- **A file input opens no file picker.** Files reach an upload form only by dropping them on the page. (ref 1170)
- **A link's `download` attribute is ignored:** the link is followed, and its file saved under the server's name
  only when it would not be shown. (ref 1171)

## Tooling

- **Debug-build test timeouts.** The IndexedDB test `finished_requests_are_collected` times out in a debug build, and the
  deep-tree test `a_deep_tree_overflows_one_renderer_only` returns early in debug builds because the debug renderer is
  too slow to crash. The Media Source test `an_append_ends_once_however_the_media_side_reports_it` fails in a debug
  build (its `update` and `updateend` events arrive after the check) and passes in optimised builds. (ref 56, 91, 560)
- **Other test-suite problems.** Debug-profile tests overflow their stack in `snowlark-ipc` and `snowlark-js` (ref 562);
  `snowlark-page`'s integration tests can exit with code 2170 after all of them pass (ref 572), and now and then
  stop with an access violation (ref 707), and their `discarded_frames` tests can fail when two copies run at
  once (ref 750), as can timing tests of audio and media on a heavily loaded machine (ref 751); the WPT files
  `navigation-timing/test-document-open.html` and `fetch/api/abort/general.any.html` vary from run to run
  (ref 60, 563); a headless
  Speedometer run rarely stalls at the start of a suite (ref 305); and `tools/speedometer/quick_ab.py` can read one arm slower than the other for the same binary when the arms share a core (ref 509).
- **A hang at exit.** A headless process was once seen to finish its work and then never exit, its last thread
  spinning in a heap allocation while the graphics library unloaded. Headless and child processes no longer run
  that unload code; the browser window's own process still does. (ref 923)
- **Layout comparison with a reference browser.** `tools/layout-diff` counts a box whose own text takes another
  number of lines as a text width difference. (ref 1125)
- **Animated images in reftest captures.** A reftest capture shows an animated image's first frame even when the page
  waits for later ones (WPT `avif/animated-avif-timeout.html`). (ref 747)
