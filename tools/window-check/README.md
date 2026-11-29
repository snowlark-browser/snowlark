# Window frame check

WPT and the reftests run headless, so they never see the window's way to the screen: the tab's
paint, the raster of tiles, the compositor and the presentation. This check does. It opens a few
animated pages in the real window and reads back from the screen which of the page's frames
are shown.

```powershell
python tools/window-check/run.py
```
```powershell
python tools/window-check/run.py --snowlark <snowlark-cli.exe> --pages canvas,webgl --secs 10 --json out.json
```

Each page draws a **frame code**: two rows of 18 cells, 8 CSS px each (`pages/code.js`). Row one is
a magenta marker, the 16 bits of the frame's number (white 1, black 0) and a magenta marker. Row two
is a yellow marker, the same bits inverted, and a yellow marker. A grab counts only when row two is
row one inverted. A picture that something else drew over is therefore never read as a number.

| Page | What moves | The number in the code |
| --- | --- | --- |
| `canvas` | two 2D canvases at twice the CSS resolution, redrawn every animation frame (`?canvases=`, `?shapes=`, `?gradients=1`, `?scale=`; `--canvas` passes the query) | the animation frame's count, drawn into the first canvas |
| `css` | a transform animation (`steps(180)` over 2 s) and an opacity animation (`steps(45)` over 1 s), both on the compositor | the step of the transform; the opacity step is read from the box's grey level |
| `scroll` | the page, scrolled by script one 16 px band per animation frame under a `position: fixed` header | each band's own index, read just below the header; the header must be there in every grab |
| `video` | `/media/counting.mp4` from the WPT checkout, looping | none: a still code marks the place, and each new picture in the video's box counts |
| `webgl` | a WebGL canvas cleared to a new colour every animation frame | the animation frame's count, drawn with scissored clears |

For each page, the check opens a fresh window with a profile of its own and waits `--settle`
seconds. It then finds the code on the screen and grabs that small rectangle as fast as the desktop
composes, about once per refresh. For each page it reports:

- the frames the page drew (how far the code advanced) and how many the screen showed;
- frames skipped (drawn, never shown) and backward steps;
- the longest time one frame stayed on the screen;
- the engine's own count over the same time: compositor presents and the longest interval between
  them (`SNOWLARK_GPU_STATS`), and tab rasters (`SNOWLARK_TAB_STATS`);
- for the video, the page's counters from its title: frames told to `requestVideoFrameCallback`,
  decoded and dropped.

A page fails when it shows less than `--min-shown` (0.9) of the frames it drew, or holds one frame
longer than `--max-stall-ms` (100). The run exits 1 when any page fails.

The window opens at `SNOWLARK_TEST_WINDOW_POS` with `SNOWLARK_NO_ACTIVATE=1`, so it never takes the
foreground. Set that position to a monitor you are not working on: the check reads the screen, so
the window must stay uncovered where the code is. A covered page is reported as not measured. If the
window takes the foreground anyway, the check stops. `--model tab|single` picks the process model,
`--env NAME=VALUE` passes a setting to the browser, `--keep-stderr <dir>` keeps each page's stderr
with arrival times, and `--shots <dir>` saves a picture of each window as the check found its code.

The grab rate limits what the check can see. Grabs are paced by the desktop's composition, so on a
display of N Hz a frame shown for a single refresh can fall between two grabs. Read "shown" as a
lower bound when a page draws at the full refresh rate. Compare builds on the same machine and
monitor.
