//! In-process Nemotron diarization through the transcribe-cpp streaming API.

use std::collections::BTreeMap;
use std::path::Path;

use transcribe_cpp::{
    DiarizeExtension, DiarizeOptions, DiarizeSession, DiarizeStream, Model,
    Nemotron3DiarDiarizeOptions, Nemotron3DiarPreset, SpeakerSegment,
};

use crate::{SAMPLES_PER_MS, SampleRange, engine::init_backends};

const PAD_ONSET_S: f64 = 0.229;
const PAD_OFFSET_S: f64 = 0.079;
const MIN_GAP_S: f64 = 0.296;
const MIN_DURATION_S: f64 = 0.511;
const PAD_ONSET_SAMPLES: u64 = (PAD_ONSET_S * crate::SAMPLE_RATE as f64) as u64;
const PAD_OFFSET_SAMPLES: u64 = (PAD_OFFSET_S * crate::SAMPLE_RATE as f64) as u64;
const MIN_GAP_SAMPLES: u64 = (MIN_GAP_S * crate::SAMPLE_RATE as f64) as u64;
const MIN_DURATION_SAMPLES: u64 = (MIN_DURATION_S * crate::SAMPLE_RATE as f64) as u64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiarizePreset {
    Offline,
    Live,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiarizeTurn {
    pub range: SampleRange,
    pub local_id: u32,
}

#[derive(Debug, thiserror::Error)]
pub enum DiarizeError {
    #[error("could not load diarization model from {path}: {message}")]
    Load { path: String, message: String },
    #[error("could not create diarization session: {0}")]
    Session(String),
    #[error("could not start diarization stream: {0}")]
    Start(String),
    #[error("diarization feed failed: {0}")]
    Feed(String),
    #[error("diarization flush failed: {0}")]
    Flush(String),
}

pub trait LiveDiarizeStream: Send {
    fn feed(&mut self, pcm: &[f32]) -> Result<Vec<DiarizeTurn>, DiarizeError>;
    fn flush(&mut self) -> Result<Vec<DiarizeTurn>, DiarizeError>;
}

pub trait Diarizer: Send {
    fn start_stream(
        &mut self,
        preset: DiarizePreset,
    ) -> Result<Box<dyn LiveDiarizeStream + '_>, DiarizeError>;
}

pub struct TranscribeDiarizer {
    session: DiarizeSession,
}

impl TranscribeDiarizer {
    pub fn load(path: impl AsRef<Path>) -> Result<Self, DiarizeError> {
        let path = path.as_ref();
        init_backends();
        let model = Model::load(path).map_err(|error| DiarizeError::Load {
            path: path.display().to_string(),
            message: error.to_string(),
        })?;
        let session = model
            .diarize_session()
            .map_err(|error| DiarizeError::Session(error.to_string()))?;
        Ok(Self { session })
    }
}

impl Diarizer for TranscribeDiarizer {
    fn start_stream(
        &mut self,
        preset: DiarizePreset,
    ) -> Result<Box<dyn LiveDiarizeStream + '_>, DiarizeError> {
        let preset = match preset {
            DiarizePreset::Offline => Nemotron3DiarPreset::VeryHighLatency,
            DiarizePreset::Live => Nemotron3DiarPreset::LowLatency,
        };
        let options = DiarizeOptions {
            family: Some(DiarizeExtension::Nemotron3Diar(
                Nemotron3DiarDiarizeOptions {
                    preset: Some(preset),
                },
            )),
        };
        let stream = self
            .session
            .stream(&options)
            .map_err(|error| DiarizeError::Start(error.to_string()))?;
        Ok(Box::new(TranscribeDiarizeStream {
            stream,
            total_samples: 0,
        }))
    }
}

struct TranscribeDiarizeStream<'a> {
    stream: DiarizeStream<'a>,
    total_samples: u64,
}

impl LiveDiarizeStream for TranscribeDiarizeStream<'_> {
    fn feed(&mut self, pcm: &[f32]) -> Result<Vec<DiarizeTurn>, DiarizeError> {
        let update = self
            .stream
            .feed(pcm)
            .map_err(|error| DiarizeError::Feed(error.to_string()))?;
        self.total_samples = self.total_samples.saturating_add(pcm.len() as u64);
        Ok(postprocess_turns(&update.segments, self.total_samples))
    }

    fn flush(&mut self) -> Result<Vec<DiarizeTurn>, DiarizeError> {
        let update = self
            .stream
            .flush()
            .map_err(|error| DiarizeError::Flush(error.to_string()))?;
        Ok(postprocess_turns(&update.segments, self.total_samples))
    }
}

