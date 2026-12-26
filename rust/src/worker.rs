// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! The audio worker of the CLD (Crazy Long Delay): one thread reads the input, writes it into the delay line while ENABLE is on, and
//! writes the four outputs.
//!
//! Why a separate file: the audio thread is one job, apart from the API (Application Programming Interface), the line format and the saved state. Used
//! by: lib.rs (`start`), api.rs (`run` after a new source).

use crate::line_clock::{LineClock, Pass};
use crate::ring::{ring_frames, tap_block, Ring};
use crate::{out_flow_id, out_label, state, TAP_DELAYS_MINUTES};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use wbs_mxl::{engine, media_now, MxlFlow};
use wbs_rackio::{lock, peaks_at_rate, Reader, MAX_BLOCK, MAX_CHANNELS, RING_S};

/// The worker that runs holds this. Why: the worker of a new source goes on in the same line, where the old one stopped.
static WORKING: Mutex<()> = Mutex::new(());

/// Starts the worker again: stops the old thread and starts a new one.
///
/// Why: a new source needs a new reader; the start and an idle POST need a worker.
pub(crate) fn run() {
    let old = lock(state()).stop.take();
    if let Some(stop_flag) = old {
        stop_flag.store(true, Ordering::Release);
    }
    let stop = Arc::new(AtomicBool::new(false));
    lock(state()).stop = Some(stop.clone());
    std::thread::Builder::new().name("cld".into()).spawn(move || {
        let _one = lock(&WORKING);
        worker(&stop);
    }).ok();
}

/// Makes the four outputs at this width and rate (silence until something is written). A new width or rate empties
/// the line.
///
/// Why: the outputs are as wide as the input.
fn open_outputs(channel_count: usize, rate: u32) {
    {
        let current = lock(state());
        if current.outputs.len() == 4 && current.channels == channel_count && current.rate == rate {
            return;
        }
    }
    let old = std::mem::take(&mut lock(state()).outputs);
    for flow in old {
        wbs_mxl::unregister_flow(&flow.flow_id);
        flow.close();
    }
    let mxl_engine = engine();
    let outputs: Vec<Arc<MxlFlow>> = TAP_DELAYS_MINUTES
        .iter()
        .map(|&minutes| {
            let flow = Arc::new(MxlFlow::new(&mxl_engine.shm_base_dir(), &mxl_engine.domain_id(), &out_flow_id(minutes), &out_label(minutes), rate, channel_count, rate as usize * RING_S, 256, "rack"));
            wbs_mxl::register_flow(flow.clone());
            flow
        })
        .collect();
    wbs_log::info("cld", &format!("writing wbs-cld-15 … -120 ({channel_count} ch, {rate} Hz)"));
    let mut current = lock(state());
    current.outputs = outputs;
    // A new width or rate: the line starts empty.
    if current.channels != channel_count || current.rate != rate {
        current.written = 0;
    }
    if current.rate != rate {
        current.clock = LineClock::default();
    }
    current.channels = channel_count;
    current.rate = rate;
    current.out_peak = Default::default();
}

