// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! The audio worker of the CLD (Crazy Long Delay): one thread reads the input, puts it into the delay line while ENABLE is on, and
//! writes the four outputs.
//!
//! Why a separate file: the audio thread is one job, apart from the API (Application Programming Interface), the line format and the saved state. Used
//! by: lib.rs (`start`), api.rs (`run` after a new source). The disk thread (line.rs) reads and writes the line, the
//! opener thread (wbs_rackio opener.rs, clerk.rs) opens the input and makes the outputs, and each buffer stays from pass to
//! pass, so that a pass opens no file, waits for no disk and allocates nothing
//! (WardBeckSystems/WBSps.ca-Site-building-tools#64; allocation_tests.rs is the proof).

use crate::clerk::CldClerk;
use crate::line::{longest_gap, Format, Line};
use crate::line_clock::{LineClock, Pass};
use crate::{state, Cld};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use wbs_mxl::media_now;
use wbs_rackio::block_loop::BlockWorker;
use wbs_rackio::opener::Opener;
use wbs_rackio::{hold_peak, lock, peaks_at_rate, real_time, Buffers, HeldReader, MAXIMUM_CHANNELS};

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

/// The time that a new worker waits for the disk at the most, before its first pass.
const WAIT_FOR_THE_DISK: Duration = Duration::from_secs(1);
/// The wait of a pass while the disk is too far behind to take a block.
const WAIT_FOR_ROOM: Duration = Duration::from_millis(1);

/// One block of the input (or of silence), and where the line is for it.
struct Block {
    /// The frames that go into the line. 0: nothing is due.
    frame_count: usize,
    channel_count: usize,
    rate: u32,
    /// ENABLE, as it was when the block was taken.
    enable: bool,
    /// The write head of the line in the state, as it was when the block was taken.
    written: u64,
    /// The line frame where this block goes (0: the line starts empty after a long gap).
    write_head: u64,
    /// The line catches up with the clock: these frames are not for the outputs.
    more: bool,
    /// The clock of the line after this block.
    clock: LineClock,
}

/// What the worker keeps from one pass to the next.
///
/// Why: `pass` (wbs_rackio `BlockWorker`) does one block and comes back, so a test can drive the line one pass at a time.
struct Worker {
    /// The delay line. Its file is open while ENABLE is on.
    line: Line,
    reader: Option<HeldReader>,
    /// The thread that opens and closes the input, and makes the outputs.
    opener: Opener,
    /// The media clock (samples at this rate) and the monotonic clock at the same moment. A test gives its own.
    time: fn(u32) -> (u64, Instant),
    /// The frames that go into the line, one vector for each channel.
    audio: Buffers<f32>,
    /// What the four outputs play.
    played: [Buffers<f64>; 4],
}

/// Gives the media clock and the monotonic clock now.
fn time_now(rate: u32) -> (u64, Instant) {
    (media_now(rate), Instant::now())
}

/// Gives the file of the line that the state asks for: none while ENABLE is off, or before the first outputs are there.
fn wanted_line(current: &Cld) -> Option<Format> {
    (current.enable && current.channels > 0).then_some((current.channels, current.rate))
}

impl Worker {
    /// Makes the worker of the source that is set now, with no input open yet.
    fn new(time: fn(u32) -> (u64, Instant), line: Line, mut opener: Opener) -> Worker {
        let mut current = lock(state());
        opener.want(0, &current.source, time(48_000).1);
        opener.ask(); // the outputs are there also with no input
        // Room for the widest flow, so that the audio thread never makes the lists longer.
        let current = &mut *current;
        for peaks in current.out_peak.iter_mut().chain([&mut current.in_peak]) {
            peaks.reserve(MAXIMUM_CHANNELS.saturating_sub(peaks.len()));
        }
        let mut worker = Worker { line, reader: None, opener, time, audio: Buffers::new(MAXIMUM_CHANNELS), played: std::array::from_fn(|_| Buffers::new(MAXIMUM_CHANNELS)) };
        worker.line.want(wanted_line(current), current.written);
        worker
    }

    /// Reads the frames of this pass (input or silence, line_clock.rs) into the block of the worker. Gives how many, and if
    /// the line is still behind after them.
    fn take_frames(&mut self, pass: &Pass, channel_count: usize) -> (usize, bool) {
        match (pass, &mut self.reader) {
            (Pass::Input { skip, frame_count }, Some(reader)) => {
                let audio = self.audio.silent(channel_count, *frame_count);
                if !reader.is_let_go() {
                    // A flow that is narrower leaves silence in the other channels.
                    let read = reader.read(skip + frame_count, skip + frame_count);
                    audio.iter_mut().zip(read).for_each(|(channel, samples)| channel.copy_from_slice(&samples[*skip..]));
                }
                (*frame_count, false)
            }
            (Pass::Silence { frame_count, more }, _) => {
                self.audio.silent(channel_count, *frame_count);
                (*frame_count, *more)
            }
            _ => (0, false),
        }
    }

    /// Looks at the input and the clock, and takes the block that is due.
    fn next_block(&mut self) -> Block {
        // The new frames of the input (None: no input), then the time, then what is due.
        let available = self.reader.as_mut().and_then(HeldReader::available);
        let (enable, channel_count, rate, written, mut clock) = { let current = lock(state()); (current.enable, current.channels.max(1), current.rate.max(1), current.written, current.clock.clone()) };
        let (now, at) = (self.time)(rate);
        clock.look(now, at, rate);
        // After a gap longer than the line (the Tap slept), nothing in it is of use: it starts empty.
        let lost = clock.behind(now) > longest_gap(rate);
        if lost {
            clock.jump(now);
        }
        let pass = clock.pass(now, available, rate);
        let (frame_count, more) = self.take_frames(&pass, channel_count);
        clock.done(&pass);
        Block { frame_count, channel_count, rate, enable, written, write_head: if lost { 0 } else { written }, more, clock }
    }