pub fn postprocess_turns(raw: &[SpeakerSegment], total_samples: u64) -> Vec<DiarizeTurn> {
    let mut by_speaker: BTreeMap<u32, Vec<SampleRange>> = BTreeMap::new();
    for segment in raw {
        if segment.speaker_id <= 0 {
            continue;
        }
        let start = milliseconds_to_samples(segment.t0_ms)
            .saturating_sub(PAD_ONSET_SAMPLES)
            .min(total_samples);
        let end = milliseconds_to_samples(segment.t1_ms)
            .saturating_add(PAD_OFFSET_SAMPLES)
            .min(total_samples);
        if end > start {
            by_speaker
                .entry(segment.speaker_id as u32 - 1)
                .or_default()
                .push(SampleRange { start, end });
        }
    }

    let mut turns = Vec::new();
    for (local_id, mut ranges) in by_speaker {
        ranges.sort_by_key(|range| (range.start, range.end));
        let mut merged: Vec<SampleRange> = Vec::new();
        for range in ranges {
            if let Some(last) = merged.last_mut()
                && range.start.saturating_sub(last.end) < MIN_GAP_SAMPLES
            {
                last.end = last.end.max(range.end);
                continue;
            }
            merged.push(range);
        }
        turns.extend(merged.into_iter().filter_map(|range| {
            (range.end.saturating_sub(range.start) >= MIN_DURATION_SAMPLES)
                .then_some(DiarizeTurn { range, local_id })
        }));
    }
    turns.sort_by_key(|turn| (turn.range.start, turn.local_id, turn.range.end));
    turns
}

fn milliseconds_to_samples(milliseconds: i64) -> u64 {
    (milliseconds.max(0) as u64).saturating_mul(SAMPLES_PER_MS)
}

#[cfg(test)]
mod tests {
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;

    fn segment(t0_ms: i64, t1_ms: i64, speaker_id: i32) -> SpeakerSegment {
        SpeakerSegment {
            t0_ms,
            t1_ms,
            speaker_id,
            p: 1.0,
        }
    }

    fn turn(start: u64, end: u64, local_id: u32) -> DiarizeTurn {
        DiarizeTurn {
            range: SampleRange { start, end },
            local_id,
        }
    }

    #[test]
    fn postprocess_turns_pads_onset_and_offset() {
        let turns = postprocess_turns(&[segment(1_000, 2_000, 1)], 48_000);
        assert_eq!(turns, [turn(12_336, 33_264, 0)]);
    }

    #[test]
    fn postprocess_turns_clamps_to_audio_bounds() {
        let turns = postprocess_turns(&[segment(0, 2_000, 1), segment(2_000, 4_000, 2)], 50_000);
        assert_eq!(turns, [turn(0, 33_264, 0), turn(28_336, 50_000, 1)]);
    }

    #[test]
    fn postprocess_turns_merges_gaps_below_the_threshold_only() {
        let merged = postprocess_turns(
            &[segment(1_000, 2_000, 1), segment(2_600, 4_500, 1)],
            80_000,
        );
        assert_eq!(merged, [turn(12_336, 73_264, 0)]);

        let separate = postprocess_turns(
            &[segment(1_000, 2_000, 1), segment(2_604, 4_500, 1)],
            80_000,
        );
        assert_eq!(separate, [turn(12_336, 33_264, 0), turn(38_000, 73_264, 0)]);
    }

    #[test]
    fn postprocess_turns_drops_short_turns_and_keeps_the_boundary() {
        let turns = postprocess_turns(
            &[segment(1_000, 1_202, 1), segment(2_000, 2_203, 2)],
            64_000,
        );
        assert_eq!(turns, [turn(28_336, 36_512, 1)]);
    }

    #[test]
    fn postprocess_turns_keeps_speaker_channels_independent() {
        let turns = postprocess_turns(
            &[
                segment(1_000, 2_000, 1),
                segment(2_600, 3_600, 1),
                segment(1_500, 2_500, 2),
            ],
            80_000,
        );
        assert_eq!(turns, [turn(12_336, 58_864, 0), turn(20_336, 41_264, 1)]);
    }

    #[test]
    fn postprocess_turns_returns_empty_for_empty_input() {
        assert!(postprocess_turns(&[], 0).is_empty());
    }

    #[test]
    fn a_missing_model_path_returns_a_load_error() {
        let path = unique_path("missing.gguf");
        assert!(matches!(
            TranscribeDiarizer::load(path),
            Err(DiarizeError::Load { .. })
        ));
    }

    #[test]
    fn an_invalid_model_returns_a_load_error() {
        let path = unique_path("invalid.gguf");
        std::fs::write(&path, []).unwrap();
        let result = TranscribeDiarizer::load(&path);
        std::fs::remove_file(path).unwrap();
        assert!(matches!(result, Err(DiarizeError::Load { .. })));
    }

    fn unique_path(name: &str) -> std::path::PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "longhand-diarizer-{}-{nanos}-{name}",
            std::process::id()
        ))
    }
}
