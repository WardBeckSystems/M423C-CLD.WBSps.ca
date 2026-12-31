// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! The blocks of the CLD (Crazy Long Delay) in a run that is the same each time, with noise in the input and in the line:
//! each sample, its place, the meters and the bytes of the file, compared with `tests/golden/recorded-blocks.json`
//! (WardBeckSystems/WBSps.ca-Site-building-tools#64).
//!
//! The test gives the clock (wbs-pass-proof `TestClock`). Nobody waits two hours: the test fills the places of the line that
//! the outputs play, and puts the write head just before the longest delay.
//!
//! A meant change of the sound: `WBS_GOLDEN_BLESS=1 cargo test -p wbs-cld recorded`, then commit the file. The whole
//! recording: `WBS_RECORD_FILE=<file>`.

use super::{CldClerk, Worker};
use crate::line::{Keeper, Line};
use crate::ring::{ring_frames, ring_path};
use crate::{state, Cld, TAP_DELAYS_MINUTES, TEST_STATE};
use serde_json::{json, Map, Value};
use std::io::{Read, Seek, SeekFrom, Write};
use std::time::{Duration, Instant};
use wbs_pass_proof::{Noise, Recording, TestClock};
use wbs_rackio::block_loop::BlockWorker;
use wbs_rackio::lock;
use wbs_rackio::opener::Opener;

const RATE: u32 = 48_000;
/// The time between two passes, and its frames at 48 kHz.
const STEP: Duration = Duration::from_millis(2);
const STEP_FRAMES: usize = 96;
/// The width of each source of the test, by its number.
const WIDTHS: [usize; 2] = [2, 3];

fn time(rate: u32) -> (u64, Instant) {
    (TestClock::media_now(rate), TestClock::now())
}

/// Gives the name of source `source_index`.
pub(super) fn source_name(source_index: usize) -> String {
    format!("test-cld-source-{}", source_index + 1)
}

/// Opens the file of the line as it is on disk.
fn file_at(frame: u64, width: usize) -> std::fs::File {
    let mut file = std::fs::OpenOptions::new().read(true).write(true).open(ring_path()).expect("the line is there");
    file.seek(SeekFrom::Start(frame % ring_frames(RATE) * width as u64 * 2)).expect("a place in the line");
    file
}

/// Puts `frame_count` frames of noise into the line at `frame`.
fn fill(frame: u64, width: usize, frame_count: usize) {
    let mut noise = frame | 1;
    let bytes: Vec<u8> = (0..frame_count * width)
        .flat_map(|_| {
            noise = noise.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            ((noise >> 50) as i16 - 8192).to_le_bytes()
        })
        .collect();
    file_at(frame, width).write_all(&bytes).expect("written");
}

/// The CLD with its sources, driven by the test.
pub(super) struct Studio {
    pub(super) worker: Worker,
    keeper: Keeper,
    sources: Vec<Noise>,
    recording: Recording,
    pass: usize,
}

impl Studio {
    /// Makes the CLD as new.
    pub(super) fn new() -> Studio {
        for output in std::mem::take(&mut *lock(state())).outputs {
            wbs_mxl::unregister_flow(&output.flow_id);
            output.close();
        }
        TestClock::start_again();
        let mut sources: Vec<Noise> = WIDTHS.iter().enumerate().map(|(source_index, width)| Noise::new(&source_name(source_index), *width, 0.3)).collect();
        sources.iter_mut().for_each(|source| source.write(STEP_FRAMES)); // their places are the clock's
        let (line, keeper) = Line::new();
        let mut studio = Studio { worker: Worker::new(time, line, Opener::new(1)), keeper, sources, recording: Recording::new("wbs-cld-"), pass: 0 };
        // The first outputs, before the first block goes into them.
        studio.worker.rewire();
        studio.look();
        studio.recording.follow();
        studio
    }

    /// Takes another source, with a new worker as `run` makes it.
    pub(super) fn patch(&mut self, source: &str) {
        lock(state()).source = source.to_string();
        let (line, keeper) = Line::new();
        self.worker = Worker::new(time, line, Opener::new(1));
        self.keeper.look(TestClock::now()); // the disk thread of the old worker writes what is left
        self.keeper = keeper;
        self.settle();
    }

    /// Lets the worker take a change while the clock stands still.
    pub(super) fn settle(&mut self) {
        for _look in 0..4 {
            self.worker.pass();
            self.recording.follow();
            self.look();
            self.recording.follow();
        }
        self.worker.pass();
        self.recording.take();
    }

