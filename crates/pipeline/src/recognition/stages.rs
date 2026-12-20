use super::{RESULT_KEY, Route, RouteResult, TaskGraph, failed, join_separate, validate_result};
use crate::progress::{SpeakerMeter, SpeakerWork};
use crate::{
    Control, SharedStore, StageError, checkpoint, lock, runner::EngineProvider, transcribe,
};
use asr::{
    DiarizePreset, DiarizeTurn, Finality, RecognitionId, RecognitionSegment, SampleRange,
    SpeakerKey, SpeakerScope, SpeakerTurn, TimingPrecision,
};
use models::recognition::{ExecutionSpec, SpeakerCount, SpeakerSource};
use session_core::recognition::GENERATION_KEY;
use session_core::{Segment, Stage};
use std::{collections::BTreeMap, path::Path, sync::Mutex};

const DIARIZE_CHUNK_SAMPLES: usize = 30 * 16_000;

pub fn snapshot(store: &SharedStore, id: &str) -> Result<Option<ExecutionSpec>, StageError> {
    let record = lock(store)
        .session(id)?
        .ok_or_else(|| failed("session is absent"))?;
    let pending = lock(store).result_state(id, "pending-snapshot")?;
    let is_pending = pending.is_some();
    let Some(value) = pending.or(record.recognition_snapshot) else {
        return Ok(None);
    };
    let spec: ExecutionSpec = serde_json::from_value(value.clone())?;
    let count = if is_pending {
        spec.config.speaker_count
    } else {
        record.speaker_count.map(|c| match c {
            session_core::SpeakerCount::Exact(count) => SpeakerCount::Exact { count },
            session_core::SpeakerCount::Range { min, max } => SpeakerCount::Range { min, max },
        })
    };
    let spec = normalize_snapshot(&value, spec, count)?;
    TaskGraph::resolve(&spec)?;
    spec.validate_count(count)
        .map_err(|e| failed(e.to_string()))?;
    Ok(Some(spec))
}

pub(crate) fn normalize_snapshot(
    value: &serde_json::Value,
    spec: ExecutionSpec,
    count: Option<SpeakerCount>,
) -> Result<ExecutionSpec, StageError> {
    let legacy_source = value
        .pointer("/config/speaker_source")
        .and_then(serde_json::Value::as_str)
        == Some("sortformer");
    let legacy_runtime = spec
        .runtimes
        .iter()
        .any(|runtime| runtime.name == "NeMo-Speech.cpp");
    let legacy_artifact = spec.artifacts.iter().any(|artifact| {
        artifact.format == "nemo-gguf"
            || artifact.id.contains("nemo-gguf")
            || artifact.id.contains("sortformer")
    });
    if !legacy_source && !legacy_runtime && !legacy_artifact {
        return Ok(spec);
    }

    let mut config = spec.config.clone();
    let count = count.or(config.speaker_count);
    config.speaker_count = count;
    if config.speaker_source == SpeakerSource::Nemotron
        && count.is_some_and(|count| match count {
            SpeakerCount::Exact { count } => count > 8,
            SpeakerCount::Range { max, .. } => max > 8,
        })
    {
        config.speaker_source = SpeakerSource::Pyannote;
    }
    models::recognition::resolve(&config).map_err(|error| failed(error.to_string()))
}
/// A processing attempt keeps its generation across checkpoints. A replacement
/// that clears recognition checkpoints must create a fresh generation.
pub(super) fn generation(store: &SharedStore, id: &str) -> Result<String, StageError> {
    if let Some(saved) = checkpoint::get(store, id, Stage::Transcribe, GENERATION_KEY)? {
        return Ok(saved);
    }
    static SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let value = format!(
        "{id}:{}:{}:{}",
        std::process::id(),
        chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default(),
        SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    );
    checkpoint::put(store, id, Stage::Transcribe, GENERATION_KEY, &value)?;
    Ok(value)
}
pub fn saved_result(store: &SharedStore, id: &str) -> Result<Option<RouteResult>, StageError> {
    super::durable::load_result(store, id)
}

