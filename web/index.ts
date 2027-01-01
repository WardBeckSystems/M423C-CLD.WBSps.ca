/*! Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca). */
/**
 * The CLD (Crazy Long Delay (the M423C rack of the XTM (Ward-Beck XTM console), CLD.WBSps.ca)) rack (EFFECTS → CLD), model number M423C:
 *
 *   INPUT    Its screen shows the flow that it delays (green while heard). A click lists the flows.
 *   ENABLE   The delay line runs. On: it fills from empty. Off: the outputs are silence.
 *   FILL     How much of the two hours the line holds.
 *   OUTPUTS  15 · 30 · 60 · 120 MINIMUM: green and live when the line holds that much, else red with the time until then.
 *
 * The TAP does the work (rust/ of this repository → /api/cld): the line is a ring on disk, and the outputs are the MXL (Media eXchange Layer) flows
 * wbs-cld-<minimum>.
 *
 * Why: the user asked for it (user, 2026-12-11: "a new rack with a new module called a CLD … the Crazy long delay.
 * This device takes in 1 signal and has 4 outputs 15 30 60 and 120 minutes delay outputs", "with an enable").
 *
 * Used by: src/app.ts (CldView).
 */

import { registerApiHover, type ApiTarget } from '../../src/app/api-hover';
import { dotName } from '../../src/views/xtm/lib/dot-name';
import { openDotMenu, dotMenuOpenFrom, closeDotMenu, type DotChoice } from '../../src/views/xtm/lib/dot-select';
import { racks } from '../../src/audio/engine/racks';
import { heldPick, pickWindow } from '../../src/modules/flow-options';
import { cld } from './cld';
import { escapeMarkup } from '../../src/core/escape-markup';

/** Gives a time in seconds as a clock: 754 s → "12:34", 4000 s → "1:06:40". */
const clock = (seconds: number): string => {
  const hours = Math.floor(seconds / 3600), minutes = Math.floor((seconds % 3600) / 60), wholeSeconds = Math.floor(seconds % 60);
  const pad = (count: number) => String(count).padStart(2, '0');
  return hours ? `${hours}:${pad(minutes)}:${pad(wholeSeconds)}` : `${minutes}:${pad(wholeSeconds)}`;
};

/** Draws the CLD module: INPUT, ENABLE, FILL and the four outputs. */
function moduleHtml(): string {
  const state = cld.state;
  const on = cld.online;
  const idle = on ? '' : ' ir-idle';
  const heard = on && !!state.src && !state.error && state.channels > 0;
  // A flow that is gone stays picked: its name and GONE, never its id (src/modules/flow-options.ts, XTM (Ward-Beck XTM console) issue 444).
  const inName = !on ? 'NO TAP' : state.src ? pickWindow(state.src, state.src_label, 8, 1).text : 'NO INPUT';
  const inTitle = !on ? 'needs the Ward-Beck Audio Tap: it holds the delay line' : state.error || (state.src ? `${state.src_label || state.src} · ${state.channels} ch · ${state.rate / 1000} kHz` : 'Pick the flow to delay');
  const fill = Math.min(1, state.filled_s / Math.max(1, state.max_s));
  const outputs = state.taps.map((tap) => {
    const screenText = tap.live ? `${tap.min} MIN` : state.enable ? clock(tap.starts_in_s) : `${tap.min} MIN`;
    const why = !state.enable ? 'ENABLE is off: silence' : tap.live ? `live, ${tap.min} minutes late (${tap.flow})` : `starts in ${clock(tap.starts_in_s)} (${tap.flow})`;
    return `<div class="cld-row" title="${escapeMarkup(`${tap.label}: ${why}`)}"><i class="cld-lamp${tap.live ? ' lit' : ''}"></i>${dotName(screenText, 7, '', tap.live ? 'green' : 'red')}</div>`;
  }).join('');
  return `<section class="wbs-mod ir-mod cld-mod" data-rack-units="1" aria-label="M423C Crazy Long Delay">
    <div class="wbs-mod-top"><span>WBS</span><i class="wbs-screw"></i><span>M423C</span></div>
    <div class="wbs-mod-does">Crazy Long Delay</div>
    <div class="wbs-mod-grp${idle}" data-title="INPUT">
      <span class="cld-src" data-cld-src role="button" tabindex="0" title="${escapeMarkup(inTitle)}">${dotName(inName, 8, '', heard ? 'green' : 'red')}</span>
    </div>
    <div class="wbs-mod-grp${idle}">
      <button type="button" class="wbs-key cld-enable${state.enable ? ' active' : ''}" data-cld-enable aria-pressed="${state.enable}" title="${escapeMarkup(state.enable ? 'The delay line runs: press to stop it (the outputs go silent, the line empties)' : 'Start the delay line: it fills from empty, each output comes live once it holds that long')}">ENABLE</button>
    </div>
    <div class="wbs-mod-grp${idle}" data-title="FILL">
      <div class="cld-fill" title="${escapeMarkup(`the line holds ${clock(state.filled_s)} of ${clock(state.max_s)}`)}"><i style="height:${(fill * 100).toFixed(1)}%"></i>${MARKS}</div>
    </div>
    <div class="wbs-mod-grp cld-outs${idle}" data-title="OUTPUTS">${outputs}</div>
  </section>`;
}
/** The marks of the FILL gauge at the four outputs (of 120 minutes). */
const MARKS = [15, 30, 60, 120].map((minutes) => `<b style="bottom:${(minutes / 120 * 100).toFixed(1)}%"></b>`).join('');

