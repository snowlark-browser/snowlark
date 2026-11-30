// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! ScriptProcessorNode and AudioProcessingEvent (Web Audio API §1.29, §1.30) on the control
//! thread: `createScriptProcessor()`'s checks, the node's fixed channel configuration, and the
//! `audioprocess` event each full buffer raises. What the node renders and how its buffers cross
//! to the page is `snowlark_audio::script`.

use snowlark_audio::script::{choose_buffer_size, ScriptPort, ScriptProcessor, BUFFER_SIZES};
use snowlark_bindings::generated::{
    AudioProcessingEventImpl, AudioProcessingEventInit, ScriptProcessorNodeImpl,
};

use super::*;

/// A ScriptProcessorNode's page side.
pub struct ScriptData {
    port: Arc<ScriptPort>,
    size: u32,
    /// The event's `inputBuffer` and `outputBuffer`: the same two AudioBuffers for every event.
    input: Handle,
    output: Handle,
}

impl Drop for ScriptData {
    /// An offline rendering waiting for this node's events waits no more.
    fn drop(&mut self) {
        self.port.close();
    }
}

impl Engine {
    /// §1.29 `createScriptProcessor()`.
    pub(super) fn new_script_processor(
        &self,
        cx: &mut Cx,
        ctx: Handle,
        buffer_size: u32,
        inputs: u32,
        outputs: u32,
    ) -> rt::Result<Handle> {
        if inputs == 0 && outputs == 0 {
            return Err(index_size(
                "The numbers of input and output channels cannot both be zero",
            ));
        }
        if inputs > MAX_CHANNELS || outputs > MAX_CHANNELS {
            return Err(index_size("The number of channels is not supported"));
        }
        let (sample_rate, offline, period) = self
            .audio_ctx(ctx, |c| {
                let period = match &c.link {
                    ContextLink::Realtime(r) => (r.base_latency * c.sample_rate as f64).round(),
                    ContextLink::Offline(_) => RENDER_QUANTUM as f64,
                };
                (c.sample_rate, c.link.offline().is_some(), period as usize)
            })
            .ok_or_else(|| invalid_state("Not an audio context"))?;
        let size = match buffer_size {
            0 => choose_buffer_size(period),
            s if BUFFER_SIZES.contains(&s) => s,
            _ => {
                return Err(index_size(
                    "The buffer size must be 0 or a power of two from 256 to 16384",
                ))
            }
        };
        let input = self.script_buffer(cx, inputs, size, sample_rate)?;
        let output = self.script_buffer(cx, outputs, size, sample_rate)?;
        let (render, port) = ScriptProcessor::new(size, inputs, outputs, offline);
        // Its input has the input channels for good (§1.5.2 `channelCount`, `channelCountMode`).
        let h = self.new_audio_node(
            ctx,
            NodeKind::Script,
            Kind::Script(Box::new(render)),
            (1, 1),
            ChannelConfig::new(inputs, CountMode::Explicit, Interpretation::Speakers),
            &[],
        );
        self.with_extra(h, |e| {
            *e = Extra::Script(Box::new(ScriptData {
                port,
                size,
                input,
                output,
            }))
        });
        Ok(h)
    }

    /// An event buffer of `channels` channels (none for a node without input or output channels,
    /// which no AudioBuffer constructor makes).
    fn script_buffer(
        &self,
        cx: &mut Cx,
        channels: u32,
        size: u32,
        sample_rate: f32,
    ) -> rt::Result<Handle> {
        let zeros = vec![0.0f32; size as usize];
        let mut arrays = Vec::with_capacity(channels as usize);
        for _ in 0..channels {
            arrays.push(new_f32_array(cx, &zeros)?);
        }
        Ok(
            self.alloc(Object::Audio(AudioObject::Buffer(Box::new(BufferObj {
                sample_rate,
                length: size,
                channels: arrays,
            })))),
        )
    }

    /// The rendering thread handed `node`'s full input buffer over: the input goes into
    /// `inputBuffer`, `outputBuffer` starts silent, `audioprocess` fires, and what the page wrote
    /// into `outputBuffer` goes back to be played.
    pub(super) fn script_process(&self, cx: &mut Cx, node: Handle) {
        let Some((port, size, input, output)) = self
            .with_extra(node, |e| match e {
                Extra::Script(s) => Some((s.port.clone(), s.size, s.input, s.output)),
                _ => None,
            })
            .flatten()
        else {
            return;
        };
        let inputs = self
            .audio_buffer(input, |b| b.channels.clone())
            .unwrap_or_default();
        let outputs = self
            .audio_buffer(output, |b| b.channels.clone())
            .unwrap_or_default();
        let Some(time) = port.input(|data, time| {
            for (array, samples) in inputs.iter().zip(data) {
                write_f32(cx, array, 0, samples);
            }
            time
        }) else {
            return;
        };
        let zeros = vec![0.0f32; size as usize];
        for array in &outputs {
            write_f32(cx, array, 0, &zeros);
        }
        let ev = self.trusted_event(
            InterfaceId::AudioProcessingEvent,
            "audioprocess",
            false,
            false,
            EventExt::AudioProcess {
                playback_time: time,
                input,
                output,
            },
        );
        self.dispatch(cx, ev, node, false);
        let written: Vec<Vec<f32>> = outputs.iter().map(|a| read_f32(cx, a)).collect();
        port.output(|out| {
            for (dst, src) in out.iter_mut().zip(&written) {
                let n = dst.len().min(src.len());
                dst[..n].copy_from_slice(&src[..n]);
                dst[n..].fill(0.0);
            }
        });
    }
}

impl ScriptProcessorNodeImpl for Engine {
    fn buffer_size(&self, this: Handle) -> i32 {
        self.with_extra(this, |e| match e {
            Extra::Script(s) => s.size as i32,
            _ => 0,
        })
        .unwrap_or(0)
    }
}

impl AudioProcessingEventImpl for Engine {
    fn playback_time(&self, this: Handle) -> f64 {
        self.ev(this, |e| match e.ext {
            EventExt::AudioProcess { playback_time, .. } => playback_time,
            _ => 0.0,
        })
    }

    fn input_buffer(&self, this: Handle) -> Handle {
        self.ev(this, |e| match e.ext {
            EventExt::AudioProcess { input, .. } => input,
            _ => this,
        })
    }

    fn output_buffer(&self, this: Handle) -> Handle {
        self.ev(this, |e| match e.ext {
            EventExt::AudioProcess { output, .. } => output,
            _ => this,
        })
    }

    fn constructor(
        &self,
        _cx: &mut Cx,
        type_: &str,
        init: AudioProcessingEventInit,
    ) -> rt::Result<Handle> {
        Ok(self.new_event(
            InterfaceId::AudioProcessingEvent,
            type_,
            init.bubbles,
            init.cancelable,
            init.composed,
            EventExt::AudioProcess {
                playback_time: init.playback_time,
                input: init.input_buffer,
                output: init.output_buffer,
            },
        ))
    }
}
