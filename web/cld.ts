/*! Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca). */
/**
 * The client of the CLD (Crazy Long Delay (the M423C rack of the XTM, CLD.WBSps.ca)). The Ward-Beck Audio Tap runs it (rust/ of this repository, /api/cld): one input, four outputs 15,
 * 30, 60 and 120 minutes late, and an ENABLE. The client polls once a second while the rack shows.
 *
 * Why a separate file: the TAP client is apart from the face. Used by: index.ts.
 */

import { ShownTimer } from '../../src/modules/visible-loop';
import { tapBase } from '../../src/core/tap-base';

/** The address of the TAP. */
const DAEMON = tapBase();

/**
 * The types of GET and POST /api/cld come from the Rust structs of the TAP (rust/src/types.rs and body.rs →
 * tools/gen-types.mjs of the XTM (Ward-Beck XTM console) → api-types.ts). A field renamed in Rust then fails the type check here (#22).
 */
export type { Cld, CldTap, Ring, CldPost } from './api-types';
import type { Cld, CldPost } from './api-types';

/** The delays of the four outputs, minutes. */
export const MINUTES = [15, 30, 60, 120];
/** Makes the CLD before the TAP answers: no input, ENABLE off. Why: the face draws before the first answer. */
export const fresh = (): Cld => ({
  id: 'CLD', enable: false, src: '', src_label: '', channels: 0, rate: 0, filled_s: 0, max_s: 7200, in_dbfs: [], error: '',
  ring: { path: '', bytes: 0 },
  taps: MINUTES.map((minutes) => ({ min: minutes, flow: `wbs-cld-${minutes}`, label: `M423C ${minutes} MIN`, live: false, starts_in_s: minutes * 60, dbfs: [] })),
});

/** The poller and sender of /api/cld. Why: one client keeps one state for the view. */
class CldState {
  state: Cld = fresh();
  online = false;
  private listeners = new Set<() => void>();
  private shape = '';
  private timer = new ShownTimer(1000, () => void this.poll());
  private busy = false;

  /** Adds a listener for a change, and gives the function that removes it. */
  onChange(listener: () => void): () => void { this.listeners.add(listener); return () => this.listeners.delete(listener); }
  /** Calls each listener. */
  private emit(): void { this.listeners.forEach((listener) => listener()); }
  /** Polls only while `el` shows. Why: hidden views must not load the TAP. */
  watch(element: Element): void { this.timer.watch(element); }

  /** Gets /api/cld once. With no answer, the state goes offline and fresh. */
  async poll(): Promise<void> {
    if (this.busy) return;
    this.busy = true;
    try {
      this.state = await (await fetch(`${DAEMON}/api/cld`, { cache: 'no-store' })).json();
      this.online = true;
    } catch {
      if (this.online) { this.online = false; this.state = fresh(); this.shape = ''; this.emit(); }
      return;
    } finally { this.busy = false; }
    const shape = JSON.stringify(this.state);
    if (shape !== this.shape) { this.shape = shape; this.emit(); }
  }

  /** Sends a change and shows it at once. Why: the ENABLE key and the input pick go through here. */
  set(change: CldPost): void {
    if (!this.online) return;
    Object.assign(this.state, change);
    this.shape = '';
    this.emit();
    void fetch(`${DAEMON}/api/cld`, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(change) })
      .then(async (response) => { if (response.ok) this.state = await response.json(); })
      .catch(() => {})
      .finally(() => { this.shape = ''; void this.poll(); });
  }
}

/** The one client of the CLD. */
export const cld = new CldState();