/** The CLD view: draws the module and handles the input pick and ENABLE. Why: src/app.ts builds each view through one class with `build()`. */
export class CldView {
  constructor(private element: HTMLElement) {}

  /** Draws the module and adds the listeners and the API (Application Programming Interface) hover cards. */
  build(): this {
    cld.onChange(() => this.render());
    cld.watch(this.element);
    racks.watch(this.element); // The flows for INPUT.
    racks.onChange(() => this.render()); // a flow that goes or returns: GONE, or its name again
    this.render();
    this.element.addEventListener('click', (clickEvent) => this.click(clickEvent));
    this.element.addEventListener('keydown', (keyEvent) => { if ((keyEvent.key === 'Enter' || keyEvent.key === ' ') && (keyEvent.target as HTMLElement).matches('[data-cld-src]')) this.click(keyEvent); });
    registerApiHover((target) => this.apiOf(target));
    return this;
  }

  /** Draws the module again, but not while the flow list is open. */
  private render(): void {
    if (document.querySelector('.dm-menu')) return;
    this.element.innerHTML = `<div class="wbs-bay ir-bay cld-bay">${moduleHtml()}</div>`;
  }

  /** Handles a click: the INPUT screen opens the flow list; ENABLE switches the line. */
  private click(event: Event): void {
    const target = event.target as HTMLElement;
    const sourceScreen = target.closest<HTMLElement>('[data-cld-src]');
    if (sourceScreen) {
      event.preventDefault();
      if (dotMenuOpenFrom(sourceScreen)) { closeDotMenu(); return; }
      if (!cld.online) return;
      const choices: DotChoice[] = [{ value: '', label: 'NO INPUT' }, ...racks.flows
        .filter((flow) => !flow.id.startsWith('wbs-cld-'))
        .map((flow) => ({ value: flow.id, label: `${flow.label || flow.id}${flow.channels ? ` (${flow.channels})` : ''}`, title: `${flow.id} · ${flow.rate / 1000} kHz` }))];
      openDotMenu(sourceScreen, heldPick('cld', choices, cld.state.src, cld.state.src_label), cld.state.src, (flowId) => cld.set({ src: flowId }), undefined, 'M423C input');
      return;
    }
    if (target.closest('[data-cld-enable]')) cld.set({ enable: !cld.state.enable });
  }

  /** Gives the Audio Tap call of a CLD control, for the card that a resting pointer opens (src/app/api-hover.ts). */
  private apiOf(target: Element): ApiTarget | null {
    if (!this.element.contains(target)) return null;
    const control = target as HTMLElement;
    const module = 'M423C Crazy Long Delay', does = 'One input, four outputs 15, 30, 60 and 120 minutes late (MXL flows wbs-cld-15 … -120)';
    if (control.dataset?.cldSrc !== undefined) return { module, does, control: 'INPUT', value: cld.state.src || 'nothing', range: 'an MXL flow id; "" nothing', method: 'POST', path: '/api/cld', body: { src: cld.state.src || '<flow id>' }, read: '/api/cld → .src' };
    if (control.dataset?.cldEnable !== undefined) return { module, does, control: 'ENABLE', value: String(cld.state.enable), range: 'true | false', method: 'POST', path: '/api/cld', body: { enable: !cld.state.enable }, read: '/api/cld → .enable' };
    return null;
  }
}