/// Execute one route-specific recognition stage. Other stages remain owned by
/// the runner.
#[allow(clippy::too_many_arguments)]
pub fn execute(
    store: &SharedStore,
    id: &str,
    dir: &Path,
    segments: &[Segment],
    spec: &ExecutionSpec,
    provider: &dyn EngineProvider,
    stage: Stage,
    control: &dyn Control,
    progress: &mut dyn FnMut(transcribe::Progress),
) -> Result<(), StageError> {
    execute_with_speakers(
        store,
        id,
        dir,
        segments,
        spec,
        provider,
        stage,
        control,
        &mut |_| {},
        progress,
    )
}

/// [`execute`], with the speaker stage's progress sent to `speakers`.
#[allow(clippy::too_many_arguments)]
pub fn execute_with_speakers(
    store: &SharedStore,
    id: &str,
    dir: &Path,
    segments: &[Segment],
    spec: &ExecutionSpec,
    provider: &dyn EngineProvider,
    stage: Stage,
    control: &dyn Control,
    speakers: &mut dyn FnMut(SpeakerWork),
    progress: &mut dyn FnMut(transcribe::Progress),
) -> Result<(), StageError> {
    TaskGraph::resolve(spec)?;
    super::durable::prepare(store, id, dir, segments, spec)?;
    execute_prepared(
        store,
        id,
        dir,
        segments,
        spec,
        provider,
        stage,
        control,
        &mut SpeakerMeter::new(speakers),
        progress,
    )
}

