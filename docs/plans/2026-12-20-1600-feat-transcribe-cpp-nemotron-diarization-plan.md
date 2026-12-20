---
title: In-Process Nemotron Diarization in transcribe-cpp - Plan
type: feat
date: 2026-12-20
topic: transcribe-cpp-nemotron-diarization
artifact_contract: ce-unified-plan/v1
product_contract_source: ce-brainstorm
execution: code
---

# In-Process Nemotron Diarization in transcribe-cpp - Plan

## Goal Capsule

- **Objective:** Longhand assigns consistent speaker labels across full recordings — including multi-hour RPG sessions and team meetings — with no 20-minute speaker-label restarts, faster processing after Stop, optional live speaker labels during recording, and simpler app packaging and maintenance.
- **Means:** Run Nemotron-3-Diarization (Q8_0) in-process through `transcribe-cpp` 0.6.0's streaming API with NeMo-style segment postprocessing in Rust (KTD1–KTD5), make Nemotron 3 the default speaker source while keeping pyannote/ONNX available (KTD6), migrate queued older-build snapshots on load (KTD7), and remove `native/nemo-helper`, `crates/nemo-runtime`, and Sortformer in the same PR (KTD6, KTD8).
- **Authority:** The Product Contract wins on behaviour. The KTDs win on mechanism within their cited R-IDs. A unit overrides neither.
- **Stop conditions:** Stop and ask the user if the `transcribe-cpp` Nemotron GGUF fails to load or crashes on Windows CI, if live ASR and live diarization contend on Metal or Vulkan in a way that stalls live transcription, if migrating an older queued note's `recognition_snapshot` requires a database schema migration, or if real-audio verification on AMI SDM or VoxConverse regresses more than 1 percentage point from the measured baseline (15.4% AMI SDM, 5.3% VoxConverse).
- **Execution profile:** One `feat` PR from a worktree created from `origin/main`. Units U1–U8 are commits in order on that single branch. Ask the user "patch or minor?" before opening the PR.
- **Who finishes:** `ce-work` implements and checks locally on a worktree, runs the verification suite, and builds a signed macOS app for manual testing. Then `ce-babysit-pr` watches CI and review through merge readiness. Leave the merge to the user.

---

## Product Contract

### Summary

Longhand switches Nemotron 3 speaker recognition from the out-of-process `NeMo-Speech.cpp` helper to `transcribe-cpp` 0.6.0 running in-process. Each note uses one continuous stream for the full recording, eliminating the 20-minute speaker-label restart windows. During live recording with live speaker labels enabled, Longhand shows fast live speaker labels as a preview and then runs one fast full-context pass over the full recording after Stop so the saved transcript gets higher accuracy. Sortformer is removed and saved Sortformer settings migrate to Nemotron 3. Nemotron 3 becomes the default speaker source for new installs and for existing installs whose shared settings never explicitly chose another source, while users who explicitly chose `pyannote` or `off` keep their choice. `pyannote / WeSpeaker` (ONNX Runtime) stays available in Settings for recordings with more than 8 speakers or explicit speaker-count hints. The NeMo helper binary, its CMake build, its Rust wrapper crate, and its duplicate ASR GGUF entries are removed in the same PR.

### Problem Frame

Today Longhand ships two separate diarization runtimes beside `transcribe-cpp`:

1. `NeMo-Speech.cpp` (`native/nemo-helper`), a separate C++/CMake binary bundled into the macOS app and Windows installer. Because the helper has no state-serialization API, Longhand restarts it every 20 minutes (`MAX_EPOCH_SAMPLES`). Every restart creates a new speaker-label namespace ("Speaker labels restart"), which produces ~57 fragmented speaker labels on a 3.5-hour RPG session and degrades room-meeting accuracy to 43.6% speech error (versus 19.0% without restarts). The helper also adds substantial build, signing, caching, licence, and CI maintenance cost.
2. `pyannote / WeSpeaker` on ONNX Runtime (`crates/pyannote-local`), which is accurate on room meetings (~14.9% speech error) and supports more than 8 speakers and speaker-count hints, but cannot provide live speaker labels and runs at ~0.021 RTF (~600 MB peak RAM).

Longhand already updated to `transcribe-cpp` 0.6.0 (`twistymaze/longhand#137`), which adds in-process Nemotron-3-Diarization (up to 8 speakers) with a streaming API. Local evaluation on Apple Silicon (Mac Studio) and CPU verification on AMI SDM and VoxConverse showed that `transcribe-cpp` Nemotron-3-Diarization Q8_0 with Rust segment postprocessing matches pyannote's room-meeting accuracy (~15.4% speech error on AMI SDM, ~5.3% on VoxConverse), runs ~35x faster than the NeMo helper on Metal (~2 seconds per hour of audio; ~45 seconds per hour on CPU), holds ~190 MB flat RAM over a 3.5-hour recording when fed through `stream()`, and keeps consistent speaker labels across the entire recording with no 20-minute restarts.

### Key Decisions

- **Keep pyannote/ONNX for now; remove only the NeMo helper.** (session-settled: user-directed — keeps >8-speaker support and speaker-count clustering available until real-world use shows whether they are still needed.) Governs R1, R6, R10.
- **Ship in-process Nemotron and NeMo helper removal in one PR.** (session-settled: user-directed — follows `AGENTS.md`: one feature, one PR; splitting helper removal into a second PR gives no standalone user value.) Governs R1, R10, R12.
- **Live labels are a preview; run one full-context pass after Stop.** (session-settled: user-approved — live 1-second-delay mode has ~18% speech error on room meetings versus ~15% in full-context mode; the after-Stop pass takes ~7 seconds for a 3.5-hour RPG session on Apple Silicon and ~2.5 minutes on CPU-only Windows.) Governs R3, R4.
- **Drop Sortformer and migrate saved Sortformer settings to Nemotron 3.** (session-settled: user-approved — Sortformer v2.1 is larger, slower, capped at 4 speakers, and far less accurate than Nemotron 3 Q8_0 in every scenario.) Governs R7, R8.
- **Make Nemotron 3 the default for new installs and untouched defaults.** (session-settled: user-directed — shared settings omit `speaker_source` until the user explicitly changes it, so changing the default switches users who never chose explicitly while preserving explicit `pyannote` or `off` choices.) Governs R8, R9.
- **Do not add checkpointed mid-stream recovery for diarization.** (session-settled: user-directed — crashes are rare and users can always re-process; replaying the full recording after a crash takes seconds on Apple Silicon and ~2 minutes on CPU.) Governs R5.

