// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! The delay line of the CLD (Crazy Long Delay): a ring on disk (cld.ring next to the log), 16-bit interleaved frames, with positional
//! reads and writes, and the block that each output plays from it.
//!
//! Why a separate file: the file format and the wrap are one job, and the tests check it with a short line alone.
//! Used by: worker.rs (the line), api.rs (its path and size).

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
    file: Option<File>,
    pub(crate) frames: u64,
    pub(crate) channel_count: usize,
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
        Ok(Ring { file: Some(file), frames, channel_count })
    }
    /// Gives the byte offset of line frame `frame`, after the wrap.
    fn at(&self, frame: u64) -> u64 {
        (frame % self.frames) * self.channel_count as u64 * 2
    }
    /// Writes n frames (planar) at line frame `from`, split at the wrap.
    pub(crate) fn write(&self, from: u64, data: &[Vec<f32>], frame_count: usize) -> std::io::Result<()> {
        let Some(file) = &self.file else { return Ok(()) };
        let mut bytes = vec![0u8; frame_count * self.channel_count * 2];
        for frame_index in 0..frame_count {
            for channel_index in 0..self.channel_count {
                let sample = data.get(channel_index).and_then(|channel| channel.get(frame_index)).copied().unwrap_or(0.0);
                let quantised = (sample.clamp(-1.0, 1.0) * 32767.0).round() as i16;
                bytes[(frame_index * self.channel_count + channel_index) * 2..][..2].copy_from_slice(&quantised.to_le_bytes());
            }
        }
        let first = ((self.frames - from % self.frames) as usize).min(frame_count);
        write_at(file, &bytes[..first * self.channel_count * 2], self.at(from))?;
        if first < frame_count {
            write_at(file, &bytes[first * self.channel_count * 2..], 0)?;
        }
        Ok(())
    }
    /// Reads n frames (planar, f64) from line frame `from`, split at the wrap.
    fn read(&self, from: u64, frame_count: usize) -> std::io::Result<Vec<Vec<f64>>> {
        let mut out = vec![vec![0.0f64; frame_count]; self.channel_count];
        let Some(file) = &self.file else { return Ok(out) };
        let mut bytes = vec![0u8; frame_count * self.channel_count * 2];
        let first = ((self.frames - from % self.frames) as usize).min(frame_count);
        read_at(file, &mut bytes[..first * self.channel_count * 2], self.at(from))?;
        if first < frame_count {
            read_at(file, &mut bytes[first * self.channel_count * 2..], 0)?;
        }
        for frame_index in 0..frame_count {
            for (channel_index, channel) in out.iter_mut().enumerate() {
                let offset = (frame_index * self.channel_count + channel_index) * 2;
                channel[frame_index] = i16::from_le_bytes([bytes[offset], bytes[offset + 1]]) as f64 / 32767.0;
            }
        }
        Ok(out)
    }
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

/// Gives what an output plays for the n frames after line frame `w` (written up to now): the input `delay` frames
/// ago where it was written, silence before.
///
/// Why: an output must be silent until its delay has gone by after ENABLE.
pub(crate) fn tap_block(ring: &Ring, write_head: u64, frame_count: usize, delay: u64) -> std::io::Result<Vec<Vec<f64>>> {
    let channel_count = ring.channel_count;
    if write_head + frame_count as u64 <= delay {
        return Ok(vec![vec![0.0; frame_count]; channel_count]);
    }
    // The first frame of this block with a delayed frame: (delay - w) frames in, while the line fills.
    let skip = delay.saturating_sub(write_head) as usize;
    let from = write_head + skip as u64 - delay;
    let got = ring.read(from, frame_count - skip)?;
    Ok(got.into_iter().map(|channel| { let mut padded = vec![0.0; skip]; padded.extend(channel); padded }).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::out_flow_id;

    #[test]
    fn a_tap_plays_what_was_written_its_delay_ago() {
        let path = std::env::temp_dir().join(format!("cld-test-{}.ring", std::process::id()));
        let file = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(true).open(&path).unwrap();
        // A short line: 10 frames, 1 channel, delay 4.
        file.set_len(10 * 2).unwrap();
        let ring = Ring { file: Some(file), frames: 10, channel_count: 1 };
        let mut write_head = 0u64;
        let mut heard = Vec::new();
        for block_index in 0..6 {
            let data = vec![(0..3).map(|sample_index| ((block_index * 3 + sample_index + 1) as f32) / 100.0).collect::<Vec<_>>()];
            let out = tap_block(&ring, write_head, 3, 4).unwrap();
            ring.write(write_head, &data, 3).unwrap();
            write_head += 3;
            heard.extend(out[0].iter().map(|sample| (sample * 100.0).round() as i32));
        }
        // Silence for the first 4 frames, then 1, 2, 3 … (each 4 frames late), across the wrap.
        assert_eq!(heard, vec![0, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14]);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn the_line_holds_two_hours_and_a_second() {
        assert_eq!(ring_frames(48000), (7200 + 1) * 48000);
        assert_eq!(out_flow_id(120), "wbs-cld-120");
    }
}
