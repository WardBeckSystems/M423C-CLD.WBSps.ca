// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! The delay line as the audio thread sees it, and the disk thread that keeps it: the file (ring.rs) is opened, read and
//! written on the disk thread alone (WardBeckSystems/WBSps.ca-Site-building-tools#64).
//!
//! - The audio thread has the [`Line`]. It fills pieces of the line and hands the full ones over; it plays the pieces that
//!   the disk thread read ahead for each output.
//! - The disk thread has the [`Keeper`]. It writes the full pieces, and reads each output's next `AHEAD_FRAMES`.
//!
//! The shortest delay is fifteen minutes, so what is read ahead was written long ago. The two sides meet in one mailbox;
//! the audio thread only tries its lock. The pieces go round, so a pass allocates nothing.

use crate::ring::{ring_frames, sample_of, value_of, Ring};
use crate::{state, TAP_DELAYS_MINUTES};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, TryLockError};
use std::thread::{JoinHandle, Thread};
use std::time::{Duration, Instant};
use wbs_rackio::{lock, MAXIMUM_BLOCK};

/// The frames of one piece of the line: 100 milliseconds at 48 kHz.
const PIECE_FRAMES: usize = MAXIMUM_BLOCK;
/// The pieces that wait for the disk at the most, and those read ahead for each output: 2 seconds at 48 kHz. Why: a disk
/// that is busy for a moment is not heard.
const PIECES: usize = 20;
/// How far each output is read ahead.
const AHEAD_FRAMES: u64 = (PIECES * PIECE_FRAMES) as u64;
/// The time between two tries to open a line that could not be opened.
const TRY_AGAIN: Duration = Duration::from_secs(1);
/// The number of the outputs.
const TAPS: usize = TAP_DELAYS_MINUTES.len();

/// The width and the rate of a line.
pub(crate) type Format = (usize, u32);

/// A piece of the line: 16-bit interleaved frames, as they are in the file.
struct Piece {
    /// The number of the line that it is of: a line that starts again has a new one.
    session: u64,
    /// The first frame of the piece in the line.
    from: u64,
    bytes: Vec<u8>,
}

/// What the audio thread wants of the line.
#[derive(Clone, Copy, Default)]
struct Wish {
    /// None: ENABLE is off, and the file is closed.
    format: Option<Format>,
    /// The number of the opening: each change of the format is a new one.
    opening: u64,
    session: u64,
    /// The next frame that the audio thread writes.
    write_head: u64,
}

/// What the two threads give each other.
struct Mail {
    wish: Wish,
    /// The number of the opening whose file is open.
    opened: Option<u64>,
    to_write: Vec<Piece>,
    empty: Vec<Piece>,
    /// The pieces read ahead: the output, and the piece.
    read: Vec<(usize, Piece)>,
    /// The pieces that were played, or that are of no use.
    returned: Vec<Piece>,
}

/// The mailbox of a line.
struct Desk {
    mail: Mutex<Mail>,
    thread: OnceLock<Thread>,
    stop: AtomicBool,
    /// An output had no piece to play in time.
    is_late: AtomicBool,
}

impl Desk {
    fn wake(&self) {
        if let Some(thread) = self.thread.get() {
            thread.unpark();
        }
    }
}

/// The side of the audio thread.
pub(crate) struct Line {
    desk: Arc<Desk>,
    keeper: Option<JoinHandle<()>>,
    wish: Wish,
    /// The desk does not have this wish yet.
    changed: bool,
    is_open: bool,
    /// The outputs went to another place in the line: what is not read yet is no fault of the disk.
    is_moving: bool,
    filling: Option<Piece>,
    empty: Vec<Piece>,
    full: Vec<Piece>,
    taps: [VecDeque<Piece>; TAPS],
    returned: Vec<Piece>,
}

impl Line {
    /// Makes a line with no thread, and its keeper. Why: a test does the looks itself ([`Keeper::look`]).
    pub(crate) fn new() -> (Line, Keeper) {
        // Room for every piece that there is, so that no list grows on the audio thread.
        let room = (TAPS + 1) * PIECES + TAPS;
        let list = || Vec::with_capacity(room);
        let mail = Mail { wish: Wish::default(), opened: None, to_write: list(), empty: list(), read: Vec::with_capacity(room), returned: list() };
        let desk = Arc::new(Desk { mail: Mutex::new(mail), thread: OnceLock::new(), stop: AtomicBool::new(false), is_late: AtomicBool::new(false) });
        let taps = std::array::from_fn(|_| VecDeque::with_capacity(room));
        let line = Line { desk: desk.clone(), keeper: None, wish: Wish::default(), changed: false, is_open: false, is_moving: true, filling: None, empty: list(), full: list(), taps, returned: list() };
        (line, Keeper { desk, ring: None, format: None, opening: 0, tried_at: None, session: 0, next: [0; TAPS], free: Vec::new() })
    }