### Requirements

**Engine and accuracy**

- R1. Nemotron 3 speaker recognition runs in-process through `transcribe-cpp` 0.6.0 using the pinned `handy-computer/Nemotron-3-Diarization-gguf` Q8_0 artifact (`format: "transcribe-gguf"`).
- R2. Raw `transcribe-cpp` diarization turns pass through deterministic Rust segment postprocessing (`pad_onset = 0.229 s`, `pad_offset = 0.079 s`, `fill_gaps < 0.296 s`, `drop < 0.511 s`, clamped to `[0, audio_duration]`) before joining with transcript words or publishing speaker turns.
- R3. After Stop (and during Reprocess / Retry), Nemotron 3 feeds the full recording through `transcribe-cpp`'s `stream()` API using the offline full-context preset (`VeryHighLatency`) in bounded chunks, never `DiarizeSession::run()`.
- R4. When live speaker labels (`speaker_processing_mode == DuringRecording`) are enabled with Nemotron 3, Longhand runs one `transcribe-cpp` `stream()` with the `LowLatency` preset during recording to publish live preview speaker labels, and then runs the R3 full-context `VeryHighLatency` pass after Stop to produce the final saved speaker turns and transcript.
- R5. A single recording uses one continuous speaker-label namespace from start to finish with no 20-minute speaker-label restarts and no "Speaker labels restart" dividers during normal recording. If processing is interrupted or crashes, the next run replays the recording's audio from the start of the active un-saved segment range.
- R6. `pyannote / WeSpeaker` (ONNX Runtime) remains selectable in Settings, continues to support more than 8 speakers and `SpeakerCount` exact/range hints, and keeps its existing after-Stop behaviour unchanged.

**Settings, defaults, and migrations**

- R7. Sortformer is removed from Settings, from `SpeakerSource` options, and from `catalog.json`. Any saved local setting, shared setting, or stored `RecognitionConfig` whose `speaker_source` is `"sortformer"` migrates to `Nemotron` (or `Pyannote` if the saved `speaker_count` exceeds 8).
- R8. `SpeakerSource::default()` changes from `Pyannote` to `Nemotron`. New installs default to Nemotron 3. Existing installs whose `.longhand/settings.json` has `speaker_source` absent (`Field::Absent`) adopt `Nemotron` as `chosen_recognition`, download the `transcribe-gguf` Nemotron artifact in the background, and activate it once downloaded without blocking recording.
- R9. Existing installs whose `.longhand/settings.json` explicitly sets `"speaker_source": "pyannote"` or `"speaker_source": "off"` keep that choice unchanged.

**NeMo helper removal and compatibility**

- R10. `native/nemo-helper`, `crates/nemo-runtime`, the NeMo build/patch/package/test scripts, the duplicate `runtime_artifacts` NeMo ASR GGUF catalog entries, the bundled helper in `tauri.conf.json`, the CI NeMo build/smoke jobs, and the NeMo third-party licence sources are removed.
- R11. No database schema migration is added.
- R12. A note already queued or interrupted on an older build whose `recognition_snapshot` names `NeMo-Speech.cpp`, `sortformer`, or the old `nemo-gguf` Nemotron artifact does not fail with "unsupported recognition runtime". On load, Longhand rewrites its in-memory execution spec to the equivalent `transcribe.cpp` Nemotron spec (or `Pyannote` if its speaker count exceeds 8) so the note can finish processing cleanly.
- R13. All speaker processing stays local on the user's machine; no audio or speaker data leaves the device.
- R14. Validation enforces Nemotron 3's 8-speaker maximum (`maximum_speakers = Some(8)`) as today: if the user sets an exact or range speaker count above 8, Settings guides them to `pyannote / WeSpeaker` or rejects the invalid combination before recording starts.

### Success Criteria

- **Room-meeting accuracy:** On the 6 AMI SDM test files (0.25 s collar), in-process Nemotron 3 Q8_0 with Rust postprocessing stays within 1 percentage point of pyannote's 14.9% baseline (verified baseline: 15.44% speech error; miss 11.41%, false alarm 3.36%, confusion 0.67%).
- **Broadcast/clean accuracy:** On the 6 VoxConverse test files (0.25 s collar), in-process Nemotron 3 Q8_0 with Rust postprocessing achieves <= 6.0% overall speech error (verified baseline: 5.32%).
- **Long-note memory and consistency:** Streaming a 3.5-hour recording through the after-Stop pipeline keeps diarizer memory bounded (~190 MB, not multi-gigabyte) and assigns one consistent set of speaker labels (`Speaker 1`..`Speaker 8`) across the entire note with zero 20-minute restart dividers.
- **Live preview + final pass:** Recording with live speaker labels enabled shows speaker labels within ~1–2 seconds during recording, and after Stop replaces them with the full-context whole-note labels before saving the final transcript and starting summarization.
- **Clean removal:** `rg 'nemo-helper|NeMo-Speech|nemo_helper|nemo-runtime'` finds zero active code, script, CI, or Tauri bundle references (only historical docs/solutions).
- **Green CI on macOS and Windows:** All workspace tests, frontend tests, script tests, provenance checks, rule checks (`node scripts/check-rules.ts`), and licence checks (`scripts/check-licences.sh`) pass.