/// The runner has checked the attempt before taking a checkpoint shortcut.
#[allow(clippy::too_many_arguments)]
pub(crate) fn execute_prepared(
    store: &SharedStore,
    id: &str,
    dir: &Path,
    segments: &[Segment],
    spec: &ExecutionSpec,
    provider: &dyn EngineProvider,
    stage: Stage,
    control: &dyn Control,
    speakers: &mut SpeakerMeter,
    progress: &mut dyn FnMut(transcribe::Progress),
) -> Result<(), StageError> {
    let graph = TaskGraph::resolve(spec)?;
    let prefix = super::saved_prefix::read(store, id, dir, segments, spec)?;
    let saved = prefix.as_ref().map_or(0, |prefix| prefix.count);
    let active = &segments[saved..];
    match stage {
        Stage::Diarize => analyze(
            store,
            id,
            dir,
            segments,
            saved,
            spec,
            provider,
            graph.route,
            control,
            speakers,
        ),
        Stage::Transcribe => transcribe_route(
            store,
            id,
            dir,
            active,
            spec,
            provider,
            graph.route,
            control,
            progress,
        ),
        Stage::Join => write_transcript(store, id, dir, segments),
        Stage::Verify => verify(store, id, dir, segments, saved),
        _ => Err(failed("stage is not part of the recognition route")),
    }?;
    if let Some(mut prefix) = prefix {
        match stage {
            Stage::Diarize => {
                prefix
                    .result
                    .speakers
                    .extend(super::durable::load_speakers(store, id)?.unwrap_or_default());
                super::durable::persist_speakers(store, id, &prefix.result.speakers)?;
                checkpoint::mark_complete(store, id, stage, segments.len())?;
            }
            Stage::Transcribe => {
                let tail = saved_result(store, id)?
                    .ok_or_else(|| failed("appended recognition result is absent"))?;
                prefix.result.rows.extend(tail.rows);
                // Separate analysis already contains the saved prefix turns.
                if graph.separate_analysis {
                    prefix.result.speakers = tail.speakers;
                } else {
                    prefix.result.speakers.extend(tail.speakers);
                }
                prefix.result.coverage.extend(tail.coverage);
                prefix
                    .result
                    .coverage_limitations
                    .extend(tail.coverage_limitations);
                if prefix.result.rows.iter().any(|row| row.speaker.is_some())
                    && super::found_speakers(&prefix.result).is_none()
                {
                    prefix
                        .result
                        .coverage_limitations
                        .push(super::SCOPED_LABELS_NOTE.into());
                }
                prefix.result.coverage_limitations.sort();
                prefix.result.coverage_limitations.dedup();
                validate_result(&prefix.result, &ranges(dir, segments)?)?;
                super::durable::persist_result(store, id, &prefix.result)?;
                checkpoint::mark_complete(store, id, stage, segments.len())?;
            }
            _ => {}
        }
    }
    Ok(())
}
pub(super) fn ranges(dir: &Path, segments: &[Segment]) -> Result<Vec<SampleRange>, StageError> {
    segments
        .iter()
        .map(|s| {
            let reader = crate::assemble::open_proc(dir, s)?;
            Ok(SampleRange {
                start: s.offset_ms * 16,
                end: s.offset_ms * 16 + reader.duration() as u64,
            })
        })
        .collect()
}
/// Analyse the segments after the `saved` prefix. `speakers` measures the
/// whole note, and the prefix counts as complete.
#[allow(clippy::too_many_arguments)]
fn analyze(
    store: &SharedStore,
    id: &str,
    dir: &Path,
    note: &[Segment],
    saved: usize,
    spec: &ExecutionSpec,
    provider: &dyn EngineProvider,
    route: Route,
    control: &dyn Control,
    speakers: &mut SpeakerMeter,
) -> Result<(), StageError> {
    let segments = &note[saved..];
    let generation = generation(store, id)?;
    let mut turns = Vec::new();
    let mut limitations = Vec::<String>::new();
    match route {
        Route::SeparatePyannote => {
            let analysis_scope = lock(store)
                .restart_recognition_epoch(id, &generation, 0, 0)?
                .scope;
            let mut analyzer = provider.analyzer_exact(spec).map_err(|e| match e {
                diarize::DiarizeError::MissingWeights(path) => StageError::Waiting(path),
                e => failed(e.to_string()),
            })?;
            let count = if lock(store).result_state(id, "pending-snapshot")?.is_some() {
                crate::reprocess::speaker_count(spec)
            } else {
                lock(store).session(id)?.and_then(|r| r.speaker_count)
            };
            speakers.plan(
                crate::diarize::units(note),
                crate::diarize::units(&note[..saved]),
            );
            crate::diarize::run(
                store,
                id,
                dir,
                segments,
                count,
                analyzer.as_mut(),
                control,
                speakers,
            )?;
            let crate::diarize::Speakers::Turns(native) = crate::diarize::speakers(store, id)?
            else {
                return Err(failed("requested speaker analysis did not complete"));
            };
            for turn in native {
                let segment = segments
                    .iter()
                    .find(|s| s.index == turn.segment)
                    .ok_or_else(|| failed("speaker turn references absent segment"))?;
                turns.push(SpeakerTurn {
                    range: SampleRange {
                        start: (segment.offset_ms + turn.start_ms) * 16,
                        end: (segment.offset_ms + turn.end_ms) * 16,
                    },
                    timing: TimingPrecision::NativeSegment,
                    speaker: SpeakerKey {
                        scope: analysis_scope.clone(),
                        input_start_sample: 0,
                        local_id: turn.speaker,
                    },
                    finality: Finality::Final,
                });
            }
        }
        Route::SeparateTranscribe => {
            let all = ranges(dir, note)?;
            let total: u64 = all
                .iter()
                .map(|range| range.end.saturating_sub(range.start))
                .sum();
            let complete: u64 = all[..saved]
                .iter()
                .map(|range| range.end.saturating_sub(range.start))
                .sum();
            speakers.plan(total, complete);
            if segments.is_empty() || total == complete {
                speakers.unmeasured();
            } else {
                let mut diarizer = provider.diarizer_exact(spec).map_err(failed)?;
                let mut stream = diarizer
                    .start_stream(DiarizePreset::Offline)
                    .map_err(|error| failed(error.to_string()))?;
                let mut spans = Vec::with_capacity(segments.len());
                let mut stream_offset = 0_u64;
                for segment in segments {
                    let mut reader = crate::assemble::open_proc(dir, segment)?;
                    let segment_samples = reader.duration() as u64;
                    let stream_start = stream_offset;
                    let mut samples = reader.samples::<f32>();
                    loop {
                        let chunk: Vec<f32> = samples
                            .by_ref()
                            .take(DIARIZE_CHUNK_SAMPLES)
                            .collect::<Result<_, _>>()?;
                        if chunk.is_empty() {
                            break;
                        }
                        control.proceed()?;
                        stream
                            .feed(&chunk)
                            .map_err(|error| failed(error.to_string()))?;
                        let count = chunk.len() as u64;
                        stream_offset = stream_offset.saturating_add(count);
                        speakers.finished(count);
                    }
                    if stream_offset.saturating_sub(stream_start) != segment_samples {
                        return Err(failed("diarization input ended before segment audio"));
                    }
                    if segment_samples > 0 {
                        spans.push(DiarizeSpan {
                            stream: SampleRange {
                                start: stream_start,
                                end: stream_offset,
                            },
                            timeline_start: segment.offset_ms * 16,
                        });
                    }
                }
                control.proceed()?;
                let raw = stream.flush().map_err(|error| failed(error.to_string()))?;
                let scope = SpeakerScope {
                    generation,
                    epoch: 0,
                };
                turns.extend(map_diarize_turns(&raw, &spans, &scope));
            }
        }
        Route::SeparateNemo | Route::CombinedNemo => {
            let all = ranges(dir, note)?;
            let length = |range: &SampleRange| range.end - range.start;
            // Epochs saved by an earlier run count before new input (KTD2).
            let mut complete: u64 = all[..saved].iter().map(length).sum();
            for (segment, range) in segments.iter().zip(&all[saved..]) {
                let origin = super::nemo::grid_origin(store, id, segment)?;
                complete += super::nemo::saved_samples(store, id, &generation, origin, *range)?;
            }
            speakers.plan(all.iter().map(length).sum(), complete);
            for (segment, range) in segments.iter().zip(&all[saved..]) {
                let result = super::nemo::run_file(
                    store,
                    id,
                    spec,
                    provider,
                    &dir.join(crate::proc_file(&segment.audio_file)),
                    super::nemo::grid_origin(store, id, segment)?,
                    *range,
                    &generation,
                    false,
                    control,
                    Some(&mut *speakers),
                )?;
                turns.extend(result.speakers);
                limitations.extend(result.coverage_limitations);
            }
            // Persistence gives no fraction (KTD3).
            speakers.unmeasured();
        }
        _ => return Err(failed("this route does not use separate speaker analysis")),
    }
    checkpoint::put(
        store,
        id,
        Stage::Diarize,
        "recognition-speaker-limitations-v1",
        &limitations,
    )?;
    super::durable::persist_speakers(store, id, &turns)?;
    checkpoint::mark_complete(store, id, Stage::Diarize, segments.len())
}

