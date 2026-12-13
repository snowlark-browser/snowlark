// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! All of this crate's integration tests in one test binary (one link instead of 29 or more; each file
//! below is a module, so a test's name is `<file>::<test>`: `--test it csp::` runs one file's tests).
//! A new file in `tests/` needs one `mod` line here; `every_test_file_is_listed` fails if it is missing.
//! A test that needs a process of its own (process-wide state it changes) gets its own `[[test]]`
//! target in Cargo.toml instead.

mod accent_color;
mod anchor_position;
mod animated_images;
mod audio_context;
mod audio_output;
mod backface_visibility;
mod begin_frames;
mod bench;
mod block_formatting;
mod browser_navigation;
mod cache_storage;
mod cached_document;
mod canvas_colors;
mod canvas_paths;
mod canvas_text;
mod channel;
mod clip_path;
mod close_watcher;
mod compat_mouse;
mod components;
mod compositor_animations;
mod console;
mod content_filter;
mod content_visibility;
mod cookie_store;
mod cross_origin;
mod csp;
mod css_object_events;
mod css_play_state;
mod cue;
mod details;
mod devtools_node;
mod dialog;
mod dir_lang;
mod disabled_controls;
mod discarded_frames;
mod dispatch_path;
mod display_animation;
mod drag_and_drop;
mod editing;
mod element_reflection;
mod elements_from_point;
mod eme;
mod eventsource;
mod exec_command;
mod fetch_body;
mod fetch_streaming;
mod filters;
mod find;
mod focus_chain;
mod focus_fixup;
mod focus_visible;
mod form_controls;
mod form_pseudo_classes;
mod forms;
mod fragments;
mod frames;
mod fullscreen;
mod gamepad;
mod gc;
mod geolocation;
mod geometry;
mod hidden_load;
mod hit_replaced;
mod html_parsing_methods;
mod image_document;
mod image_map;
mod ime;
mod indexeddb;
mod inert;
mod inline_formatting;
mod intersection;
mod keyboard_editing;
mod line_height_units;
mod live_collections;
mod loading;
mod marker_animation;
mod mask_clip;
mod mask_composite;
mod mask_reference;
mod media;
mod media_capabilities;
mod media_session;
mod mouse_coordinates;
mod net_apis;
mod offscreen;
mod opener_policy;
mod origin_clean;
mod page;
mod page_reachable_panics;
mod password_forms;
mod picker_activation;
mod pointer_boundary;
mod pointer_capture;
mod pointer_cursor;
mod popover;
mod popups;
mod press_outcome;
mod query_filter;
mod render;
mod reporting_observer;
mod resize;
mod script_animation_frames;
mod script_processor;
mod scroll_anchoring;
mod scroll_snap;
mod scroll_timelines;
mod selector_queries;
mod service_worker;
mod session_history;
mod shadow_dom;
mod shadow_input;
mod shadow_render;
mod skip_ink;
mod starting_style;
mod storage_manager;
mod streams;
mod subtle;
mod svg_dom;
mod svg_use_paint;
mod text_stroke;
mod timeline;
mod touch_events;
mod trusted_types;
mod typed_om;
mod urlpattern;
mod user_action_top_layer;
mod user_agent;
mod wasm_streaming;
mod wasm_tasks;
mod web_audio;
mod web_locks;
mod web_storage;
mod webgl;
mod webgl2;
mod webgl_ext;
mod webgl_lost;
mod wheel_legacy;
mod xpath;

/// `autotests = false` means a file in `tests/` that is not a module above would never run.
#[test]
fn every_test_file_is_listed() {
    let listed = include_str!("it.rs");
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let mut missing = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let name = entry.unwrap().file_name().into_string().unwrap();
        let Some(stem) = name.strip_suffix(".rs") else {
            continue;
        };
        if stem != "it" && !listed.lines().any(|l| l.trim() == format!("mod {stem};")) {
            missing.push(name);
        }
    }
    assert!(
        missing.is_empty(),
        "add `mod <name>;` to tests/it.rs for: {missing:?}"
    );
}
