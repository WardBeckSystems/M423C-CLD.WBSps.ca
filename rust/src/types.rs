// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! The typed GET /api/cld reply (XTM.WBSps.ca#22: one typed state schema for the faces and the crates).
//!
//! Why: the face (web/cld.ts) reads this reply. These structs give its JSON (JavaScript Object Notation) Schema (`schema/cld.schema.json`, written
//! by the test `schema_is_current`), and the XTM (Ward-Beck XTM console) makes the TypeScript types of the face from that file (XTM
//! tools/gen-types.mjs → web/api-types.ts). A field renamed here then fails `npx tsc --noEmit` in the XTM.
//!
//! The JSON is the same as the `json!` reply before: the same keys in the same order (serde_json preserve_order).
//! The test `same_json_as_before` checks it.
//!
//! The names of the structs are the names of the TypeScript types.

use schemars::JsonSchema;
use serde::Serialize;

/// One output of the CLD (Crazy Long Delay). Why: the four output lamps and meters of the face draw from it.
#[derive(Serialize, JsonSchema)]
pub struct CldTap {
    /// The delay, minutes (15, 30, 60, 120).
    #[serde(rename = "min")]
    pub delay_minutes: u32,
    /// The MXL (Media eXchange Layer) flow of the output (`wbs-cld-<min>`, `min` in minutes).
    pub flow: String,
    /// The name of the output (`M423C <min> MIN`).
    pub label: String,
    /// The delay has gone by after ENABLE: the output plays.
    pub live: bool,
    /// Seconds until the output plays (its whole delay while ENABLE is off).
    #[serde(rename = "starts_in_s")]
    pub starts_in_seconds: f64,
    /// The peak of each channel of the output, dBFS (−120 for silence).
    pub dbfs: Vec<f64>,
}

/// The delay line on disk. Why: the face tells how much disk the line takes.
#[derive(Serialize, JsonSchema)]
pub struct Ring {
    /// The file of the line (cld.ring next to the log).
    pub path: String,
    /// The size of the line, bytes (0 before an input).
    pub bytes: u64,
}

/// The GET /api/cld reply: the input, ENABLE, how full the line is, each output and the file of the line.
///
/// Why: the CLD face draws from it, and each POST answers with it.
#[derive(Serialize, JsonSchema)]
pub struct Cld {
    /// Always CLD.
    pub id: String,
    /// ENABLE: the input goes into the line.
    pub enable: bool,
    /// The MXL flow of the input ("" for none).
    #[serde(rename = "src")]
    pub source: String,
    /// The name of the input, as its sender gives it.
    #[serde(rename = "src_label")]
    pub source_label: String,
    /// The width of the input and the outputs.
    pub channels: usize,
    /// The sample rate of the input, hertz (0 before an input).
    pub rate: u32,
    /// Seconds of audio in the line (up to `max_s`).
    #[serde(rename = "filled_s")]
    pub filled_seconds: f64,
    /// The longest delay, seconds.
    #[serde(rename = "max_s")]
    pub maximum_seconds: u32,
    pub taps: Vec<CldTap>,
    /// The peak of each channel of the input, dBFS.
    pub in_dbfs: Vec<f64>,
    pub ring: Ring,
    /// The last error ("" for none).
    pub error: String,
}
