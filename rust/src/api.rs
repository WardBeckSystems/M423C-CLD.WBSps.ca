// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! The API (Application Programming Interface) of the CLD (Crazy Long Delay): GET and POST /api/cld, and the device (GET /api/plugins).
//!
//! Why a separate file: the API reads and changes the state, but does not play audio or touch the line. Used by:
//! lib.rs (re-exports `status`, `devices`, `post`), plugin.rs.

use crate::ring::{ring_frames, ring_path};
use crate::store::save;
use crate::worker::run;
use crate::body::{parse, CldPost};
use crate::{out_flow_id, out_label, state, types, Cld, TAP_DELAYS_MINUTES};
use serde_json::{json, Map, Value};
use wbs_rackio::lock;

/// Gives peaks in dBFS, rounded to 0.1 decibels, −120 for silence. Why: the face shows dBFS.
fn peaks_decibels(peaks: &[f32]) -> Vec<f64> {
    peaks.iter().map(|peak| if *peak > 1e-6 { (20.0 * (*peak as f64).log10() * 10.0).round() / 10.0 } else { -120.0 }).collect()
}
/// Gives the state for GET /api/cld: the input, ENABLE, how full the line is, each output and the file of the line.
///
/// Why: the CLD face draws from this answer, and each POST answers with it.
pub fn status() -> Value {
    // The audio thread waits for this lock: it is held for the copy only, and the text is built after that.
    let reply = reply(&lock(state()));
    serde_json::to_value(reply).unwrap_or(Value::Null)
}

/// Gives the typed reply of state `g` (types.rs). Why: `status` sends it, and the tests compare it with the old JSON (JavaScript Object Notation).
pub(crate) fn reply(current: &Cld) -> types::Cld {
    let rate = current.rate.max(1) as f64;
    let filled = current.written as f64 / rate;
    let taps = TAP_DELAYS_MINUTES
        .iter()
        .enumerate()
        .map(|(tap_index, &minutes)| {
            let delay_seconds = minutes as f64 * 60.0;
            types::CldTap { delay_minutes: minutes, flow: out_flow_id(minutes), label: out_label(minutes), live: current.enable && filled >= delay_seconds,
                starts_in_seconds: if current.enable { (delay_seconds - filled).max(0.0).round() } else { delay_seconds }, dbfs: peaks_decibels(&current.out_peak[tap_index]) }
        })
        .collect();
    let bytes = if current.channels > 0 { ring_frames(current.rate.max(1)) * current.channels as u64 * 2 } else { 0 };
    types::Cld {
        id: "CLD".into(), enable: current.enable, source: current.source.clone(), source_label: current.source_label.clone(), channels: current.channels, rate: current.rate,
        filled_seconds: filled.min(TAP_DELAYS_MINUTES[3] as f64 * 60.0).round(), maximum_seconds: TAP_DELAYS_MINUTES[3] * 60, taps,
        in_dbfs: peaks_decibels(&current.in_peak), ring: types::Ring { path: ring_path().display().to_string(), bytes }, error: current.error.clone(),
    }
}

/// Gives the CLD as a device (GET /api/plugins): one input, four outputs.
///
/// Why: the Tap lists each device of each plugin. The call is fast: it reads the state under its lock.
pub fn devices() -> Vec<wbs_plugin::Device> {
    let current = lock(state());
    let filled = current.written as f64 / current.rate.max(1) as f64;
    vec![wbs_plugin::Device {
        id: "cld".into(),
        label: "M423C".into(),
        kind: "delay".into(),
        on: current.enable,
        writes: TAP_DELAYS_MINUTES.iter().map(|minutes| out_flow_id(*minutes)).collect(),
        reads: (!current.source.is_empty()).then(|| current.source.clone()).into_iter().collect(),
        endpoints: vec!["/api/cld".into()],
        // `input_places`: one input place, listed also while nothing is connected (XTM (Ward-Beck XTM console) issue 260)
        extra: json!({"input_places": 1, "channels": current.channels, "rate": current.rate, "filled_s": filled.min(TAP_DELAYS_MINUTES[3] as f64 * 60.0).round(),
            "live": TAP_DELAYS_MINUTES.iter().map(|minutes| current.enable && filled >= *minutes as f64 * 60.0).collect::<Vec<_>>()}),
    }]
}

/// Does one POST /api/cld (ENABLE, the source). Starts the worker again on a new source, saves cld.json and answers
/// with the state.
///
/// Why: the ENABLE key and the input pick of the face come here. `body::parse` reads the whole body first, so a bad
/// key changes nothing.
pub fn post(body_fields: &Map<String, Value>) -> Result<Value, String> {
    let restart = apply(&mut lock(state()), parse(body_fields)?);
    if restart || lock(state()).stop.is_none() {
        run();
    }
    save();
    Ok(status())
}

/// Applies a typed POST body to state `g`. Gives true when the source changed (the worker must start again).
///
/// Why: `post` and the tests share it.
pub(crate) fn apply(current: &mut Cld, post_body: CldPost) -> bool {
    if let Some(on) = post_body.enable {
        if on != current.enable {
            current.enable = on;
            current.written = 0; // On: the line starts empty. Off: nothing plays.
        }
    }
    match post_body.source {
        Some(source) if source != current.source => {
            current.source = source;
            current.source_label.clear();
            true
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn devices_the_one_cld() {
        let device_list = devices();
        assert_eq!(device_list.iter().map(|device| device.id.as_str()).collect::<Vec<_>>(), ["cld"]);
        assert_eq!(device_list[0].writes, ["wbs-cld-15", "wbs-cld-30", "wbs-cld-60", "wbs-cld-120"]);
    }
}
