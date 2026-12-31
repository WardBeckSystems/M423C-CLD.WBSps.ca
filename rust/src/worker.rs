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
use wbs_rackio::block_loop::BlockWorker;
use wbs_rackio::{lock, peaks_at_rate, Reader, MAXIMUM_BLOCK, MAXIMUM_CHANNELS, RING_SECONDS};

/// The worker that runs holds this. Why: the worker of a new source goes on in the same line, where the old one stopped.
static WORKING: Mutex<()> = Mutex::new(());

/// Starts the worker again: stops the old thread and starts a new one.
///
/// Why: a new source needs a new reader; the start and an idle POST need a worker.
pub(crate) fn run() {
    let stop = take_over();
    std::thread::Builder::new().name("cld".into()).spawn(move || {
        let _one = lock(&WORKING);
        worker(&stop);
    }).ok();
}

/// Stops the worker that runs and gives the stop flag of the next one. Why: in one step, so that two requests at the
/// same moment do not lose a flag: the worker of a lost flag would never stop.
fn take_over() -> Arc<AtomicBool> {
    let stop = Arc::new(AtomicBool::new(false));
    if let Some(old) = lock(state()).stop.replace(stop.clone()) {
        old.store(true, Ordering::Release);
    }
    stop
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
            let flow = Arc::new(MxlFlow::new(&mxl_engine.shared_memory_base_folder(), &mxl_engine.domain_id(), &out_flow_id(minutes), &out_label(minutes), rate, channel_count, rate as usize * RING_SECONDS, 256, "rack"));
            wbs_mxl::register_flow(flow.clone());
            flow
        })
        .collect();
    wbs_log::information("cld", &format!("writing wbs-cld-15 … -120 ({channel_count} ch, {rate} Hz)"));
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

/// One block of the input (or of silence), and where the line is for it.
struct Block {
    /// The frames that go into the line, one vector for each channel. Empty: nothing is due.
    audio: Vec<Vec<f32>>,
    frame_count: usize,
    channel_count: usize,
    rate: u32,
    /// ENABLE, as it was when the block was taken.
    enable: bool,
    /// The line frame where this block goes.
    write_head: u64,
    /// The line catches up with the clock: these frames are not for the outputs.
    more: bool,
    outputs: Vec<Arc<MxlFlow>>,
}

/// What the four outputs play for one block: for each tap, one vector for each channel.
type Played = Vec<Vec<Vec<f64>>>;

/// What the worker keeps from one pass to the next.
///
/// Why: `pass` (wbs_rackio `BlockWorker`) does one block and comes back, so a test can drive the line one pass at a time.
struct Worker {
    source: String,
    /// The delay line on disk, open while ENABLE is on.
    ring: Option<Ring>,
    reader: Option<Reader>,
    /// The read position in the ring of the input.
    cursor: usize,
    /// The last try to open the input. Why no `block_loop::Every`: the reopen of an input that stands still also asks how
    /// long ago the last try was, and does not start a new period.
    tries: Instant,
    /// The media clock (samples at this rate) and the monotonic clock at the same moment. A test gives its own.
    time: fn(u32) -> (u64, Instant),
}

/// Gives the media clock and the monotonic clock now.
fn time_now(rate: u32) -> (u64, Instant) {
    (media_now(rate), Instant::now())
}

impl Worker {
    /// Makes the worker of the source that is set now, with no input open yet.
    fn new() -> Worker {
        Worker { source: lock(state()).source.clone(), ring: None, reader: None, cursor: 0, tries: Instant::now() - Duration::from_secs(10), time: time_now }
    }

    /// Opens the input (again), at most once a second.
    fn open_input(&mut self) {
        if self.source.is_empty() || self.reader.is_some() || self.tries.elapsed() < Duration::from_secs(1) {
            return;
        }
        self.tries = Instant::now();
        match Reader::open(&self.source) {
            Some(opened) if (1..=MAXIMUM_CHANNELS).contains(&opened.channels()) => self.follow_input(opened),
            Some(opened) => lock(state()).error = format!("INPUT: {} channels (1 … {MAXIMUM_CHANNELS})", opened.channels()),
            None => lock(state()).error = format!("INPUT: {} not found", self.source),
        }
    }