    /// Runs the block through the delay line while ENABLE is on and the file is open. The outputs are silent else. Gives
    /// the write head of the line after it.
    fn run_line(&mut self, block: &Block) -> u64 {
        let mut played = self.played.iter_mut();
        let outputs: [&mut [Vec<f64>]; 4] = std::array::from_fn(|_| played.next().map_or(&mut [][..], |buffers| buffers.silent(block.channel_count, block.frame_count)));
        let format = Some((block.channel_count, block.rate));
        self.line.want(format.filter(|_| block.enable), block.write_head);
        if !block.enable || !self.line.is_open() {
            return block.write_head;
        }
        // Read the four taps before this block is written over the oldest frames (not while the line catches up).
        if block.more { self.line.skip(block.rate) } else { self.line.read_taps(block.rate, outputs) }
        self.line.write(self.audio.first(block.channel_count), block.frame_count);
        block.write_head + block.frame_count as u64
    }

    /// Moves the line and its clock in the state, holds the peaks and writes the outputs, under one lock: the opener thread
    /// takes the outputs out under it before it closes them (clerk.rs).
    fn write_outputs(&self, block: &Block, write_head: u64) {
        let mut current = lock(state());
        let current = &mut *current;
        if (current.channels.max(1), current.rate.max(1)) != (block.channel_count, block.rate) {
            return; // The input came with another width or rate in this pass: the line starts empty.
        }
        current.clock = block.clock.clone();
        // (ENABLE came off or on in this pass: the line starts empty, so keep its 0)
        if current.written == block.written {
            current.written = write_head;
        }
        if block.frame_count == 0 || block.more {
            return;
        }
        peaks_at_rate(self.audio.first(block.channel_count), &mut current.in_peak, block.rate);
        for (tap_audio, peaks) in self.played.iter().zip(&mut current.out_peak) {
            peaks.resize(block.channel_count, 0.0);
            for (held_peak, channel) in peaks.iter_mut().zip(tap_audio.first(block.channel_count)) {
                hold_peak(held_peak, channel.iter().map(|sample| *sample as f32), block.frame_count, block.rate);
            }
        }
        for (flow, tap_audio) in current.outputs.iter().zip(&self.played) {
            wbs_mxl::write_planar(flow, tap_audio.first(block.channel_count));
        }
    }
}

impl BlockWorker for Worker {
    /// Takes the input that was opened, from its head, and meets the disk thread.
    fn rewire(&mut self) {
        let Worker { opener, reader, .. } = self;
        if let Some(gone) = reader.take_if(|open_reader| open_reader.is_let_go()) {
            opener.again(0, gone, (self.time)(48_000).1);
        }
        opener.meet(|_, opened| reader.replace(opened));
        let (wanted, written) = { let current = lock(state()); (wanted_line(&current), current.written) };
        self.line.want(wanted, written);
        self.line.meet();
    }

    /// Takes the block that is due, runs it through the delay line and writes the outputs. Gives the wait.
    fn mix_block(&mut self) -> Duration {
        // The disk is seconds behind: wait for it, as a write to a full disk queue does. The line catches up after it.
        if self.line.is_open() && !self.line.has_room() {
            return WAIT_FOR_ROOM;
        }
        let block = self.next_block();
        let write_head = if block.frame_count > 0 { self.run_line(&block) } else { block.write_head };
        self.write_outputs(&block, write_head);
        match (block.frame_count, block.more) {
            (0, _) => Duration::from_millis(5),
            // The line catches up with the clock: the time of these frames is gone, so they are not for the outputs.
            (_, true) => Duration::ZERO,
            _ => Duration::from_millis(2),
        }
    }
}

/// Runs the CLD until `stop`: each pass takes the input that was opened, reads a block (or silence, line_clock.rs), plays
/// the four taps, puts the block into the line while ENABLE is on, and writes the outputs.
///
/// Why: the line must run on even when the input is gone, with one frame for each frame of the clock. Why not
/// `block_loop::run`: it asks real-time priority, and this thread runs at normal priority. It is an audio thread all the
/// same: wbs_mxl leaves its file work to another thread. At the end the disk thread writes what is left, so that the worker
/// of a new source goes on in the same line.
fn worker(stop: &AtomicBool) {
    let mut worker = Worker::new(time_now, Line::start(), Opener::start("cld-open", 1, CldClerk));
    worker.line.wait_until_ready(WAIT_FOR_THE_DISK);
    real_time::declare_audio_thread();
    while !stop.load(Ordering::Acquire) {
        std::thread::sleep(worker.pass());
    }
}

/// The unit tests of the worker: scripted passes, sample by sample.
#[cfg(test)]
#[path = "worker_tests.rs"]
mod tests;

/// The recorded blocks of a run.
#[cfg(test)]
#[path = "recording_tests.rs"]
mod recording_tests;

/// The proof that a warm pass allocates nothing and opens no file, and what comes later.
#[cfg(test)]
#[path = "allocation_tests.rs"]
mod allocation_tests;