/// The loop of the CLD until `stop`: opens the input (again each second while it is missing or stands still), reads a
/// block (or silence, line_clock.rs), reads the four taps, writes the block into the line while ENABLE is on, and writes the
/// outputs.
///
/// Why: the line must run on even when the input is gone, with one frame for each frame of the clock.
fn worker(stop: &AtomicBool) {
    let source = lock(state()).source.clone();
    let mut reader: Option<Reader> = None;
    let mut cursor = 0usize;
    let mut tries = Instant::now() - Duration::from_secs(10);
    let mut ring: Option<Ring> = None;
    while !stop.load(Ordering::Acquire) {
        // Open the input (again), each second.
        if !source.is_empty() && reader.is_none() && tries.elapsed() >= Duration::from_secs(1) {
            tries = Instant::now();
            match Reader::open(&source) {
                Some(opened) if (1..=MAX_CHANNELS).contains(&opened.channels()) => {
                    cursor = opened.head().unwrap_or(0);
                    let mut current = lock(state());
                    current.source_label = opened.label();
                    current.error.clear();
                    drop(current);
                    open_outputs(opened.channels(), opened.rate());
                    ring = None;
                    reader = Some(opened);
                }
                Some(opened) => lock(state()).error = format!("INPUT: {} channels (1 … {MAX_CHANNELS})", opened.channels()),
                None => lock(state()).error = format!("INPUT: {source} not found"),
            }
        }
        if lock(state()).outputs.is_empty() {
            open_outputs(2, 48000);
        }
        // The new frames of the input (None: no input), then the time, then what is due.
        let mut avail = None;
        if let Some(open_reader) = &reader {
            match open_reader.head() {
                Some(head) => {
                    let ring_length = open_reader.len().max(1);
                    let available = (head + ring_length - cursor) % ring_length;
                    if available > MAX_BLOCK {
                        cursor = (head + ring_length - MAX_BLOCK) % ring_length;
                    }
                    avail = Some(available.min(MAX_BLOCK));
                }
                None => reader = None,
            }
        }
        let (enable, channel_count, rate, write_head, outputs, mut clock) = { let current = lock(state()); (current.enable, current.channels.max(1), current.rate.max(1), current.written, current.outputs.clone(), current.clock.clone()) };
        let now = media_now(rate);
        clock.look(now, Instant::now(), rate);
        // After a gap longer than the line (the Tap slept), nothing in it is of use: it starts empty.
        let lost = clock.behind(now) > ring_frames(rate);
        if lost {
            clock.jump(now);
        }
        let pass = clock.pass(now, avail, rate);
        let (block, more) = match (&pass, &reader) {
            (Pass::Input { skip, frame_count }, Some(open_reader)) => {
                let ring_length = open_reader.len().max(1);
                let from = (cursor + skip) % ring_length;
                cursor = (from + frame_count) % ring_length;
                let mut channels = open_reader.read(from, *frame_count);
                channels.resize(channel_count, Vec::new()); // A flow that closed under the read gives no channels: silence.
                channels.iter_mut().for_each(|channel| channel.resize(*frame_count, 0.0));
                (channels, false)
            }
            (Pass::Silence { frame_count, more }, _) => (vec![vec![0.0f32; *frame_count]; channel_count], *more),
            _ => (Vec::new(), false),
        };
        clock.done(&pass);
        // An input that stands still is opened again each second. Why: a flow that was made again has a new ring.
        if matches!(pass, Pass::Silence { .. }) && avail == Some(0) && tries.elapsed() >= Duration::from_secs(1) {
            reader = None;
        }
        let frame_count = block.first().map_or(0, Vec::len);
        {
            let mut current = lock(state());
            current.clock = clock;
            if lost {
                current.written = 0;
            }
        }
        if frame_count == 0 {
            std::thread::sleep(Duration::from_millis(5));
            continue;
        }
        let write_head = if lost { 0 } else { write_head };
        let mut played: Vec<Vec<Vec<f64>>> = vec![vec![vec![0.0; frame_count]; channel_count]; 4];
        if enable {
            if ring.as_ref().is_none_or(|existing| existing.channel_count != channel_count || existing.frames != ring_frames(rate)) {
                match Ring::open(channel_count, rate) {
                    Ok(opened) => ring = Some(opened),
                    Err(error) => { lock(state()).error = format!("the delay line: {error}"); ring = None; }
                }
            }
            if let Some(line) = &ring {
                // Read the four taps before this block is written over the oldest frames (not while the line catches up).
                for (tap_index, &minutes) in TAP_DELAYS_MINUTES.iter().enumerate().filter(|_| !more) {
                    match tap_block(line, write_head, frame_count, minutes as u64 * 60 * rate as u64) {
                        Ok(delayed) => played[tap_index] = delayed,
                        Err(error) => lock(state()).error = format!("the delay line: {error}"),
                    }
                }
                if let Err(error) = line.write(write_head, &block, frame_count) {
                    lock(state()).error = format!("the delay line: {error}");
                }
                // (ENABLE came off or on in this pass: the line starts empty, so keep its 0)
                let mut current = lock(state());
                if current.written == write_head {
                    current.written = write_head + frame_count as u64;
                }
            }
        } else {
            ring = None; // Off: the file is closed (it stays on disk, sparse).
        }
        // The line catches up with the clock: the time of these frames is gone, so they are not for the outputs.
        if more {
            continue;
        }
        {
            let mut current = lock(state());
            peaks_at_rate(&block, &mut current.in_peak, rate);
            for (tap_index, tap_audio) in played.iter().enumerate() {
                let samples: Vec<Vec<f32>> = tap_audio.iter().map(|channel| channel.iter().map(|sample| *sample as f32).collect()).collect();
                peaks_at_rate(&samples, &mut current.out_peak[tap_index], rate);
            }
        }
        for (flow, tap_audio) in outputs.iter().zip(played.iter()) {
            wbs_mxl::write_planar(flow, tap_audio);
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}
