---
title: Earshot 2 Voice Activity Detection - Plan
type: build
date: 2026-12-13
artifact_contract: ce-unified-plan/v1
product_contract_source: ce-plan-bootstrap
execution: code
---

# Earshot 2 Voice Activity Detection - Plan

## Goal Capsule

- **Objective:** Longhand detects speech with the newer, faster earshot model, so transcription windows, the speech timeline and the forgotten-recording guard use a detector that upstream reports as more accurate on noisy audio.
- **Means:** move `earshot` from 1.2.2 to 2.0.0 and change the one adapter, `crates/vad/src/earshot.rs`, to the 2.0 API (KTD1, KTD2). Keep the threshold and all timing constants.
- **Authority:** this plan, then `CLAUDE.md` and `docs/development-workflow.md`.
- **Execution profile:** one PR, title `build(deps): move to earshot 2`, which makes a patch release. Worktree `.claude/worktrees/earshot-2` from `origin/main`.
- **Stop conditions:** stop and report when a test that pins a speech decision fails in a way that shows a real loss of speech, or when earshot 2 marks steady noise as speech.
- **Finish and ship:** `ce-work`, `ce-code-review`, `ce-commit-push-pr` with the comparison numbers below in the PR, `ce-babysit-pr`. The maintainer approves the merge. After the merge, close longhand-upkeep #161.

## Product Contract

### Summary

earshot 2.0.0 (2026-11-28) has a new 8-bit recurrent model, trained on more noise types, with SIMD code. The frame stays 256 samples (16 ms) at 16 kHz. `Detector::predict` takes the frame and returns a `Score`; `Score::as_f32` gives the probability. The f32 input conversion clamps to [-1, 1].

### Problem Frame

Voice activity detection decides three things in Longhand: the windows that go to transcription (`crates/asr/src/windows.rs`, `stream.rs`), the speech cells of the timeline (`crates/recorder/src/speech.rs`), and through those cells the "Keep recording?" prompt after a long time with no speech. A better detector helps all three. A change in its decisions also changes what users get, so the change needs numbers from real recordings.

### Comparison on real recordings (done during planning)

A scratch tool ran 1.2.2 (with Longhand's clamp) and 2.0.0 at threshold 0.5 on each channel of the 11 recorded segments in the maintainer's storage folder (14 channels, 7.1 hours, 1,608,084 frames), and applied the speech-cell rule of `speech.rs` (a cell is voiced at 50 % voiced frames; speech is 4 voiced cells in 8).

- Frame agreement: 88.5 %. Speech-cell agreement: 89.1 %.
- Voiced frames: 58.4 % with 1.2.2, 66.5 % with 2.0. On 10 of 14 channels the change is under 7 points either way; on 4 quiet in-person recordings 2.0 marks 8 to 21 points more.
- The frames that only 2.0 marks as speech are quiet: median level −59 to −34 dBFS, between the frames that both mark as noise and the frames that both mark as speech on the same channel. The frames that only 1.2.2 marks are fewer than the frames that only 2.0 marks on 10 of 14 channels.
- Silent channels and long silences stay: a silent second channel stays at 0 % (2 frames of 8524), and the longest silence of 466 s stays 466 s. On 3 speech channels the longest silence becomes shorter with 2.0 (34 to 10 s, 61 to 8 s, 28 to 23 s), and on one it becomes longer (199 to 282 s). The number of silences of 2 minutes or more is the same on every channel. No channel has a silence of 10 minutes or more with either version.
- Transcription input (the spans of `crates/asr/src/windows.rs`: onset 60 ms, pre-roll 450 ms, hangover 450 ms): 5.77 h with 1.2.2 and 6.00 h with 2.0 (4 % more audio to transcribe). The largest changes are +16 % and +10 % on two quiet recordings. 2.0 makes fewer, longer spans on 9 of 13 speech channels (for example 564 to 264 spans on one 84-minute recording), so speech is cut into fewer pieces.
- Steady noise (the tool's `noise.sh`, `ffmpeg anoisesrc`): white, pink and brown noise at −69 to −39 dBFS for 2 minutes gives at most 0.12 % voiced frames with either version.
- Speed: about 1.4 s for 2.0 against 4.9 to 5.2 s for 1.2.2 for all 7.1 hours (about 3.5 times faster).

Reading: 2.0 keeps more quiet audio, which in these in-person recordings is most likely far or soft speech, because steady noise at the same levels stays noise. The forgotten-recording guard keeps its decisions on these recordings. No labelled speech data exists to prove which version is more correct.

### Requirements

- R1. `earshot` is 2.0.0 in `crates/vad/Cargo.toml` and `Cargo.lock`, and passes the 7-day age check (2.0.0 is 15 days old).
- R2. `EarshotVad` keeps its contract: 256-sample frames, threshold 0.5, an error for a wrong frame size or a non-finite sample, and output that is the original frame.
- R3. All tests in `vad`, `asr`, `recorder` and `diarize` pass, and fmt and clippy pass.
- R4. `crates/vad/PROVENANCE.md` states the change to the borrowed `earshot.rs`.
- R5. The PR shows the comparison above.

### Key Decisions

- KTD1. **Call `Detector::predict(frame).as_f32()` and compare with the threshold.** `Score::is_voice` equals a threshold of 0.5; the adapter keeps its own threshold so callers keep `EarshotVad::new(threshold)`. Governs R2.
- KTD2. **Remove the adapter's clamp buffer.** earshot 2 converts f32 to i16 with a clamp, so out-of-range resampler overshoot no longer needs a copy. The test for overshoot stays. Governs R2.
- KTD3. **Keep the threshold and timing constants.** The comparison shows no lost silence and no noise false positives, so a new threshold would be tuning without labels. Governs R2.

### Scope Boundaries

- Handy and Shorthand still use earshot 1.2.2 (reference-source, 2026-10-15), so there is no upstream adapter to copy.
- No change to `SmoothedVad`, the cell rule or the forgotten-recording limits.

## Implementation Units

### U1. Move to earshot 2

**Files:** `crates/vad/Cargo.toml`, `Cargo.lock`, `crates/vad/src/earshot.rs`, `crates/vad/PROVENANCE.md`, `licences/generated/*` when the licence script changes them.

**Approach:** KTD1, KTD2. Update the comment on detector memory (about 5 KiB of state in 2.0).

**Test scenarios:** the existing adapter tests (wrong frame size, silence, threshold range, overshoot keeps output, non-finite input) pass unchanged. `cargo test -p vad -p asr -p recorder -p diarize` passes; then the full workspace.

**Verification:** green CI. No manual test: the comparison above covers the decisions, and the recorder and transcription tests run real audio paths.

## Sources

- longhand-upkeep #161 (`deps:earshot-2`).
- https://github.com/pykeio/earshot (README, 2.0.0 API).
