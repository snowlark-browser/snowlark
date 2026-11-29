// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// The frame code the window check reads back from the screen: two rows of 18 square cells of
// WC.C CSS pixels. Row one is a magenta marker, the 16 bits of the number (most significant first,
// white for 1, black for 0) and a magenta marker; row two is a yellow marker, the same bits inverted
// and a yellow marker. A reading counts only when row two is row one inverted, so a picture caught
// between two frames or drawn over by something else is never taken for a number.
"use strict";
const WC = { C: 8, BITS: 16 };

WC.bits = (n) => {
  const b = [];
  for (let i = WC.BITS - 1; i >= 0; i--) b.push((n >> i) & 1);
  return b;
};

// The cells of the code for `n` with the top-left corner at (x, y), each `c` units wide, as
// [x, y, c, [r, g, b]] (colour components 0 or 255).
WC.cells = (n, x, y, c) => {
  const out = [];
  const M = [255, 0, 255], Y = [255, 255, 0], W = [255, 255, 255], K = [0, 0, 0];
  out.push([x, y, c, M], [x + 17 * c, y, c, M], [x, y + c, c, Y], [x + 17 * c, y + c, c, Y]);
  WC.bits(n & 0xffff).forEach((bit, i) => {
    out.push([x + (i + 1) * c, y, c, bit ? W : K], [x + (i + 1) * c, y + c, c, bit ? K : W]);
  });
  return out;
};

// Draws the code on a 2D context (coordinates in the context's own pixels).
WC.draw2d = (ctx, n, x, y, c) => {
  for (const [cx, cy, s, [r, g, b]] of WC.cells(n, x, y, c)) {
    ctx.fillStyle = `rgb(${r},${g},${b})`;
    ctx.fillRect(cx, cy, s, s);
  }
};

// Draws the code with scissored clears on a WebGL context (top-left origin, drawing buffer pixels).
WC.drawGL = (gl, n, x, y, c) => {
  const h = gl.drawingBufferHeight;
  gl.enable(gl.SCISSOR_TEST);
  for (const [cx, cy, s, [r, g, b]] of WC.cells(n, x, y, c)) {
    gl.scissor(cx, h - cy - s, s, s);
    gl.clearColor(r / 255, g / 255, b / 255, 1);
    gl.clear(gl.COLOR_BUFFER_BIT);
  }
  gl.disable(gl.SCISSOR_TEST);
};

// A canvas of `w` x `h` CSS pixels whose bitmap matches the device pixels.
WC.canvas = (w, h, scale) => {
  const s = scale || devicePixelRatio || 1;
  const c = document.createElement("canvas");
  c.width = Math.round(w * s);
  c.height = Math.round(h * s);
  c.style.width = w + "px";
  c.style.height = h + "px";
  c.style.display = "block";
  return c;
};

// The page's own counters for the check, in the title once a second (a title change asks for a
// paint of the browser's chrome, so more often would change what is measured).
WC.report = (fields) => {
  setInterval(() => {
    document.title = "WC " + Object.entries(fields()).map(([k, v]) => `${k}=${v}`).join(" ");
  }, 1000);
};