    /// Does one look of the opener thread and of the disk thread. Why: the test has no thread, so that each run is the same.
    pub(super) fn look(&mut self) {
        self.worker.opener.desk().look(TestClock::now(), &mut CldClerk);
        self.keeper.look(TestClock::now());
    }

    /// Moves the clock one step on, and writes each source that `runs`.
    pub(super) fn feed(&mut self, runs: bool) {
        TestClock::advance(STEP);
        self.pass += 1;
        for (source_index, source) in self.sources.iter_mut().enumerate() {
            // Each source rests one pass in seven, another one each time, and gives its frames on the next.
            let place = (self.pass + source_index) % 7;
            if runs && place != 0 {
                source.write(if place == 1 { 2 * STEP_FRAMES } else { STEP_FRAMES });
            }
        }
    }

    /// Does `passes` recorded passes.
    pub(super) fn run(&mut self, passes: usize, runs: bool) {
        for _pass in 0..passes {
            self.feed(runs);
            self.worker.pass();
            self.look();
            self.recording.take();
        }
    }

    /// Puts the write head 50 milliseconds before the end of the longest delay, with noise where the outputs play.
    pub(super) fn go_to_the_longest_delay(&mut self) {
        let write_head = u64::from(TAP_DELAYS_MINUTES[3]) * 60 * u64::from(RATE) - 2400;
        let width = lock(state()).channels;
        lock(state()).written = write_head / 2;
        self.settle(); // what waits for the disk is written before the noise
        for minutes in TAP_DELAYS_MINUTES {
            fill(write_head.saturating_sub(u64::from(minutes) * 60 * u64::from(RATE)), width, 3 * RATE as usize);
        }
        lock(state()).written = write_head;
        self.settle();
    }

    /// Makes the source again, with `channels` channels, as its writer does.
    pub(super) fn make_again(&mut self, channels: usize) {
        let before = std::mem::replace(&mut self.sources[0], Noise::new(&source_name(0), channels, 0.2));
        before.flow.close();
        self.sources[0].write(STEP_FRAMES);
    }

    /// Gives the digest of the outputs until now, and GET /api/cld as text, without the path of the file.
    fn result(&self) -> Value {
        let mut status = crate::status();
        status["ring"]["path"] = Value::Null;
        json!({"flows": self.recording.digests(), "status": status.to_string()})
    }
}

/// Gives the frames of the line from `frame` as one number (Fowler-Noll-Vo, 64 bits).
fn digest_of_the_line(frame: u64, width: usize, frame_count: usize) -> Value {
    let mut bytes = vec![0; frame_count * width * 2];
    file_at(frame, width).read_exact(&mut bytes).expect("read");
    json!(format!("{:016x}", bytes.iter().fold(0xcbf2_9ce4_8422_2325u64, |hash, byte| (hash ^ u64::from(*byte)).wrapping_mul(0x100_0000_01b3))))
}

#[test]
fn the_recorded_blocks_are_the_same() {
    let _alone = lock(&TEST_STATE);
    let mut results = Map::new();
    let mut studio = Studio::new();
    studio.settle();
    studio.run(40, true); // no input, ENABLE off
    studio.patch(&source_name(0));
    studio.run(100, true);
    lock(state()).enable = true;
    studio.settle();
    studio.run(300, true);
    studio.run(100, false); // the input stands still: silence
    studio.run(100, true);
    results.insert("filling".into(), studio.result());

    // The longest output starts, and a second later the line goes over the end of the file.
    studio.go_to_the_longest_delay();
    studio.run(700, true);
    results.insert("playing".into(), studio.result());

    // The worker of no source goes on in the same line; then a wider source empties it.
    studio.patch("");
    results.insert("line before the end".into(), digest_of_the_line(ring_frames(RATE) - 40_000, 2, 40_000));
    results.insert("line after the end".into(), digest_of_the_line(0, 2, 10_000));
    studio.run(200, true);
    results.insert("no source".into(), studio.result());
    studio.patch(&source_name(1));
    studio.run(200, true);
    results.insert("wider".into(), studio.result());
    lock(state()).enable = false;
    studio.settle();
    studio.run(50, true);
    results.insert("off".into(), studio.result());

    studio.recording.write_file();
    *lock(state()) = Cld::default();
    let golden = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/recorded-blocks.json");
    Recording::check(&golden, &Value::Object(results));
}
