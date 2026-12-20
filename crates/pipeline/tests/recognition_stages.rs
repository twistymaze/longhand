mod common;
use asr::{
    AsrError, AsrSegment, DiarizeError, DiarizePreset, DiarizeTurn, Finality, LiveDiarizeStream,
    Recognizer, SampleRange, SpeakerKey, TimingPrecision, WindowText,
};
use models::recognition::{ExecutionSpec, RecognitionConfig, SpeakerSource, resolve};
use pipeline::{EndpointProblem, EngineProvider, SummaryEndpoint, Unattended, checkpoint};
use session_core::Stage;
use std::{
    path::PathBuf,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
};

const MODEL: &str = "whisper-large-v3-turbo-q5km";

struct Fake {
    calls: Arc<AtomicUsize>,
    native_tokens: bool,
}
impl Recognizer for Fake {
    fn model_id(&self) -> &str {
        MODEL
    }
    fn native_token_timestamps(&self) -> bool {
        self.native_tokens
    }
    fn transcribe_tokens(&mut self, pcm: &[f32]) -> Result<Vec<asr::TimedToken>, AsrError> {
        assert!(
            self.native_tokens,
            "synthetic fallback must not be used as native tokens"
        );
        self.calls.fetch_add(1, Ordering::SeqCst);
        let end = pcm.len() as u64 / 16;
        assert!(end > 3000, "speaker cuts removed required ASR context");
        Ok(vec![
            asr::TimedToken {
                text: " First".into(),
                start_ms: 0,
                end_ms: end / 2,
            },
            asr::TimedToken {
                text: " Second".into(),
                start_ms: end / 2,
                end_ms: end,
            },
        ])
    }
    fn transcribe(&mut self, pcm: &[f32]) -> Result<WindowText, AsrError> {
        assert!(
            !self.native_tokens,
            "native token-capable route used segment-only inference"
        );
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(WindowText {
            text: "Hello there".into(),
            segments: vec![AsrSegment {
                start_ms: 0,
                end_ms: pcm.len() as u64 / 16,
                text: "Hello there".into(),
            }],
        })
    }

    fn start_stream(&mut self) -> Result<Option<Box<dyn asr::LiveStream + '_>>, AsrError> {
        Ok(Some(Box::new(FakeLiveStream {
            calls: Arc::clone(&self.calls),
        })))
    }
}

struct FakeLiveStream {
    calls: Arc<AtomicUsize>,
}

impl asr::LiveStream for FakeLiveStream {
    fn feed(&mut self, _: &[f32]) -> Result<bool, AsrError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(true)
    }

    fn text(&self) -> asr::LiveText {
        asr::LiveText {
            committed: "Live text".into(),
            tentative: String::new(),
        }
    }

    fn finish(&mut self) -> Result<Vec<asr::TimedToken>, AsrError> {
        Ok(vec![asr::TimedToken {
            text: " Live".into(),
            start_ms: 0,
            end_ms: 500,
        }])
    }

    fn reset(&mut self) {}
}
struct Provider {
    calls: Arc<AtomicUsize>,
    loads: Arc<AtomicUsize>,
    fail_speaker: bool,
    native_tokens: bool,
}
impl EngineProvider for Provider {
    fn nemo_helper(&self) -> Result<PathBuf, String> {
        Ok("/synthetic/no-helper-must-run".into())
    }
    fn artifact_path(&self, _: &models::recognition::ArtifactSpec) -> Result<PathBuf, String> {
        Ok("/synthetic/model".into())
    }
    fn load_exact(&self, _: &ExecutionSpec) -> Result<Box<dyn Recognizer>, String> {
        self.loads.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(Fake {
            calls: self.calls.clone(),
            native_tokens: self.native_tokens,
        }))
    }
    fn analyzer_exact(
        &self,
        _: &ExecutionSpec,
    ) -> Result<Box<dyn diarize::SpeakerAnalyzer>, diarize::DiarizeError> {
        if self.fail_speaker {
            Err(diarize::DiarizeError::Format(
                "speaker inference failed".into(),
            ))
        } else {
            panic!("separate analyzer forbidden")
        }
    }
    fn diarizer_exact(&self, _: &ExecutionSpec) -> Result<Box<dyn asr::Diarizer>, String> {
        Ok(Box::new(FakeDiarizer {
            state: Arc::new(DiarizerState::default()),
        }))
    }
    fn ready(&self, _: &str) -> bool {
        true
    }
    fn ready_exact(&self, _: &ExecutionSpec) -> bool {
        true
    }
    fn load(&self, _: &str) -> Result<Box<dyn Recognizer>, String> {
        panic!("legacy model loading forbidden")
    }
    fn default_model(&self) -> String {
        panic!("default model forbidden")
    }
    fn analyzer(&self) -> Result<Box<dyn diarize::SpeakerAnalyzer>, diarize::DiarizeError> {
        panic!("legacy analyzer forbidden")
    }
    fn summary_endpoint(&self) -> Result<SummaryEndpoint, EndpointProblem> {
        Err(EndpointProblem::Unconfigured("not used".into()))
    }
    fn summary_prompt(&self, _: Option<&str>) -> pipeline::summarize::Prompt {
        summarize::prompts::built_in(summarize::prompts::TOPIC_SUMMARY_ID).unwrap()
    }
    fn background(&self) -> String {
        String::new()
    }
    fn destination(&self) -> Option<PathBuf> {
        None
    }
}

#[derive(Default)]
struct DiarizerState {
    starts: AtomicUsize,
    presets: Mutex<Vec<DiarizePreset>>,
    feed_sizes: Mutex<Vec<usize>>,
    total_samples: AtomicUsize,
    preview_updates: AtomicBool,
    fail_live_start: AtomicBool,
    fail_live_feed: AtomicBool,
}

struct FakeDiarizer {
    state: Arc<DiarizerState>,
}

impl asr::Diarizer for FakeDiarizer {
    fn start_stream(
        &mut self,
        preset: DiarizePreset,
    ) -> Result<Box<dyn LiveDiarizeStream + '_>, DiarizeError> {
        self.state.starts.fetch_add(1, Ordering::SeqCst);
        self.state.presets.lock().unwrap().push(preset);
        if preset == DiarizePreset::Live && self.state.fail_live_start.swap(false, Ordering::SeqCst)
        {
            return Err(DiarizeError::Start("synthetic live start failure".into()));
        }
        Ok(Box::new(FakeDiarizeStream {
            state: Arc::clone(&self.state),
            preset,
            total_samples: 0,
        }))
    }
}

struct FakeDiarizeStream {
    state: Arc<DiarizerState>,
    preset: DiarizePreset,
    total_samples: u64,
}

impl LiveDiarizeStream for FakeDiarizeStream {
    fn feed(&mut self, pcm: &[f32]) -> Result<Vec<DiarizeTurn>, DiarizeError> {
        self.state.feed_sizes.lock().unwrap().push(pcm.len());
        if self.preset == DiarizePreset::Live
            && self.state.fail_live_feed.swap(false, Ordering::SeqCst)
        {
            return Err(DiarizeError::Feed("synthetic live feed failure".into()));
        }
        self.total_samples = self.total_samples.saturating_add(pcm.len() as u64);
        self.state
            .total_samples
            .store(self.total_samples as usize, Ordering::SeqCst);
        Ok(if self.state.preview_updates.load(Ordering::SeqCst) {
            vec![DiarizeTurn {
                range: SampleRange {
                    start: 0,
                    end: self.total_samples,
                },
                local_id: 7,
            }]
        } else {
            Vec::new()
        })
    }

    fn flush(&mut self) -> Result<Vec<DiarizeTurn>, DiarizeError> {
        if self.total_samples == 0 {
            return Ok(Vec::new());
        }
        Ok(vec![DiarizeTurn {
            range: SampleRange {
                start: 0,
                end: self.total_samples,
            },
            local_id: 7,
        }])
    }
}

struct DiarizerProvider {
    inner: Provider,
    state: Arc<DiarizerState>,
}

impl EngineProvider for DiarizerProvider {
    fn artifact_path(
        &self,
        artifact: &models::recognition::ArtifactSpec,
    ) -> Result<PathBuf, String> {
        self.inner.artifact_path(artifact)
    }

    fn load_exact(&self, spec: &ExecutionSpec) -> Result<Box<dyn Recognizer>, String> {
        self.inner.load_exact(spec)
    }

    fn diarizer_exact(&self, _: &ExecutionSpec) -> Result<Box<dyn asr::Diarizer>, String> {
        Ok(Box::new(FakeDiarizer {
            state: Arc::clone(&self.state),
        }))
    }

    fn analyzer_exact(
        &self,
        spec: &ExecutionSpec,
    ) -> Result<Box<dyn diarize::SpeakerAnalyzer>, diarize::DiarizeError> {
        self.inner.analyzer_exact(spec)
    }

    fn ready(&self, model: &str) -> bool {
        self.inner.ready(model)
    }

    fn ready_exact(&self, spec: &ExecutionSpec) -> bool {
        self.inner.ready_exact(spec)
    }

    fn load(&self, model: &str) -> Result<Box<dyn Recognizer>, String> {
        self.inner.load(model)
    }

    fn default_model(&self) -> String {
        self.inner.default_model()
    }

    fn analyzer(&self) -> Result<Box<dyn diarize::SpeakerAnalyzer>, diarize::DiarizeError> {
        self.inner.analyzer()
    }

    fn summary_endpoint(&self) -> Result<SummaryEndpoint, EndpointProblem> {
        self.inner.summary_endpoint()
    }

    fn summary_prompt(&self, note_type: Option<&str>) -> pipeline::summarize::Prompt {
        self.inner.summary_prompt(note_type)
    }

    fn background(&self) -> String {
        self.inner.background()
    }

    fn destination(&self) -> Option<PathBuf> {
        self.inner.destination()
    }
}

fn diarizer_provider(state: Arc<DiarizerState>) -> DiarizerProvider {
    DiarizerProvider {
        inner: Provider {
            calls: Arc::new(AtomicUsize::new(0)),
            loads: Arc::new(AtomicUsize::new(0)),
            fail_speaker: false,
            native_tokens: false,
        },
        state,
    }
}

#[derive(Default)]
struct PreviewSink {
    snapshots: Vec<(u64, u64, bool)>,
    blocks: Vec<session_core::recognition::OutputBlock>,
    failures: Vec<String>,
    text_calls: Arc<AtomicUsize>,
}

impl pipeline::live::LiveSink for PreviewSink {
    fn interim_snapshot(&mut self, scope: &asr::SpeakerScope, revision: u64, begin: bool) {
        self.snapshots.push((scope.epoch, revision, begin));
    }

    fn recognition(&mut self, block: &session_core::recognition::OutputBlock) {
        self.blocks.push(block.clone());
    }

    fn failed(&mut self, message: &str) {
        self.failures.push(message.to_string());
    }

    fn text(&mut self, _: u32, _: &asr::LiveText, _: u32, _: &[asr::LiveWord]) {
        self.text_calls.fetch_add(1, Ordering::SeqCst);
    }
}

fn live_config(
    temp: &tempfile::TempDir,
    spec: &ExecutionSpec,
    segment: &session_core::Segment,
) -> pipeline::live::LiveConfig {
    let mut config =
        pipeline::live::LiveConfig::new("route", segment.index, &spec.config.asr_model, 16_000)
            .with_archive(
                temp.path().join("route").join(pipeline::RECOVERY_DIR),
                segment.offset_ms,
            );
    config.text_enabled = false;
    config.speakers_enabled = true;
    config.snapshot = Some(spec.clone());
    config
}