    /// Takes the input that was just opened, from its head: the outputs get its width and rate.
    fn follow_input(&mut self, opened: Reader) {
        self.cursor = opened.head().unwrap_or(0);
        let mut current = lock(state());
        current.source_label = opened.label();
        current.error.clear();
        drop(current);
        open_outputs(opened.channels(), opened.rate());
        self.ring = None;
        self.reader = Some(opened);
    }

    /// Gives how many new frames the input has, at most MAXIMUM_BLOCK (None: no input). A reader that is too far behind skips.
    fn new_frames(&mut self) -> Option<usize> {
        let open_reader = self.reader.as_ref()?;
        let Some(head) = open_reader.head() else {
            self.reader = None;
            return None;
        };
        let ring_length = open_reader.ring_length().max(1);
        let available = (head + ring_length - self.cursor) % ring_length;
        if available > MAXIMUM_BLOCK {
            self.cursor = (head + ring_length - MAXIMUM_BLOCK) % ring_length;
        }
        Some(available.min(MAXIMUM_BLOCK))
    }

    /// Gives the frames of this pass (input or silence, line_clock.rs) and if the line is still behind after them.
    fn take_frames(&mut self, pass: &Pass, channel_count: usize) -> (Vec<Vec<f32>>, bool) {
        match (pass, &self.reader) {
            (Pass::Input { skip, frame_count }, Some(open_reader)) => {
                let ring_length = open_reader.ring_length().max(1);
                let from = (self.cursor + skip) % ring_length;
                self.cursor = (from + frame_count) % ring_length;
                let mut channels = open_reader.read(from, *frame_count);
                channels.resize(channel_count, Vec::new()); // A flow that closed under the read gives no channels: silence.
                channels.iter_mut().for_each(|channel| channel.resize(*frame_count, 0.0));
                (channels, false)
            }
            (Pass::Silence { frame_count, more }, _) => (vec![vec![0.0f32; *frame_count]; channel_count], *more),
            _ => (Vec::new(), false),
        }
    }

    /// Looks at the input and the clock, and takes the block that is due. It moves the clock of the line past it.
    fn next_block(&mut self) -> Block {
        // The new frames of the input (None: no input), then the time, then what is due.
        let available = self.new_frames();
        let (enable, channel_count, rate, write_head, outputs, mut clock) = { let current = lock(state()); (current.enable, current.channels.max(1), current.rate.max(1), current.written, current.outputs.clone(), current.clock.clone()) };
        let (now, at) = (self.time)(rate);
        clock.look(now, at, rate);
        // After a gap longer than the line (the Tap slept), nothing in it is of use: it starts empty.
        let lost = clock.behind(now) > ring_frames(rate);
        if lost {
            clock.jump(now);
        }
        let pass = clock.pass(now, available, rate);
        let (audio, more) = self.take_frames(&pass, channel_count);
        clock.done(&pass);
        // An input that stands still is opened again each second. Why: a flow that was made again has a new ring.
        if matches!(pass, Pass::Silence { .. }) && available == Some(0) && self.tries.elapsed() >= Duration::from_secs(1) {
            self.reader = None;
        }
        let frame_count = audio.first().map_or(0, Vec::len);
        let mut current = lock(state());
        current.clock = clock;
        if lost {
            current.written = 0;
        }
        Block { audio, frame_count, channel_count, rate, enable, write_head: if lost { 0 } else { write_head }, more, outputs }
    }

    /// Opens the delay line, when it is closed or has another width or rate.
    fn open_line(&mut self, channel_count: usize, rate: u32) {
        if self.ring.as_ref().is_some_and(|existing| existing.channel_count == channel_count && existing.frames == ring_frames(rate)) {
            return;
        }
        match Ring::open(channel_count, rate) {
            Ok(opened) => self.ring = Some(opened),
            Err(error) => {
                lock(state()).error = format!("the delay line: {error}");
                self.ring = None;
            }
        }
    }