    /// Makes a line and starts its disk thread.
    pub(crate) fn start() -> Line {
        let (mut line, mut keeper) = Line::new();
        match std::thread::Builder::new().name("cld-disk".into()).spawn(move || keeper.run()) {
            Ok(thread) => line.keeper = Some(thread),
            Err(error) => wbs_log::error("cld", &format!("no disk thread, so the outputs are silent: {error}")),
        }
        line
    }

    /// Says which file is wanted (None: closed) and where the next frame goes. Another format, or another place than the
    /// one after the last frame, makes the pieces that were read ahead useless.
    pub(crate) fn want(&mut self, format: Option<Format>, write_head: u64) {
        let is_new_format = format != self.wish.format;
        if !is_new_format && write_head == self.wish.write_head {
            return;
        }
        self.hand_over();
        for tap in &mut self.taps {
            self.returned.extend(tap.drain(..));
        }
        if is_new_format {
            self.returned.append(&mut self.empty);
            self.is_open = false;
        }
        self.wish = Wish { format, opening: self.wish.opening + u64::from(is_new_format), session: self.wish.session + 1, write_head };
        (self.changed, self.is_moving) = (true, true);
    }

    /// Hands the piece that is being filled over, full or not.
    fn hand_over(&mut self) {
        match self.filling.take() {
            Some(piece) if !piece.bytes.is_empty() => self.full.push(piece),
            Some(piece) => self.empty.push(piece),
            None => {}
        }
    }

    /// Meets the disk thread, when it does not hold the mailbox now. It never waits.
    pub(crate) fn meet(&mut self) {
        let mut mail = match self.desk.mail.try_lock() {
            Ok(mail) => mail,
            Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(TryLockError::WouldBlock) => return,
        };
        let mail = &mut *mail;
        let has_work = self.changed || !self.full.is_empty() || !self.returned.is_empty();
        mail.wish = self.wish;
        self.changed = false;
        mail.to_write.append(&mut self.full);
        mail.returned.append(&mut self.returned);
        self.is_open = self.wish.format.is_some() && mail.opened == Some(self.wish.opening);
        if self.is_open {
            self.empty.append(&mut mail.empty);
            for (tap, piece) in mail.read.drain(..) {
                if piece.session == self.wish.session { self.taps[tap].push_back(piece) } else { self.returned.push(piece) }
            }
        }
        if has_work {
            self.desk.wake();
        }
    }

    /// Tells if the file is open in the wanted format.
    pub(crate) fn is_open(&self) -> bool {
        self.is_open
    }

    /// Tells if the line can take one more block: the disk is not too far behind.
    pub(crate) fn has_room(&self) -> bool {
        self.empty.len() + usize::from(self.filling.is_some()) > 1
    }

    /// Writes one block after the last one.
    pub(crate) fn write(&mut self, audio: &[Vec<f32>], frame_count: usize) {
        for frame_index in 0..frame_count {
            let place = self.wish.write_head;
            if self.filling.is_none() {
                self.filling = self.empty.pop();
            }
            let Some(piece) = &mut self.filling else { return }; // `has_room` was not asked
            if piece.bytes.is_empty() {
                piece.from = place;
            }
            for channel in audio {
                piece.bytes.extend_from_slice(&sample_of(channel[frame_index]));
            }
            self.wish.write_head = place + 1;
            if piece.bytes.len() >= PIECE_FRAMES * audio.len() * 2 {
                self.hand_over();
            }
        }
    }

    /// Lets the pieces go that end before the place that each output plays now. Why: while the line catches up with the
    /// clock, nothing is played.
    pub(crate) fn skip(&mut self, rate: u32) {
        self.is_moving = true;
        for tap in 0..TAPS {
            self.let_go_before(tap, self.wish.write_head.saturating_sub(delay_of(tap, rate)));
        }
    }

