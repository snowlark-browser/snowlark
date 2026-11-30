// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! ScriptProcessorNode (§1.29): the page processes the audio on its main thread, a buffer of
//! `bufferSize` frames at a time.
//!
//! The rendering thread fills one input buffer while it plays one output buffer. When the input is
//! full it trades that pair for the pair the page holds (the [`ScriptPort`]): the page gets the
//! full input and fills that pair's output in its `audioprocess` event, and the rendering thread
//! plays the output the page produced for the buffer before. A frame that goes in therefore comes
//! out two buffers later. The trade swaps vectors made when the node was: the rendering thread
//! allocates nothing.
//!
//! A real-time context never waits for the page: when the page has not finished the last buffer
//! when the next is full, that buffer is dropped and a buffer of silence plays. An offline context
//! waits for it, so what it renders does not depend on how fast the page runs.

use std::sync::{Arc, Condvar, Mutex, MutexGuard};

use crate::bus::AudioBus;
use crate::RENDER_QUANTUM as N;

/// The buffer sizes `createScriptProcessor()` accepts (besides 0, which lets the engine choose).
pub const BUFFER_SIZES: [u32; 7] = [256, 512, 1024, 2048, 4096, 8192, 16384];

/// The buffer size for `bufferSize` 0: a power of two near four times the frames the context
/// renders at once (`period_frames`), within [`BUFFER_SIZES`], so the page has a few periods to
/// answer each event.
pub fn choose_buffer_size(period_frames: usize) -> u32 {
    let target = (4 * period_frames.max(1)) as f64;
    let size = 2f64.powf(target.log2().round());
    size.clamp(256.0, 16384.0) as u32
}

/// Where the pair the page works on stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Turn {
    /// The page is done with it (or never had one): the rendering thread may take it.
    Free,
    /// Handed to the page; its event has not run to its end.
    Queued,
}

/// The planar buffers of one input and one output.
#[derive(Debug)]
pub struct Pair {
    pub input: Vec<Vec<f32>>,
    pub output: Vec<Vec<f32>>,
}

impl Pair {
    fn new(inputs: u32, outputs: u32, size: usize) -> Pair {
        Pair {
            input: vec![vec![0.0; size]; inputs as usize],
            output: vec![vec![0.0; size]; outputs as usize],
        }
    }
}

#[derive(Debug)]
struct Shared {
    pair: Pair,
    turn: Turn,
    /// The context time at which the output of the pair the page holds will play.
    playback_time: f64,
    /// The page side is gone: nothing waits for it.
    closed: bool,
}

/// The pair of buffers the page side holds, shared with the rendering thread.
#[derive(Debug)]
pub struct ScriptPort {
    shared: Mutex<Shared>,
    cv: Condvar,
}

impl ScriptPort {
    fn lock(&self) -> MutexGuard<'_, Shared> {
        self.shared.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The page side, before its event: runs `f` on the full input handed to the page and the
    /// time its output will play. `None` when no buffer waits for the page. The page keeps its
    /// turn (the rendering thread does not take the pair back) until [`ScriptPort::output`].
    pub fn input<R>(&self, f: impl FnOnce(&[Vec<f32>], f64) -> R) -> Option<R> {
        let s = self.lock();
        if s.turn != Turn::Queued {
            return None;
        }
        Some(f(&s.pair.input, s.playback_time))
    }

    /// The page side, after its event: `f` fills the output, and the pair goes back to the
    /// rendering thread. Does nothing when no buffer waits for the page.
    pub fn output(&self, f: impl FnOnce(&mut [Vec<f32>])) {
        let mut s = self.lock();
        if s.turn != Turn::Queued {
            return;
        }
        f(&mut s.pair.output);
        s.turn = Turn::Free;
        drop(s);
        self.cv.notify_all();
    }

    /// The page side went away (its context or document): an offline rendering waits no more.
    pub fn close(&self) {
        self.lock().closed = true;
        self.cv.notify_all();
    }
}

/// A ScriptProcessorNode's rendering state.
#[derive(Debug)]
pub struct ScriptProcessor {
    size: usize,
    outputs: u32,
    /// The pair the rendering thread fills and plays.
    pair: Pair,
    /// Frames of the current buffer done.
    pos: usize,
    port: Arc<ScriptPort>,
    /// An offline context: wait for the page.
    wait: bool,
    /// Some node reads the output (set by the graph when it orders the nodes): §1.29 dispatches
    /// events while an input or the output is connected.
    pub output_connected: bool,
}

impl ScriptProcessor {
    /// A node of `size` frames per buffer, `inputs` input and `outputs` output channels; `wait`
    /// for an offline context. The port is the page side's.
    pub fn new(
        size: u32,
        inputs: u32,
        outputs: u32,
        wait: bool,
    ) -> (ScriptProcessor, Arc<ScriptPort>) {
        let size = size as usize;
        let port = Arc::new(ScriptPort {
            shared: Mutex::new(Shared {
                pair: Pair::new(inputs, outputs, size),
                turn: Turn::Free,
                playback_time: 0.0,
                closed: false,
            }),
            cv: Condvar::new(),
        });
        let node = ScriptProcessor {
            size,
            outputs,
            pair: Pair::new(inputs, outputs, size),
            pos: 0,
            port: port.clone(),
            wait,
            output_connected: false,
        };
        (node, port)
    }