    /// Runs the block through the delay line while ENABLE is on. Gives what the four outputs play (silence when off).
    fn run_line(&mut self, block: &Block) -> Played {
        let mut played: Played = vec![vec![vec![0.0; block.frame_count]; block.channel_count]; 4];
        if !block.enable {
            self.ring = None; // Off: the file is closed (it stays on disk, sparse).
            return played;
        }
        self.open_line(block.channel_count, block.rate);
        if let Some(line) = &self.ring {
            // Read the four taps before this block is written over the oldest frames (not while the line catches up).
            if !block.more {
                read_taps(line, block, &mut played);
            }
            write_line(line, block);
        }
        played
    }
}

/// Reads what each output plays for this block from the delay line.
fn read_taps(line: &Ring, block: &Block, played: &mut Played) {
    for (tap_index, &minutes) in TAP_DELAYS_MINUTES.iter().enumerate() {
        match tap_block(line, block.write_head, block.frame_count, minutes as u64 * 60 * block.rate as u64) {
            Ok(delayed) => played[tap_index] = delayed,
            Err(error) => lock(state()).error = format!("the delay line: {error}"),
        }
    }
}

/// Writes the block into the delay line and moves the write head.
fn write_line(line: &Ring, block: &Block) {
    if let Err(error) = line.write(block.write_head, &block.audio, block.frame_count) {
        lock(state()).error = format!("the delay line: {error}");
    }
    // (ENABLE came off or on in this pass: the line starts empty, so keep its 0)
    let mut current = lock(state());
    if current.written == block.write_head {
        current.written = block.write_head + block.frame_count as u64;
    }
}

/// Holds the peaks of the input and of each output, and writes the outputs.
fn write_outputs(block: &Block, played: &Played) {
    {
        let mut current = lock(state());
        peaks_at_rate(&block.audio, &mut current.in_peak, block.rate);
        for (tap_index, tap_audio) in played.iter().enumerate() {
            let samples: Vec<Vec<f32>> = tap_audio.iter().map(|channel| channel.iter().map(|sample| *sample as f32).collect()).collect();
            peaks_at_rate(&samples, &mut current.out_peak[tap_index], block.rate);
        }
    }
    for (flow, tap_audio) in block.outputs.iter().zip(played.iter()) {
        wbs_mxl::write_planar(flow, tap_audio);
    }
}

impl BlockWorker for Worker {
    /// Opens the input when it is missing, and makes the outputs (48 kHz stereo until an input sets them).
    fn rewire(&mut self) {
        self.open_input();
        if lock(state()).outputs.is_empty() {
            open_outputs(2, 48000);
        }
    }

    /// Takes the block that is due, runs it through the delay line and writes the outputs. Gives the wait.
    fn mix_block(&mut self) -> Duration {
        let block = self.next_block();
        if block.frame_count == 0 {
            return Duration::from_millis(5);
        }
        let played = self.run_line(&block);
        // The line catches up with the clock: the time of these frames is gone, so they are not for the outputs.
        if block.more {
            return Duration::ZERO;
        }
        write_outputs(&block, &played);
        Duration::from_millis(2)
    }
}

/// Runs the CLD until `stop`: each pass opens the input (again each second while it is missing or stands still), reads a
/// block (or silence, line_clock.rs), reads the four taps, writes the block into the line while ENABLE is on, and writes
/// the outputs.
///
/// Why: the line must run on even when the input is gone, with one frame for each frame of the clock. Why not
/// `block_loop::run`: it asks real-time priority, and this thread runs at normal priority (it writes to the disk).
fn worker(stop: &AtomicBool) {
    let mut worker = Worker::new();
    while !stop.load(Ordering::Acquire) {
        std::thread::sleep(worker.pass());
    }
}

/// The unit tests of the worker: scripted passes, sample by sample.
#[cfg(test)]
#[path = "worker_tests.rs"]
mod tests;