struct DiarizeSpan {
    stream: SampleRange,
    timeline_start: u64,
}

fn map_diarize_turns(
    raw: &[DiarizeTurn],
    spans: &[DiarizeSpan],
    scope: &SpeakerScope,
) -> Vec<SpeakerTurn> {
    let mut turns = Vec::new();
    for turn in raw {
        for span in spans {
            let start = turn.range.start.max(span.stream.start);
            let end = turn.range.end.min(span.stream.end);
            if start >= end {
                continue;
            }
            let timeline_start = span
                .timeline_start
                .saturating_add(start.saturating_sub(span.stream.start));
            turns.push(SpeakerTurn {
                range: SampleRange {
                    start: timeline_start,
                    end: timeline_start.saturating_add(end.saturating_sub(start)),
                },
                timing: TimingPrecision::NativeSegment,
                speaker: SpeakerKey {
                    scope: scope.clone(),
                    input_start_sample: 0,
                    local_id: turn.local_id,
                },
                finality: Finality::Final,
            });
        }
    }
    turns.sort_by_key(|turn| (turn.range.start, turn.speaker.local_id, turn.range.end));
    turns
}

#[allow(clippy::too_many_arguments)]
fn transcribe_route(
    store: &SharedStore,
    id: &str,
    dir: &Path,
    segments: &[Segment],
    spec: &ExecutionSpec,
    provider: &dyn EngineProvider,
    route: Route,
    control: &dyn Control,
    progress: &mut dyn FnMut(transcribe::Progress),
) -> Result<(), StageError> {
    let expected = ranges(dir, segments)?;
    let generation = generation(store, id)?;
    let speakers: Vec<SpeakerTurn> = if TaskGraph::resolve(spec)?.separate_analysis {
        super::durable::load_speakers(store, id)?
            .ok_or_else(|| failed("speaker task has not completed"))?
    } else {
        vec![]
    };
    let limitations = checkpoint::get(
        store,
        id,
        Stage::Diarize,
        "recognition-speaker-limitations-v1",
    )?
    .unwrap_or_default();
    let mut result = RouteResult {
        route,
        coverage: vec![],
        rows: vec![],
        speakers,
        coverage_limitations: limitations,
    };
    if matches!(
        route,
        Route::Off | Route::SeparateNemo | Route::SeparateTranscribe | Route::SeparatePyannote
    ) {
        // Reuse successful live text and the established ordered gap-fill
        // contract. The fresh slot prevents reuse of a different artifact.
        let live_rows = crate::live::rows(store, id)?;
        let mut needs_batch = false;
        for segment in segments {
            if !live_rows.iter().any(|row| row.segment == segment.index)
                && !checkpoint::get::<bool>(
                    store,
                    id,
                    Stage::Transcribe,
                    &checkpoint::segment_done_key(segment.index),
                )?
                .unwrap_or(false)
            {
                needs_batch = true;
                break;
            }
        }
        // A completed live result needs no additional model load. New batch
        // work queries the actual loaded artifact's timestamp capabilities.
        let loaded = if needs_batch {
            Some(provider.load_exact(spec).map_err(failed)?)
        } else {
            None
        };
        let native_tokens = loaded
            .as_ref()
            .is_some_and(|engine| engine.native_token_timestamps());
        let slot = Mutex::new(loaded);
        let load = |_: &str| provider.load_exact(spec);
        let engine = transcribe::Slot {
            slot: &slot,
            model: &spec.config.asr_model,
            load: &load,
        };
        let cuts: transcribe::TurnCuts = if !native_tokens
            && matches!(
                route,
                Route::SeparatePyannote | Route::SeparateTranscribe | Route::SeparateNemo
            ) {
            segments
                .iter()
                .map(|segment| {
                    let start = segment.offset_ms * 16;
                    let end = start + segment.duration_ms * 16;
                    let mut turns: Vec<_> = result
                        .speakers
                        .iter()
                        .filter(|t| t.range.start < end && t.range.end > start)
                        .collect();
                    turns.sort_by_key(|t| t.range.start);
                    let mut previous = None;
                    let mut cuts = Vec::new();
                    for turn in turns {
                        if previous.is_some_and(|key: &SpeakerKey| key != &turn.speaker)
                            && turn.range.start > start
                        {
                            cuts.push((turn.range.start - start) / 16);
                        }
                        previous = Some(&turn.speaker);
                    }
                    cuts.sort_unstable();
                    cuts.dedup();
                    (segment.index, cuts)
                })
                .collect()
        } else {
            BTreeMap::new()
        };
        transcribe::run_with_timing(
            store,
            id,
            dir,
            segments,
            &cuts,
            &engine,
            native_tokens,
            control,
            progress,
        )?;
        for (ordinal, window) in transcribe::results(store, id)?
            .into_iter()
            .filter(|window| {
                segments
                    .iter()
                    .any(|segment| segment.index == window.segment)
            })
            .enumerate()
        {
            let segment = segments
                .iter()
                .find(|s| s.index == window.segment)
                .ok_or_else(|| failed("text references absent segment"))?;
            let scope = SpeakerScope {
                generation: generation.clone(),
                epoch: segment.index as u64,
            };
            let mut pieces = Vec::new();
            if let Some(words) = window.words {
                pieces.extend(
                    words
                        .into_iter()
                        .map(|w| (w.start_ms, w.end_ms, w.text, TimingPrecision::NativeSegment)),
                );
                result
                    .coverage_limitations
                    .push("Word timestamps are model estimates, not exact word alignments.".into());
            } else if window.segments.is_empty() && !window.text.trim().is_empty() {
                pieces.push((
                    window.start_ms,
                    window.end_ms,
                    window.text,
                    TimingPrecision::SourceWindow,
                ));
            } else {
                pieces.extend(window.segments.into_iter().map(|s| {
                    if s.start_ms == 0 && s.end_ms == 0 {
                        (
                            window.start_ms,
                            window.end_ms,
                            s.text,
                            TimingPrecision::SourceWindow,
                        )
                    } else {
                        (
                            window.start_ms + s.start_ms,
                            window.start_ms + s.end_ms,
                            s.text,
                            TimingPrecision::NativeSegment,
                        )
                    }
                }));
            }
            for (index, (start, end, text, timing)) in pieces.into_iter().enumerate() {
                if text.trim().is_empty() {
                    continue;
                }
                result.rows.push(RecognitionSegment {
                    id: RecognitionId {
                        scope: scope.clone(),
                        input_start_sample: (segment.offset_ms + window.start_ms) * 16,
                        ordinal: ((ordinal as u64) << 32) | index as u64,
                    },
                    range: SampleRange {
                        start: (segment.offset_ms + start) * 16,
                        end: (segment.offset_ms + end) * 16,
                    },
                    timing: if start == end {
                        TimingPrecision::NativeTimePoint
                    } else {
                        timing
                    },
                    text,
                    speaker: None,
                    revision: 0,
                    text_finality: Finality::Final,
                    speaker_finality: Finality::Final,
                });
            }
        }
        result.coverage = expected.clone();
        if route != Route::Off {
            join_separate(&mut result.rows, &result.speakers);
        }
    } else {
        // Only the combined NeMo route comes here.
        if !crate::live::rows(store, id)?.is_empty() {
            return Err(failed(
                "saved live text lacks this route's speaker output; a second transcription pass requires an explicit replacement choice",
            ));
        }
        for (segment, range) in segments.iter().zip(&expected) {
            control.proceed()?;
            let output = super::nemo::run_file(
                store,
                id,
                spec,
                provider,
                &dir.join(crate::proc_file(&segment.audio_file)),
                super::nemo::grid_origin(store, id, segment)?,
                *range,
                &generation,
                true,
                control,
                None,
            )?;
            result.coverage.extend(output.coverage);
            result.rows.extend(output.rows);
            result.speakers.extend(output.speakers);
            result
                .coverage_limitations
                .extend(output.coverage_limitations);
        }
    }
    if result
        .rows
        .iter()
        .any(|r| r.timing == TimingPrecision::NativeTimePoint)
    {
        result.coverage_limitations.push("Some text has a model time point with unknown duration; it contributes no timed speech coverage.".into());
    }
    if result
        .rows
        .iter()
        .any(|r| r.timing == TimingPrecision::SourceWindow)
    {
        result.coverage_limitations.push("Some text has source-window timing only. Timed word coverage cannot be established for that text.".into());
    }
    if route != Route::Off && result.rows.iter().any(|r| r.speaker.is_none()) {
        result
            .coverage_limitations
            .push("Some text has no unambiguous speaker assignment.".into());
    }
    if result.rows.iter().any(|r| r.speaker.is_some()) && super::found_speakers(&result).is_none() {
        result
            .coverage_limitations
            .push(super::SCOPED_LABELS_NOTE.into());
    }
    let invalidations: Vec<String> =
        checkpoint::get(store, id, Stage::Transcribe, "live-invalidation-reasons")?
            .unwrap_or_default();
    result.coverage_limitations.extend(invalidations);
    result.coverage_limitations.sort();
    result.coverage_limitations.dedup();
    if route == Route::CombinedNemo && TaskGraph::resolve(spec)?.separate_analysis {
        join_separate(&mut result.rows, &result.speakers);
    }
    validate_result(&result, &expected)?;
    super::durable::persist_result(store, id, &result)?;
    checkpoint::mark_complete(store, id, Stage::Transcribe, segments.len())
}
fn write_transcript(
    store: &SharedStore,
    id: &str,
    dir: &Path,
    segments: &[Segment],
) -> Result<(), StageError> {
    let result = saved_result(store, id)?.ok_or_else(|| failed("recognition result is absent"))?;
    let transcript = super::transcript(&result, segments);
    lock(store).set_found_speakers(id, super::found_speakers(&result))?;
    let temporary = dir.join("transcript.md.tmp");
    let text = if result.route == Route::Off {
        transcript.render_speaker_off()
    } else {
        transcript.render()
    };
    std::fs::write(&temporary, &text)?;
    crate::sync_file(&temporary)?;
    std::fs::rename(temporary, dir.join("transcript.md"))?;
    let spec = snapshot(store, id)?.ok_or_else(|| failed("recognition snapshot is absent"))?;
    let reference = super::durable::write_result(store, id, dir, &spec, &result, &text)?;
    checkpoint::put(
        store,
        id,
        Stage::Join,
        "recognition-artifact-reference-v1",
        &reference,
    )?;
    checkpoint::mark_complete(store, id, Stage::Join, segments.len())
}
fn verify(
    store: &SharedStore,
    id: &str,
    dir: &Path,
    segments: &[Segment],
    saved: usize,
) -> Result<(), StageError> {
    let result = saved_result(store, id)?.ok_or_else(|| failed("recognition result is absent"))?;
    validate_result(&result, &ranges(dir, segments)?)?;
    let windows = transcribe::results(store, id)?;
    // The saved prefix passed Verify in the saved run, and its window
    // checkpoints are gone. Judge only the segments that this run transcribed.
    let mut low = false;
    for segment in &segments[saved..] {
        let plan = transcribe::plan_segment(dir, segment, &[])?;
        let speech = plan
            .speech
            .as_deref()
            .expect("a new plan includes speech spans");
        let start = segment.offset_ms * 16;
        let end = start + plan.duration_ms * 16;
        let own: Vec<_> = result
            .rows
            .iter()
            .filter(|r| r.range.start >= start && r.range.start < end)
            .collect();
        let refilled = crate::verify::refilled_spans(
            &windows
                .iter()
                .filter(|w| w.segment == segment.index)
                .collect::<Vec<_>>(),
        );
        if own
            .iter()
            .any(|r| r.timing == TimingPrecision::SourceWindow)
        {
            // Preserve the evidence limit. Source-window text cannot establish
            // timed word coverage; accepted input must not masquerade as it.
            log::warn!(
                "segment {} has source-window timing; timed text coverage is unavailable",
                segment.index
            );
            continue;
        }
        let text: Vec<_> = own
            .iter()
            .filter(|r| r.timing != TimingPrecision::NativeTimePoint)
            .map(|r| asr::Span {
                start_ms: r.range.start.saturating_sub(start) / 16,
                end_ms: r.range.end.saturating_sub(start) / 16,
            })
            .collect();
        let coverage = crate::verify::measure(segment.index, speech, &text);
        let judged = crate::verify::judge(segment.index, speech, &text, &refilled);
        let wordless_ms = crate::verify::wordless_ms(&coverage, &judged);
        if wordless_ms > 0 {
            log::info!(
                "segment {}: {} s of sound without words after a gap fill",
                segment.index,
                wordless_ms / 1000
            );
        }
        checkpoint::put(
            store,
            id,
            Stage::Verify,
            &checkpoint::segment_key(segment.index),
            &coverage,
        )?;
        // Low coverage does not stop the note (see `verify::run`).
        if !judged.passes() {
            low = true;
            log::warn!(
                "{id}: segment {} text covers {:.1}% of detected speech; the note is saved \
                 with the text that it has",
                segment.index,
                coverage.ratio() * 100.0
            );
        }
    }
    crate::verify::mark_low_coverage(store, id, low)?;
    checkpoint::mark_complete(store, id, Stage::Verify, segments.len())
}