### Scope Boundaries

**In scope:**
- In-process `transcribe-cpp` 0.6.0 Nemotron-3-Diarization (live preview + offline full-context stream).
- Rust segment postprocessing.
- Removing Sortformer, `native/nemo-helper`, `crates/nemo-runtime`, and associated scripts/CI/licences.
- Switching default `SpeakerSource` to `Nemotron` with automatic adoption for untouched defaults (`Field::Absent`) and preservation of explicit `pyannote`/`off` choices.
- Upgrading queued older-build `NeMo-Speech.cpp` snapshots smoothly.

**Explicitly deferred (not in this PR):**
- Removing `pyannote / WeSpeaker` or ONNX Runtime (`crates/onnx`, `crates/pyannote-local`, `crates/embedding`).
- Cross-window speaker linking for >8 speakers (WeSpeaker centroid matching or overlapping windows).
- Changing the `SpeakerCount` UI or removing speaker-count hints (still used by `pyannote`).
- Tuning postprocessing constants per audio type (keep the verified NeMo defaults unchanged unless real-world feedback shows a problem).

### Acceptance Examples

- **AE1 (Live recording + Stop):** The user has Nemotron 3 selected with speaker timing set to "During recording". During a 45-minute meeting, live speaker labels appear on the live transcript within ~1–2 seconds and never show a "Speaker labels restart" divider at minute 20 or 40. When the user clicks Stop, Longhand runs one full-context `VeryHighLatency` stream over the full 45 minutes (~1.5 s on Apple Silicon), joins the final speaker turns with the final transcript words, saves the transcript, and summarizes it.
- **AE2 (Untouched default upgrade):** An existing user never changed their speaker engine in Settings, so `.longhand/settings.json` has no `"speaker_source"` key while local `settings.json` has `"speaker_source": "pyannote"`. After updating, `chosen_recognition.speaker_source` resolves to `Nemotron`, `recognition.differs` is true, Longhand downloads `Nemotron-3-Diarization-Q8_0.gguf` in the background, and activates Nemotron 3 once ready. Meanwhile, the user can still record immediately with `pyannote`.
- **AE3 (Explicit pyannote user):** An existing user explicitly selected `pyannote` in Settings, so `.longhand/settings.json` contains `"speaker_source": "pyannote"`. After updating, both `chosen_recognition` and `in_use` stay `Pyannote` with no surprise download.
- **AE4 (Sortformer migration):** A user whose local or shared settings contain `"speaker_source": "sortformer"` updates. On load, Longhand migrates `"speaker_source"` to `"nemotron"` (or `"pyannote"` if their `default_speaker_count` exceeds 8). Settings shows only Off, Nemotron 3, and pyannote / WeSpeaker.
- **AE5 (Queued note from older build):** A note was recorded on the previous Longhand release with `NeMo-Speech.cpp` + `nemotron-3-diarization-q80` (or `sortformer-v2-q80`) and is still queued when the user updates. Longhand rewrites its loaded `ExecutionSpec` to `transcribe.cpp` + `nemotron-3-diarization-q80` (`transcribe-gguf`), waits for the new artifact if not yet downloaded, and processes the note to completion.
- **AE6 (Over-capacity speaker count):** The user selects Nemotron 3 and enters an exact speaker count of 10. Validation rejects it with the existing 8-speaker limit message; switching to `pyannote / WeSpeaker` allows 10 speakers.

---

## Planning Contract

### Key Technical Decisions

- **KTD1 — Place the `transcribe-cpp` diarizer in `crates/asr` (governs R1, R3, R4).**
  `crates/asr` already owns the `transcribe-cpp` dependency, Metal/Vulkan feature flags, and the one-time `init_backends()` call (`crates/asr/src/engine.rs:107-123`). Adding `crates/asr/src/diarize.rs` avoids duplicating `transcribe-cpp` across crates, guarantees `init_backends()` runs before any diarizer model loads, and keeps a clean `Diarizer` trait + `LiveDiarizeStream` trait so `crates/pipeline` remains unit-testable with fakes without a GGUF on disk. Use a separate `transcribe_cpp::Model` instance for diarization so live ASR and live diarization never contend on the per-model compute lock (`Error::Busy`).
- **KTD2 — Always use `DiarizeSession::stream()`, never `DiarizeSession::run()` (governs R3, R4, R5).**
  In `transcribe-cpp-sys` 0.6.0 (`arch/nemotron3_diar/model.cpp`), `run()` allocates two full-recording mel buffers (~4.7 GB on a 3.5-hour file), whereas `stream()` drops consumed mel frames and drains `total_preds` on each chunk (~190 MB flat). For After Stop, feed 16 kHz mono PCM from disk in fixed chunks (for example 30 seconds = 480,000 samples) into a `VeryHighLatency` stream, checking `control.is_cancelled()` and `control.wait_if_paused()` between chunks and reporting progress to `SpeakerMeter`, then call `flush()`. For During recording, feed live 16 kHz PCM into a `LowLatency` stream and emit `SpeakerTurn` snapshots on each `feed()` that yields updated turns.
- **KTD3 — Deterministic Rust segment postprocessing in `crates/asr/src/diarize.rs` (governs R2).**
  `transcribe-cpp` emits raw `> 0.5` probability turns at 10 ms resolution without NeMo's segment cleanup. Apply the exact NeMo-Speech.cpp default rules per speaker channel in Rust:
  1. Pad each turn: `start = (start - 0.229).max(0.0)`, `end = (end + 0.079).min(audio_duration_s)`.
  2. Sort per-speaker turns by `start` and merge overlapping turns or turns separated by a gap `< 0.296 s`.
  3. Drop any merged turn whose duration `(end - start) < 0.511 s`.
  4. Convert final `[start_s, end_s]` to `SampleRange` (`round(s * 16_000.0)` clamped to `[0, total_samples]`) and `SpeakerKey { scope, local_id }`.
  Keep postprocessing as a pure function with thorough unit tests (edge clamping, gap merging, short-turn dropping, multi-speaker independence, empty input).
