// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! The work around the input and the outputs of the CLD (Crazy Long Delay) that is not for its audio thread: the label, the
//! error text, and the four outputs that follow the width and the rate of the input. It runs on the opener thread
//! (wbs_rackio opener.rs).
//!
//! Why a separate file: worker.rs is the audio loop, which opens no file and allocates nothing
//! (WardBeckSystems/WBSps.ca-Site-building-tools#64).

use crate::line_clock::LineClock;
use crate::{out_flow_id, out_label, state, TAP_DELAYS_MINUTES};
use std::sync::Arc;
use wbs_mxl::{engine, MxlFlow};
use wbs_rackio::opener::{Clerk, Tried};
use wbs_rackio::{lock, MAXIMUM_CHANNELS, RING_SECONDS};

/// The clerk of the CLD.
pub(crate) struct CldClerk;

impl Clerk for CldClerk {
    /// Notes the label of the input that was opened, or what is wrong with it, and gives the outputs its width and rate
    /// before the audio thread has it. With no input the first outputs are 48 kHz stereo.
    fn settle(&mut self, tried: &mut [Tried]) {
        for entry in tried.iter_mut().filter(|entry| entry.is_new) {
            settle_input(entry);
        }
        let mut current = lock(state());
        if current.source.is_empty() && current.error.starts_with("INPUT") {
            current.error.clear();
        }
        let has_outputs = !current.outputs.is_empty();
        drop(current);
        if !has_outputs {
            open_outputs(2, 48000);
        }
    }
}

/// Takes the input that was opened, or says why it is not used.
fn settle_input(entry: &mut Tried) {
    let Some(opened) = &entry.reader else {
        lock(state()).error = format!("INPUT: {} not found", entry.source);
        return;
    };
    let (channel_count, rate, label) = (opened.channels(), opened.rate(), opened.label());
    if !(1..=MAXIMUM_CHANNELS).contains(&channel_count) {
        entry.reader = None;
        lock(state()).error = format!("INPUT: {channel_count} channels (1 … {MAXIMUM_CHANNELS})");
        return;
    }
    {
        let mut current = lock(state());
        if current.source != entry.source {
            return; // The next worker has another input.
        }
        current.source_label = label;
        current.error.clear();
    }
    open_outputs(channel_count, rate);
}

/// Makes the four outputs at this width and rate (silence until something is written). A new width or rate empties
/// the line.
///
/// Why: the outputs are as wide as the input. No flow is made or closed under the lock of the state. The worker writes the
/// outputs under that lock, so it never writes one that was taken out here.
fn open_outputs(channel_count: usize, rate: u32) {
    let old = {
        let mut current = lock(state());
        if current.outputs.len() == TAP_DELAYS_MINUTES.len() && current.channels == channel_count && current.rate == rate {
            return;
        }
        std::mem::take(&mut current.outputs)
    };
    for flow in old {
        wbs_mxl::unregister_flow(&flow.flow_id);
        flow.close();
    }
    let mxl_engine = engine();
    let outputs: Vec<Arc<MxlFlow>> = TAP_DELAYS_MINUTES
        .iter()
        .map(|&minutes| {
            let flow = Arc::new(MxlFlow::new(&mxl_engine.shared_memory_base_folder(), &mxl_engine.domain_id(), &out_flow_id(minutes), &out_label(minutes), rate, channel_count, rate as usize * RING_SECONDS, 256, "rack"));
            wbs_mxl::register_flow(flow.clone());
            flow
        })
        .collect();
    wbs_log::information("cld", &format!("writing wbs-cld-15 … -120 ({channel_count} ch, {rate} Hz)"));
    let mut current = lock(state());
    current.outputs = outputs;
    // A new width or rate: the line starts empty.
    if current.channels != channel_count || current.rate != rate {
        current.written = 0;
    }
    if current.rate != rate {
        current.clock = LineClock::default();
    }
    current.channels = channel_count;
    current.rate = rate;
    // The lists keep their room: the audio thread needs it.
    current.out_peak.iter_mut().for_each(Vec::clear);
}