    /// One render quantum from frame `frame`: the input goes into the buffer being filled, the
    /// output comes from the buffer being played. Returns whether a full buffer went to the page
    /// (an `audioprocess` event is due).
    pub fn process(
        &mut self,
        frame: u64,
        sample_rate: f64,
        input: &AudioBus,
        out: &mut AudioBus,
    ) -> bool {
        let at = self.pos;
        for (c, dst) in self.pair.input.iter_mut().enumerate() {
            let dst = &mut dst[at..at + N];
            if c < input.channels() && !input.is_silent() {
                dst.copy_from_slice(input.channel(c));
            } else {
                dst.fill(0.0);
            }
        }
        out.zero(self.outputs.max(1) as usize);
        if self
            .pair
            .output
            .iter()
            .any(|c| c[at..at + N].iter().any(|v| *v != 0.0))
        {
            for (c, src) in self.pair.output.iter().enumerate() {
                out.channel_mut(c).copy_from_slice(&src[at..at + N]);
            }
        }
        self.pos += N;
        if self.pos < self.size {
            return false;
        }
        self.pos = 0;
        // The input is full: trade the pair for the page's. A real-time rendering takes the lock
        // only when the page does not hold it (it copies a buffer under it).
        let s = if self.wait {
            let mut s = self.port.lock();
            while s.turn == Turn::Queued && !s.closed {
                s = self.port.cv.wait(s).unwrap_or_else(|e| e.into_inner());
            }
            Some(s)
        } else {
            match self.port.shared.try_lock() {
                Ok(s) => Some(s),
                Err(std::sync::TryLockError::Poisoned(e)) => Some(e.into_inner()),
                Err(std::sync::TryLockError::WouldBlock) => None,
            }
        };
        let Some(mut s) = s.filter(|s| s.turn != Turn::Queued) else {
            // The page is late: this buffer is lost, and silence plays for the next.
            for c in &mut self.pair.output {
                c.fill(0.0);
            }
            return false;
        };
        std::mem::swap(&mut self.pair, &mut s.pair);
        s.turn = Turn::Queued;
        // The output the page makes now plays once the buffer after this one has.
        let end = frame + N as u64;
        s.playback_time = (end + self.size as u64) as f64 / sample_rate;
        !s.closed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bus(value: f32) -> AudioBus {
        let mut b = AudioBus::new(1);
        b.channel_mut(0).fill(value);
        b
    }

    #[test]
    fn the_default_buffer_size_is_about_four_periods() {
        assert_eq!(choose_buffer_size(128), 512);
        assert_eq!(choose_buffer_size(480), 2048);
        assert_eq!(choose_buffer_size(1), 256);
        assert_eq!(choose_buffer_size(100_000), 16384);
    }

    #[test]
    fn the_output_comes_two_buffers_after_the_input() {
        let (mut node, port) = ScriptProcessor::new(256, 1, 1, false);
        let mut out = AudioBus::new(1);
        let mut played = Vec::new();
        let mut events = 0;
        for q in 0..8u64 {
            // Each buffer's input is its number; the page adds 10.
            let input = bus((q / 2) as f32 + 1.0);
            if node.process(q * N as u64, 1000.0, &input, &mut out) {
                events += 1;
                let input = port.input(|i, _| i[0].clone()).unwrap();
                port.output(|o| {
                    for (o, i) in o[0].iter_mut().zip(&input) {
                        *o = i + 10.0;
                    }
                });
            }
            played.push(out.channel(0)[0]);
        }
        assert_eq!(events, 4);
        assert_eq!(played, [0.0, 0.0, 0.0, 0.0, 11.0, 11.0, 12.0, 12.0]);
    }

    #[test]
    fn a_late_page_loses_the_buffer_and_silence_plays() {
        let (mut node, port) = ScriptProcessor::new(256, 1, 1, false);
        let mut out = AudioBus::new(1);
        let one = bus(1.0);
        assert!(!node.process(0, 1000.0, &one, &mut out));
        assert!(node.process(128, 1000.0, &one, &mut out));
        // The page has not answered when the next buffer is full: no event.
        assert!(!node.process(256, 1000.0, &one, &mut out));
        assert!(!node.process(384, 1000.0, &one, &mut out));
        // It answers; the next full buffer goes to it.
        assert_eq!(port.input(|_, time| time), Some(0.512));
        port.output(|_| ());
        assert_eq!(port.input(|_, time| time), None);
        assert!(!node.process(512, 1000.0, &one, &mut out));
        assert!(node.process(640, 1000.0, &one, &mut out));
    }

    #[test]
    fn an_offline_rendering_waits_for_the_page() {
        let (mut node, port) = ScriptProcessor::new(256, 1, 1, true);
        let page = port.clone();
        let worker = std::thread::spawn(move || {
            let mut out = AudioBus::new(1);
            let one = bus(1.0);
            let mut played = Vec::new();
            for q in 0..6u64 {
                node.process(q * N as u64, 1000.0, &one, &mut out);
                played.push(out.channel(0)[0]);
            }
            played
        });
        let mut answered = 0;
        while answered < 3 {
            if page.input(|_, _| ()).is_some() {
                page.output(|o| o[0].fill(2.0));
                answered += 1;
            }
            std::thread::yield_now();
        }
        assert_eq!(worker.join().unwrap(), [0.0, 0.0, 0.0, 0.0, 2.0, 2.0]);
        port.close();
    }
}
