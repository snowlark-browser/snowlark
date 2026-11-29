#!/usr/bin/env python3
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.

"""Frames drawn against frames on the screen, in the real window.

    python tools/window-check/run.py [--snowlark <snowlark-cli.exe>] [--pages canvas,css,...] [--secs 6]

WPT and the reftests run headless, so nothing else checks the window's way to the screen: the tab's
paint, the raster of tiles, the compositor and the presentation. Each page in `pages/` animates one
way (2D canvas, compositor transform and opacity animations, a script scroll under a fixed header, a
video, WebGL) and draws a frame code, the number of the frame it drew, as black and white cells (see
`pages/code.js`). The check opens each page in a fresh window, reads the code back from the screen
about once per desktop frame for `--secs` seconds, and reports per page the frames the page drew, the
frames the screen showed, the longest time the screen held one frame, and what the engine's own
statistics (`SNOWLARK_GPU_STATS`, `SNOWLARK_TAB_STATS`) counted in the same time: presented frames,
the longest present interval and tab rasters. It exits 1 when a page shows fewer than `--min-shown`
of its frames or holds one longer than `--max-stall-ms`.

The window opens at `SNOWLARK_TEST_WINDOW_POS` (a monitor you are not working on) with a profile of
its own and `SNOWLARK_NO_ACTIVATE=1`, so it never takes the foreground; the check stops if it does.
It reads the screen, so the window must be visible there: a page whose window is covered is reported
as such and not measured.
"""
import argparse
import ctypes
import ctypes.wintypes as wt
import hashlib
import http.server
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

import numpy as np

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import devenv  # noqa: E402

HERE = Path(__file__).resolve().parent
PAGES = ["canvas", "canvas-busy", "css", "scroll", "video", "webgl"]
# (canvas-busy: the canvas page with 8 ms of script in each frame, longer than a refresh, so the
# tab's rendering updates run back to back while the canvas's frames are on their way)
QUERY = {"canvas-busy": "?work=8"}
SHOTS = None  # (--shots: a folder for what the check saw)
CELL = 8  # WC.C in pages/code.js: CSS px per cell

user32 = ctypes.WinDLL("user32", use_last_error=True)
gdi32 = ctypes.WinDLL("gdi32", use_last_error=True)
ctypes.windll.shcore.SetProcessDpiAwareness(2)  # (screen pixels, as the window's own)
user32.GetForegroundWindow.restype = wt.HWND
user32.PostMessageW.argtypes = [wt.HWND, wt.UINT, wt.WPARAM, wt.LPARAM]
user32.WindowFromPoint.argtypes = [wt.POINT]
user32.WindowFromPoint.restype = wt.HWND
user32.GetAncestor.argtypes = [wt.HWND, wt.UINT]
user32.GetAncestor.restype = wt.HWND
user32.GetDC.argtypes = [wt.HWND]
user32.GetDC.restype = wt.HDC
user32.ReleaseDC.argtypes = [wt.HWND, wt.HDC]
gdi32.CreateCompatibleDC.argtypes = [wt.HDC]
gdi32.CreateCompatibleDC.restype = wt.HDC
gdi32.CreateCompatibleBitmap.argtypes = [wt.HDC, ctypes.c_int, ctypes.c_int]
gdi32.CreateCompatibleBitmap.restype = wt.HBITMAP
gdi32.SelectObject.restype = wt.HGDIOBJ
gdi32.SelectObject.argtypes = [wt.HDC, wt.HGDIOBJ]
gdi32.DeleteObject.argtypes = [wt.HGDIOBJ]
gdi32.DeleteDC.argtypes = [wt.HDC]
gdi32.BitBlt.argtypes = [wt.HDC, ctypes.c_int, ctypes.c_int, ctypes.c_int, ctypes.c_int, wt.HDC,
                         ctypes.c_int, ctypes.c_int, wt.DWORD]
gdi32.GetDIBits.argtypes = [wt.HDC, wt.HBITMAP, wt.UINT, wt.UINT, ctypes.c_void_p, ctypes.c_void_p,
                            wt.UINT]
ENUM = ctypes.WINFUNCTYPE(wt.BOOL, wt.HWND, wt.LPARAM)
WM_CLOSE = 0x0010
SW_SHOWNOACTIVATE = 4
SRCCOPY = 0x00CC0020
WIN_W, WIN_H = 1000, 800


