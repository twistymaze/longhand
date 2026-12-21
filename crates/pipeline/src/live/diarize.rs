use asr::{
    DiarizePreset, DiarizeTurn, Finality, SampleRange, SpeakerKey, SpeakerScope, SpeakerTurn,
    TimingPrecision,
};
use session_core::recognition::{Coverage, OutputBlock};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

use super::{CaptureEnd, LiveConfig, LiveEnd, LiveSink, Step, archive, next_step};
use crate::{EngineProvider, SharedStore, StageError};

const CHUNK_SAMPLES: usize = 16_000;

pub(super) fn run_live_transcribe_diarize(
    store: &SharedStore,
    config: &LiveConfig,
    provider: &dyn EngineProvider,
    cancel: &CancellationToken,
    end: &CaptureEnd,
    sink: &mut dyn LiveSink,
) -> Result<(), StageError> {
    let spec = config
        .snapshot
        .as_ref()
        .ok_or_else(|| StageError::Failed("live recognition snapshot is absent".into()))?;
    let archive = config
        .archive
        .clone()
        .ok_or_else(|| StageError::Failed("live recording source is absent".into()))?;
    let mut diarizer = provider.diarizer_exact(spec).map_err(StageError::Failed)?;
    let mut stream = diarizer
        .start_stream(DiarizePreset::Live)
        .map_err(|error| StageError::Failed(error.to_string()))?;
    let scope = SpeakerScope {
        generation: crate::recognition::generation(store, &config.note_id)?,
        epoch: 0,
    };
    let start_sample = archive.offset_ms.saturating_mul(16);
    let mut total_samples = 0_u64;
    let mut reader = archive::ArchiveReader::new(archive.clone());
    let mut resampler = crate::resample::StreamResampler::new(archive.rate, 16_000);
    let mut pending = Vec::new();
    let mut flushed = false;

    loop {
        if cancel.is_cancelled() {
            return Err(StageError::Cancelled);
        }
        if *end.lock().unwrap_or_else(|error| error.into_inner()) == Some(LiveEnd::Discard) {
            return Ok(());
        }
        if !flushed {
            match next_step(end, || reader.next_frame())? {
                Step::Frame(frame) => {
                    resampler.push(&frame.pcm, &mut |samples| {
                        pending.extend_from_slice(samples)
                    });
                }
                Step::Finish => {
                    resampler.finish(&mut |samples| pending.extend_from_slice(samples));
                    flushed = true;
                }
                Step::Wait => {
                    std::thread::sleep(Duration::from_millis(100));
                    continue;
                }
            }
        }
        if pending.len() >= CHUNK_SAMPLES || (flushed && !pending.is_empty()) {
            let count = pending.len().min(CHUNK_SAMPLES);
            let pcm: Vec<f32> = pending.drain(..count).collect();
            let turns = stream
                .feed(&pcm)
                .map_err(|error| StageError::Failed(error.to_string()))?;
            total_samples = total_samples.saturating_add(count as u64);
            publish_preview(
                sink,
                &scope,
                start_sample,
                total_samples,
                start_sample.saturating_add(total_samples).max(1),
                turns,
            );
        } else if flushed {
            break;
        }
    }

    if *end.lock().unwrap_or_else(|error| error.into_inner()) == Some(LiveEnd::Discard) {
        return Ok(());
    }
    let turns = stream
        .flush()
        .map_err(|error| StageError::Failed(error.to_string()))?;
    publish_preview(
        sink,
        &scope,
        start_sample,
        total_samples,
        start_sample
            .saturating_add(total_samples)
            .saturating_add(1)
            .max(1),
        turns,
    );
    Ok(())
}

fn publish_preview(
    sink: &mut dyn LiveSink,
    scope: &SpeakerScope,
    start_sample: u64,
    total_samples: u64,
    revision: u64,
    turns: Vec<DiarizeTurn>,
) {
    let end_sample = start_sample.saturating_add(total_samples);
    let range = SampleRange {
        start: start_sample,
        end: end_sample,
    };
    let speakers = turns
        .into_iter()
        .filter_map(|turn| preview_turn(turn, scope, start_sample, end_sample))
        .collect();
    sink.interim_snapshot(scope, revision, true);
    sink.recognition(&OutputBlock {
        key: format!("live/interim/speakers/{start_sample}"),
        scope: scope.clone(),
        revision,
        coverage: Coverage {
            received: Some(range),
            computed: Some(range),
            provisional: Some(range),
            committed: None,
        },
        rows: vec![],
        speakers,
    });
    sink.interim_snapshot(scope, revision, false);
}

fn preview_turn(
    turn: DiarizeTurn,
    scope: &SpeakerScope,
    start_sample: u64,
    end_sample: u64,
) -> Option<SpeakerTurn> {
    let range = SampleRange {
        start: start_sample
            .saturating_add(turn.range.start)
            .min(end_sample),
        end: start_sample.saturating_add(turn.range.end).min(end_sample),
    };
    (range.end > range.start).then(|| SpeakerTurn {
        range,
        timing: TimingPrecision::NativeSegment,
        speaker: SpeakerKey {
            scope: scope.clone(),
            input_start_sample: start_sample,
            local_id: turn.local_id,
        },
        finality: Finality::Provisional,
    })
}