- **KTD4 — Pin the `handy-computer` `transcribe-gguf` Nemotron artifact in `crates/models/catalog.json` (governs R1, R7, R12).**
  `transcribe-cpp` 0.6.0 requires `stt.nemotron3_diar.*` GGUF metadata keys (`transcribe-cpp-sys/src/arch/nemotron3_diar/weights.cpp:81-112`), which differ from the old `nvidia/Nemotron-3-Diarization` `nemo-gguf`. Update `nemotron-3-diarization-q80` in `crates/models/catalog.json` to:
  - `repository`: `https://huggingface.co/handy-computer/Nemotron-3-Diarization-gguf`
  - `revision`: `dfb4385f5adcd8a108821404b787dbf3835b4590`
  - `filename`: `Nemotron-3-Diarization-Q8_0.gguf`
  - `url`: `https://huggingface.co/handy-computer/Nemotron-3-Diarization-gguf/resolve/dfb4385f5adcd8a108821404b787dbf3835b4590/Nemotron-3-Diarization-Q8_0.gguf`
  - `size_bytes`: `108664384`
  - `sha256`: `8bb6dbb3de10c94f2b413e83e0219f6a7c4a86e3a9be3074e2b46e17b9770028`
  - `licence`: `OpenMDW-1.1` (already accepted in `catalog.json`)
  - `format`: `"transcribe-gguf"` in `resolve_transcribe`, with only `RuntimeSpec { name: "transcribe.cpp", revision: TRANSCRIBE_REVISION }` (no `NeMo-Speech.cpp` runtime).
  Remove `sortformer-v2-q80` and the `runtime_artifacts` NeMo ASR GGUF entries from `catalog.json`, and remove `AsrRuntime::Nemo` / `resolve_for_runtime` (or simplify to `resolve` if no caller needs `AsrRuntime`).
- **KTD5 — Live preview during recording, then full-context `Stage::Diarize` after Stop (governs R3, R4, R5).**
  In `crates/pipeline/src/recognition.rs`, replace `Route::SeparateNemo` and `Route::CombinedNemo` with `Route::SeparateTranscribe` (with `separate_analysis = true`, so `Stage::Diarize` always runs after Stop).
  - During recording (`crates/pipeline/src/live.rs`): when `config.speakers_enabled` and `spec.config.speaker_source == SpeakerSource::Nemotron`, run a single `LowLatency` `LiveDiarizeStream` on epoch `0` (one `SpeakerScope` for the entire recording — no 20-minute rotation). Publish updated postprocessed turns **only** as live preview snapshots to `sink` — never mark `Stage::Diarize` complete and never persist `Finality::Final` turns during live recording — so the post-Stop runner unconditionally runs the full-context pass.
  - After Stop (`Stage::Diarize`): always run one `VeryHighLatency` whole-note stream over the active segments (using `saved_prefix` when appending to an existing saved prefix, just like `SeparatePyannote`), persist `Finality::Final` `SpeakerTurn`s, and let `Stage::Join` attribute the final transcript words via `join_separate`.
  - Keep the live-transcript UI's existing epoch-based divider code harmlessly intact (it only renders "Speaker labels restart" when two different epochs appear, so with a single epoch `0` it never appears during normal recording).
- **KTD6 — Default switch and Sortformer migration via existing `shared-settings` + `rewrite_recognition_fields` (governs R7, R8, R9, R14).**
  - Change `#[default]` on `SpeakerSource` (`crates/models/src/recognition.rs`) from `Pyannote` to `Nemotron`, and remove the `Sortformer` variant from `SpeakerSource` (or deserialize `"sortformer"` only via the migration/rewrite layer so `specta` TypeScript bindings expose only `"off" | "pyannote" | "nemotron"`).
  - In `src-tauri/src/managers/settings.rs` `rewrite_recognition_fields`: rewrite `"speaker_source": "sortformer"` to `"nemotron"` (or `"pyannote"` when `speaker_count` exceeds 8), mirroring the existing `"integrated"` migration (`settings.rs:1753-1765`). In `crates/shared-settings/src/file.rs`, deserialize `"sortformer"` as `SpeakerSource::Nemotron` (since Sortformer was capped at 4 speakers, valid saved settings cannot have `speaker_count > 8`) so existing `.longhand/settings.json` files never trigger `Field::Unknown` / the "unknown setting from a newer version" banner.
  - Because `shared_settings::file::SharedFields.speaker_source` is `Field::Absent` whenever a user has not explicitly picked a speaker source, `RecognitionChoice::from_shared` automatically returns `SpeakerSource::Nemotron` for untouched defaults while preserving explicit `"pyannote"` or `"off"` entries.
- **KTD7 — Backward-compatible loading of queued older-build `recognition_snapshot`s (governs R11, R12).**
  In `crates/pipeline/src/recognition/stages.rs` `snapshot()` (and `durable.rs` if it inspects `ExecutionSpec`), before calling `TaskGraph::resolve(&spec)`, normalize any stored snapshot JSON that names `"NeMo-Speech.cpp"` in `runtimes` or `"sortformer"` in `config.speaker_source`:
  - Map `speaker_source` `"sortformer"` -> `Nemotron` (or `Pyannote` if `speaker_count` > 8).
  - Re-resolve via `models::recognition::resolve(&config)` so `artifacts` and `runtimes` point to the current `transcribe.cpp` + `Nemotron-3-Diarization-Q8_0.gguf` (or `pyannote` if >8 speakers).
  - Keep `schema_version == 1` and add zero SQLite migrations.