class BIH(ctypes.Structure):
    _fields_ = [("biSize", wt.DWORD), ("biWidth", wt.LONG), ("biHeight", wt.LONG), ("biPlanes", wt.WORD),
                ("biBitCount", wt.WORD), ("biCompression", wt.DWORD), ("biSizeImage", wt.DWORD),
                ("biXPelsPerMeter", wt.LONG), ("biYPelsPerMeter", wt.LONG), ("biClrUsed", wt.DWORD),
                ("biClrImportant", wt.DWORD)]


class Grabber:
    """Copies one rectangle of the screen (as the desktop shows it) into a numpy array of BGRA rows."""

    def __init__(self, x, y, w, h):
        self.x, self.y, self.w, self.h = x, y, w, h
        self.sdc = user32.GetDC(None)
        self.mdc = gdi32.CreateCompatibleDC(self.sdc)
        self.bmp = gdi32.CreateCompatibleBitmap(self.sdc, w, h)
        gdi32.SelectObject(self.mdc, self.bmp)
        self.bi = BIH(ctypes.sizeof(BIH), w, -h, 1, 32, 0, 0, 0, 0, 0, 0)
        self.buf = (ctypes.c_ubyte * (w * h * 4))()

    def grab(self):
        gdi32.BitBlt(self.mdc, 0, 0, self.w, self.h, self.sdc, self.x, self.y, SRCCOPY)
        gdi32.GetDIBits(self.mdc, self.bmp, 0, self.h, self.buf, ctypes.byref(self.bi), 0)
        return np.frombuffer(self.buf, np.uint8).reshape(self.h, self.w, 4).copy()

    def close(self):
        gdi32.DeleteObject(self.bmp)
        gdi32.DeleteDC(self.mdc)
        user32.ReleaseDC(None, self.sdc)


def magenta(a):
    return (a[..., 2] > 200) & (a[..., 1] < 70) & (a[..., 0] > 200)


def yellow(a):
    return (a[..., 2] > 200) & (a[..., 1] > 200) & (a[..., 0] < 70)


def runs(mask):
    """(start, length) of each run of True in a 1-D mask."""
    d = np.diff(np.concatenate(([0], mask.astype(np.int8), [0])))
    starts = np.nonzero(d == 1)[0]
    ends = np.nonzero(d == -1)[0]
    return list(zip(starts.tolist(), (ends - starts).tolist()))


def decode(a, c):
    """The number of the first whole frame code in `a` (a region whose column 0 is the code's left edge,
    `c` device px per cell), or None when no code there reads as one."""
    col = a[:, int(c / 2)]
    mag, yel = magenta(col), yellow(col)
    for start, n in runs(mag):
        if abs(n - c) > 1.6:
            continue
        if start + n >= len(yel) or not yel[start + n:start + n + int(c) - 1].all():
            continue
        ya, yb = int(start + c / 2), int(start + 1.5 * c)
        if yb >= a.shape[0]:
            return None
        value = 0
        for i in range(16):
            x = int((i + 1.5) * c)
            p, q = a[ya, x, :3].astype(int), a[yb, x, :3].astype(int)
            if (p > 200).all() and (q < 55).all():
                bit = 1
            elif (p < 55).all() and (q > 200).all():
                bit = 0
            else:
                return None
            value = (value << 1) | bit
        # (the right-hand markers too: a code half drawn over is not read)
        xr = int(17.5 * c)
        if xr < a.shape[1] and not (magenta(a[ya, xr]) and yellow(a[yb, xr])):
            return None
        return value
    return None


def window_of(pid):
    found = []

    def each(hwnd, _):
        owner = wt.DWORD()
        user32.GetWindowThreadProcessId(hwnd, ctypes.byref(owner))
        if owner.value == pid and user32.IsWindowVisible(hwnd):
            found.append(hwnd)
        return True

    user32.EnumWindows(ENUM(each), 0)
    return found[0] if found else None


def title_of(hwnd):
    n = user32.GetWindowTextLengthW(hwnd)
    buf = ctypes.create_unicode_buffer(n + 1)
    user32.GetWindowTextW(hwnd, buf, n + 1)
    return buf.value


