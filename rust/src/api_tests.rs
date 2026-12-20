// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! The tests of the typed GET /api/cld reply (types.rs) and POST body (body.rs), XTM.WBSps.ca#22.
//!
//! - `same_json_as_before`: the typed reply gives the same JSON (JavaScript Object Notation) as the `json!` reply before it, so the face does not
//!   change.
//! - `schema_is_current`, `post_schema_is_current`: schema/cld.schema.json and cld-post.schema.json are the schemas of
//!   the reply and the body now. A change to types.rs or body.rs fails them until the files are written again:
//!   `WBS_SCHEMA_BLESS=1 cargo test -p wbs-cld schema_is_current`, then commit the files and run
//!   `node tools/gen-types.mjs` in the XTM (Ward-Beck XTM console).
//! - `typed_body_parses_back`, `parse_errors_and_whole`: `parse` reads every key of the schema, with the same errors.

use super::*;
use crate::ring::{ring_frames, ring_path};
use serde_json::json;

/// Gives peaks in dBFS as api.rs does. Why: `json_before` must not lean on the code it checks.
fn peaks_decibels(peaks: &[f32]) -> Vec<f64> {
    peaks.iter().map(|peak| if *peak > 1e-6 { (20.0 * (*peak as f64).log10() * 10.0).round() / 10.0 } else { -120.0 }).collect()
}

/// Gives the reply of state `g` as the `json!` code gave it before types.rs (kept here word for word).
///
/// Why: `same_json_as_before` compares the typed reply with it.
fn json_before(current: &Cld) -> Value {
    let rate = current.rate.max(1) as f64;
    let filled = current.written as f64 / rate;
    let taps: Vec<Value> = TAP_DELAYS_MINUTES
        .iter()
        .enumerate()
        .map(|(tap_index, &minutes)| {
            let delay_seconds = minutes as f64 * 60.0;
            json!({"min": minutes, "flow": out_flow_id(minutes), "label": out_label(minutes), "live": current.enable && filled >= delay_seconds,
                   "starts_in_s": if current.enable { (delay_seconds - filled).max(0.0).round() } else { delay_seconds }, "dbfs": peaks_decibels(&current.out_peak[tap_index])})
        })
        .collect();
    let bytes = if current.channels > 0 { ring_frames(current.rate.max(1)) * current.channels as u64 * 2 } else { 0 };
    json!({
        "id": "CLD", "enable": current.enable, "src": current.source, "src_label": current.source_label, "channels": current.channels, "rate": current.rate,
        "filled_s": filled.min(TAP_DELAYS_MINUTES[3] as f64 * 60.0).round(), "max_s": TAP_DELAYS_MINUTES[3] * 60, "taps": taps,
        "in_dbfs": peaks_decibels(&current.in_peak), "ring": {"path": ring_path().display().to_string(), "bytes": bytes}, "error": current.error,
    })
}

/// Checks that the typed reply is the same JSON text (keys, order, numbers) as before, for a new CLD (Crazy Long Delay) and a running one.
#[test]
fn same_json_as_before() {
    let mut current = Cld::default();
    let text = |current: &Cld| (serde_json::to_string(&api::reply(current)).unwrap(), serde_json::to_string(&json_before(current)).unwrap());
    let (now, before) = text(&current);
    assert_eq!(now, before);
    current.enable = true;
    current.source = "wbs-test".into();
    current.source_label = "TEST".into();
    current.channels = 2;
    current.rate = 48_000;
    current.written = 48_000 * 60 * 20; // 20 minutes: the 15 is live, the 30 starts in 10 minutes.
    current.in_peak = vec![0.5, 0.0];
    current.out_peak[0] = vec![0.25, 1.0];
    current.error = "an error".into();
    let (now, before) = text(&current);
    assert_eq!(now, before);
}

/// Checks that a schema file is `now`, or writes it under `WBS_SCHEMA_BLESS=1`. Why: both schema tests share it.
fn check_schema(file: &str, now: String, test: &str) {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("schema").join(file);
    if std::env::var("WBS_SCHEMA_BLESS").is_ok_and(|value| value == "1") {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, &now).unwrap();
        return;
    }
    let stored = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(stored == now, "{} is not current: WBS_SCHEMA_BLESS=1 cargo test -p wbs-cld {test}, then node tools/gen-types.mjs in the XTM", path.display());
}

/// Checks that schema/cld.schema.json is the JSON Schema of the reply now.
///
/// Why: the XTM makes the TypeScript types of the face from this file; a change here that is not committed would
/// leave the face on the old types.
#[test]
fn schema_is_current() {
    check_schema("cld.schema.json", serde_json::to_string_pretty(&schemars::schema_for!(types::Cld)).unwrap() + "\n", "schema_is_current");
}

/// Checks that schema/cld-post.schema.json is the JSON Schema of the POST body now.
///
/// Why: the XTM makes the TypeScript type of the face's `set` from this file.
#[test]
fn post_schema_is_current() {
    // A key not sent is no change, and null is not a value: an Option is its type alone, not [T, null].
    let generator = schemars::gen::SchemaSettings::draft07().with(|settings| settings.option_add_null_type = false).into_generator();
    check_schema("cld-post.schema.json", serde_json::to_string_pretty(&generator.into_root_schema_for::<body::CldPost>()).unwrap() + "\n", "post_schema_is_current");
}

/// Checks that a typed POST body, as JSON, parses back to itself: every key of the schema is read by `parse`.
///
/// Why: `post` applies only what `parse` gives; a key renamed in body.rs but not in `parse` would be dropped.
#[test]
fn typed_body_parses_back() {
    for body in [body::CldPost { enable: Some(true), source: Some("wbs-test".into()) }, body::CldPost::default()] {
        let value = serde_json::to_value(&body).unwrap();
        assert_eq!(body::parse(value.as_object().unwrap()).as_ref(), Ok(&body), "{value}");
    }
}

/// Checks the error texts of `parse`, and that a body with a bad key changes nothing.
#[test]
fn parse_errors_and_whole() {
    let parse_json = |value: Value| body::parse(value.as_object().unwrap());
    assert_eq!(parse_json(json!({"enable": 1})), Err("enable must be true or false".into()));
    assert_eq!(parse_json(json!({"src": 5})), Err("src must be a flow id".into()));
    // Before, ENABLE came on and then the bad source failed: now the body fails whole.
    assert!(parse_json(json!({"enable": true, "src": 5})).is_err());
    let mut current = Cld { written: 99, ..Default::default() };
    assert!(api::apply(&mut current, parse_json(json!({"enable": true, "src": "wbs-x"})).unwrap()), "a new source starts the worker again");
    assert!(current.enable && current.written == 0 && current.source == "wbs-x");
    assert!(!api::apply(&mut current, parse_json(json!({"src": "wbs-x"})).unwrap()), "the same source does not");
}
