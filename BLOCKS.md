# Block diagrams: CLD.WBSps.ca

Written from `blocks.json` by `tools/block_diagrams.py`; do not edit by hand. Solid lines: audio or data. Dotted lines: side chain or control.

## M423C Crazy Long Delay

Read from: [rust/src/worker.rs](rust/src/worker.rs), [rust/src/line_clock.rs](rust/src/line_clock.rs), [rust/src/ring.rs](rust/src/ring.rs), [rust/src/api.rs](rust/src/api.rs), [rust/src/plugin.rs](rust/src/plugin.rs), [rust/src/lib.rs](rust/src/lib.rs)

```mermaid
flowchart LR
    M423C__input(["INPUT FLOW"])
    M423C__clock[["LINE CLOCK"]]
    M423C__meter_in>"INPUT PEAKS"]
    M423C__enable{{"ENABLE"}}
    M423C__line["DISK DELAY LINE"]
    M423C__tap_15["TAP 15 MIN"]
    M423C__tap_30["TAP 30 MIN"]
    M423C__tap_60["TAP 60 MIN"]
    M423C__tap_120["TAP 120 MIN"]
    M423C__out_15(["WBS-CLD-15"])
    M423C__out_30(["WBS-CLD-30"])
    M423C__out_60(["WBS-CLD-60"])
    M423C__out_120(["WBS-CLD-120"])
    M423C__meter_out>"OUTPUT PEAKS"]
    M423C__input --> M423C__enable
    M423C__enable --> M423C__line
    M423C__input --> M423C__meter_in
    M423C__clock -.-> M423C__enable
    M423C__line --> M423C__tap_15
    M423C__tap_15 --> M423C__out_15
    M423C__tap_15 --> M423C__meter_out
    M423C__line --> M423C__tap_30
    M423C__tap_30 --> M423C__out_30
    M423C__tap_30 --> M423C__meter_out
    M423C__line --> M423C__tap_60
    M423C__tap_60 --> M423C__out_60
    M423C__tap_60 --> M423C__meter_out
    M423C__line --> M423C__tap_120
    M423C__tap_120 --> M423C__out_120
    M423C__tap_120 --> M423C__meter_out
```

| Block | Role | What it does | Parameters |
|---|---|---|---|
| INPUT FLOW | input | One MXL flow; outputs take its channel count and rate | `cld/src` |
| LINE CLOCK | control | Keeps one frame per media clock frame; silence when the input is missing or stands still | – |
| INPUT PEAKS | meter | Peaks per channel, dBFS | – |
| ENABLE | switch | On: the input goes into the line, starting empty. Off: nothing written, outputs silent | `cld/enable` |
| DISK DELAY LINE | delay | Ring file cld.ring, 16 bit interleaved, 120 minutes + 1 s; samples clipped to +/-1 | – |
| TAP 15 MIN | delay | Reads 15 minutes back; silent until that long after ENABLE | – |
| TAP 30 MIN | delay | Reads 30 minutes back | – |
| TAP 60 MIN | delay | Reads 60 minutes back | – |
| TAP 120 MIN | delay | Reads 120 minutes back | – |
| WBS-CLD-15 | output | MXL flow wbs-cld-15 | – |
| WBS-CLD-30 | output | MXL flow wbs-cld-30 | – |
| WBS-CLD-60 | output | MXL flow wbs-cld-60 | – |
| WBS-CLD-120 | output | MXL flow wbs-cld-120 | – |
| OUTPUT PEAKS | meter | Peaks of each output, dBFS; FILL and LIVE state | – |
