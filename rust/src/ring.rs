// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! The delay line of the CLD (Crazy Long Delay): a ring on disk (cld.ring next to the log), 16-bit interleaved frames, with positional
//! reads and writes.
//!
//! Why a separate file: the file format and the wrap are one job, and the tests check it with a short line alone.
//! Used by: line.rs (its disk thread), api.rs (its path and size).

use crate::TAP_DELAYS_MINUTES;
use std::fs::File;
use std::path::PathBuf;

/// The length of the line after the longest output: one second. Why: a block must never read what it writes.
const SPARE_SECONDS: u64 = 1;

/// Gives the path of the line, next to the log.
pub(crate) fn ring_path() -> PathBuf {
    wbs_log::log_path().with_file_name("cld.ring")
}
/// Gives the number of frames in the line at this rate.
pub(crate) fn ring_frames(rate: u32) -> u64 {
    (TAP_DELAYS_MINUTES[3] as u64 * 60 + SPARE_SECONDS) * rate as u64
}

/// The line on disk: positional reads and writes of 16-bit interleaved frames.
///
/// Why: two hours of audio do not fit in memory.
pub(crate) struct Ring {
    file: File,
    frames: u64,
    channel_count: usize,
}

impl Ring {
    /// Opens (or makes) the line for `ch` channels at `rate`, and sets its length. The file is sparse.
    pub(crate) fn open(channel_count: usize, rate: u32) -> Result<Ring, String> {
        let frames = ring_frames(rate);
        let path = ring_path();
        if let Some(folder) = path.parent() {
            let _ = std::fs::create_dir_all(folder);
        }
        let file = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(&path).map_err(|error| format!("{}: {error}", path.display()))?;
        file.set_len(frames * channel_count as u64 * 2).map_err(|error| format!("{}: {error}", path.display()))?;
        Ok(Ring { file, frames, channel_count })
    }
    /// Gives the byte offset of line frame `frame`, after the wrap.
    fn at(&self, frame: u64) -> u64 {
        (frame % self.frames) * self.channel_count as u64 * 2
    }
    /// Gives how many of `bytes` bytes at line frame `from` come before the wrap.
    fn before_the_wrap(&self, from: u64, bytes: usize) -> usize {
        ((self.frames - from % self.frames).saturating_mul(self.channel_count as u64 * 2)).min(bytes as u64) as usize
    }
    /// Writes interleaved frames at line frame `from`, split at the wrap.
    pub(crate) fn write_bytes(&self, from: u64, bytes: &[u8]) -> std::io::Result<()> {
        let (first, rest) = bytes.split_at(self.before_the_wrap(from, bytes.len()));
        write_at(&self.file, first, self.at(from))?;
        if rest.is_empty() { Ok(()) } else { write_at(&self.file, rest, 0) }
    }
    /// Reads `frame_count` interleaved frames from line frame `from` into `bytes`, split at the wrap.
    pub(crate) fn read_bytes(&self, from: u64, frame_count: usize, bytes: &mut Vec<u8>) -> std::io::Result<()> {
        bytes.clear();
        bytes.resize(frame_count * self.channel_count * 2, 0);
        let (first, rest) = bytes.split_at_mut(self.before_the_wrap(from, frame_count * self.channel_count * 2));
        read_at(&self.file, first, self.at(from))?;
        if rest.is_empty() { Ok(()) } else { read_at(&self.file, rest, 0) }
    }
}

/// Gives a sample as it is in the line: 16 bits.
pub(crate) fn sample_of(value: f32) -> [u8; 2] {
    ((value.clamp(-1.0, 1.0) * 32767.0).round() as i16).to_le_bytes()
}
/// Gives the value of a sample of the line.
pub(crate) fn value_of(sample: [u8; 2]) -> f64 {
    i16::from_le_bytes(sample) as f64 / 32767.0
}

/// Writes all of `buf` at offset `off` (Unix). Why: the worker writes the line without a seek.
#[cfg(unix)]
fn write_at(file: &File, bytes: &[u8], offset: u64) -> std::io::Result<()> {
    std::os::unix::fs::FileExt::write_all_at(file, bytes, offset)
}
/// Reads all of `buf` at offset `off` (Unix).
#[cfg(unix)]
fn read_at(file: &File, bytes: &mut [u8], offset: u64) -> std::io::Result<()> {
    std::os::unix::fs::FileExt::read_exact_at(file, bytes, offset)
}
/// Writes all of `buf` at offset `off` (Windows).
#[cfg(windows)]
fn write_at(file: &File, mut bytes: &[u8], mut offset: u64) -> std::io::Result<()> {
    while !bytes.is_empty() {
        let written = std::os::windows::fs::FileExt::seek_write(file, bytes, offset)?;
        bytes = &bytes[written..];
        offset += written as u64;
    }
    Ok(())
}
/// Reads `buf` at offset `off` (Windows). It stops at the end of the file.
#[cfg(windows)]
fn read_at(file: &File, mut bytes: &mut [u8], mut offset: u64) -> std::io::Result<()> {
    while !bytes.is_empty() {
        let read_count = std::os::windows::fs::FileExt::seek_read(file, bytes, offset)?;
        if read_count == 0 {
            break;
        }
        bytes = &mut bytes[read_count..];
        offset += read_count as u64;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::out_flow_id;

    /// Why: the end of the file is in the middle of a block.
    #[test]
    fn a_block_goes_over_the_wrap_and_comes_back() {
        let path = std::env::temp_dir().join(format!("cld-test-{}.ring", std::process::id()));
        let file = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(true).open(&path).unwrap();
        // A short line: 10 frames, 1 channel.
        file.set_len(10 * 2).unwrap();
        let ring = Ring { file, frames: 10, channel_count: 1 };
        let block: Vec<u8> = (1..=6).flat_map(|number| sample_of(number as f32 / 100.0)).collect();
        ring.write_bytes(27, &block).unwrap();
        let mut bytes = Vec::new();
        ring.read_bytes(27, 6, &mut bytes).unwrap();
        assert_eq!(bytes, block);
        ring.read_bytes(30, 3, &mut bytes).unwrap();
        assert_eq!(bytes, block[6..], "the frames after the wrap are at the start of the file");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn the_line_holds_two_hours_and_a_second() {
        assert_eq!(ring_frames(48000), (7200 + 1) * 48000);
        assert_eq!(out_flow_id(120), "wbs-cld-120");
    }
}