def fields(title):
    """The page's counters from a title such as "WC raf=120 rvfc=30" (the browser may add to it)."""
    m = re.search(r"WC ((?:\w+=\S+ ?)+)", title)
    if not m:
        return {}
    out = {}
    for kv in m.group(1).split():
        k, v = kv.split("=", 1)
        try:
            out[k] = float(v)
        except ValueError:
            pass
    return out


def ours_at(hwnd, x, y):
    h = user32.WindowFromPoint(wt.POINT(x, y))
    return bool(h) and user32.GetAncestor(h, 2) == hwnd  # GA_ROOT


def window_rect(hwnd):
    r = wt.RECT()
    user32.GetWindowRect(hwnd, ctypes.byref(r))
    return r.left, r.top, r.right, r.bottom


class Server:
    """The pages, and the WPT checkout's /media/ for the video."""

    def __init__(self):
        media = devenv.wpt_dir() / "media"

        class Handler(http.server.SimpleHTTPRequestHandler):
            def translate_path(self, path):
                p = path.split("?", 1)[0]
                if p.startswith("/media/"):
                    return str(media / p[len("/media/"):])
                return str(HERE / "pages" / p.lstrip("/"))

            def log_message(self, *a):
                pass

        self.srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.port = self.srv.server_address[1]
        threading.Thread(target=self.srv.serve_forever, daemon=True).start()

    def url(self, page, query=""):
        return f"http://127.0.0.1:{self.port}/{page}.html{query}"

    def close(self):
        self.srv.shutdown()