#[test]
fn nemotron_live_preview_is_provisional_and_offline_pass_persists_final_turns() {
    let (temp, store, spec, segments) = setup(SpeakerSource::Nemotron);
    let state = Arc::new(DiarizerState::default());
    state.preview_updates.store(true, Ordering::SeqCst);
    let provider = diarizer_provider(Arc::clone(&state));
    let config = live_config(&temp, &spec, &segments[0]);
    let end = Arc::new(Mutex::new(Some(pipeline::live::LiveEnd::Keep)));
    let mut sink = PreviewSink::default();

    pipeline::live::recognize(
        &store,
        &config,
        &provider,
        &tokio_util::sync::CancellationToken::new(),
        &end,
        &mut sink,
    )
    .unwrap();

    assert_eq!(state.starts.load(Ordering::SeqCst), 1);
    assert_eq!(*state.presets.lock().unwrap(), vec![DiarizePreset::Live]);
    assert!(!sink.blocks.is_empty());
    assert!(sink.blocks.iter().all(|block| {
        block.key.contains("/interim/")
            && block.scope.epoch == 0
            && block
                .speakers
                .iter()
                .all(|turn| turn.finality == Finality::Provisional && turn.speaker.scope.epoch == 0)
    }));
    assert!(sink.snapshots.iter().all(|(epoch, _, _)| *epoch == 0));
    let revisions: Vec<_> = sink
        .snapshots
        .iter()
        .filter(|(_, _, begin)| !begin)
        .map(|(_, revision, _)| *revision)
        .collect();
    assert!(revisions.windows(2).all(|pair| pair[0] < pair[1]));
    assert!(
        checkpoint::get::<serde_json::Value>(
            &store,
            "route",
            Stage::Diarize,
            pipeline::recognition::SPEAKERS_KEY,
        )
        .unwrap()
        .is_none(),
        "live preview must not persist final speaker turns"
    );

    state.preview_updates.store(false, Ordering::SeqCst);
    pipeline::recognition::execute(
        &store,
        "route",
        &temp.path().join("route"),
        &segments,
        &spec,
        &provider,
        Stage::Diarize,
        &Unattended,
        &mut |_| {},
    )
    .unwrap();

    assert_eq!(
        *state.presets.lock().unwrap(),
        vec![DiarizePreset::Live, DiarizePreset::Offline]
    );
    let index: serde_json::Value = checkpoint::get(
        &store,
        "route",
        Stage::Diarize,
        pipeline::recognition::SPEAKERS_KEY,
    )
    .unwrap()
    .unwrap();
    let prefix = index["prefix"].as_str().unwrap();
    let blocks = store
        .lock()
        .unwrap()
        .recognition_page("route", "speaker-analysis", prefix, "")
        .unwrap();
    assert!(!blocks.is_empty());
    assert!(
        blocks
            .iter()
            .flat_map(|block| &block.speakers)
            .all(|turn| turn.finality == Finality::Final && turn.speaker.scope.epoch == 0)
    );
}