- **KTD8 — Complete removal of NeMo helper, `crates/nemo-runtime`, CI steps, scripts, and licences (governs R10).**
  Remove:
  - `crates/nemo-runtime/` and all `nemo-runtime` dependencies / `--features nemo-runtime/test-helper` flags (including in `rules/*.toml` and `.github/workflows/ci.yml`).
  - `native/nemo-helper/` and `crates/pipeline/src/recognition/nemo.rs`.
  - `scripts/build-nemo.sh`, `scripts/prepare-nemo.ts`, `scripts/package-nemo.ts`, `scripts/patch-nemo.ts`, `scripts/patch-nemo.test.ts`, `scripts/test-nemo.ts`, plus NeMo references in `scripts/validate-recognition/` and `scripts/check-provenance.sh` (`BORROWED_DIRS`).
  - `src-tauri/tauri.conf.json`: remove `node scripts/prepare-nemo.ts &&` from `beforeBuildCommand` and `"Frameworks/LonghandNeMo": "nemo-runtime/bin"` from `macOS.files`.
  - `.github/workflows/ci.yml`: remove NeMo cache, build, and protocol smoke-test steps.
  - `rules/cmake-cache-guards.toml`, `rules/negatives/cmake-cache-guards.patch`, `scripts/cmake-cache-guards.test.ts`: update so the rule checks `.github/actions/sccache-setup/action.yml` without referencing deleted `scripts/build-nemo.sh` (verify with `node scripts/check-rules.ts`).
  - `licences/sources/nemo-*`, NeMo entries in `licences/manifest.json`, and regenerate `licences/generated/{macos,windows}.txt` with `scripts/check-licences.sh`.
  - `EngineProvider::nemo_helper` and `EngineProvider::nemo_gpu` in `crates/pipeline/src/runner.rs` and `src-tauri/src/managers/processing.rs`; replace with `EngineProvider::diarizer_exact(&self, spec: &ExecutionSpec) -> Result<Box<dyn asr::Diarizer>, String>`.

### High-Level Technical Design

```text
During recording (when speaker_source == Nemotron && speaker_processing_mode == DuringRecording)
  16 kHz mono PCM tap
    ├─► ASR LiveStream (transcribe-cpp ASR Model) ──► live words
    └─► LiveDiarizeStream (transcribe-cpp Diarize Model, preset: LowLatency, epoch 0)
          └─► postprocess_turns(raw, duration) ──► live preview SpeakerTurns (no 20-min restarts)

After Stop / Reprocess / Retry (Stage::Diarize on Route::SeparateTranscribe)
  Durable 16 kHz mono PCM segments on disk
    └─► DiarizeSession::stream(preset: VeryHighLatency)
          ├─► feed 30 s chunks (cancel/pause checks + SpeakerMeter progress)
          └─► flush() ──► postprocess_turns(raw, total_duration) ──► Final SpeakerTurns (epoch 0)
                └─► Stage::Join (join_separate) ──► final attributed transcript ──► Summarize ──► Save
```

### Risks & Dependencies