/// A user-requested retry discards failed segment results, not successful live
/// rows or the original audio. Native state is reconstructed on the next run.
pub fn prepare_retry(store: &SharedStore, id: &str) -> Result<(), StageError> {
    let failure: Option<crate::verify::VerifyFailure> =
        checkpoint::get(store, id, Stage::Verify, crate::verify::FAILED)?;
    crate::verify::prepare_retry(store, id)?;
    let guard = lock(store);
    for (key, _) in guard.checkpoints(id, Stage::Transcribe)? {
        if key.starts_with(super::nemo::EPOCH_KEY_PREFIX) {
            guard.delete_checkpoint(id, Stage::Transcribe, &key)?;
        }
    }
    // With a failure record, `verify::prepare_retry` deleted the redo windows.
    if failure.is_none() {
        // A structural or finality error does not name the failed segments.
        // Transcribe every segment again from its audio, and keep the live rows.
        for (key, _) in guard.checkpoints(id, Stage::Transcribe)? {
            let Some(index) = checkpoint::segment_of(&key) else {
                continue;
            };
            if key.starts_with(&checkpoint::window_prefix(index))
                || key == checkpoint::segment_done_key(index)
                || key == checkpoint::plan_key(index)
            {
                guard.delete_checkpoint(id, Stage::Transcribe, &key)?;
            }
        }
    }
    guard.delete_checkpoint(id, Stage::Transcribe, RESULT_KEY)?;
    guard.delete_checkpoint(id, Stage::Transcribe, checkpoint::DONE)?;
    guard.delete_checkpoint(id, Stage::Join, checkpoint::DONE)?;
    guard.clear_checkpoints(id, Stage::Verify)?;
    Ok(())
}
