// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Web Audio API §1.29 ScriptProcessorNode and §1.30 AudioProcessingEvent: a page processing the
//! audio on its main thread.

use std::time::{Duration, Instant};

use snowlark_page::media::{AutoplayPolicy, MediaConfig};
use snowlark_page::{Page, PageOptions};

fn page() -> Page {
    let mut page = Page::new(PageOptions::default());
    page.load_html(
        "<!doctype html>",
        &url::Url::parse("http://example.test/").unwrap(),
    );
    assert!(page.run_until_settled(Duration::from_secs(60)), "settles");
    page
}

fn eval(page: &mut Page, js: &str) -> String {
    match page.eval(js, "test.js") {
        Ok(v) => v,
        Err(e) => panic!("{js}: threw {e}"),
    }
}

/// Runs `js`, which sets `out` when done, and returns `out`.
fn run(js: &str) -> String {
    let mut page = page();
    eval(&mut page, &format!("var out = 'pending'; {js}; 'ok'"));
    page.run_until_settled(Duration::from_secs(60));
    eval(&mut page, "String(out)")
}

#[test]
fn the_page_processes_each_buffer_and_its_output_plays_two_buffers_later() {
    let r = run(r#"
        const ctx = new OfflineAudioContext(1, 2048, 8000);
        const src = new ConstantSourceNode(ctx, { offset: 0.25 });
        const spn = ctx.createScriptProcessor(256, 1, 1);
        const log = [];
        let first, events = 0;
        spn.onaudioprocess = e => {
          if (!first) {
            first = e;
            log.push(e instanceof AudioProcessingEvent, e.isTrusted, e.type, e.playbackTime,
                     e.inputBuffer.length, e.inputBuffer.numberOfChannels, e.outputBuffer.length,
                     e.inputBuffer.getChannelData(0)[7]);
          } else if (events == 1) {
            log.push(e.inputBuffer === first.inputBuffer, e.playbackTime);
          }
          events++;
          const i = e.inputBuffer.getChannelData(0), o = e.outputBuffer.getChannelData(0);
          for (let k = 0; k < o.length; k++) o[k] = i[k] + 1;
        };
        src.connect(spn).connect(ctx.destination);
        src.start();
        ctx.startRendering().then(b => {
          const d = b.getChannelData(0);
          const silent = d.slice(0, 512).every(v => v == 0);
          const shifted = d.slice(512).every(v => v == 1.25);
          log.push(events, silent, shifted);
          out = log.join(' ');
        });
    "#);
    assert_eq!(
        r,
        "true true audioprocess 0.064 256 1 256 0.25 true 0.096 8 true true"
    );
}

#[test]
fn a_node_with_only_its_output_connected_plays_what_the_page_writes() {
    // The pattern of games that synthesise their own sound: no input, the output to the speakers.
    let r = run(r#"
        const ctx = new OfflineAudioContext(2, 1024, 8000);
        const spn = ctx.createScriptProcessor(256, 0, 2);
        const lone = ctx.createScriptProcessor(256, 1, 1);
        let events = 0, loneEvents = 0;
        spn.onaudioprocess = e => {
          events++;
          e.outputBuffer.getChannelData(0).fill(0.5);
          e.outputBuffer.getChannelData(1).fill(-0.5);
        };
        lone.onaudioprocess = () => loneEvents++;
        spn.connect(ctx.destination);
        ctx.startRendering().then(b => {
          const l = b.getChannelData(0), r = b.getChannelData(1);
          out = [events, loneEvents, spn.channelCount, l[511], l[512], r[1023]].join(' ');
        });
    "#);
    assert_eq!(r, "4 0 0 0 0.5 -0.5");
}

#[test]
fn create_script_processor_checks_its_arguments_and_the_channel_config_is_fixed() {
    let r = run(r#"
        const ctx = new OfflineAudioContext(1, 128, 8000);
        const err = f => { try { f(); return 'none'; } catch (e) { return e.name; } };
        const log = [
          err(() => ctx.createScriptProcessor(100)),
          err(() => ctx.createScriptProcessor(256, 0, 0)),
          err(() => ctx.createScriptProcessor(256, 33, 1)),
          err(() => ctx.createScriptProcessor(256, 1, 33)),
        ];
        const spn = ctx.createScriptProcessor();
        log.push(spn.bufferSize, spn.channelCount, spn.channelCountMode, spn.numberOfInputs,
                 spn.numberOfOutputs, spn instanceof ScriptProcessorNode,
                 spn.onaudioprocess === null);
        log.push(err(() => { spn.channelCount = 1; }), err(() => { spn.channelCount = 2; }),
                 err(() => { spn.channelCountMode = 'max'; }),
                 err(() => { spn.channelCountMode = 'explicit'; }));
        const b = new AudioBuffer({ length: 4, sampleRate: 8000 });
        const e = new AudioProcessingEvent('x', { playbackTime: 3, inputBuffer: b, outputBuffer: b });
        log.push(e.playbackTime, e.inputBuffer === b, e.isTrusted);
        log.push(err(() => new AudioProcessingEvent('x', { playbackTime: 3 })));
        out = log.join(' ');
    "#);
    assert_eq!(
        r,
        "IndexSizeError IndexSizeError IndexSizeError IndexSizeError 512 2 explicit 1 1 true true \
         NotSupportedError none NotSupportedError none 3 true false TypeError"
    );
}

#[test]
fn an_audio_context_fires_audioprocess_as_it_plays() {
    // A real-time context (silent output): events come at the rate the output takes the buffers,
    // each a buffer later in playback time.
    let mut page = page();
    page.engine().set_media_config(MediaConfig {
        autoplay: AutoplayPolicy::Allowed,
        silent: true,
        ..Default::default()
    });
    eval(
        &mut page,
        r#"
        var ctx = new AudioContext();
        var auto = ctx.createScriptProcessor();
        var spn = ctx.createScriptProcessor(1024, 0, 1);
        var times = [];
        spn.onaudioprocess = e => {
          times.push(e.playbackTime);
          e.outputBuffer.getChannelData(0).fill(0.1);
        };
        spn.connect(ctx.destination);
        'ok'
    "#,
    );
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline && eval(&mut page, "times.length >= 4") != "true" {
        page.turn();
        std::thread::sleep(Duration::from_millis(5));
    }
    let r = eval(
        &mut page,
        "[times.length >= 4, times.every((t, i) => i == 0 || \
         Math.abs(t - times[i - 1] - 1024 / ctx.sampleRate) < 1e-9), \
         [256, 512, 1024, 2048, 4096, 8192, 16384].includes(auto.bufferSize)].join(' ')",
    );
    assert_eq!(r, "true true true");
}