    fn let_go_before(&mut self, tap: usize, frame: u64) {
        let width = self.wish.format.map_or(1, |format| format.0);
        while self.taps[tap].front().is_some_and(|piece| end_of(piece, width) <= frame) {
            self.returned.extend(self.taps[tap].pop_front());
        }
    }

    /// Puts what each output plays for the next block into `played`, silent on entry: the input its delay ago where it was
    /// written, silence before. A piece that the disk did not bring in time stays silent, and the disk thread says so.
    pub(crate) fn read_taps(&mut self, rate: u32, mut played: [&mut [Vec<f64>]; TAPS]) {
        let mut is_complete = true;
        for (tap, output) in played.iter_mut().enumerate() {
            is_complete &= self.read_tap(tap, delay_of(tap, rate), output);
        }
        if !is_complete && !self.is_moving {
            self.desk.is_late.store(true, Ordering::Release);
        }
        self.is_moving &= !is_complete;
    }

    /// Reads one output. Gives false when a piece was missing.
    fn read_tap(&mut self, tap: usize, delay: u64, output: &mut [Vec<f64>]) -> bool {
        let (width, write_head) = (output.len(), self.wish.write_head);
        let frame_count = output.first().map_or(0, Vec::len);
        // The first frame of this block with a delayed frame: (delay - write head) frames in, while the line fills.
        let mut frame_index = delay.saturating_sub(write_head).min(frame_count as u64) as usize;
        let mut is_complete = true;
        while frame_index < frame_count {
            let from = write_head + frame_index as u64 - delay;
            self.let_go_before(tap, from);
            let Some(piece) = self.taps[tap].front() else { return false };
            if piece.from > from {
                is_complete = false;
                frame_index = frame_count.min(frame_index + (piece.from - from) as usize);
                continue;
            }
            let count = (frame_count - frame_index).min((end_of(piece, width) - from) as usize);
            let bytes = &piece.bytes[(from - piece.from) as usize * width * 2..];
            for (offset, frame) in bytes.chunks_exact(width * 2).take(count).enumerate() {
                for (channel, sample) in output.iter_mut().zip(frame.chunks_exact(2)) {
                    channel[frame_index + offset] = value_of([sample[0], sample[1]]);
                }
            }
            frame_index += count;
        }
        is_complete
    }

