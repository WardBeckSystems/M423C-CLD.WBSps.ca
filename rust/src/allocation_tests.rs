// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! The proof that a warm pass of the CLD (Crazy Long Delay) allocates nothing, frees nothing and opens no file, and what
//! comes one look of the opener thread or of the disk thread later (WardBeckSystems/WBSps.ca-Site-building-tools#64). The
//! looks run between the passes, not counted: the reads and the writes of the line are in them.

use super::recording_tests::{source_name, Studio};
use crate::{state, Cld, TEST_STATE};
use wbs_pass_proof::{watch, Counting, Found};
use wbs_rackio::block_loop::BlockWorker;
use wbs_rackio::lock;

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// Checks `passes` passes, each by itself.
fn check(studio: &mut Studio, passes: usize, when: &str) {
    for pass in 0..passes {
        studio.feed(true);
        let found = watch(|| {
            studio.worker.pass();
        });
        assert_eq!(found, Found::NOTHING, "{when}, pass {pass}");
        studio.look();
    }
}

#[test]
fn a_warm_pass_allocates_nothing_and_opens_no_file() {
    let _alone = lock(&TEST_STATE);
    let mut studio = Studio::new();
    studio.settle();
    check(&mut studio, 100, "with no input");
    studio.patch(&source_name(0));
    check(&mut studio, 100, "with an input, ENABLE off");
    lock(state()).enable = true;
    check(&mut studio, 300, "while the line fills");
    studio.go_to_the_longest_delay();
    check(&mut studio, 700, "with four outputs playing");
    *lock(state()) = Cld::default();
}

/// Fills the line and gives true when an output that plays has a silent block.
fn is_silent(studio: &Studio) -> bool {
    studio.worker.played[0].first(2)[0].iter().all(|sample| *sample == 0.0)
}

/// ENABLE comes on while the disk thread is busy: the outputs go on in silence, and the line starts when the file is open.
#[test]
fn the_line_starts_when_the_file_is_open() {
    let _alone = lock(&TEST_STATE);
    let mut studio = Studio::new();
    studio.patch(&source_name(0));
    let sequence = || lock(state()).outputs[0].write_sequence();
    lock(state()).enable = true;
    let before = sequence();
    for _pass in 0..5 {
        studio.feed(true);
        studio.worker.pass();
    }
    assert!(sequence() >= before + 4, "the outputs go on");
    assert_eq!(lock(state()).written, 0);
    studio.look();
    studio.run(3, true);
    assert!(lock(state()).written > 0);
    *lock(state()) = Cld::default();
}

/// A disk that stands still for a second is not heard: the pieces that were read ahead play on, and the input waits in
/// memory. After more than two seconds the outputs are silent, and the face says why.
#[test]
fn a_busy_disk_is_not_heard_for_two_seconds() {
    let _alone = lock(&TEST_STATE);
    let mut studio = Studio::new();
    studio.patch(&source_name(0));
    lock(state()).enable = true;
    studio.settle();
    studio.go_to_the_longest_delay();
    studio.run(100, true);
    for pass in 0..800 {
        studio.feed(true);
        studio.worker.pass();
        assert!(!is_silent(&studio), "pass {pass} without the disk");
    }
    let written = lock(state()).written;
    for _pass in 0..400 {
        studio.feed(true);
        studio.worker.pass();
    }
    assert!(lock(state()).written < written + 400 * 96, "the line waits for the disk");
    studio.look();
    // The line catches up with the clock, and plays on.
    studio.run(200, true);
    assert!(!is_silent(&studio));
    assert!(lock(state()).written >= written + 550 * 96, "one frame of the line for each frame of the clock");
    *lock(state()) = Cld::default();
}

/// An input that its writer makes again comes back after the next look of the opener thread, with its new width.
#[test]
fn an_input_that_is_made_again_comes_back() {
    let _alone = lock(&TEST_STATE);
    let mut studio = Studio::new();
    studio.patch(&source_name(0));
    studio.run(50, true);
    studio.make_again(5);
    studio.feed(true);
    studio.worker.pass();
    assert!(studio.worker.reader.is_none());
    studio.look();
    studio.run(3, true);
    assert!(studio.worker.reader.is_some());
    assert_eq!({ let current = lock(state()); (current.channels, current.in_peak.len()) }, (5, 5));
    *lock(state()) = Cld::default();
}
