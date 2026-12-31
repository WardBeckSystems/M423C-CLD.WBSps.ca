// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! Plugs the CLD (Crazy Long Delay) into the Tap: /api/cld, the device, the parameters and the signal path of its outputs.
//!
//! Why a separate file: the plugin contract of the Tap (`wbs_plugin`) is one job. Used by: lib.rs (`plug`).

use wbs_plugin::reply::loads_object;
use wbs_plugin::{json_reply, Plugin, RouteResult};

/// The CLD plugin. Why: the Tap host routes /api/cld to it.
struct CldPlugin;

/// The routes and device of the CLD. Why: the Tap host calls these.
impl Plugin for CldPlugin {
    wbs_plugin::endpoints!();
    /// The plugin name.
    fn name(&self) -> &'static str {
        "cld"
    }

    /// The one CLD. Why: GET /api/plugins lists it.
    fn devices(&self) -> Vec<wbs_plugin::Device> {
        crate::devices()
    }

    /// Answers GET /api/cld.
    fn get(&self, path: &str, _query: &str) -> Option<RouteResult> {
        (path == "/api/cld").then(|| Ok(json_reply(&crate::status())))
    }

    /// Answers POST /api/cld.
    fn post(&self, path: &str, body: &str) -> Option<RouteResult> {
        (path == "/api/cld").then(|| loads_object(body).and_then(|body_fields| crate::post(&body_fields)).map(|reply| json_reply(&reply)))
    }
}

/// Plugs the CLD into the host, and starts it 3 s later.
///
/// Why: the Tap calls each plugin at the start. The CLD must wait until the MXL (Media eXchange Layer) engine is up.
pub fn plug() {
    wbs_plugin::register(&CldPlugin);
    wbs_plugin::path::provide(hop);
    wbs_plugin::shape::declare(&APP);
    wbs_plugin::params::declare(params());
    // It transmits when the MXL engine is up.
    wbs_plugin::spawn_named("cld-start", || {
        std::thread::sleep(std::time::Duration::from_secs(3));
        crate::start();
    });
}

/// Gives the signal path of an output (wbs_plugin::path): the input, that many minutes late.
///
/// Why: the path view of the XTM (Ward-Beck XTM console) explains where each flow comes from.
fn hop(flow: &str) -> Option<wbs_plugin::path::Hop> {
    use wbs_plugin::path::Hop;
    let minutes: u32 = flow.strip_prefix("wbs-cld-")?.parse().ok()?;
    let status = crate::status();
    let source = status["src"].as_str().unwrap_or("");
    let enable = status["enable"].as_bool().unwrap_or(false);
    let hop = Hop::new().flow(source).step(format!("M423C: {minutes} minutes late{}", if enable { "" } else { " (ENABLE off: silence)" }));
    // No input, or ENABLE off: the delay carries silence by design (idle on the signal map, XTM #25).
    Some(if source.is_empty() || !enable { hop.idle() } else { hop })
}

/// Gives the parameters of the CLD for the registry: cld/….
///
/// Why: IS-07, IS-12, the API (Application Programming Interface) card and LOGIC read and set the CLD through these parameters.
pub fn params() -> Vec<wbs_plugin::params::Parameter> {
    use wbs_plugin::params::Parameter;
    const MODULE_NAME: &str = "cld";
    const ROUTE: &str = "/api/cld";
    vec![
        Parameter::boolean(MODULE_NAME, "cld/enable", "M423C · ENABLE").read(ROUTE, "/enable").write(ROUTE, r#"{"enable": $v}"#).on_air(),
        Parameter::text(MODULE_NAME, "cld/src", "M423C · INPUT").read(ROUTE, "/src").write(ROUTE, r#"{"src": $v}"#).on_air(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The path of an output follows the input and ENABLE (the SDP (Session Description Protocol) contract, host/tests/sdp_paths.rs): a source added
    /// shows as the input of the hop, ENABLE takes the idle mark off, and the source taken leaves the hop idle again.
    /// Why: the SDP and NMOS (Networked Media Open Specifications) print this path, so it must change as the state does.
    #[test]
    fn the_path_follows_its_source() {
        use wbs_plugin::path::Input;
        let _alone = wbs_rackio::lock(&crate::TEST_STATE);
        let set = |source: &str, enable: bool| {
            let mut current = wbs_rackio::lock(crate::state());
            current.source = source.to_string();
            current.enable = enable;
        };
        let flow = crate::out_flow_id(30);
        set("", false);
        let empty = hop(&flow).expect("the CLD makes wbs-cld-30");
        assert!(empty.inputs.is_empty() && empty.idle, "no input: idle, no input ({empty:?})");
        assert!(empty.steps[0].contains("ENABLE off"));

        set("wbs-test-in", true);
        let fed = hop(&flow).unwrap();
        assert_eq!(fed.inputs, vec![Input::Flow("wbs-test-in".into())]);
        assert!(!fed.idle);
        assert_eq!(fed.steps[0], "M423C: 30 minutes late");
        assert_ne!(fed, empty, "the hop must change when a source is added");

        set("wbs-test-in", false);
        let off = hop(&flow).unwrap();
        assert!(off.idle && off.steps[0].contains("ENABLE off"), "ENABLE off: idle ({off:?})");

        set("", true);
        let taken = hop(&flow).unwrap();
        assert!(taken.inputs.is_empty() && taken.idle, "the source taken: idle again ({taken:?})");
        assert_ne!(taken, fed, "the hop must change when the source is taken");
        assert!(hop("wbs-other").is_none());
        set("", false);
    }
}

/// The M423C, as it declares itself (plugin/src/shape.rs): its outputs `wbs-cld-<minutes>`.
///
/// Why: each application that makes MXL flows declares its name, model and domain (the SDP contract).
static APP: wbs_plugin::shape::App = wbs_plugin::shape::App {
    name: "CLD",
    model: "M423C",
    domain: wbs_plugin::shape::Domain::Analyzers,
    flows: &["wbs-cld-"],
};

#[cfg(test)]
mod shape_tests {
    /// Its flows are known by its application.
    #[test]
    fn it_declares_itself() {
        wbs_plugin::shape::declare(&super::APP);
        let app = wbs_plugin::shape::app_of(&crate::out_flow_id(15)).expect("the 15-minute output");
        assert_eq!((app.name, app.domain), ("CLD", wbs_plugin::shape::Domain::Analyzers));
    }
}