    /// Waits until the file is open and each output that has something to play has its first piece, at most `longest`.
    ///
    /// Why: the worker of a new source goes on in the same line, with no gap in the outputs. Never on the audio thread's
    /// own time: before its first pass.
    pub(crate) fn wait_until_ready(&mut self, longest: Duration) {
        let Some((_, rate)) = self.wish.format else { return };
        let started = Instant::now();
        while started.elapsed() < longest {
            self.meet();
            let is_there = |tap: usize| !self.taps[tap].is_empty() || self.wish.write_head < delay_of(tap, rate);
            if self.is_open && (0..TAPS).all(is_there) {
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

/// The disk thread writes what is left and ends with the audio thread.
impl Drop for Line {
    fn drop(&mut self) {
        self.hand_over();
        lock(&self.desk.mail).to_write.append(&mut self.full);
        self.desk.stop.store(true, Ordering::Release);
        self.desk.wake();
        if let Some(thread) = self.keeper.take() {
            let _ = thread.join();
        }
    }
}

/// Gives the delay of output `tap` in frames.
fn delay_of(tap: usize, rate: u32) -> u64 {
    u64::from(TAP_DELAYS_MINUTES[tap]) * 60 * u64::from(rate)
}

/// Gives the frame after the last one of a piece.
fn end_of(piece: &Piece, width: usize) -> u64 {
    piece.from + (piece.bytes.len() / (width * 2)) as u64
}

/// The side of the disk thread.
pub(crate) struct Keeper {
    desk: Arc<Desk>,
    ring: Option<Ring>,
    format: Option<Format>,
    opening: u64,
    /// The last try to open the file.
    tried_at: Option<Instant>,
    session: u64,
    /// The next frame to read for each output.
    next: [u64; TAPS],
    /// The pieces to read into.
    free: Vec<Piece>,
}

impl Keeper {
    /// Does one look at `now`: writes what the audio thread handed over, opens or closes the file, and reads ahead.
    pub(crate) fn look(&mut self, now: Instant) {
        let (wish, full) = {
            let mut mail = lock(&self.desk.mail);
            self.free.append(&mut mail.returned);
            // `drain`: the list keeps its room, so the audio thread never makes it longer.
            (mail.wish, mail.to_write.drain(..).collect::<Vec<_>>())
        };
        let mut empty = self.write_pieces(full);
        let is_due = self.tried_at.is_none_or(|tried_at| now.saturating_duration_since(tried_at) >= TRY_AGAIN);
        if wish.opening != self.opening || (self.is_missing() && is_due) {
            empty = self.open(&wish, now);
        }
        let read = self.read_ahead(&wish);
        if self.desk.is_late.swap(false, Ordering::AcqRel) {
            tell("the disk was late: an output was silent for a moment");
        }
        let mut mail = lock(&self.desk.mail);
        mail.empty.append(&mut empty);
        mail.read.extend(read);
        mail.opened = self.ring.is_some().then_some(self.opening);
    }

    /// Tells if a file is wanted that could not be opened.
    fn is_missing(&self) -> bool {
        self.ring.is_none() && self.format.is_some()
    }

    /// Writes the full pieces, in their order. Gives them back empty.
    fn write_pieces(&self, full: Vec<Piece>) -> Vec<Piece> {
        let mut empty = Vec::with_capacity(full.len());
        for mut piece in full {
            if let Some(ring) = &self.ring {
                if let Err(error) = ring.write_bytes(piece.from, &piece.bytes) {
                    tell(&error.to_string());
                }
            }
            piece.bytes.clear();
            empty.push(piece);
        }
        empty
    }

    /// Closes the file and opens the one that is wanted. Gives the empty pieces for the audio thread; the pieces of the file
    /// before go away.
    fn open(&mut self, wish: &Wish, now: Instant) -> Vec<Piece> {
        (self.ring, self.format, self.opening, self.tried_at) = (None, wish.format, wish.opening, Some(now));
        self.free.clear();
        {
            let mut mail = lock(&self.desk.mail);
            mail.empty.clear();
            mail.read.clear();
        }
        let Some((channel_count, rate)) = wish.format else { return Vec::new() };
        match Ring::open(channel_count, rate) {
            Ok(ring) => self.ring = Some(ring),
            Err(error) => {
                tell(&error);
                return Vec::new();
            }
        }
        let piece = || Piece { session: 0, from: 0, bytes: Vec::with_capacity(PIECE_FRAMES * channel_count * 2) };
        self.free = (0..TAPS * PIECES).map(|_| piece()).collect();
        (0..PIECES).map(|_| piece()).collect()
    }

    /// Reads the next pieces of each output, up to `AHEAD_FRAMES` ahead. It reads only what was written for sure.
    fn read_ahead(&mut self, wish: &Wish) -> Vec<(usize, Piece)> {
        let mut read = Vec::new();
        let (Some(ring), Some((_, rate))) = (&self.ring, self.format) else { return read };
        if wish.session != self.session {
            (self.session, self.next) = (wish.session, [0; TAPS]);
        }
        let written = wish.write_head.saturating_sub(AHEAD_FRAMES);
        // One piece of each output at a time. Why: all outputs have something to play before one has much.
        for step in 0..PIECES as u64 {
            for (tap, next) in self.next.iter_mut().enumerate() {
                let playing = wish.write_head.saturating_sub(delay_of(tap, rate));
                *next = (*next).max(playing);
                let end = *next + PIECE_FRAMES as u64;
                if end > written || *next > playing + step * PIECE_FRAMES as u64 {
                    continue;
                }
                let Some(mut piece) = self.free.pop() else { return read };
                (piece.session, piece.from) = (wish.session, *next);
                if let Err(error) = ring.read_bytes(*next, PIECE_FRAMES, &mut piece.bytes) {
                    tell(&error.to_string());
                    self.free.push(piece);
                    return read;
                }
                read.push((tap, piece));
                *next = end;
            }
        }
        read
    }

    /// Looks each time that the audio thread wakes it, until that thread ends; the last look writes what is left.
    fn run(&mut self) {
        let _ = self.desk.thread.set(std::thread::current());
        while !self.desk.stop.load(Ordering::Acquire) {
            self.look(Instant::now());
            if self.is_missing() { std::thread::park_timeout(TRY_AGAIN) } else { std::thread::park() }
        }
        self.look(Instant::now());
    }
}

/// Puts what is wrong with the line on the face.
fn tell(problem: &str) {
    lock(state()).error = format!("the delay line: {problem}");
}

/// A gap longer than this leaves nothing of use in the line.
pub(crate) fn longest_gap(rate: u32) -> u64 {
    ring_frames(rate)
}