def launch(exe, url, profile, model, extra_env):
    env = {k: v for k, v in os.environ.items() if not k.startswith(("SNOWLARK_", "OSMIUM_"))}
    env.update(SNOWLARK_GPU_STATS="1", SNOWLARK_TAB_STATS="1", SNOWLARK_VSYNC_STATS="1",
               SNOWLARK_NO_ACTIVATE="1", SNOWLARK_PROFILE_DIR=str(profile))
    if model:
        env["SNOWLARK_PROCESS_MODEL"] = model
    env.update(extra_env)
    shutil.rmtree(profile, ignore_errors=True)
    profile.mkdir(parents=True)
    x, y = devenv.window_pos()
    (profile / "window.json").write_text(
        json.dumps({"x": x, "y": y, "width": WIN_W, "height": WIN_H, "maximized": False, "dpi": 96}))
    info = subprocess.STARTUPINFO()
    info.dwFlags = subprocess.STARTF_USESHOWWINDOW
    info.wShowWindow = SW_SHOWNOACTIVATE
    p = subprocess.Popen([str(exe), url], env=env, startupinfo=info,
                         creationflags=subprocess.CREATE_NO_WINDOW,
                         stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
    lines = []

    def read():
        for raw in p.stderr:
            lines.append((time.perf_counter(), raw.decode("utf-8", "replace").rstrip()))

    reader = threading.Thread(target=read, daemon=True)
    reader.start()
    return p, lines, reader


def locate(hwnd, page, timeout=15):
    """Where the page's frame code is on the screen: (x, y, cell) in screen px, and for the scroll page
    the top of its header; None if it never shows."""
    end = time.time() + timeout
    while time.time() < end:
        l, t, r, b = window_rect(hwnd)
        g = Grabber(l, t, r - l, b - t)
        a = g.grab()
        g.close()
        if SHOTS:
            from PIL import Image
            Image.fromarray(a[..., [2, 1, 0]]).save(Path(SHOTS) / f"{page}-locate.png")
        m = magenta(a)
        ys, xs = np.nonzero(m)
        if len(ys):
            y0 = ys.min()
            x0 = xs[ys == y0].min()
            row = runs(m[y0])
            c = next(n for s, n in row if s == x0)
            if c >= 4 and x0 + 18 * c <= a.shape[1]:
                where = {"x": l + int(x0), "y": t + int(y0), "c": float(c)}
                if page == "scroll":
                    colx = int(x0 + 9 * c)
                    blue = (a[:, colx, 2] < 60) & (a[:, colx, 1] > 70) & (a[:, colx, 1] < 140) & (a[:, colx, 0] > 170)
                    bs = runs(blue)
                    if not bs:
                        time.sleep(0.3)
                        continue
                    where["header"] = t + bs[0][0]
                    where["header_rows"] = bs[0][1]
                return where
        time.sleep(0.3)
    return None


def region(page, at):
    """The rectangle (x, y, w, h) the check reads for each page, from the located code."""
    c, s = at["c"], at["c"] / CELL
    x, y = at["x"], at["y"]
    w = int(18 * c) + 2
    if page == "css":
        return x, y - int(c), w, int(c + 72 * s)
    if page == "video":
        return x, y - int(c), int(320 * s), int(c + 24 * s + 240 * s)
    if page == "scroll":
        return x, at["header"], w, int(at["header_rows"] + 8 * s + 6 * c)
    return x, y - int(c), w, int(4 * c)


def measure(page, at, secs, hwnd):
    rx, ry, rw, rh = region(page, at)
    c, s = at["c"], at["c"] / CELL
    g = Grabber(rx, ry, rw, rh)
    samples = []
    t0 = time.perf_counter()
    next_check = t0
    try:
        while True:
            now = time.perf_counter()
            if now - t0 >= secs:
                break
            if now >= next_check:
                fg = user32.GetForegroundWindow()
                if fg == hwnd:
                    raise RuntimeError("the test window took the foreground")
                next_check = now + 0.5
            a = g.grab()
            t = time.perf_counter() - t0
            if page == "css":
                code = decode(a, c)
                fy0, fy1 = int(c + 40 * s - 8 * s + 6 * s), int(c + 72 * s - 8 * s - 6 * s)
                gray = float(a[fy0:fy1, int(20 * s):int(120 * s), 1].mean())
                extra = round((255 - gray) / 255 * 45)
            elif page == "video":
                code = None
                vy0 = int(c + 24 * s)
                patch = a[vy0:vy0 + int(240 * s):3, ::3, :3]
                extra = hashlib.md5(patch.tobytes()).hexdigest()
            elif page == "scroll":
                hr = at["header_rows"]
                hp = a[hr // 2, int(9 * c), :3].astype(int)
                extra = abs(hp[2] - 0) < 60 and abs(hp[1] - 102) < 40 and abs(hp[0] - 204) < 50
                code = decode(a[hr + int(8 * s):], c)
            else:
                code = decode(a, c)
                extra = None
            samples.append((t, code, extra))
    finally:
        g.close()
    return samples


def code_stats(samples, secs, modulus=65536):
    """Frames drawn (the codes' advance), shown (code changes), skipped, backward steps, longest hold."""
    valid = [(t, v) for t, v, _ in samples if v is not None]
    out = {"grabs": len(samples), "unread": len(samples) - len(valid)}
    if not valid:
        return out
    drawn = shown = skipped = back = 0
    changes = [0.0]
    prev = valid[0][1]
    for t, v in valid[1:]:
        if v == prev:
            continue
        d = (v - prev) % modulus
        if d < modulus // 2:
            drawn += d
            skipped += d - 1
        else:
            drawn += 1
            back += 1
        shown += 1
        changes.append(t)
        prev = v
    changes.append(secs)
    out.update(drawn=drawn, shown=shown, skipped=skipped, back=back,
               hold_ms=round(max(b - a for a, b in zip(changes, changes[1:])) * 1000, 1),
               first=valid[0][1], last=valid[-1][1])
    return out


def change_stats(values, secs):
    """Changes of a per-grab value, and the longest time it held."""
    times = [0.0]
    prev = values[0][1] if values else None
    n = 0
    for t, v in values[1:]:
        if v != prev:
            n += 1
            times.append(t)
            prev = v
    times.append(secs)
    return {"changes": n, "hold_ms": round(max(b - a for a, b in zip(times, times[1:])) * 1000, 1)}


def engine_stats(lines, t_begin, t_end):
    frames, intervals, rasters, uncovered = 0, [], 0, 0
    vsyncs, slept, vsync_ms = 0, 0, 0.0
    for t, l in lines:
        if not (t_begin <= t <= t_end):
            continue
        m = re.match(r"\[vsync\] (\d+) in (\d+) ms \((\d+) slept\)", l)
        if m:
            vsyncs += int(m.group(1))
            vsync_ms += float(m.group(2))
            slept += int(m.group(3))
            continue
        m = re.match(r"\[gpu\] frame \d+ interval ([\d.]+|-)", l)
        if m:
            frames += 1
            if m.group(1) != "-":
                intervals.append(float(m.group(1)))
            if "UNCOVERED" in l:
                uncovered += 1
        elif re.match(r"\[tab \d+\] raster ", l):
            rasters += 1
    return {"presents": frames, "max_present_interval_ms": max(intervals or [0]),
            "rasters": rasters, "uncovered": uncovered,
            "vsync_per_s": round(vsyncs * 1000 / vsync_ms) if vsync_ms else None,
            "vsync_slept": round(slept / vsyncs, 2) if vsyncs else None}


def run_page(exe, srv, page, args, root):
    profile = root / f"profile-{page}"
    query = QUERY.get(page, "")
    if page.startswith("canvas") and args.canvas:
        query = (query + "&" if query else "?") + args.canvas
    p, lines, reader = launch(exe, srv.url(page.split("-")[0], query), profile, args.model, dict(args.env))
    res = {"page": page}
    try:
        hwnd = None
        end = time.time() + 30
        while hwnd is None and time.time() < end:
            hwnd = window_of(p.pid)
            time.sleep(0.05)
        if hwnd is None:
            raise RuntimeError("no window")
        time.sleep(args.settle)
        if user32.GetForegroundWindow() == hwnd:
            raise RuntimeError("the test window took the foreground")
        at = locate(hwnd, page)
        if at is None:
            res["error"] = "the frame code never showed"
            return res
        rx, ry, rw, rh = region(page, at)
        if not all(ours_at(hwnd, x, y) for x, y in ((rx, ry), (rx + rw - 1, ry + rh - 1))):
            res["error"] = "the window is covered where the check reads it"
            return res
        f0 = fields(title_of(hwnd))
        t_begin = time.perf_counter()
        samples = measure(page, at, args.secs, hwnd)
        t_end = time.perf_counter()
        f1 = fields(title_of(hwnd))
        res["cell_px"] = at["c"]
        res["page"] = page
        res["page_counters"] = {k: f1[k] - f0.get(k, 0) for k in f1 if k in f0}
        if page in ("canvas", "canvas-busy", "webgl", "scroll"):
            res.update(code_stats(samples, args.secs))
        elif page == "css":
            res["transform"] = code_stats(samples, args.secs, modulus=180)
            res["opacity"] = change_stats([(t, e) for t, _, e in samples], args.secs)
            res["grabs"] = len(samples)
        elif page == "video":
            res.update(change_stats([(t, e) for t, _, e in samples], args.secs))
            res["grabs"] = len(samples)
        if page == "scroll":
            res["header_missing"] = sum(1 for _, _, e in samples if not e)
        res["engine"] = engine_stats(lines, t_begin, t_end)
        user32.PostMessageW(hwnd, WM_CLOSE, 0, 0)
        try:
            p.wait(20)
        except subprocess.TimeoutExpired:
            pass
    finally:
        if p.poll() is None:
            p.kill()  # (this child, by its handle)
            p.wait(10)
        reader.join(5)
        if args.keep_stderr:
            Path(args.keep_stderr).mkdir(parents=True, exist_ok=True)
            (Path(args.keep_stderr) / f"{page}-stderr.txt").write_text(
                "\n".join(f"{t:.4f} {l}" for t, l in lines), encoding="utf-8")
        shutil.rmtree(profile, ignore_errors=True)
    return res


def verdict(res, args):
    """The page's line of the report, and whether it passed."""
    page, secs = res["page"], args.secs
    if "error" in res:
        return f"{page}: NOT MEASURED: {res['error']}", None
    e = res["engine"]
    eng = (f"engine: {e['presents']} presents (max interval {e['max_present_interval_ms']:.1f} ms), "
           f"{e['rasters']} rasters" + (f", {e['uncovered']} UNCOVERED" if e["uncovered"] else ""))
    if e["vsync_per_s"] is not None:
        eng += f", begin frames {e['vsync_per_s']}/s"
        if e["vsync_slept"] and e["vsync_slept"] > 0.5:
            eng += " (TIMED: the display gives no vertical blanks, so it is off or locked)"
    if page == "css":
        tr, op = res["transform"], res["opacity"]
        exp_t, exp_o = round(90 * secs), round(45 * secs)
        shown = tr.get("shown", 0)
        ok = shown >= args.min_shown * exp_t and tr.get("hold_ms", 1e9) <= args.max_stall_ms \
            and op["changes"] >= args.min_shown * exp_o * 0.95 and op["hold_ms"] <= args.max_stall_ms
        line = (f"css: transform steps shown {shown} of {exp_t} expected ({tr.get('skipped', 0)} skipped), "
                f"longest hold {tr.get('hold_ms', 0)} ms; opacity steps shown {op['changes']} of ~{exp_o}, "
                f"longest hold {op['hold_ms']} ms; {res['grabs']} grabs; {eng}")
        return line, ok
    if page == "video":
        pc = res["page_counters"]
        told = pc.get("rvfc", 0)
        ok = told > 0 and res["changes"] >= args.min_shown * told * 0.9 and res["hold_ms"] <= args.max_stall_ms
        line = (f"video: screen showed {res['changes']} new pictures; page told of {told:.0f} frames "
                f"(rVFC), decoded {pc.get('decoded', 0):.0f}, dropped {pc.get('dropped', 0):.0f}; "
                f"longest hold {res['hold_ms']} ms; {res['grabs']} grabs; {eng}")
        return line, ok
    drawn, shown = res.get("drawn", 0), res.get("shown", 0)
    frac = shown / drawn if drawn else 0
    ok = drawn > 0 and frac >= args.min_shown and res.get("hold_ms", 1e9) <= args.max_stall_ms
    extra = ""
    if page == "scroll":
        extra = f"; header missing in {res['header_missing']} grabs"
        ok = ok and res["header_missing"] == 0
    line = (f"{page}: page drew {drawn} frames ({drawn / secs:.0f}/s), screen showed {shown} "
            f"({frac:.0%}), {res.get('skipped', 0)} skipped, {res.get('back', 0)} backward, longest hold "
            f"{res.get('hold_ms', 0)} ms; {res['grabs']} grabs, {res['unread']} unread{extra}; {eng}")
    return line, ok


def main():
    a = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    a.add_argument("--snowlark", type=Path, default=devenv.exe("iter"))
    a.add_argument("--pages", default=",".join(PAGES))
    a.add_argument("--secs", type=float, default=6.0)
    a.add_argument("--settle", type=float, default=3.0, help="seconds after the window opens")
    a.add_argument("--model", choices=["tab", "single"], help="SNOWLARK_PROCESS_MODEL (default: as built)")
    a.add_argument("--env", action="append", default=[], type=lambda kv: kv.split("=", 1),
                   help="NAME=VALUE for the browser (repeatable)")
    a.add_argument("--canvas", default="", help="query for canvas.html, e.g. canvases=3&shapes=500")
    a.add_argument("--min-shown", type=float, default=0.9)
    a.add_argument("--max-stall-ms", type=float, default=100.0)
    a.add_argument("--json", type=Path, help="write the results here")
    a.add_argument("--keep-stderr", help="a folder for each page's stderr, with arrival times")
    a.add_argument("--shots", help="a folder for a picture of each window as the check found its code")
    args = a.parse_args()
    global SHOTS
    if args.shots:
        Path(args.shots).mkdir(parents=True, exist_ok=True)
        SHOTS = args.shots
    pages =[p for p in args.pages.split(",") if p]
    for p in pages:
        if p not in PAGES:
            sys.exit(f"unknown page {p}; pages: {', '.join(PAGES)}")
    if not args.snowlark.exists():
        sys.exit(f"no {args.snowlark}")
    root = Path(tempfile.mkdtemp(prefix="snowlark-window-check-"))
    srv = Server()
    results, failed = [], False
    try:
        for page in pages:
            res = run_page(args.snowlark, srv, page, args, root)
            line, ok = verdict(res, args)
            res["ok"] = ok
            results.append(res)
            print(("PASS " if ok else "FAIL " if ok is False else "---- ") + line, flush=True)
            failed |= ok is False
    finally:
        srv.close()
        shutil.rmtree(root, ignore_errors=True)
    if args.json:
        args.json.write_text(json.dumps(results, indent=1), encoding="utf-8")
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