#[test]
fn nemotron_live_diarizer_start_failure_does_not_block_offline_diarization() {
    let (temp, store, spec, segments) = setup(SpeakerSource::Nemotron);
    let state = Arc::new(DiarizerState::default());
    state.fail_live_start.store(true, Ordering::SeqCst);
    let provider = diarizer_provider(Arc::clone(&state));
    let config = live_config(&temp, &spec, &segments[0]);
    let end = Arc::new(Mutex::new(Some(pipeline::live::LiveEnd::Keep)));
    let mut sink = PreviewSink::default();

    pipeline::live::recognize(
        &store,
        &config,
        &provider,
        &tokio_util::sync::CancellationToken::new(),
        &end,
        &mut sink,
    )
    .unwrap();

    assert!(sink.blocks.is_empty());
    assert!(sink.failures.is_empty());
    assert_eq!(*state.presets.lock().unwrap(), vec![DiarizePreset::Live]);
    pipeline::recognition::execute(
        &store,
        "route",
        &temp.path().join("route"),
        &segments,
        &spec,
        &provider,
        Stage::Diarize,
        &Unattended,
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(
        *state.presets.lock().unwrap(),
        vec![DiarizePreset::Live, DiarizePreset::Offline]
    );
    assert!(
        checkpoint::get::<serde_json::Value>(
            &store,
            "route",
            Stage::Diarize,
            pipeline::recognition::SPEAKERS_KEY,
        )
        .unwrap()
        .is_some()
    );
}

#[test]
fn nemotron_live_diarizer_feed_failure_does_not_block_offline_diarization() {
    let (temp, store, spec, segments) = setup(SpeakerSource::Nemotron);
    let state = Arc::new(DiarizerState::default());
    state.fail_live_feed.store(true, Ordering::SeqCst);
    let provider = diarizer_provider(Arc::clone(&state));
    let config = live_config(&temp, &spec, &segments[0]);
    let end = Arc::new(Mutex::new(Some(pipeline::live::LiveEnd::Keep)));
    let mut sink = PreviewSink::default();

    pipeline::live::recognize(
        &store,
        &config,
        &provider,
        &tokio_util::sync::CancellationToken::new(),
        &end,
        &mut sink,
    )
    .unwrap();

    assert!(sink.blocks.is_empty());
    assert!(sink.failures.is_empty());
    assert_eq!(state.feed_sizes.lock().unwrap().len(), 1);
    assert_eq!(*state.presets.lock().unwrap(), vec![DiarizePreset::Live]);
    pipeline::recognition::execute(
        &store,
        "route",
        &temp.path().join("route"),
        &segments,
        &spec,
        &provider,
        Stage::Diarize,
        &Unattended,
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(
        *state.presets.lock().unwrap(),
        vec![DiarizePreset::Live, DiarizePreset::Offline]
    );
    assert!(
        checkpoint::get::<serde_json::Value>(
            &store,
            "route",
            Stage::Diarize,
            pipeline::recognition::SPEAKERS_KEY,
        )
        .unwrap()
        .is_some()
    );
}

#[test]
fn nemotron_live_diarizer_failure_does_not_stop_live_transcription() {
    let (temp, store, spec, segments) = setup(SpeakerSource::Nemotron);
    let state = Arc::new(DiarizerState::default());
    state.fail_live_feed.store(true, Ordering::SeqCst);
    let provider = Arc::new(diarizer_provider(state));
    let calls = Arc::new(AtomicUsize::new(0));
    let load: pipeline::live::Loader = Arc::new(|_| Err("legacy loader forbidden".into()));
    let exact_calls = Arc::clone(&calls);
    let exact: pipeline::live::ExactLoader = Arc::new(move |_| {
        Ok(Box::new(Fake {
            calls: Arc::clone(&exact_calls),
            native_tokens: false,
        }) as Box<dyn Recognizer>)
    });
    let engine = pipeline::live::EngineAccess::new(
        Arc::new(Mutex::new(None)),
        load,
        tokio_util::sync::CancellationToken::new(),
    )
    .with_exact_loader(exact);
    let (idle_tx, idle_rx) = mpsc::channel();
    let worker_provider = Arc::clone(&provider);
    let workers = pipeline::live::Workers::new(store.clone(), engine)
        .with_idle(move || {
            let _ = idle_tx.send(());
        })
        .with_recognition(Arc::new(move |store, config, cancel, end, sink| {
            pipeline::live::recognize(store, config, worker_provider.as_ref(), cancel, end, sink)
        }));
    let mut config = live_config(&temp, &spec, &segments[0]);
    config.text_enabled = true;
    let text_events = Arc::new(AtomicUsize::new(0));
    let sink = PreviewSink {
        text_calls: Arc::clone(&text_events),
        ..Default::default()
    };
    let (tap, worker) = workers
        .start(
            config,
            asr::Parts::new(0, asr::PartPolicy::default()),
            Box::new(sink),
        )
        .unwrap();
    let audio = common::speech();
    assert!(audio.len() >= 3 * 16_000);
    for (index, frame) in audio[..3 * 16_000].chunks(320).enumerate() {
        let frame: Arc<[f32]> = Arc::from(frame);
        assert!(tap.offer(index as u64 * 320, &frame));
    }
    drop(tap);
    worker.end(pipeline::live::LiveEnd::Keep);

    idle_rx
        .recv_timeout(std::time::Duration::from_secs(10))
        .expect("live workers finish after diarizer failure");
    workers.shutdown();
    assert!(
        text_events.load(Ordering::SeqCst) > 0,
        "live transcription continues after the diarizer stops"
    );
    assert!(calls.load(Ordering::SeqCst) > 0);
}

#[test]
fn nemotron_live_stream_keeps_epoch_zero_past_twenty_minutes() {
    use std::io::Write;

    let temp = tempfile::tempdir().unwrap();
    let store = common::store();
    store
        .lock()
        .unwrap()
        .create_session("route", common::at(0), None)
        .unwrap();
    let samples = 20 * 60 * 16_000 + 16_000;
    let data_bytes = u32::try_from(samples * 2).unwrap();
    let duration_ms = samples as u64 * 1000 / 16_000;
    let archive_dir = temp.path();
    let path = archive_dir.join(format!("0-1800000000000-0-{duration_ms}-0.wav"));
    let mut file = std::fs::File::create(path).unwrap();
    file.write_all(b"RIFF").unwrap();
    file.write_all(&(36_u32 + data_bytes).to_le_bytes())
        .unwrap();
    file.write_all(b"WAVEfmt ").unwrap();
    file.write_all(&16_u32.to_le_bytes()).unwrap();
    file.write_all(&1_u16.to_le_bytes()).unwrap();
    file.write_all(&1_u16.to_le_bytes()).unwrap();
    file.write_all(&16_000_u32.to_le_bytes()).unwrap();
    file.write_all(&32_000_u32.to_le_bytes()).unwrap();
    file.write_all(&2_u16.to_le_bytes()).unwrap();
    file.write_all(&16_u16.to_le_bytes()).unwrap();
    file.write_all(b"data").unwrap();
    file.write_all(&data_bytes.to_le_bytes()).unwrap();
    file.set_len(44 + u64::from(data_bytes)).unwrap();
    file.flush().unwrap();
    drop(file);

    let spec = spec(SpeakerSource::Nemotron);
    let mut config = pipeline::live::LiveConfig::new("route", 0, MODEL, 16_000)
        .with_archive(archive_dir.to_path_buf(), 0);
    config.speakers_enabled = true;
    config.snapshot = Some(spec);
    let end = Arc::new(Mutex::new(Some(pipeline::live::LiveEnd::Keep)));
    let cancel = tokio_util::sync::CancellationToken::new();
    let state = Arc::new(DiarizerState::default());
    state.preview_updates.store(true, Ordering::SeqCst);
    let provider = diarizer_provider(Arc::clone(&state));
    let mut sink = PreviewSink::default();

    pipeline::live::recognize(&store, &config, &provider, &cancel, &end, &mut sink).unwrap();

    assert_eq!(state.starts.load(Ordering::SeqCst), 1);
    assert_eq!(*state.presets.lock().unwrap(), vec![DiarizePreset::Live]);
    let feed_sizes = state.feed_sizes.lock().unwrap();
    assert_eq!(feed_sizes.len(), samples / 16_000);
    assert!(feed_sizes.iter().all(|size| *size <= 16_000));
    let fed = feed_sizes.iter().sum::<usize>();
    assert_eq!(fed, samples);
    assert!(sink.snapshots.iter().all(|(epoch, _, _)| *epoch == 0));
    let revisions: Vec<_> = sink
        .snapshots
        .iter()
        .filter(|(_, _, begin)| !begin)
        .map(|(_, revision, _)| *revision)
        .collect();
    assert!(revisions.windows(2).all(|pair| pair[0] < pair[1]));
    assert!(
        revisions
            .last()
            .is_some_and(|revision| *revision > 20 * 60 * 16_000)
    );
    assert!(sink.blocks.iter().all(|block| {
        block.scope.epoch == 0
            && block
                .speakers
                .iter()
                .all(|turn| turn.finality == Finality::Provisional)
    }));
    assert!(
        checkpoint::get::<serde_json::Value>(
            &store,
            "route",
            Stage::Diarize,
            pipeline::recognition::SPEAKERS_KEY,
        )
        .unwrap()
        .is_none()
    );
}

fn setup_multisegment_nemotron() -> (
    tempfile::TempDir,
    pipeline::SharedStore,
    ExecutionSpec,
    Vec<session_core::Segment>,
) {
    let temp = tempfile::tempdir().unwrap();
    let store = common::store();
    let spec = spec(SpeakerSource::Nemotron);
    let mut first_audio = Vec::with_capacity(31 * 16_000);
    let speech = common::speech();
    while first_audio.len() < 31 * 16_000 {
        first_audio.extend_from_slice(&speech);
    }
    first_audio.truncate(31 * 16_000);
    let second_audio = speech;
    let directory = temp.path().join("route");
    let second_offset_ms = 21 * 60 * 1_000;
    {
        let mut store = store.lock().unwrap();
        store.create_session("route", common::at(0), None).unwrap();
        store
            .set_asr_model("route", &spec.config.asr_model)
            .unwrap();
        let first = common::write_segment(&directory, 0, 0, 16_000, &first_audio, false);
        let second = common::write_segment(
            &directory,
            1,
            second_offset_ms,
            16_000,
            &second_audio,
            false,
        );
        store.put_segment("route", &first).unwrap();
        store.put_segment("route", &second).unwrap();
        store
            .set_recognition_snapshot("route", &serde_json::to_value(&spec).unwrap())
            .unwrap();
    }
    common::stop_session(&store, "route", 22 * 60);
    let segments = store.lock().unwrap().segments("route").unwrap();
    pipeline::assemble::run(&store, "route", &directory, &segments, None, &Unattended).unwrap();
    pipeline::recognition::durable::prepare(&store, "route", &directory, &segments, &spec).unwrap();
    checkpoint::put(
        &store,
        "route",
        Stage::Transcribe,
        session_core::recognition::GENERATION_KEY,
        &"speaker-analysis",
    )
    .unwrap();
    (temp, store, spec, segments)
}
fn spec(source: SpeakerSource) -> ExecutionSpec {
    resolve(&RecognitionConfig {
        asr_model: MODEL.into(),
        speaker_source: source,
        ..Default::default()
    })
    .unwrap()
}
fn setup(
    source: SpeakerSource,
) -> (
    tempfile::TempDir,
    pipeline::SharedStore,
    ExecutionSpec,
    Vec<session_core::Segment>,
) {
    setup_audio(source, common::speech())
}
fn setup_audio(
    source: SpeakerSource,
    audio: Vec<f32>,
) -> (
    tempfile::TempDir,
    pipeline::SharedStore,
    ExecutionSpec,
    Vec<session_core::Segment>,
) {
    let temp = tempfile::tempdir().unwrap();
    let store = common::store();
    let spec = spec(source);
    common::queue_session(
        &store,
        temp.path(),
        "route",
        100,
        Some(&spec.config.asr_model),
        &[(16000, audio)],
    );
    store
        .lock()
        .unwrap()
        .set_recognition_snapshot("route", &serde_json::to_value(&spec).unwrap())
        .unwrap();
    let segments = store.lock().unwrap().segments("route").unwrap();
    pipeline::assemble::run(
        &store,
        "route",
        &temp.path().join("route"),
        &segments,
        None,
        &Unattended,
    )
    .unwrap();
    pipeline::recognition::durable::prepare(
        &store,
        "route",
        &temp.path().join("route"),
        &segments,
        &spec,
    )
    .unwrap();
    pipeline::checkpoint::put(
        &store,
        "route",
        Stage::Transcribe,
        session_core::recognition::GENERATION_KEY,
        &"speaker-analysis",
    )
    .unwrap();
    (temp, store, spec, segments)
}
/// Save one completed speaker turn for each segment. The tests then need no
/// speaker model.
fn seed_speakers(
    store: &pipeline::SharedStore,
    segments: &[session_core::Segment],
    epoch: u64,
) -> Vec<asr::SpeakerTurn> {
    let turns = segments
        .iter()
        .map(|segment| asr::SpeakerTurn {
            range: SampleRange {
                start: segment.offset_ms * 16,
                end: (segment.offset_ms + segment.duration_ms) * 16,
            },
            timing: TimingPrecision::NativeSegment,
            speaker: SpeakerKey {
                scope: asr::SpeakerScope {
                    generation: "speaker-analysis".into(),
                    epoch,
                },
                input_start_sample: 0,
                local_id: 1,
            },
            finality: Finality::Final,
        })
        .collect::<Vec<_>>();
    pipeline::recognition::durable::persist_speakers(store, "route", &turns).unwrap();
    turns
}
#[test]
fn off_and_separate_speakers_execute_without_speaker_inference() {
    for source in [SpeakerSource::Off, SpeakerSource::Nemotron] {
        let (temp, store, spec, segments) = setup(source);
        if source == SpeakerSource::Nemotron {
            seed_speakers(&store, &segments, 0);
        }
        let provider = Provider {
            calls: Arc::new(AtomicUsize::new(0)),
            loads: Arc::new(AtomicUsize::new(0)),
            fail_speaker: false,
            native_tokens: false,
        };
        for stage in [Stage::Transcribe, Stage::Join, Stage::Verify] {
            pipeline::recognition::execute(
                &store,
                "route",
                &temp.path().join("route"),
                &segments,
                &spec,
                &provider,
                stage,
                &Unattended,
                &mut |_| {},
            )
            .unwrap();
        }
        assert!(provider.calls.load(Ordering::SeqCst) > 0);
        let path = temp
            .path()
            .join("route")
            .join(pipeline::proc_file(&segments[0].audio_file));
        let audio = hound::WavReader::open(path)
            .unwrap()
            .into_samples::<f32>()
            .map(Result::unwrap)
            .collect::<Vec<_>>();
        let mut voicing = asr::Voicing::new();
        voicing.push(&audio);
        let expected: u64 = voicing
            .frames()
            .split(|voiced| !*voiced)
            .filter(|run| run.len() >= 4)
            .map(|run| run.len() as u64 * 16)
            .sum();
        let coverage: pipeline::verify::Coverage =
            checkpoint::get(&store, "route", Stage::Verify, &checkpoint::segment_key(0))
                .unwrap()
                .unwrap();
        assert!(expected > 0);
        assert_eq!(
            coverage.voiced_ms, expected,
            "Verify must exclude request padding"
        );
        if source == SpeakerSource::Off {
            let text = std::fs::read_to_string(temp.path().join("route/transcript.md")).unwrap();
            assert!(text.contains("Speaker recognition was off"));
            assert!(!text.contains("failed"));
        }
        let result = pipeline::recognition::saved_result(&store, "route")
            .unwrap()
            .unwrap();
        assert_eq!(
            result.rows.iter().any(|r| r.speaker.is_some()),
            source == SpeakerSource::Nemotron
        );
    }
}
#[test]
fn off_reuses_successful_live_text_without_asr() {
    let (temp, store, spec, segments) = setup(SpeakerSource::Off);
    let mut reader =
        pipeline::live::archive::ArchiveReader::new(pipeline::live::archive::Archive {
            dir: temp.path().join("route").join(pipeline::RECOVERY_DIR),
            segment: 0,
            offset_ms: segments[0].offset_ms,
            rate: 16000,
        });
    while reader.next_frame().unwrap().is_some() {}
    let mut config = pipeline::live::LiveConfig::new("route", 0, &spec.config.asr_model, 16000);
    config.snapshot = Some(spec.clone());
    pipeline::live::archive::save_proof(&store, &config, &reader).unwrap();
    pipeline::recognition::durable::stamp_live_identity(
        &store,
        "route",
        &temp.path().join("route"),
        &segments,
        &spec,
    )
    .unwrap();
    let end = segments[0].duration_ms;
    pipeline::live::save_part(
        &store,
        "route",
        0,
        0,
        &asr::LivePart {
            start_ms: 0,
            end_ms: end,
            words: vec![asr::LiveWord {
                start_ms: 0,
                end_ms: end,
                text: "Already transcribed".into(),
            }],
        },
    )
    .unwrap();
    let provider = Provider {
        calls: Arc::new(AtomicUsize::new(0)),
        loads: Arc::new(AtomicUsize::new(0)),
        fail_speaker: false,
        native_tokens: false,
    };
    pipeline::recognition::execute(
        &store,
        "route",
        &temp.path().join("route"),
        &segments,
        &spec,
        &provider,
        Stage::Transcribe,
        &Unattended,
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(provider.calls.load(Ordering::SeqCst), 0);
    assert_eq!(
        provider.loads.load(Ordering::SeqCst),
        0,
        "completed live text must not reload the model"
    );
    // The stage keeps the live text in its result, at the times of the
    // live part.
    let result = pipeline::recognition::saved_result(&store, "route")
        .unwrap()
        .unwrap();
    let rows: Vec<_> = result
        .rows
        .iter()
        .map(|row| (row.text.trim(), row.range))
        .collect();
    let start = segments[0].offset_ms * 16;
    assert_eq!(
        rows,
        vec![(
            "Already transcribed",
            SampleRange {
                start,
                end: start + end * 16,
            }
        )]
    );
}
/// Run the note "route" with a speaker stage that fails, and check that
/// the run fails at that stage.
async fn run_with_a_failed_speaker_stage(temp: &tempfile::TempDir, store: &pipeline::SharedStore) {
    let runner = pipeline::Runner::new(pipeline::Environment {
        store: store.clone(),
        working_root: temp.path().into(),
        engines: Box::new(Provider {
            calls: Arc::new(AtomicUsize::new(0)),
            loads: Arc::new(AtomicUsize::new(0)),
            fail_speaker: true,
            native_tokens: false,
        }),
        suspended: Box::new(|| false),
        events: Box::new(|_| {}),
    });
    let (_, outcome) = runner.run_next().await.unwrap();
    assert!(matches!(
        outcome,
        pipeline::Outcome::Failed {
            stage: Stage::Diarize,
            ..
        }
    ));
}
#[tokio::test]
async fn explicit_speaker_failure_stops_before_summary_and_save() {
    let (temp, store, _, _) = setup(SpeakerSource::Pyannote);
    run_with_a_failed_speaker_stage(&temp, &store).await;
    assert!(!temp.path().join("route/summary.md").exists());
    assert!(
        store
            .lock()
            .unwrap()
            .checkpoints("route", Stage::Save)
            .unwrap()
            .is_empty()
    );
}
#[tokio::test]
async fn a_failed_speaker_stage_shows_no_meter() {
    let (temp, store, _, _) = setup(SpeakerSource::Pyannote);
    run_with_a_failed_speaker_stage(&temp, &store).await;
    let record = store.lock().unwrap().session("route").unwrap().unwrap();
    assert!(
        matches!(
            record.state,
            session_core::SessionState::ProcessingFailed { .. }
        ),
        "{:?}",
        record.state
    );
    // The stage saved its progress before it failed. A view opened later
    // must not show that progress as an active meter.
    assert!(
        pipeline::progress::speakers(&store, "route")
            .unwrap()
            .is_some()
    );
    assert_eq!(
        pipeline::progress::snapshot(&store, "route")
            .unwrap()
            .speakers,
        None
    );
}
#[test]
fn separate_timeline_cuts_batch_asr_at_alternating_speakers() {
    let (temp, store, spec, segments) = setup(SpeakerSource::Nemotron);
    let end = segments[0].duration_ms * 16;
    let mid = end / 2;
    let scope = asr::SpeakerScope {
        generation: "speaker-analysis".into(),
        epoch: 0,
    };
    let turns = vec![(0, mid, 1), (mid, end, 2)]
        .into_iter()
        .map(|(start, end, id)| asr::SpeakerTurn {
            range: SampleRange { start, end },
            timing: TimingPrecision::NativeSegment,
            speaker: SpeakerKey {
                scope: scope.clone(),
                input_start_sample: 0,
                local_id: id,
            },
            finality: Finality::Final,
        })
        .collect::<Vec<_>>();
    pipeline::recognition::durable::persist_speakers(&store, "route", &turns).unwrap();
    let provider = Provider {
        calls: Arc::new(AtomicUsize::new(0)),
        loads: Arc::new(AtomicUsize::new(0)),
        fail_speaker: false,
        native_tokens: false,
    };
    pipeline::recognition::execute(
        &store,
        "route",
        &temp.path().join("route"),
        &segments,
        &spec,
        &provider,
        Stage::Transcribe,
        &Unattended,
        &mut |_| {},
    )
    .unwrap();
    let result = pipeline::recognition::saved_result(&store, "route")
        .unwrap()
        .unwrap();
    assert!(provider.calls.load(Ordering::SeqCst) >= 2);
    assert!(
        result
            .rows
            .iter()
            .any(|r| r.speaker.as_ref().is_some_and(|s| s.local_id == 1))
    );
    assert!(
        result
            .rows
            .iter()
            .any(|r| r.speaker.as_ref().is_some_and(|s| s.local_id == 2))
    );
}

#[test]
fn native_token_route_keeps_context_and_joins_alternating_speakers() {
    let (temp, store, spec, segments) = setup(SpeakerSource::Nemotron);
    let end = segments[0].duration_ms * 16;
    let scope = asr::SpeakerScope {
        generation: "speaker-analysis".into(),
        epoch: 0,
    };
    let turns = vec![(0, end / 2, 1), (end / 2, end, 2)]
        .into_iter()
        .map(|(start, end, id)| asr::SpeakerTurn {
            range: SampleRange { start, end },
            timing: TimingPrecision::NativeSegment,
            speaker: SpeakerKey {
                scope: scope.clone(),
                input_start_sample: 0,
                local_id: id,
            },
            finality: Finality::Final,
        })
        .collect::<Vec<_>>();
    pipeline::recognition::durable::persist_speakers(&store, "route", &turns).unwrap();
    let provider = Provider {
        calls: Arc::new(AtomicUsize::new(0)),
        loads: Arc::new(AtomicUsize::new(0)),
        fail_speaker: false,
        native_tokens: true,
    };
    pipeline::recognition::execute(
        &store,
        "route",
        &temp.path().join("route"),
        &segments,
        &spec,
        &provider,
        Stage::Transcribe,
        &Unattended,
        &mut |_| {},
    )
    .unwrap();
    let result = pipeline::recognition::saved_result(&store, "route")
        .unwrap()
        .unwrap();
    let baseline =
        pipeline::transcribe::plan_segment(&temp.path().join("route"), &segments[0], &[]).unwrap();
    assert_eq!(
        provider.calls.load(Ordering::SeqCst),
        baseline.windows.len()
    );
    assert_eq!(result.rows.len(), 2 * baseline.windows.len());
    assert!(result.rows.iter().any(|row| {
        row.speaker
            .as_ref()
            .is_some_and(|speaker| speaker.local_id == 1)
    }));
    assert!(result.rows.iter().any(|row| {
        row.speaker
            .as_ref()
            .is_some_and(|speaker| speaker.local_id == 2)
    }));
}

#[test]
fn changed_preprocessing_invalidates_completed_transcription() {
    let (temp, store, mut spec, segments) = setup(SpeakerSource::Off);
    let provider = Provider {
        calls: Arc::new(AtomicUsize::new(0)),
        loads: Arc::new(AtomicUsize::new(0)),
        fail_speaker: false,
        native_tokens: false,
    };
    let dir = temp.path().join("route");
    let run = |spec: &ExecutionSpec| {
        pipeline::recognition::execute(
            &store,
            "route",
            &dir,
            &segments,
            spec,
            &provider,
            Stage::Transcribe,
            &Unattended,
            &mut |_| {},
        )
        .unwrap()
    };
    run(&spec);
    let calls = provider.calls.load(Ordering::SeqCst);
    let loads = provider.loads.load(Ordering::SeqCst);
    run(&spec);
    assert_eq!(provider.calls.load(Ordering::SeqCst), calls);
    assert_eq!(
        provider.loads.load(Ordering::SeqCst),
        loads,
        "completed text must not reload the model"
    );
    spec.preprocessing_revision.push_str("-changed");
    run(&spec);
    assert!(provider.calls.load(Ordering::SeqCst) > calls);
}

#[test]
fn changed_preprocessing_deletes_the_rows_of_the_replaced_generation() {
    let (temp, store, mut spec, segments) = setup(SpeakerSource::Off);
    let provider = Provider {
        calls: Arc::new(AtomicUsize::new(0)),
        loads: Arc::new(AtomicUsize::new(0)),
        fail_speaker: false,
        native_tokens: false,
    };
    let dir = temp.path().join("route");
    let run = |spec: &ExecutionSpec| {
        pipeline::recognition::execute(
            &store,
            "route",
            &dir,
            &segments,
            spec,
            &provider,
            Stage::Transcribe,
            &Unattended,
            &mut |_| {},
        )
        .unwrap()
    };
    let generation = || -> String {
        let value = store
            .lock()
            .unwrap()
            .checkpoint_value(
                "route",
                Stage::Transcribe,
                session_core::recognition::GENERATION_KEY,
            )
            .unwrap()
            .unwrap();
        serde_json::from_str(&value).unwrap()
    };
    let rows = |generation: &str| {
        let mut rows = 0;
        store
            .lock()
            .unwrap()
            .visit_recognition("route", generation, |_| {
                rows += 1;
                Ok(())
            })
            .unwrap();
        rows
    };
    run(&spec);
    let old = generation();
    assert!(rows(&old) > 0);
    spec.preprocessing_revision.push_str("-changed");
    run(&spec);
    let new = generation();
    assert_ne!(new, old);
    assert!(rows(&new) > 0);
    assert_eq!(rows(&old), 0, "the replaced generation keeps no rows");
    // A generation with no epoch row starts again at epoch 1.
    let epoch = store
        .lock()
        .unwrap()
        .restart_recognition_epoch("route", &old, 0, 0)
        .unwrap()
        .scope
        .epoch;
    assert_eq!(epoch, 1, "the replaced generation keeps no epoch row");
}

#[test]
fn join_writes_portable_output_referenced_by_the_manifest() {
    let (temp, store, spec, segments) = setup(SpeakerSource::Off);
    let provider = Provider {
        calls: Arc::new(AtomicUsize::new(0)),
        loads: Arc::new(AtomicUsize::new(0)),
        fail_speaker: false,
        native_tokens: false,
    };
    let dir = temp.path().join("route");
    for stage in [Stage::Transcribe, Stage::Join] {
        pipeline::recognition::execute(
            &store,
            "route",
            &dir,
            &segments,
            &spec,
            &provider,
            stage,
            &Unattended,
            &mut |_| {},
        )
        .unwrap();
    }
    let record = store.lock().unwrap().session("route").unwrap().unwrap();
    let doc = pipeline::save::session_doc(&record, &segments, &dir).unwrap();
    let value = serde_json::to_value(doc).unwrap();
    assert!(value["recognition_artifact"]["sha256"].as_str().is_some());
    assert!(dir.join("recognition.jsonl").is_file());
}

#[test]
fn unstamped_live_text_is_replaced_by_recognition_of_the_recorded_audio() {
    let (temp, store, spec, segments) = setup(SpeakerSource::Off);
    pipeline::live::save_part(
        &store,
        "route",
        0,
        0,
        &asr::LivePart {
            start_ms: 0,
            end_ms: segments[0].duration_ms,
            words: vec![asr::LiveWord {
                start_ms: 0,
                end_ms: segments[0].duration_ms,
                text: "Already transcribed".into(),
            }],
        },
    )
    .unwrap();
    let provider = Provider {
        calls: Arc::new(AtomicUsize::new(0)),
        loads: Arc::new(AtomicUsize::new(0)),
        fail_speaker: false,
        native_tokens: false,
    };
    pipeline::recognition::execute(
        &store,
        "route",
        &temp.path().join("route"),
        &segments,
        &spec,
        &provider,
        Stage::Transcribe,
        &Unattended,
        &mut |_| {},
    )
    .unwrap();
    assert!(provider.calls.load(Ordering::SeqCst) > 0);
    assert!(pipeline::live::rows(&store, "route").unwrap().is_empty());
    let reasons: Vec<String> = checkpoint::get(
        &store,
        "route",
        Stage::Transcribe,
        "live-invalidation-reasons",
    )
    .unwrap()
    .unwrap();
    assert!(reasons[0].contains("no saved source proof"));
}

/// Save a proof, the live identity, and one live part for `index`.
fn save_live_segment(
    store: &pipeline::SharedStore,
    dir: &std::path::Path,
    spec: &ExecutionSpec,
    segments: &[session_core::Segment],
    index: usize,
) {
    let segment = &segments[index];
    let mut reader =
        pipeline::live::archive::ArchiveReader::new(pipeline::live::archive::Archive {
            dir: dir.join(pipeline::RECOVERY_DIR),
            segment: segment.index,
            offset_ms: segment.offset_ms,
            rate: 16000,
        });
    while reader.next_frame().unwrap().is_some() {}
    let mut config =
        pipeline::live::LiveConfig::new("route", segment.index, &spec.config.asr_model, 16000);
    config.snapshot = Some(spec.clone());
    pipeline::live::archive::save_proof(store, &config, &reader).unwrap();
    pipeline::live::save_part(
        store,
        "route",
        segment.index,
        0,
        &asr::LivePart {
            start_ms: 0,
            end_ms: segment.duration_ms,
            words: vec![asr::LiveWord {
                start_ms: 0,
                end_ms: segment.duration_ms,
                text: "Already transcribed".into(),
            }],
        },
    )
    .unwrap();
}

#[test]
fn resume_before_processing_ends_keeps_live_text_of_earlier_segments() {
    let temp = tempfile::tempdir().unwrap();
    let store = common::store();
    let spec = spec(SpeakerSource::Off);
    common::queue_session(
        &store,
        temp.path(),
        "route",
        100,
        Some(&spec.config.asr_model),
        &[(16000, common::speech()), (16000, common::speech())],
    );
    store
        .lock()
        .unwrap()
        .set_recognition_snapshot("route", &serde_json::to_value(&spec).unwrap())
        .unwrap();
    let segments = store.lock().unwrap().segments("route").unwrap();
    let dir = temp.path().join("route");
    pipeline::assemble::run(&store, "route", &dir, &segments, None, &Unattended).unwrap();
    // The first processing run sees only segment 0 and stops when the user
    // resumes the note.
    save_live_segment(&store, &dir, &spec, &segments, 0);
    pipeline::recognition::durable::stamp_live_identity(
        &store,
        "route",
        &dir,
        &segments[..1],
        &spec,
    )
    .unwrap();
    pipeline::recognition::durable::prepare(&store, "route", &dir, &segments[..1], &spec).unwrap();
    // The resumed segment records its own live text and proof.
    save_live_segment(&store, &dir, &spec, &segments, 1);
    pipeline::recognition::durable::prepare(&store, "route", &dir, &segments, &spec).unwrap();
    for segment in [0, 1] {
        assert_eq!(
            pipeline::live::segment_rows(&store, "route", segment)
                .unwrap()
                .len(),
            1,
            "verified live text of segment {segment} is kept"
        );
    }
}

#[test]
fn live_text_without_a_source_proof_does_not_block_verified_live_text() {
    let temp = tempfile::tempdir().unwrap();
    let store = common::store();
    let spec = spec(SpeakerSource::Off);
    common::queue_session(
        &store,
        temp.path(),
        "route",
        100,
        Some(&spec.config.asr_model),
        &[(16000, common::speech()), (16000, common::speech())],
    );
    let segments = store.lock().unwrap().segments("route").unwrap();
    let dir = temp.path().join("route");
    pipeline::assemble::run(&store, "route", &dir, &segments, None, &Unattended).unwrap();
    save_live_segment(&store, &dir, &spec, &segments, 0);
    save_live_segment(&store, &dir, &spec, &segments, 1);
    store
        .lock()
        .unwrap()
        .delete_checkpoint(
            "route",
            Stage::Transcribe,
            &pipeline::live::archive::key(segments[0].index),
        )
        .unwrap();
    pipeline::recognition::durable::prepare(&store, "route", &dir, &segments, &spec).unwrap();
    assert!(
        pipeline::live::segment_rows(&store, "route", 0)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        pipeline::live::segment_rows(&store, "route", 1)
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn audio_changes_and_external_transcript_edits_block_stale_reuse() {
    let (temp, store, spec, segments) = setup(SpeakerSource::Off);
    let provider = Provider {
        calls: Arc::new(AtomicUsize::new(0)),
        loads: Arc::new(AtomicUsize::new(0)),
        fail_speaker: false,
        native_tokens: false,
    };
    let dir = temp.path().join("route");
    let run = |stage| {
        pipeline::recognition::execute(
            &store,
            "route",
            &dir,
            &segments,
            &spec,
            &provider,
            stage,
            &Unattended,
            &mut |_| {},
        )
    };
    run(Stage::Transcribe).unwrap();
    let calls = provider.calls.load(Ordering::SeqCst);
    let path = dir.join(pipeline::proc_file(&segments[0].audio_file));
    let mut bytes = std::fs::read(&path).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 1;
    std::fs::write(&path, bytes).unwrap();
    assert!(run(Stage::Transcribe).is_err());
    pipeline::assemble::run(&store, "route", &dir, &segments, None, &Unattended).unwrap();
    run(Stage::Transcribe).unwrap();
    assert!(provider.calls.load(Ordering::SeqCst) > calls);
    run(Stage::Join).unwrap();
    std::fs::write(dir.join("transcript.md"), "External edit").unwrap();
    assert!(
        run(Stage::Verify)
            .unwrap_err()
            .to_string()
            .contains("transcript changed outside Longhand")
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("transcript.md")).unwrap(),
        "External edit"
    );
}

#[test]
fn current_count_edit_retains_timed_asr_but_invalidates_speakers() {
    let (temp, store, spec, segments) = setup(SpeakerSource::Nemotron);
    let dir = temp.path().join("route");
    let turns = vec![asr::SpeakerTurn {
        range: SampleRange {
            start: 0,
            end: segments[0].duration_ms * 16,
        },
        timing: TimingPrecision::NativeSegment,
        speaker: SpeakerKey {
            scope: asr::SpeakerScope {
                generation: "speaker-analysis".into(),
                epoch: 0,
            },
            input_start_sample: 0,
            local_id: 1,
        },
        finality: Finality::Final,
    }];
    let seed =
        || pipeline::recognition::durable::persist_speakers(&store, "route", &turns).unwrap();
    seed();
    let provider = Provider {
        calls: Arc::new(AtomicUsize::new(0)),
        loads: Arc::new(AtomicUsize::new(0)),
        fail_speaker: false,
        native_tokens: true,
    };
    let run = || {
        pipeline::recognition::execute(
            &store,
            "route",
            &dir,
            &segments,
            &spec,
            &provider,
            Stage::Transcribe,
            &Unattended,
            &mut |_| {},
        )
        .unwrap()
    };
    run();
    let calls = provider.calls.load(Ordering::SeqCst);
    store
        .lock()
        .unwrap()
        .set_speaker_count("route", Some(session_core::SpeakerCount::Exact(2)))
        .unwrap();
    pipeline::recognition::durable::prepare(&store, "route", &dir, &segments, &spec).unwrap();
    assert!(
        pipeline::checkpoint::get::<serde_json::Value>(
            &store,
            "route",
            Stage::Diarize,
            pipeline::recognition::SPEAKERS_KEY
        )
        .unwrap()
        .is_none()
    );
    seed();
    run();
    assert_eq!(provider.calls.load(Ordering::SeqCst), calls);
}

#[test]
fn changed_archive_cannot_reuse_a_stale_processing_file() {
    let (temp, store, spec, segments) = setup(SpeakerSource::Off);
    let dir = temp.path().join("route");
    pipeline::recognition::durable::prepare(&store, "route", &dir, &segments, &spec).unwrap();
    use std::io::Write;
    std::fs::OpenOptions::new()
        .append(true)
        .open(dir.join(&segments[0].audio_file))
        .unwrap()
        .write_all(b"external archive change")
        .unwrap();
    let error = pipeline::recognition::durable::prepare(&store, "route", &dir, &segments, &spec)
        .unwrap_err();
    assert!(error.to_string().contains("audio"));
}

#[test]
fn a_missing_or_stale_recognition_artifact_gives_no_reference() {
    // KTD8: a save does not fail on a `recognition.jsonl` that it cannot
    // use. It leaves the reference out.
    use session_core::recognition::ARTIFACT_FILE;
    let (temp, store, spec, segments) = setup(SpeakerSource::Off);
    let provider = Provider {
        calls: Arc::new(AtomicUsize::new(0)),
        loads: Arc::new(AtomicUsize::new(0)),
        fail_speaker: false,
        native_tokens: false,
    };
    let dir = temp.path().join("route");
    for stage in [Stage::Transcribe, Stage::Join] {
        pipeline::recognition::execute(
            &store,
            "route",
            &dir,
            &segments,
            &spec,
            &provider,
            stage,
            &Unattended,
            &mut |_| {},
        )
        .unwrap();
    }
    let record = store.lock().unwrap().session("route").unwrap().unwrap();
    let doc = || pipeline::save::session_doc(&record, &segments, &dir).unwrap();
    assert!(doc().recognition_artifact.is_some());
    assert!(doc().recognition_audio.is_some());

    // R9: a hand edit of `transcript.md` makes the timed text unusable.
    let transcript = std::fs::read(dir.join("transcript.md")).unwrap();
    std::fs::write(dir.join("transcript.md"), "Hand edit").unwrap();
    let edited = doc();
    assert!(edited.recognition_artifact.is_none());
    assert!(edited.recognition_audio.is_none());
    std::fs::write(dir.join("transcript.md"), transcript).unwrap();
    assert!(doc().recognition_artifact.is_some());

    // R11: the file is gone after the audio removal.
    std::fs::remove_file(dir.join(ARTIFACT_FILE)).unwrap();
    let missing = doc();
    assert!(missing.recognition_artifact.is_none());
    assert!(missing.recognition_audio.is_none());

    // A folder with the name of the file is not a recognition artifact.
    std::fs::create_dir(dir.join(ARTIFACT_FILE)).unwrap();
    assert!(doc().recognition_artifact.is_none());
}

#[test]
fn live_identity_requires_recorded_source_proof_not_only_final_audio_hashes() {
    let (temp, store, spec, segments) = setup(SpeakerSource::Off);
    assert!(
        pipeline::recognition::durable::stamp_live_identity(
            &store,
            "route",
            &temp.path().join("route"),
            &segments,
            &spec,
        )
        .is_err()
    );
}

#[test]
fn completed_live_prefix_survives_failure_in_the_next_epoch() {
    let (temp, store, spec, segments) = setup(SpeakerSource::Off);
    let dir = temp.path().join("route");
    let mut reader =
        pipeline::live::archive::ArchiveReader::new(pipeline::live::archive::Archive {
            dir: dir.join(pipeline::RECOVERY_DIR),
            segment: 0,
            offset_ms: segments[0].offset_ms,
            rate: 16000,
        });
    while reader.position() < 16000 {
        assert!(reader.next_frame().unwrap().is_some());
    }
    let mut config = pipeline::live::LiveConfig::new("route", 0, &spec.config.asr_model, 16000);
    config.snapshot = Some(spec.clone());
    pipeline::live::archive::save_proof(&store, &config, &reader).unwrap();
    let key = format!("recognition-epoch-{:020}", segments[0].offset_ms * 16);
    pipeline::checkpoint::put(&store, "route", Stage::Diarize, &key, &serde_json::json!({"range":{"start":segments[0].offset_ms*16,"end":segments[0].offset_ms*16+16000}})).unwrap();
    pipeline::recognition::durable::prepare(&store, "route", &dir, &segments, &spec).unwrap();
    assert!(
        pipeline::checkpoint::get::<serde_json::Value>(&store, "route", Stage::Diarize, &key)
            .unwrap()
            .is_some(),
        "a verified completed epoch must survive a later stream failure"
    );
}

#[test]
fn a_stereo_segment_keeps_its_verified_live_text() {
    let temp = tempfile::tempdir().unwrap();
    let store = common::store();
    store
        .lock()
        .unwrap()
        .create_session("stereo", common::at(0), None)
        .unwrap();
    let spec = spec(SpeakerSource::Off);
    store
        .lock()
        .unwrap()
        .set_recognition_snapshot("stereo", &serde_json::to_value(&spec).unwrap())
        .unwrap();
    let audio = common::speech();
    let segment = common::write_stereo_segment(temp.path(), 0, 0, 16000, &audio, &audio, false);
    store
        .lock()
        .unwrap()
        .put_segment("stereo", &segment)
        .unwrap();
    let mut reader =
        pipeline::live::archive::ArchiveReader::new(pipeline::live::archive::Archive {
            dir: temp.path().join(pipeline::RECOVERY_DIR),
            segment: 0,
            offset_ms: 0,
            rate: 16000,
        });
    while reader.next_frame().unwrap().is_some() {}
    let mut config = pipeline::live::LiveConfig::new("stereo", 0, &spec.config.asr_model, 16000);
    config.snapshot = Some(spec.clone());
    pipeline::live::archive::save_proof(&store, &config, &reader).unwrap();
    pipeline::live::save_part(
        &store,
        "stereo",
        0,
        0,
        &asr::LivePart {
            start_ms: 0,
            end_ms: 1000,
            words: vec![],
        },
    )
    .unwrap();
    let key = "recognition-epoch-00000000000000000000";
    pipeline::checkpoint::put(
        &store,
        "stereo",
        Stage::Diarize,
        key,
        &serde_json::json!({"range":{"start":0,"end":16000}}),
    )
    .unwrap();
    pipeline::assemble::run(
        &store,
        "stereo",
        temp.path(),
        std::slice::from_ref(&segment),
        None,
        &Unattended,
    )
    .unwrap();
    pipeline::recognition::durable::prepare(
        &store,
        "stereo",
        temp.path(),
        std::slice::from_ref(&segment),
        &spec,
    )
    .unwrap();
    // The live reader and Assemble give the same plain mix to recognition
    // (KTD9 of the app audio plan), so the live results stay.
    assert_eq!(pipeline::live::rows(&store, "stereo").unwrap().len(), 1);
    assert!(
        pipeline::checkpoint::get::<serde_json::Value>(&store, "stereo", Stage::Diarize, key)
            .unwrap()
            .is_some()
    );
    assert!(
        pipeline::checkpoint::get::<Vec<String>>(
            &store,
            "stereo",
            Stage::Transcribe,
            "live-invalidation-reasons",
        )
        .unwrap()
        .is_none()
    );
}

#[test]
fn prepare_preserves_partial_feature_windows_for_pcm_verification() {
    let (temp, store, spec, segments) = setup(SpeakerSource::Off);
    store
        .lock()
        .unwrap()
        .delete_checkpoint(
            "route",
            Stage::Transcribe,
            pipeline::recognition::durable::IDENTITY_KEY,
        )
        .unwrap();
    let key = "live-feature-00000000-000000000000";
    checkpoint::put(
        &store,
        "route",
        Stage::Diarize,
        key,
        &serde_json::json!({"digest":"must-be-verified", "file":"window.diar", "step":31860}),
    )
    .unwrap();
    pipeline::recognition::durable::prepare(
        &store,
        "route",
        &temp.path().join("route"),
        &segments,
        &spec,
    )
    .unwrap();
    assert!(
        checkpoint::get::<serde_json::Value>(&store, "route", Stage::Diarize, key)
            .unwrap()
            .is_some(),
        "preserve individually hashed features for bounded verification at normal entry"
    );
}

#[test]
fn live_identity_accepts_resampler_rounded_final_sample() {
    let temp = tempfile::tempdir().unwrap();
    let store = common::store();
    let spec = spec(SpeakerSource::Off);
    common::queue_session(
        &store,
        temp.path(),
        "route",
        100,
        Some(&spec.config.asr_model),
        &[(48000, vec![0.1; 48002])],
    );
    let segments = store.lock().unwrap().segments("route").unwrap();
    let dir = temp.path().join("route");
    pipeline::assemble::run(&store, "route", &dir, &segments, None, &Unattended).unwrap();
    let mut reader =
        pipeline::live::archive::ArchiveReader::new(pipeline::live::archive::Archive {
            dir: dir.join(pipeline::RECOVERY_DIR),
            segment: 0,
            offset_ms: segments[0].offset_ms,
            rate: 48000,
        });
    while reader.next_frame().unwrap().is_some() {}
    assert_eq!(reader.proof().samples, 48002);
    let mut config = pipeline::live::LiveConfig::new("route", 0, &spec.config.asr_model, 48000);
    config.snapshot = Some(spec.clone());
    pipeline::live::archive::save_proof(&store, &config, &reader).unwrap();
    let start = segments[0].offset_ms * 16;
    checkpoint::put(
        &store,
        "route",
        Stage::Transcribe,
        &format!("recognition-epoch-{start:020}"),
        &serde_json::json!({"range":{"start":start,"end":start+16001}}),
    )
    .unwrap();
    pipeline::recognition::durable::stamp_live_identity(&store, "route", &dir, &segments, &spec)
        .unwrap();
    checkpoint::put(
        &store,
        "route",
        Stage::Transcribe,
        &format!("recognition-epoch-{start:020}"),
        &serde_json::json!({"range":{"start":start,"end":start+16002}}),
    )
    .unwrap();
    assert!(
        pipeline::recognition::durable::stamp_live_identity(
            &store, "route", &dir, &segments, &spec
        )
        .is_err()
    );
}

struct SavedResume {
    _temp: tempfile::TempDir,
    store: pipeline::SharedStore,
    spec: ExecutionSpec,
    segments: Vec<session_core::Segment>,
    dir: PathBuf,
    home: PathBuf,
    provider: Provider,
    original: pipeline::recognition::RouteResult,
}
impl SavedResume {
    /// The number of model calls that the appended audio needs.
    fn appended_windows(&self) -> usize {
        pipeline::transcribe::plan_segment(&self.dir, &self.segments[1], &[])
            .unwrap()
            .windows
            .len()
    }
    /// Save the completed speaker analysis of the resumed note. The appended
    /// audio gets its own speaker scope, as a new analysis gives.
    fn seed_appended_speakers(&self) {
        pipeline::recognition::durable::prepare(
            &self.store,
            "route",
            &self.dir,
            &self.segments,
            &self.spec,
        )
        .unwrap();
        let mut turns = self.original.speakers.clone();
        turns.extend(seed_speakers(&self.store, &self.segments[1..], 1));
        pipeline::recognition::durable::persist_speakers(&self.store, "route", &turns).unwrap();
    }
}
fn saved_resume_case(tail: &[f32]) -> SavedResume {
    saved_resume_audio(&common::speech(), tail)
}
fn saved_resume_audio(old: &[f32], tail: &[f32]) -> SavedResume {
    saved_resume_with(
        Computer::Same,
        SpeakerSource::Nemotron,
        old,
        tail,
        |temp, store, spec, segments, provider| {
            run_to_verify(temp, store, spec, segments, provider).unwrap();
        },
    )
}
/// The computer that resumes a saved note.
#[derive(PartialEq)]
enum Computer {
    /// The computer that recorded the note. Its store keeps the rows of the
    /// first run.
    Same,
    /// Another computer on the same synced folder. Its store has no
    /// recognition rows of the note (AE12).
    Other,
}
/// Process and save a note, then resume it with `tail` as a new segment.
/// `first_run` does the first Transcribe, Join and Verify.
fn saved_resume_with(
    computer: Computer,
    source: SpeakerSource,
    old: &[f32],
    tail: &[f32],
    first_run: impl FnOnce(
        &tempfile::TempDir,
        &pipeline::SharedStore,
        &ExecutionSpec,
        &[session_core::Segment],
        &Provider,
    ),
) -> SavedResume {
    let (temp, store, spec, mut segments) = setup_audio(source, old.to_vec());
    let saved_turns = if source == SpeakerSource::Off {
        vec![]
    } else {
        seed_speakers(&store, &segments, 0)
    };
    let dir = temp.path().join("route");
    let home = temp.path().join("saved");
    let provider = Provider {
        calls: Arc::new(AtomicUsize::new(0)),
        loads: Arc::new(AtomicUsize::new(0)),
        fail_speaker: false,
        native_tokens: false,
    };
    first_run(&temp, &store, &spec, &segments, &provider);
    let original = pipeline::recognition::saved_result(&store, "route")
        .unwrap()
        .unwrap();
    if source != SpeakerSource::Off {
        assert!(!original.rows.is_empty());
        assert!(original.rows.iter().all(|row| row.speaker.is_some()));
    }
    let record = store.lock().unwrap().session("route").unwrap().unwrap();
    let doc = pipeline::save::session_doc(&record, &segments, &dir).unwrap();
    assert!(doc.recognition_artifact.is_some());
    assert_eq!(doc.recognition_audio.as_ref().unwrap().len(), 1);
    // Save retains the archive and neutral artifact, but removes processing PCM.
    std::fs::create_dir_all(home.join("audio")).unwrap();
    for filename in [
        "transcript.md",
        "recognition.jsonl",
        &segments[0].audio_file,
    ] {
        std::fs::copy(dir.join(filename), home.join(filename)).unwrap();
    }
    session_save::note_files::write_doc(&home, &doc).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    {
        let mut guard = store.lock().unwrap();
        guard
            .set_home_path("route", home.to_str().unwrap())
            .unwrap();
        guard
            .apply("route", &session_core::Event::Dequeued)
            .unwrap();
        guard.apply("route", &session_core::Event::Saved).unwrap();
        if computer == Computer::Other {
            guard.clear_recognition_data("route").unwrap();
        }
        guard
            .apply(
                "route",
                &session_core::Event::UserResume {
                    space_ok: true,
                    audio_intact: true,
                },
            )
            .unwrap();
    }
    let appended = common::write_segment(&dir, 1, segments[0].end_ms() + 5_000, 16000, tail, false);
    store
        .lock()
        .unwrap()
        .put_segment("route", &appended)
        .unwrap();
    segments.push(appended.clone());
    common::stop_session(&store, "route", 200);
    pipeline::assemble::run(&store, "route", &dir, &segments, Some(&home), &Unattended).unwrap();
    assert_eq!(saved_turns, original.speakers);
    SavedResume {
        _temp: temp,
        store,
        spec,
        segments,
        dir,
        home,
        provider,
        original,
    }
}

#[test]
fn resume_reuses_verified_saved_prefix_and_recognizes_only_appended_audio() {
    let case = saved_resume_case(&common::speech());
    case.seed_appended_speakers();
    let SavedResume {
        store,
        spec,
        segments,
        dir,
        provider,
        original,
        ..
    } = &case;
    let appended = &segments[1];
    provider.calls.store(0, Ordering::SeqCst);
    pipeline::recognition::execute(
        store,
        "route",
        dir,
        segments,
        spec,
        provider,
        Stage::Transcribe,
        &Unattended,
        &mut |_| {},
    )
    .unwrap();
    assert!(
        case.appended_windows() > 0,
        "the new recording must be recognized"
    );
    assert_eq!(
        provider.calls.load(Ordering::SeqCst),
        case.appended_windows(),
        "completed saved audio was recognized again",
    );
    let combined = pipeline::recognition::saved_result(store, "route")
        .unwrap()
        .unwrap();
    assert!(
        combined
            .rows
            .iter()
            .any(|row| row.range.start >= appended.offset_ms * 16 && row.text == "Hello there"),
        "spoken appended audio needs new text"
    );
    for stage in [Stage::Join, Stage::Verify] {
        pipeline::recognition::execute(
            store,
            "route",
            dir,
            segments,
            spec,
            provider,
            stage,
            &Unattended,
            &mut |_| {},
        )
        .unwrap();
    }
    let record = store.lock().unwrap().session("route").unwrap().unwrap();
    let doc = pipeline::save::session_doc(&record, segments, dir).unwrap();
    let mut appended_rows = 0;
    session_core::recognition::read_artifact(
        &dir.join("recognition.jsonl"),
        doc.recognition_artifact.as_ref().unwrap(),
        |block| {
            appended_rows += block
                .rows
                .iter()
                .filter(|row| {
                    row.range.start >= appended.offset_ms * 16 && row.text == "Hello there"
                })
                .count();
            Ok(())
        },
    )
    .unwrap();
    assert!(appended_rows > 0);
    let old_text = std::fs::read_to_string(case.home.join("transcript.md")).unwrap();
    let new_text = std::fs::read_to_string(dir.join("transcript.md")).unwrap();
    assert!(new_text.matches("Hello there").count() > old_text.matches("Hello there").count());
    assert!(
        combined
            .coverage_limitations
            .iter()
            .any(|note| note == pipeline::recognition::SCOPED_LABELS_NOTE),
        "merging independent speaker scopes must retain their limitation"
    );
    let retained: Vec<_> = combined
        .rows
        .iter()
        .filter(|row| row.range.start < appended.offset_ms * 16)
        .cloned()
        .collect();
    assert_eq!(
        retained, original.rows,
        "saved text, timing, and speaker scopes must stay unchanged"
    );
    assert_eq!(
        combined
            .speakers
            .iter()
            .filter(|turn| turn.range.start < appended.offset_ms * 16)
            .cloned()
            .collect::<Vec<_>>(),
        original.speakers
    );
    let mut expected = original.coverage.clone();
    let samples = hound::WavReader::open(dir.join(pipeline::proc_file(&appended.audio_file)))
        .unwrap()
        .duration() as u64;
    expected.push(SampleRange {
        start: appended.offset_ms * 16,
        end: appended.offset_ms * 16 + samples,
    });
    assert_eq!(
        combined.coverage, expected,
        "combined coverage must include old and new recordings"
    );
}

#[test]
fn resumed_silent_tail_preserves_saved_words_without_model_inference() {
    let silence = vec![0.0; 16000 * 5];
    let case = saved_resume_case(&silence);
    case.seed_appended_speakers();
    case.provider.calls.store(0, Ordering::SeqCst);
    for stage in [Stage::Transcribe, Stage::Join, Stage::Verify] {
        pipeline::recognition::execute(
            &case.store,
            "route",
            &case.dir,
            &case.segments,
            &case.spec,
            &case.provider,
            stage,
            &Unattended,
            &mut |_| {},
        )
        .unwrap();
    }
    assert_eq!(case.provider.calls.load(Ordering::SeqCst), 0);
    let result = pipeline::recognition::saved_result(&case.store, "route")
        .unwrap()
        .unwrap();
    assert_eq!(result.rows, case.original.rows);
    assert_eq!(result.coverage.len(), 2);
}

#[test]
fn separate_transcribe_resume_repeated_diarize_keeps_one_copy_of_saved_turns() {
    completed_nemo_resume(true);
}

fn completed_nemo_resume(separate: bool) {
    use session_core::recognition::{
        Coverage, OutputBlock, SpeakerTurn, read_artifact, write_artifact,
    };
    let mut case = saved_resume_case(&common::speech());
    case.spec = resolve(&RecognitionConfig {
        asr_model: if separate {
            MODEL
        } else {
            "nemotron-speech-streaming-en-0.6b-q80"
        }
        .into(),
        speaker_source: SpeakerSource::Nemotron,
        processing_mode: if separate {
            models::recognition::ProcessingMode::AfterStop
        } else {
            models::recognition::ProcessingMode::DuringRecording
        },
        speaker_processing_mode: models::recognition::ProcessingMode::DuringRecording,
        ..Default::default()
    })
    .unwrap();
    case.store
        .lock()
        .unwrap()
        .promote_result_snapshot("route", Some(&serde_json::to_value(&case.spec).unwrap()))
        .unwrap();
    // This synthetic native result uses the same neutral saved-artifact contract.
    let mut doc = session_core::note_folder::NoteFiles::read(&case.home)
        .map(|files| files.doc)
        .unwrap();
    let mut blocks = vec![];
    if separate {
        case.original.speakers.clear();
    }
    let mut header = read_artifact(
        &case.home.join("recognition.jsonl"),
        doc.recognition_artifact.as_ref().unwrap(),
        |mut block| {
            if separate {
                block.speakers = block
                    .rows
                    .iter()
                    .map(|row| SpeakerTurn {
                        range: row.range,
                        timing: row.timing,
                        speaker: row.speaker.clone().unwrap(),
                        finality: Finality::Final,
                    })
                    .collect();
                case.original
                    .speakers
                    .extend(block.speakers.iter().cloned());
            }
            blocks.push(block);
            Ok(())
        },
    )
    .unwrap();
    header.snapshot = serde_json::to_value(&case.spec).unwrap();
    header.fingerprints = pipeline::recognition::durable::fingerprints(
        &case.store,
        "route",
        &case.dir,
        &case.segments[..1],
        &case.spec,
    )
    .unwrap();
    doc.recognition_artifact =
        Some(write_artifact(&case.home.join("recognition.jsonl"), &header, blocks).unwrap());
    doc.recognition_snapshot = Some(header.snapshot.clone());
    session_save::note_files::write_doc(&case.home, &doc).unwrap();
    let appended = &case.segments[1];
    let range = SampleRange {
        start: appended.offset_ms * 16,
        end: appended.offset_ms * 16
            + hound::WavReader::open(case.dir.join(pipeline::proc_file(&appended.audio_file)))
                .unwrap()
                .duration() as u64,
    };
    let scope = case
        .store
        .lock()
        .unwrap()
        .restart_recognition_epoch("route", &header.generation, range.start, range.end)
        .unwrap()
        .scope;
    let mut row = case.original.rows[0].clone();
    row.id.scope = scope.clone();
    row.id.input_start_sample = range.start;
    row.range = range;
    row.speaker = Some(SpeakerKey {
        scope: scope.clone(),
        input_start_sample: range.start,
        local_id: 1,
    });
    let new_turn = SpeakerTurn {
        range,
        timing: TimingPrecision::NativeSegment,
        speaker: row.speaker.clone().unwrap(),
        finality: Finality::Final,
    };
    case.store
        .lock()
        .unwrap()
        .commit_recognition(
            "route",
            &OutputBlock {
                key: format!("native-final/{:020}/row/00000000000000000000", scope.epoch),
                scope: scope.clone(),
                revision: row.revision,
                coverage: Coverage {
                    received: Some(range),
                    computed: Some(range),
                    provisional: None,
                    committed: Some(range),
                },
                rows: if separate { vec![] } else { vec![row.clone()] },
                speakers: if separate {
                    vec![new_turn.clone()]
                } else {
                    vec![]
                },
            },
        )
        .unwrap();
    let key = format!("recognition-epoch-{:020}", range.start);
    let epoch_stage = if separate {
        Stage::Diarize
    } else {
        Stage::Transcribe
    };
    checkpoint::put(&case.store, "route", epoch_stage, &key,
        &serde_json::json!({ "scope": scope, "range": range, "rows": usize::from(!separate), "speakers": usize::from(separate), "limitations": [], "output": { "text": !separate, "speakers": true } })).unwrap();
    let mut archive =
        pipeline::live::archive::ArchiveReader::new(pipeline::live::archive::Archive {
            dir: case.dir.join(pipeline::RECOVERY_DIR),
            segment: appended.index,
            offset_ms: appended.offset_ms,
            rate: 16000,
        });
    while archive.next_frame().unwrap().is_some() {}
    let mut config = pipeline::live::LiveConfig::new(
        "route",
        appended.index,
        &case.spec.config.asr_model,
        16000,
    );
    config.snapshot = Some(case.spec.clone());
    pipeline::live::archive::save_proof(&case.store, &config, &archive).unwrap();
    // The final diarizer replaces the preview for the appended audio.
    let mut expected_speakers = None;
    for _ in 0..2 {
        if separate {
            let mut seen = Vec::new();
            pipeline::recognition::execute_with_speakers(
                &case.store,
                "route",
                &case.dir,
                &case.segments,
                &case.spec,
                &case.provider,
                Stage::Diarize,
                &Unattended,
                &mut |work| seen.push(work),
                &mut |_| {},
            )
            .unwrap();
            // The saved prefix counts before active audio. Each chunk reports
            // measured progress, and no report reaches 100 before completion.
            assert!(seen.iter().any(|work| work.measuring));
            assert!(
                seen.iter()
                    .all(|work| work.percent.is_none_or(|percent| percent < 100))
            );
            assert_eq!(seen.last().and_then(|work| work.percent), Some(99));
        }
        pipeline::recognition::execute(
            &case.store,
            "route",
            &case.dir,
            &case.segments,
            &case.spec,
            &case.provider,
            Stage::Transcribe,
            &Unattended,
            &mut |_| {},
        )
        .unwrap();
        let result = pipeline::recognition::saved_result(&case.store, "route")
            .unwrap()
            .unwrap();
        assert_eq!(result.rows[..case.original.rows.len()], case.original.rows);
        if separate {
            assert!(
                result
                    .rows
                    .iter()
                    .any(|row| row.range.start >= range.start && row.text == "Hello there"),
                "each separate speaker pass must keep the appended ASR text"
            );
            assert_eq!(
                result.speakers.len(),
                case.original.speakers.len() + 1,
                "Diarize retry duplicated a saved turn"
            );
            assert_eq!(
                &result.speakers[..case.original.speakers.len()],
                case.original.speakers.as_slice()
            );
            let final_turn = result.speakers.last().unwrap();
            assert_eq!(final_turn.speaker.scope.epoch, 0);
            assert_eq!(final_turn.speaker.input_start_sample, 0);
            assert_eq!(final_turn.speaker.local_id, 7);
            if let Some(expected) = &expected_speakers {
                assert_eq!(
                    &result.speakers, expected,
                    "Diarize retry changed saved turns"
                );
            } else {
                expected_speakers = Some(result.speakers.clone());
            }
        } else {
            assert_eq!(result.rows.last(), Some(&row));
            assert_eq!(result.rows.len(), case.original.rows.len() + 1);
        }
        assert_eq!(result.coverage.len(), 2);
    }
    let saved: serde_json::Value = checkpoint::get(&case.store, "route", epoch_stage, &key)
        .unwrap()
        .unwrap();
    assert_eq!(saved["scope"], serde_json::to_value(&scope).unwrap());
}

/// Resume a saved note on another computer, whose store has no
/// recognition rows of the note (AE12). With `cancel_first`, the first
/// Transcribe attempt stops and a retry follows.
fn resume_on_another_computer(cancel_first: bool) {
    struct Cancel;
    impl pipeline::Control for Cancel {
        fn proceed(&self) -> Result<(), pipeline::StageError> {
            Err(pipeline::StageError::Cancelled)
        }
    }
    let case = saved_resume_with(
        Computer::Other,
        SpeakerSource::Off,
        &common::speech(),
        &common::speech(),
        |temp, store, spec, segments, provider| {
            run_to_verify(temp, store, spec, segments, provider).unwrap();
        },
    );
    let run = |stage, control: &dyn pipeline::Control| {
        pipeline::recognition::execute(
            &case.store,
            "route",
            &case.dir,
            &case.segments,
            &case.spec,
            &case.provider,
            stage,
            control,
            &mut |_| {},
        )
    };
    if cancel_first {
        let error = run(Stage::Transcribe, &Cancel).unwrap_err();
        assert!(matches!(error, pipeline::StageError::Cancelled));
    }
    case.provider.calls.store(0, Ordering::SeqCst);
    for stage in [Stage::Transcribe, Stage::Join, Stage::Verify] {
        run(stage, &Unattended).unwrap();
    }
    assert!(case.appended_windows() > 0);
    assert_eq!(
        case.provider.calls.load(Ordering::SeqCst),
        case.appended_windows(),
        "the saved audio was transcribed again"
    );
    let result = pipeline::recognition::saved_result(&case.store, "route")
        .unwrap()
        .unwrap();
    let start = case.segments[1].offset_ms * 16;
    let text = |rows: &[asr::RecognitionSegment]| {
        rows.iter()
            .filter(|row| row.range.start < start)
            .map(|row| (row.range, row.timing, row.text.clone()))
            .collect::<Vec<_>>()
    };
    assert!(!case.original.rows.is_empty());
    assert_eq!(
        text(&result.rows),
        text(&case.original.rows),
        "the old text changed"
    );
    assert!(
        result
            .rows
            .iter()
            .any(|row| row.range.start >= start && row.text == "Hello there")
    );
    let old = std::fs::read_to_string(case.home.join("transcript.md")).unwrap();
    let new = std::fs::read_to_string(case.dir.join("transcript.md")).unwrap();
    assert!(new.matches("Hello there").count() > old.matches("Hello there").count());
}

#[test]
fn resume_on_another_computer_transcribes_only_the_new_recording() {
    resume_on_another_computer(false);
}

#[test]
fn a_retried_resume_on_another_computer_reuses_the_saved_prefix_again() {
    resume_on_another_computer(true);
}

#[test]
fn resumed_recognition_retry_retains_prefix_after_cancellation() {
    struct Cancel;
    impl pipeline::Control for Cancel {
        fn proceed(&self) -> Result<(), pipeline::StageError> {
            Err(pipeline::StageError::Cancelled)
        }
    }
    let case = saved_resume_case(&common::speech());
    case.seed_appended_speakers();
    let error = pipeline::recognition::execute(
        &case.store,
        "route",
        &case.dir,
        &case.segments,
        &case.spec,
        &case.provider,
        Stage::Transcribe,
        &Cancel,
        &mut |_| {},
    )
    .unwrap_err();
    assert!(matches!(error, pipeline::StageError::Cancelled));
    case.provider.calls.store(0, Ordering::SeqCst);
    pipeline::recognition::execute(
        &case.store,
        "route",
        &case.dir,
        &case.segments,
        &case.spec,
        &case.provider,
        Stage::Transcribe,
        &Unattended,
        &mut |_| {},
    )
    .unwrap();
    assert!(
        case.provider.calls.load(Ordering::SeqCst) > 0,
        "retry must infer new spoken audio"
    );
    for stage in [Stage::Join, Stage::Verify] {
        pipeline::recognition::execute(
            &case.store,
            "route",
            &case.dir,
            &case.segments,
            &case.spec,
            &case.provider,
            stage,
            &Unattended,
            &mut |_| {},
        )
        .unwrap();
    }
    assert_eq!(
        case.provider.calls.load(Ordering::SeqCst),
        case.appended_windows(),
        "retry recognized completed saved audio again"
    );
    let result = pipeline::recognition::saved_result(&case.store, "route")
        .unwrap()
        .unwrap();
    assert_eq!(result.rows[..case.original.rows.len()], case.original.rows);
    assert!(
        result
            .rows
            .iter()
            .any(|row| row.range.start >= case.segments[1].offset_ms * 16
                && row.text == "Hello there")
    );
}

#[test]
fn review_merged_independent_single_scope_results_explain_speaker_uncertainty() {
    let speech = common::speech();
    let clip = &speech[..16000 * 3];
    let case = saved_resume_audio(clip, clip);
    case.seed_appended_speakers();
    assert!(
        pipeline::recognition::found_speakers(&case.original).is_some(),
        "the original fixture must have one speaker namespace"
    );
    assert!(
        !case
            .original
            .coverage_limitations
            .iter()
            .any(|note| note == pipeline::recognition::SCOPED_LABELS_NOTE)
    );
    pipeline::recognition::execute(
        &case.store,
        "route",
        &case.dir,
        &case.segments,
        &case.spec,
        &case.provider,
        Stage::Transcribe,
        &Unattended,
        &mut |_| {},
    )
    .unwrap();
    let result = pipeline::recognition::saved_result(&case.store, "route")
        .unwrap()
        .unwrap();
    assert!(pipeline::recognition::found_speakers(&result).is_none());
    assert!(
        result
            .coverage_limitations
            .iter()
            .any(|note| note == pipeline::recognition::SCOPED_LABELS_NOTE),
        "merging distinct single-scope outputs needs the speaker uncertainty note"
    );
}

/// Reports each quarter of each analysis, like the native window callback.
struct Quarters;
impl diarize::SpeakerAnalyzer for Quarters {
    fn analyze(
        &mut self,
        audio: &mut dyn diarize::AudioSource,
        request: &diarize::DiarizeRequest<'_>,
    ) -> Result<diarize::Analysis, diarize::DiarizeError> {
        for quarter in 1..=4 {
            if let Some(report) = request.on_progress {
                report(quarter as f32 / 4.0);
            }
        }
        Ok(diarize::Analysis {
            total: audio.sample_count()?,
            step: 32_000,
            ..Default::default()
        })
    }
}

/// [`Provider`] with a separate Pyannote analyzer.
struct WithAnalyzer(Provider);
impl EngineProvider for WithAnalyzer {
    fn artifact_path(&self, a: &models::recognition::ArtifactSpec) -> Result<PathBuf, String> {
        self.0.artifact_path(a)
    }
    fn load_exact(&self, spec: &ExecutionSpec) -> Result<Box<dyn Recognizer>, String> {
        self.0.load_exact(spec)
    }
    fn analyzer_exact(
        &self,
        _: &ExecutionSpec,
    ) -> Result<Box<dyn diarize::SpeakerAnalyzer>, diarize::DiarizeError> {
        Ok(Box::new(Quarters))
    }
    fn ready(&self, model: &str) -> bool {
        self.0.ready(model)
    }
    fn load(&self, model: &str) -> Result<Box<dyn Recognizer>, String> {
        self.0.load(model)
    }
    fn default_model(&self) -> String {
        self.0.default_model()
    }
    fn analyzer(&self) -> Result<Box<dyn diarize::SpeakerAnalyzer>, diarize::DiarizeError> {
        self.0.analyzer()
    }
    fn summary_endpoint(&self) -> Result<SummaryEndpoint, EndpointProblem> {
        self.0.summary_endpoint()
    }
    fn summary_prompt(&self, note_type: Option<&str>) -> pipeline::summarize::Prompt {
        self.0.summary_prompt(note_type)
    }
    fn background(&self) -> String {
        self.0.background()
    }
    fn destination(&self) -> Option<PathBuf> {
        self.0.destination()
    }
}

#[test]
fn prepared_pyannote_measures_its_analysis_and_stays_below_100() {
    // Covers AE3, AE4 on the current Pyannote route (U2).
    let audio = [common::speech(), common::speech(), common::speech()].concat();
    let (temp, store, spec, segments) = setup_audio(SpeakerSource::Pyannote, audio);
    let provider = WithAnalyzer(Provider {
        calls: Arc::new(AtomicUsize::new(0)),
        loads: Arc::new(AtomicUsize::new(0)),
        fail_speaker: false,
        native_tokens: false,
    });
    let mut seen = Vec::new();
    pipeline::recognition::execute_with_speakers(
        &store,
        "route",
        &temp.path().join("route"),
        &segments,
        &spec,
        &provider,
        Stage::Diarize,
        &Unattended,
        &mut |work| seen.push(work),
        &mut |_| {},
    )
    .unwrap();
    let measured = |percent| pipeline::progress::SpeakerWork {
        percent: Some(percent),
        measuring: true,
    };
    assert_eq!(
        seen,
        vec![
            measured(0),
            measured(25),
            measured(50),
            measured(75),
            measured(99),
            pipeline::progress::SpeakerWork {
                percent: Some(99),
                measuring: false
            },
        ],
        "the analysis callback reaches the meter; the stage checkpoint alone completes it"
    );
    assert!(checkpoint::is_complete(&store, "route", Stage::Diarize, segments.len()).unwrap());
}

/// A model that finds no words in its audio, as with background music.
struct Wordless;
impl Recognizer for Wordless {
    fn model_id(&self) -> &str {
        MODEL
    }
    fn native_token_timestamps(&self) -> bool {
        true
    }
    fn transcribe_tokens(&mut self, _: &[f32]) -> Result<Vec<asr::TimedToken>, AsrError> {
        Ok(vec![])
    }
    fn transcribe(&mut self, _: &[f32]) -> Result<WindowText, AsrError> {
        Ok(WindowText {
            text: String::new(),
            segments: vec![],
        })
    }
}
struct WordlessProvider(Provider);
impl EngineProvider for WordlessProvider {
    fn nemo_helper(&self) -> Result<PathBuf, String> {
        self.0.nemo_helper()
    }
    fn artifact_path(&self, spec: &models::recognition::ArtifactSpec) -> Result<PathBuf, String> {
        self.0.artifact_path(spec)
    }
    fn load_exact(&self, _: &ExecutionSpec) -> Result<Box<dyn Recognizer>, String> {
        self.0.loads.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(Wordless))
    }
    fn analyzer_exact(
        &self,
        spec: &ExecutionSpec,
    ) -> Result<Box<dyn diarize::SpeakerAnalyzer>, diarize::DiarizeError> {
        self.0.analyzer_exact(spec)
    }
    fn ready(&self, model: &str) -> bool {
        self.0.ready(model)
    }
    fn ready_exact(&self, spec: &ExecutionSpec) -> bool {
        self.0.ready_exact(spec)
    }
    fn load(&self, model: &str) -> Result<Box<dyn Recognizer>, String> {
        self.0.load(model)
    }
    fn default_model(&self) -> String {
        self.0.default_model()
    }
    fn analyzer(&self) -> Result<Box<dyn diarize::SpeakerAnalyzer>, diarize::DiarizeError> {
        self.0.analyzer()
    }
    fn summary_endpoint(&self) -> Result<SummaryEndpoint, EndpointProblem> {
        self.0.summary_endpoint()
    }
    fn summary_prompt(&self, note_type: Option<&str>) -> pipeline::summarize::Prompt {
        self.0.summary_prompt(note_type)
    }
    fn background(&self) -> String {
        self.0.background()
    }
    fn destination(&self) -> Option<PathBuf> {
        self.0.destination()
    }
}
fn wordless() -> WordlessProvider {
    WordlessProvider(Provider {
        calls: Arc::new(AtomicUsize::new(0)),
        loads: Arc::new(AtomicUsize::new(0)),
        fail_speaker: false,
        native_tokens: true,
    })
}
/// Save a live part with no words for all of segment 0.
fn save_wordless_live_part(
    temp: &tempfile::TempDir,
    store: &pipeline::SharedStore,
    spec: &ExecutionSpec,
    segments: &[session_core::Segment],
) {
    let mut reader =
        pipeline::live::archive::ArchiveReader::new(pipeline::live::archive::Archive {
            dir: temp.path().join("route").join(pipeline::RECOVERY_DIR),
            segment: 0,
            offset_ms: segments[0].offset_ms,
            rate: 16000,
        });
    while reader.next_frame().unwrap().is_some() {}
    let mut config = pipeline::live::LiveConfig::new("route", 0, &spec.config.asr_model, 16000);
    config.snapshot = Some(spec.clone());
    pipeline::live::archive::save_proof(store, &config, &reader).unwrap();
    pipeline::recognition::durable::stamp_live_identity(
        store,
        "route",
        &temp.path().join("route"),
        segments,
        spec,
    )
    .unwrap();
    pipeline::live::save_part(
        store,
        "route",
        0,
        0,
        &asr::LivePart {
            start_ms: 0,
            end_ms: segments[0].duration_ms,
            words: vec![],
        },
    )
    .unwrap();
}
fn run_to_verify(
    temp: &tempfile::TempDir,
    store: &pipeline::SharedStore,
    spec: &ExecutionSpec,
    segments: &[session_core::Segment],
    provider: &dyn EngineProvider,
) -> Result<(), pipeline::StageError> {
    for stage in [Stage::Transcribe, Stage::Join, Stage::Verify] {
        pipeline::recognition::execute(
            store,
            "route",
            &temp.path().join("route"),
            segments,
            spec,
            provider,
            stage,
            &Unattended,
            &mut |_| {},
        )?;
    }
    Ok(())
}
#[test]
fn voiced_sound_without_words_after_a_gap_fill_passes_verify() {
    let (temp, store, spec, segments) = setup(SpeakerSource::Off);
    save_wordless_live_part(&temp, &store, &spec, &segments);
    let provider = wordless();
    run_to_verify(&temp, &store, &spec, &segments, &provider).unwrap();
    assert!(
        provider.0.loads.load(Ordering::SeqCst) > 0,
        "the gap fill must send the voiced time to the model"
    );
    assert!(!pipeline::verify::low_coverage(&store, "route").unwrap());
}
#[test]
fn voiced_sound_without_words_and_without_a_gap_fill_continues_with_low_coverage() {
    let (temp, store, spec, segments) = setup(SpeakerSource::Off);
    run_to_verify(&temp, &store, &spec, &segments, &wordless()).unwrap();
    assert!(pipeline::verify::low_coverage(&store, "route").unwrap());
}
#[test]
fn a_resumed_note_keeps_the_verify_pass_of_its_saved_gap_filled_segment() {
    let case = saved_resume_with(
        Computer::Same,
        SpeakerSource::Off,
        &common::speech(),
        &common::speech(),
        |temp, store, spec, segments, _| {
            save_wordless_live_part(temp, store, spec, segments);
            run_to_verify(temp, store, spec, segments, &wordless()).unwrap();
        },
    );
    case.provider.calls.store(0, Ordering::SeqCst);
    for stage in [Stage::Transcribe, Stage::Join, Stage::Verify] {
        pipeline::recognition::execute(
            &case.store,
            "route",
            &case.dir,
            &case.segments,
            &case.spec,
            &case.provider,
            stage,
            &Unattended,
            &mut |_| {},
        )
        .unwrap_or_else(|error| panic!("{stage:?}: {error}"));
    }
    assert_eq!(
        case.provider.calls.load(Ordering::SeqCst),
        case.appended_windows(),
        "only the appended audio is recognized"
    );
}
#[test]
fn a_retry_without_a_failure_record_recognizes_the_audio_again() {
    let (temp, store, spec, segments) = setup(SpeakerSource::Off);
    let provider = wordless();
    run_to_verify(&temp, &store, &spec, &segments, &provider).unwrap();
    assert!(
        pipeline::checkpoint::get::<pipeline::verify::VerifyFailure>(
            &store,
            "route",
            Stage::Verify,
            pipeline::verify::FAILED,
        )
        .unwrap()
        .is_none(),
        "this failure has no failure record"
    );
    pipeline::live::save_part(
        &store,
        "route",
        0,
        0,
        &asr::LivePart {
            start_ms: 0,
            end_ms: segments[0].duration_ms,
            words: vec![],
        },
    )
    .unwrap();
    let live = pipeline::checkpoint::live_key(0, 0);
    pipeline::recognition::prepare_retry(&store, "route").unwrap();
    let keys: Vec<String> = store
        .lock()
        .unwrap()
        .checkpoints("route", Stage::Transcribe)
        .unwrap()
        .into_iter()
        .map(|(key, _)| key)
        .collect();
    for key in &keys {
        assert!(
            !key.starts_with(&pipeline::checkpoint::window_prefix(0))
                && *key != pipeline::checkpoint::segment_done_key(0)
                && *key != pipeline::checkpoint::plan_key(0),
            "a retry kept the Transcribe key {key}"
        );
    }
    assert!(keys.contains(&live), "a retry keeps the live rows");
    let loads = provider.0.loads.load(Ordering::SeqCst);
    // The live row can let this run pass through a gap fill. Either way, the
    // run must send audio to the model again.
    let _ = run_to_verify(&temp, &store, &spec, &segments, &provider);
    assert!(
        provider.0.loads.load(Ordering::SeqCst) > loads,
        "the retry must send the audio to the model again"
    );
}

#[test]
fn nemotron_stream_uses_one_scope_across_segments_beyond_twenty_minutes() {
    let (temp, store, spec, segments) = setup_multisegment_nemotron();
    let state = Arc::new(DiarizerState::default());
    let provider = diarizer_provider(Arc::clone(&state));
    let mut progress = Vec::new();

    pipeline::recognition::execute_with_speakers(
        &store,
        "route",
        &temp.path().join("route"),
        &segments,
        &spec,
        &provider,
        Stage::Diarize,
        &Unattended,
        &mut |work| progress.push(work),
        &mut |_| {},
    )
    .unwrap();

    assert_eq!(state.starts.load(Ordering::SeqCst), 1);
    assert_eq!(*state.presets.lock().unwrap(), [DiarizePreset::Offline]);
    let feed_sizes = state.feed_sizes.lock().unwrap().clone();
    assert!(feed_sizes.len() >= 3);
    assert_eq!(feed_sizes[0], 30 * 16_000);
    assert!(feed_sizes.iter().all(|size| *size <= 30 * 16_000));
    assert!(progress.iter().any(|work| work.measuring));

    pipeline::recognition::execute(
        &store,
        "route",
        &temp.path().join("route"),
        &segments,
        &spec,
        &provider,
        Stage::Transcribe,
        &Unattended,
        &mut |_| {},
    )
    .unwrap();
    let result = pipeline::recognition::saved_result(&store, "route")
        .unwrap()
        .unwrap();
    assert_eq!(
        result.route,
        pipeline::recognition::Route::SeparateTranscribe
    );
    assert_eq!(result.speakers.len(), 2);
    assert!(!result.rows.is_empty());
    let speaker = result.rows[0].speaker.as_ref().unwrap();
    assert_eq!(speaker.scope.epoch, 0);
    assert_eq!(speaker.input_start_sample, 0);
    assert_eq!(speaker.local_id, 7);
    assert!(
        result
            .rows
            .iter()
            .all(|row| row.speaker.as_ref() == Some(speaker)),
        "every joined row uses the same speaker key"
    );
    assert!(
        result
            .speakers
            .iter()
            .all(|turn| turn.speaker == *speaker && turn.finality == Finality::Final)
    );
}

struct CancelAfterFirstChunk(Arc<DiarizerState>);

impl pipeline::Control for CancelAfterFirstChunk {
    fn proceed(&self) -> Result<(), pipeline::StageError> {
        if !self.0.feed_sizes.lock().unwrap().is_empty() {
            return Err(pipeline::StageError::Cancelled);
        }
        Ok(())
    }
}

struct PauseAfterFirstChunk {
    state: Arc<DiarizerState>,
    sender: Mutex<Option<mpsc::Sender<()>>>,
    resumed: (Mutex<bool>, Condvar),
    paused: AtomicBool,
}

impl PauseAfterFirstChunk {
    fn resume(&self) {
        *self.resumed.0.lock().unwrap() = true;
        self.resumed.1.notify_all();
    }
}

impl pipeline::Control for PauseAfterFirstChunk {
    fn proceed(&self) -> Result<(), pipeline::StageError> {
        if self.state.feed_sizes.lock().unwrap().len() == 1
            && !self.paused.swap(true, Ordering::SeqCst)
        {
            self.sender
                .lock()
                .unwrap()
                .take()
                .unwrap()
                .send(())
                .unwrap();
            let mut resumed = self.resumed.0.lock().unwrap();
            while !*resumed {
                resumed = self.resumed.1.wait(resumed).unwrap();
            }
        }
        Ok(())
    }
}

#[test]
fn cancel_and_pause_between_diarization_chunks_are_clean() {
    let (temp, store, spec, segments) = setup_multisegment_nemotron();
    let directory = temp.path().join("route");
    let cancel_state = Arc::new(DiarizerState::default());
    let cancel_provider = diarizer_provider(Arc::clone(&cancel_state));
    let canceled = pipeline::recognition::execute_with_speakers(
        &store,
        "route",
        &directory,
        &segments,
        &spec,
        &cancel_provider,
        Stage::Diarize,
        &CancelAfterFirstChunk(Arc::clone(&cancel_state)),
        &mut |_| {},
        &mut |_| {},
    );
    assert!(matches!(canceled, Err(pipeline::StageError::Cancelled)));
    assert_eq!(cancel_state.feed_sizes.lock().unwrap().len(), 1);
    assert!(
        !checkpoint::is_complete(&store, "route", Stage::Diarize, segments.len()).unwrap(),
        "a canceled stage is not complete"
    );

    let pause_state = Arc::new(DiarizerState::default());
    let provider = diarizer_provider(Arc::clone(&pause_state));
    let (sender, receiver) = mpsc::channel();
    let pause = Arc::new(PauseAfterFirstChunk {
        state: Arc::clone(&pause_state),
        sender: Mutex::new(Some(sender)),
        resumed: (Mutex::new(false), Condvar::new()),
        paused: AtomicBool::new(false),
    });
    let worker_store = Arc::clone(&store);
    let worker_pause = Arc::clone(&pause);
    let worker_directory = directory.clone();
    let worker_segments = segments.clone();
    let worker_spec = spec.clone();
    let worker = std::thread::spawn(move || {
        pipeline::recognition::execute_with_speakers(
            &worker_store,
            "route",
            &worker_directory,
            &worker_segments,
            &worker_spec,
            &provider,
            Stage::Diarize,
            worker_pause.as_ref(),
            &mut |_| {},
            &mut |_| {},
        )
    });
    let paused = receiver
        .recv_timeout(std::time::Duration::from_secs(10))
        .is_ok();
    pause.resume();
    let result = worker.join().unwrap();
    assert!(paused, "the worker reached the paused state between chunks");
    assert!(result.is_ok(), "the stage resumes without a failure");
    assert!(pause_state.feed_sizes.lock().unwrap().len() >= 3);
    assert!(checkpoint::is_complete(&store, "route", Stage::Diarize, segments.len()).unwrap());
}
