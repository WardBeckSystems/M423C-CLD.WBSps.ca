// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! The tests of worker.rs, in their own file so that both stay readable: passes of the worker with a media clock of the
//! test, sample by sample.

use super::{CldClerk, Worker};
use crate::line::{Keeper, Line};
use crate::{out_flow_id, state, TAP_DELAYS_MINUTES, TEST_STATE};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use wbs_mxl::{engine, MxlFlow};
use wbs_rackio::block_loop::BlockWorker;
use wbs_rackio::opener::Opener;
use wbs_rackio::{lock, Reader, RING_SECONDS};

const RATE: u32 = 48_000;

/// The media clock of the test, in samples. It moves only when the test moves it.
static NOW: AtomicU64 = AtomicU64::new(1_000_000_000);

fn time_of_the_test(rate: u32) -> (u64, Instant) {
    static BASE: OnceLock<Instant> = OnceLock::new();
    let now = NOW.load(Ordering::SeqCst);
    (now, *BASE.get_or_init(Instant::now) + Duration::from_secs_f64((now - 1_000_000_000) as f64 / rate as f64))
}

/// Gives a registered flow that has its ring and keeps its own place.
fn source_flow(id: &str) -> Arc<MxlFlow> {
    // The rings of a test are in a folder of its own (wbs_log::test_folder), not in one that two programs share.
    std::env::remove_var("WBS_SHM_BASE");
    let media_engine = engine();
    let flow = Arc::new(MxlFlow::new(&media_engine.shared_memory_base_folder(), &media_engine.domain_id(), id, id, RATE, 2, RATE as usize * RING_SECONDS, 256, "rack"));
    flow.birth();
    flow.set_clock_locked(false);
    wbs_mxl::register_flow(flow.clone());
    flow
}

/// The samples of channel 1 of the input, all different.
fn ramp(frame_count: usize) -> Vec<f64> {
    (0..frame_count).map(|frame_index| 0.5 * (frame_index + 1) as f64 / frame_count as f64).collect()
}

/// Moves the clock, and writes that much into the input.
fn feed(source: &MxlFlow, frame_count: usize) {
    NOW.fetch_add(frame_count as u64, Ordering::SeqCst);
    let block = ramp(frame_count);
    source.write_planar(&[block.clone(), block.iter().map(|sample| -sample).collect()]);
}

/// Gives `frame_count` frames of channel 1 of output `minutes` from the start of its ring.
fn heard(minutes: u32, frame_count: usize) -> Vec<f32> {
    Reader::open(&out_flow_id(minutes)).unwrap().read(0, frame_count).remove(0)
}

/// Lets the opener thread and the disk thread do what the worker asks for, while no time goes by.
fn look(worker: &mut Worker, keeper: &mut Keeper) {
    for _look in 0..3 {
        worker.rewire();
        worker.opener.desk().look(Instant::now(), &mut CldClerk);
        keeper.look(Instant::now());
    }
    worker.rewire();
}

/// Silence goes into the line before the input has frames, then the input; once the 15 minutes have gone by, the first
/// output plays both from the line (16-bit), and the other outputs are silent.
#[test]
fn the_passes_write_the_line_and_play_it_fifteen_minutes_later() {
    let _alone = lock(&TEST_STATE);
    let source = source_flow("wbs-cld-test-source");
    {
        let mut current = lock(state());
        (current.source, current.enable, current.written) = (source.flow_id.clone(), true, 0);
    }
    let (line, mut keeper) = Line::new();
    let mut worker = Worker::new(time_of_the_test, line, Opener::new(1));
    look(&mut worker, &mut keeper);
    let outputs = lock(state()).outputs.clone();
    assert_eq!(outputs.len(), TAP_DELAYS_MINUTES.len());
    for output in &outputs {
        output.birth();
        output.set_clock_locked(false);
    }

    assert_eq!(worker.pass(), Duration::from_millis(2), "the first pass gives 5 milliseconds of silence");
    assert_eq!(lock(state()).written, 240);
    feed(&source, 480);
    assert_eq!(worker.pass(), Duration::from_millis(2));
    assert_eq!(lock(state()).written, 720);
    assert_eq!(worker.mix_block(), Duration::from_millis(5), "no time went by: nothing is due");

    // The line is 15 minutes full: the first output starts at the first frame of the line.
    lock(state()).written = 15 * 60 * RATE as u64;
    look(&mut worker, &mut keeper);
    feed(&source, 720);
    assert_eq!(worker.pass(), Duration::from_millis(2));

    // Two silent blocks while the line filled (720 frames), then the line from its start: 240 frames of silence, the input.
    let quantised = |sample: f64| ((sample as f32 * 32767.0).round() as i16 as f64 / 32767.0) as f32;
    let expected: Vec<f32> = std::iter::repeat_n(0.0, 720 + 240).chain(ramp(480).into_iter().map(quantised)).collect();
    assert_eq!(heard(15, 1440), expected);
    assert!(heard(30, 1440).iter().all(|sample| *sample == 0.0));

    // Far behind the clock, the line catches up with silence and gives the outputs nothing.
    let head = outputs[0].write_head();
    NOW.fetch_add(20_000, Ordering::SeqCst);
    assert_eq!(worker.pass(), Duration::ZERO);
    assert_eq!(outputs[0].write_head(), head);

    lock(state()).source.clear();
    lock(state()).enable = false;
    wbs_mxl::unregister_flow(&source.flow_id);
    source.close();
}

/// Two requests at the same moment stop each worker but the last.
#[test]
fn requests_at_the_same_moment_leave_one_worker() {
    let _one = lock(&TEST_STATE);
    let flags: Vec<Arc<std::sync::atomic::AtomicBool>> = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..8).map(|_| scope.spawn(|| (0..500).map(|_| super::take_over()).collect::<Vec<_>>())).collect();
        threads.into_iter().flat_map(|thread| thread.join().unwrap()).collect()
    });
    assert_eq!(flags.iter().filter(|flag| !flag.load(Ordering::Acquire)).count(), 1);
}