- **Windows / Vulkan runtime behaviour:** `transcribe-cpp-sys` 0.6.0 compiles DIARIZE unconditionally on Windows/MSVC and supports CPU + Vulkan (handy-computer benchmarked Ryzen 4750U at 64x RT CPU / 118x RT Vulkan), but Longhand has not yet run `DiarizeSession` on Windows CI or a Windows machine. Mitigation: add a real-unit test in `crates/asr` that exercises `postprocess_turns` and `DiarizeSession` error handling on both macOS and Windows CI, and verify a signed Windows installer / smoke check before release if needed.
- **Postprocessing tradeoff on clean audio:** The NeMo postprocessing constants rescue far-field meetings (AMI SDM: 24.7% -> 15.4%) while adding +0.90 pt false alarm on clean broadcast audio (VoxConverse: 4.42% -> 5.32%, still well within pyannote's 1.8%–7.8% range). Acceptable for Longhand's room-recording focus.
- **8-speaker ceiling:** On recordings with >8 speakers, Nemotron merges extra speakers into its 8-slot cache. Mitigation: keep `pyannote / WeSpeaker` in Settings and enforce `maximum_speakers = Some(8)` when a user specifies a speaker count.
- **CPU-only Windows live load:** `LowLatency` preset runs ~25x heavier than `VeryHighLatency` (~0.3 RTF on CPU). Mitigation: live speaker labels remain opt-in (`speaker_processing_mode` defaults to `AfterStop`), and if live diarization falls behind or fails, Longhand already degrades gracefully and runs the full-context pass after Stop.
- **Cached model transition on upgrade:** Users who previously downloaded the old `nvidia/Nemotron-3-Diarization` `nemo-gguf` (`Nemotron-3-Diarization.q8_0.gguf`) will download the new `handy-computer` `Nemotron-3-Diarization-Q8_0.gguf` (109 MB) because filename and SHA-256 differ. Verify `ModelsManager` cleanly handles/cleans up orphaned old files or ignores them without error.

### Sources

- Evaluation notes: `twistymaze/longhand-upkeep` `notes/diarization-eval-2026-12-20.md` and `state/backlog.md` (`idea:diarization-in-transcribe-cpp`).
- CPU verification on this VM (`transcribe-cpp` 0.6.0, `Nemotron-3-Diarization-Q8_0.gguf` rev `dfb4385f5adcd8a108821404b787dbf3835b4590`, 0.25 s collar, `crates/pyannote-local/src/metrics.rs`):
  - AMI SDM (6 files): 15.44% DER (miss 11.41%, FA 3.36%, conf 0.67%), RTF 0.0121 on CPU.
  - VoxConverse (6 files): 5.32% DER postprocessed (miss 0.62%, FA 1.90%, conf 2.79%), 4.42% DER raw.
- Upstream `transcribe-cpp` 0.6.0 API: `transcribe-cpp-0.6.0/src/diarize.rs`, `transcribe-cpp-sys-0.6.0/src/arch/nemotron3_diar/{model.cpp,weights.cpp,stream.cpp}`, `transcribe-cpp-sys-0.6.0/src/CMakeLists.txt`.
- Existing Longhand seams:
  - `crates/asr/src/engine.rs` (`init_backends`, `Recognizer`, `Engine`)
  - `crates/models/catalog.json`, `crates/models/src/recognition.rs`
  - `crates/shared-settings/src/file.rs` (`Field::Absent`)
  - `src-tauri/src/managers/settings.rs` (`RecognitionChoice::from_shared`, `rewrite_recognition_fields`)
  - `src-tauri/src/managers/processing.rs` (`EngineProvider`, `packaged_nemo_helper`)
  - `crates/pipeline/src/recognition.rs`, `crates/pipeline/src/recognition/stages.rs`, `crates/pipeline/src/live.rs`
  - `src/settings/RecognitionOptions.tsx`
  - `rules/cmake-cache-guards.toml`, `scripts/check-provenance.sh`, `scripts/check-licences.sh`, `.github/workflows/ci.yml`

---

## Implementation Units

### U1. Catalog, model resolution, default switch, and Sortformer migration

- **Goal:** Switch `nemotron-3-diarization-q80` to the pinned `handy-computer` `transcribe-gguf`, make `SpeakerSource::Nemotron` the default, drop `Sortformer`, and migrate saved Sortformer settings and untouched defaults cleanly.
- **Requirements:** R1, R6, R7, R8, R9, R14.
- **Dependencies:** None.
- **Files:**
  - `crates/models/catalog.json`
  - `crates/models/src/catalog.rs`
  - `crates/models/src/recognition.rs`
  - `crates/models/tests/recognition.rs`
  - `crates/shared-settings/src/file.rs`
  - `crates/shared-settings/tests/file.rs`
  - `src-tauri/src/managers/settings.rs`
  - `src-tauri/src/managers/models.rs`
- **Approach:**
  - Update `nemotron-3-diarization-q80` in `crates/models/catalog.json` to `handy-computer/Nemotron-3-Diarization-gguf` rev `dfb4385f5adcd8a108821404b787dbf3835b4590`, filename `Nemotron-3-Diarization-Q8_0.gguf`, size `108664384`, SHA-256 `8bb6dbb3de10c94f2b413e83e0219f6a7c4a86e3a9be3074e2b46e17b9770028`.
  - Remove `sortformer-v2-q80` and `runtime_artifacts` (NeMo ASR GGUFs) from `catalog.json` and `crates/models/src/catalog.rs`.
  - In `crates/models/src/recognition.rs`: remove `NEMO_REVISION`, `SpeakerSource::Sortformer`, and `AsrRuntime::Nemo` / `resolve_for_runtime`; set `#[default]` on `SpeakerSource::Nemotron`; resolve `SpeakerSource::Nemotron` with `format: "transcribe-gguf"` and only the `transcribe.cpp` runtime.
  - In `crates/shared-settings/src/file.rs` and `src-tauri/src/managers/settings.rs`: migrate `"sortformer"` -> `Nemotron` (or `Pyannote` when speaker count > 8) on read/rewrite so it never appears as `Field::Unknown`. Verify `Field::Absent` resolves to `SpeakerSource::Nemotron` while explicit `"pyannote"` and `"off"` stay unchanged.
- **Test Scenarios:**
  - `resolve()` for `SpeakerSource::Nemotron` returns `transcribe.cpp` runtime only, `transcribe-gguf` format, `maximum_speakers == Some(8)`, `live_speaker_analysis == true`.
  - `SpeakerCount::Exact { count: 9 }` fails with `Nemotron` and succeeds with `Pyannote`.
  - `SharedFields` with absent `speaker_source` resolves to `Nemotron`; with `"pyannote"` stays `Pyannote`; with `"sortformer"` migrates to `Nemotron` (and to `Pyannote` if speaker count > 8).
- **Verification:** `cargo test -p models -p shared-settings` and `cargo test -p longhand settings`.

### U2. In-process `transcribe-cpp` Nemotron diarizer and Rust postprocessing

- **Goal:** Add a `transcribe-cpp` diarization engine and streaming wrapper with NeMo-style segment postprocessing in `crates/asr`.
- **Requirements:** R1, R2, R3, R4, R13.
- **Dependencies:** U1.
- **Files:**
  - `crates/asr/src/diarize.rs` (new)
  - `crates/asr/src/lib.rs`
  - `crates/asr/src/engine.rs` (share `init_backends()`)
- **Approach:**
  - Define `DiarizePreset` (`Offline` -> `VeryHighLatency`, `Live` -> `LowLatency`), `Diarizer` trait, and `LiveDiarizeStream` trait in `crates/asr/src/diarize.rs`.
  - Implement `TranscribeDiarizer` backed by `transcribe_cpp::Model::from_file` + `DiarizeSession::new`, calling `init_backends()` first.
  - Implement streaming offline diarization (`stream()` + chunked `feed()` + `flush()`) and live diarization (`stream()` with `LowLatency`, returning postprocessed turns on each feed). Never call `DiarizeSession::run()`.
  - Implement pure `postprocess_turns(raw, total_samples)` with `PAD_ONSET_S = 0.229`, `PAD_OFFSET_S = 0.079`, `MIN_GAP_S = 0.296`, `MIN_DURATION_S = 0.511`, clamping to `[0, total_samples]`.
- **Test Scenarios:**
  - Unit tests for `postprocess_turns`: onset/offset padding, clamping at `0` and `total_samples`, merging gaps `< 0.296 s`, keeping gaps `>= 0.296 s`, dropping turns `< 0.511 s`, keeping turns `>= 0.511 s`, independent speaker channels, empty input.
  - Loading a missing or invalid model path returns a structured `DiarizeError` without panicking.
- **Verification:** `cargo test -p asr`.

### U3. After-Stop whole-note stream diarization route and snapshot migration

- **Goal:** Wire `Route::SeparateTranscribe` into `crates/pipeline` for After Stop, Reprocess, and Retry, and normalize older queued `NeMo-Speech.cpp` snapshots cleanly.
- **Requirements:** R1, R2, R3, R5, R6, R11, R12.
- **Dependencies:** U1, U2.
- **Files:**
  - `crates/pipeline/src/recognition.rs`
  - `crates/pipeline/src/recognition/stages.rs`
  - `crates/pipeline/src/recognition/durable.rs`
  - `crates/pipeline/src/runner.rs`
  - `src-tauri/src/managers/processing.rs`
  - `crates/pipeline/tests/recognition_routes.rs`
  - `crates/pipeline/tests/recognition_stages.rs`
  - `crates/pipeline/tests/runner.rs`
- **Approach:**
  - Replace `Route::SeparateNemo` and `Route::CombinedNemo` with `Route::SeparateTranscribe` (`separate_analysis = true`, stages include `Stage::Diarize`).
  - Add `EngineProvider::diarizer_exact(&self, spec: &ExecutionSpec) -> Result<Box<dyn asr::Diarizer>, String>` and implement it in `src-tauri/src/managers/processing.rs` (verifying SHA-256 of the `nemotron-3-diarization-q80` artifact before loading).
  - In `stages.rs` `analyze()`, stream active segments in 30-second chunks through `Diarizer::start_stream(DiarizePreset::Offline)`, checking `control` (cancel/pause) and updating `SpeakerMeter` per chunk, then `flush()`, tag turns with single epoch `0` (`SpeakerScope`) and `Finality::Final`, and persist them for `Stage::Join`.
  - In `stages.rs` `snapshot()`, rewrite any stored snapshot naming `NeMo-Speech.cpp` or `sortformer` into the current `transcribe.cpp` Nemotron spec (or `Pyannote` if speaker count > 8) before `TaskGraph::resolve()`.
- **Test Scenarios:**
  - Fake `Diarizer` test: multi-segment (>20 min) note produces one `SpeakerScope` (epoch 0), consistent speaker keys across the full note, and attributed transcript rows via `join_separate`.
  - Cancel and pause during chunked streaming stop/wait cleanly without recording a failure.
  - Queued note snapshot containing `NeMo-Speech.cpp` + `nemotron-3-diarization-q80` or `sortformer-v2-q80` resolves cleanly to `Route::SeparateTranscribe` (or `Route::SeparatePyannote` when count > 8).
- **Verification:** `cargo test -p pipeline`.

### U4. Live preview diarization during recording + full-context pass after Stop

- **Goal:** Run one continuous `LowLatency` `transcribe-cpp` stream during live recording for preview speaker labels, then replace them with the U3 `VeryHighLatency` whole-note pass after Stop.
- **Requirements:** R3, R4, R5.
- **Dependencies:** U2, U3.
- **Files:**
  - `crates/pipeline/src/live.rs`
  - `crates/pipeline/src/recognition/stages.rs`
  - `crates/pipeline/tests/recognition_stages.rs`
- **Approach:**
  - Replace the `crate::recognition::nemo::run_live` call in `crates/pipeline/src/live.rs` with a new `run_live_transcribe_diarize` loop using `provider.diarizer_exact(spec)` and `DiarizePreset::Live`.
  - Keep a single epoch (`epoch = 0`) for the entire recording (no 20-minute rotation). Feed incoming 16 kHz PCM chunks and publish postprocessed speaker-turn snapshots to `sink` as live preview updates.
  - On Stop, close the live stream; the normal post-Stop runner executes `Stage::Diarize` (`VeryHighLatency` whole-note pass from U3) and `Stage::Join` so the saved transcript always uses full-context labels.
  - If the live diarizer fails to start or errors mid-recording, log a warning and let live transcription continue; After Stop still produces full-context speaker labels.
- **Test Scenarios:**
  - Live stream test with fake `Diarizer`: emits preview snapshots on epoch 0 across >20 minutes of simulated audio with zero epoch increments; after Stop, `Stage::Diarize` produces final turns that supersede live preview turns.
  - Live diarizer error does not abort live transcription or prevent After Stop diarization from succeeding.
- **Verification:** `cargo test -p pipeline`.

### U5. Settings UI update and TypeScript bindings

- **Goal:** Remove Sortformer from the Settings speaker-source picker, update frontend tests/fixtures, and regenerate `src/bindings.ts`.
- **Requirements:** R6, R7, R8, R14.
- **Dependencies:** U1.
- **Files:**
  - `src/settings/RecognitionOptions.tsx`
  - `src/settings/Models.test.tsx`
  - `src/settings/*.test.tsx` (any fixtures referencing `"sortformer"`)
  - `src/bindings.ts`
- **Approach:**
  - Remove `["sortformer", "Sortformer"]` from `sources` in `src/settings/RecognitionOptions.tsx` (leaving Off, Nemotron 3, pyannote / WeSpeaker).
  - Regenerate `src/bindings.ts` using the repo's bindings export test/command.
  - Update frontend test fixtures that referenced `"sortformer"`.
- **Test Scenarios:**
  - Settings renders Off, Nemotron 3, and pyannote / WeSpeaker, and does not render Sortformer.
  - Selecting Nemotron 3 shows live speaker timing option and enforces the 8-speaker maximum; selecting pyannote shows After Stop only and allows >8 speakers.
- **Verification:** `npm run typecheck && npm test`.

### U6. Remove NeMo helper code, `crates/nemo-runtime`, and NeMo scripts

- **Goal:** Delete all dead NeMo helper Rust/C++ code and helper scripts once U1–U5 have no callers left.
- **Requirements:** R10.
- **Dependencies:** U3, U4, U5.
- **Files:**
  - Delete `crates/nemo-runtime/`
  - Delete `native/nemo-helper/`
  - Delete `crates/pipeline/src/recognition/nemo.rs`
  - Delete `scripts/build-nemo.sh`, `scripts/prepare-nemo.ts`, `scripts/package-nemo.ts`, `scripts/patch-nemo.ts`, `scripts/patch-nemo.test.ts`, `scripts/test-nemo.ts`
  - Update `crates/pipeline/Cargo.toml`, `src-tauri/Cargo.toml`, `crates/pipeline/src/recognition.rs`, `crates/pipeline/src/runner.rs`, `src-tauri/src/managers/processing.rs`, `crates/pipeline/tests/recognition_native.rs`, `scripts/validate-recognition/`
- **Approach:**
  - Remove `EngineProvider::nemo_helper` and `EngineProvider::nemo_gpu` and `packaged_nemo_helper()`.
  - Remove `nemo-runtime` from workspace crate manifests and `Cargo.lock`.
  - Update or remove helper-only validation scripts under `scripts/validate-recognition/`.
- **Test Scenarios:**
  - `cargo test --workspace` compiles and passes with zero `nemo-runtime` features.
- **Verification:** `cargo test --workspace && cargo clippy --workspace --all-targets`.

### U7. Remove NeMo helper from Tauri bundle, CI, provenance, rule ledger, and licences

- **Goal:** Clean up all packaging, CI, provenance, rule-ledger, and third-party licence references to the removed NeMo helper.
- **Requirements:** R10.
- **Dependencies:** U6.
- **Files:**
  - `src-tauri/tauri.conf.json`
  - `.github/workflows/ci.yml`
  - `scripts/check-provenance.sh`
  - `scripts/cmake-cache-guards.test.ts`
  - `rules/cmake-cache-guards.toml`, `rules/negatives/cmake-cache-guards.patch`
  - `rules/storage-folder-bytes.toml`, `rules/navigation-guard.toml`, `rules/migration-hashes.toml`
  - `licences/manifest.json`, `licences/sources/nemo-*`, `licences/generated/macos.txt`, `licences/generated/windows.txt`
- **Approach:**
  - Remove `node scripts/prepare-nemo.ts &&` and `"Frameworks/LonghandNeMo": "nemo-runtime/bin"` from `src-tauri/tauri.conf.json`.
  - Remove NeMo build, cache, and protocol smoke-test steps and `--features nemo-runtime/test-helper` from `.github/workflows/ci.yml` and `rules/*.toml`.
  - Remove `native/nemo-helper` from `BORROWED_DIRS` in `scripts/check-provenance.sh`.
  - Update `scripts/cmake-cache-guards.test.ts`, `rules/cmake-cache-guards.toml`, and `rules/negatives/cmake-cache-guards.patch` to cover `.github/actions/sccache-setup/action.yml` without referencing deleted `scripts/build-nemo.sh`.
  - Remove NeMo licence entries from `licences/manifest.json`, delete `licences/sources/nemo-*`, and run `scripts/check-licences.sh` to regenerate `licences/generated/{macos,windows}.txt`.
- **Test Scenarios:**
  - `scripts/check-provenance.sh` passes.
  - `node scripts/check-rules.ts` passes on a clean tree.
  - `scripts/check-licences.sh` passes.
- **Verification:** `npm run test:scripts && scripts/check-provenance.sh && scripts/check-licences.sh && node scripts/check-rules.ts`.

### U8. Real-audio accuracy verification and signed macOS manual test

- **Goal:** Verify the shipped `crates/asr` diarizer against AMI SDM and VoxConverse test audio and run a signed macOS app build manual test.
- **Requirements:** R1–R14.
- **Dependencies:** U7.
- **Files:** None (verification only; fix any defect found in the relevant unit before finishing).
- **Approach:**
  - Run an evaluation check using `crates/asr`'s `TranscribeDiarizer` on the 6 AMI SDM files and 6 VoxConverse files from `twistymaze/longhand-test-audio` and confirm DER matches the measured baseline (~15.4% AMI SDM, ~5.3% VoxConverse).
  - Build a signed macOS bundle (`npm run tauri -- build --bundles app`) and verify:
    - Fresh/default install selects Nemotron 3 and downloads `Nemotron-3-Diarization-Q8_0.gguf`.
    - Live recording with live speaker labels shows preview labels, runs the full-context pass after Stop, and saves the transcript with consistent speaker labels.
    - Switching to `pyannote / WeSpeaker` still works after Stop.
- **Verification:** Full Verification Contract below + signed app manual test.

---

## Verification Contract

Run these commands locally before opening the PR (per `docs/development-workflow.md`):

- `cargo fmt --all --check`
- `cargo clippy --workspace --all-targets -- -D warnings`
- `cargo test --workspace`
- `npm run typecheck`
- `npm test`
- `npm run test:scripts`
- `scripts/check-windows.sh`
- `scripts/check-provenance.sh`
- `scripts/check-licences.sh`
- `node scripts/check-timing.ts`
- `node scripts/check-rules.ts` (on a clean tree, alone, after committing)
- Signed macOS bundle build: `npm run tauri -- build --bundles app`
- Real-audio regression check against `twistymaze/longhand-test-audio` (6 AMI SDM + 6 VoxConverse files): AMI SDM DER <= 15.9%, VoxConverse DER <= 6.0%.

---

## Definition of Done

- All units U1–U8 are implemented on one worktree branch created from `origin/main`, with one focused commit per unit.
- Every requirement R1–R14 and acceptance example AE1–AE6 is covered by automated tests or the signed macOS manual test.
- Zero active references to `nemo-helper`, `NeMo-Speech.cpp`, `nemo-runtime`, or `sortformer` remain in code, scripts, CI, or Tauri config.
- All abandoned or experimental scratch code is removed and not present in the diff.
- Every command in the Verification Contract passes locally, and CI checks (`Checks (macos-latest)`, `Checks (windows-latest)`, `cargo deny`, `PR title`) pass on the PR.
