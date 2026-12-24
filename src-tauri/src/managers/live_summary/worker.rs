//! Read the store and Keychain off the capture thread. Only a completed,
//! still-current request can advance the accepted rows.
use super::*;
use crate::managers::{
    capture::CaptureManager,
    live::{LiveManager, LiveState},
    processing::{self, ProcessingManager},
    secrets::SecretsManager,
    settings,
};
use pipeline::summarize::{
    LiveSummaryError, LiveSummaryInput, SummaryEndpoint, live_summary_guarded,
};
use source::Row;

#[derive(Clone, PartialEq)]
pub(super) struct Inputs {
    note_type: Option<String>,
    prompt: summarize::Prompt,
    provider: Option<(summarize::Provider, settings::ProviderEntry)>,
}

impl Inputs {
    fn read(settings: &settings::Settings, note_type: Option<String>) -> Self {
        let mut prompt = settings.live_summary_prompt_for_type(note_type.as_deref());
        prompt.background.clone_from(&settings.background);
        Self {
            note_type,
            prompt,
            provider: settings
                .active_provider
                .map(|p| (p, settings.providers.get(p).clone())),
        }
    }
}

// Model discovery and option negotiation can outlast an inherited On setting.
fn may_send(app: &AppHandle, id: &str, instance: u32, generation: u32) -> bool {
    let capture = app.state::<Arc<CaptureManager>>();
    if !capture.recording_audio(id) {
        return false;
    }
    let Ok(Some(record)) = capture
        .shared_store()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .session(id)
    else {
        return false;
    };
    if record.live_transcript == Some(false)
        || record.state != session_core::SessionState::Capturing
    {
        return false;
    }
    let settings = settings::get_settings(app);
    let inputs = Inputs::read(&settings, pipeline::type_move::shown_type(&record).0);
    let state = app.state::<Summaries>();
    let drafts = state.drafts.lock().unwrap_or_else(|e| e.into_inner());
    drafts
        .get(id)
        .is_some_and(|d| d.matches(instance, generation) && d.allowed(&settings, &inputs))
}

struct Work {
    generation: u32,
    cancel: CancellationToken,
    endpoint: SummaryEndpoint,
    prompt: summarize::Prompt,
    notes: String,
    rows: Vec<Row>,
    prior: Arc<[Row]>,
    previous: Option<String>,
    overlap: u32,
}

impl Work {
    async fn send(
        &self,
        app: AppHandle,
        id: String,
        instance: u32,
    ) -> Result<String, &'static str> {
        let (earlier, new_speech) = source::split(&self.rows, &self.prior, self.overlap.into());
        let input = LiveSummaryInput {
            previous: self.previous.as_deref(),
            earlier: &earlier,
            new_speech: &new_speech,
            prompt: &self.prompt,
            notes: &self.notes,
        };
        let generation = self.generation;
        let guard = Arc::new(move || may_send(&app, &id, instance, generation));
        self.cancel
            .run_until_cancelled(live_summary_guarded(&self.endpoint, input, guard))
            .await
            .ok_or("Update cancelled.")?
            .map_err(|error| match error {
                LiveSummaryError::ContextExceeded => "The transcript and draft exceed this model’s context limit.",
                LiveSummaryError::Incomplete => "The model returned an incomplete summary. Longhand will retry.",
                LiveSummaryError::Timeout => "The update took too long. Longhand will retry.",
                LiveSummaryError::Provider => "Live Summary couldn’t update. Check your AI provider settings. Longhand will retry.",
            })
    }
}

pub(super) async fn run(app: AppHandle, id: String, instance: u32) {
    let mut finished = None;
    loop {
        let handle = app.clone();
        let note = id.clone();
        let poll =
            tauri::async_runtime::spawn_blocking(move || poll(&handle, &note, instance, finished))
                .await;
        match poll {
            Ok(Ok(Some(work))) => {
                let result = work.send(app.clone(), id.clone(), instance).await;
                finished = Some((work, result));
            }
            Ok(Ok(None)) => {
                finished = None;
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            Ok(Err(())) => {
                let current = app.state::<Summaries>().change(&app, &id, |draft| {
                    if draft.view.instance == instance && draft.view.recording && draft.view.on {
                        draft.failed(
                            Instant::now(),
                            "Longhand couldn’t read this note. It will retry.",
                        );
                    }
                });
                if current.is_none_or(|(view, _)| !view.recording || view.instance != instance) {
                    break;
                }
                finished = None;
                tokio::time::sleep(Duration::from_secs(10)).await;
            }
            Err(_) => break,
        }
    }
}

type Reply = (Work, Result<String, &'static str>);

fn poll(
    app: &AppHandle,
    id: &str,
    instance: u32,
    finished: Option<Reply>,
) -> Result<Option<Work>, ()> {
    let state = app.state::<Summaries>();
    let capture = app.state::<Arc<CaptureManager>>();
    let store = capture.shared_store();
    let active = capture.recording_audio(id);
    let record = {
        let store = store.lock().map_err(|_| ())?;
        store.session(id).map_err(|_| ())?.ok_or(())?
    };
    if !matches!(
        record.state,
        session_core::SessionState::Capturing | session_core::SessionState::Interrupted { .. }
    ) {
        state.change(app, id, |d| {
            if d.view.instance == instance {
                d.freeze();
            }
        });
        return Err(());
    }
    let note_type = pipeline::type_move::shown_type(&record).0;
    let settings = settings::get_settings(app);
    let inputs = Inputs::read(&settings, note_type);
    let now = Instant::now();
    let (view, snapshot) = state
        .change(app, id, |d| {
            if !d.view.recording || d.view.instance != instance {
                return None;
            }
            d.configure(&settings, &inputs, record.live_transcript != Some(false));
            if !active {
                if !d.paused {
                    d.suspend();
                }
                return None;
            }
            if d.paused {
                d.manual = d.disclosed && !d.view.markdown.is_empty();
                d.paused = false;
            }
            if !d.view.on || !d.disclosed || d.view.unavailable.is_some() {
                return None;
            }
            let replying = finished
                .as_ref()
                .is_some_and(|(work, _)| work.generation == d.view.generation);
            if replying || d.due(now) {
                d.source_changed = false;
                return Some((d.offset, None));
            }
            if !std::mem::take(&mut d.source_changed) || d.accepted.is_empty() || d.failures > 0 {
                return None;
            }
            // Between requests, compare only live rows. The published transcript
            // is read again at dispatch and acceptance, never on every word.
            Some((d.offset, Some(Arc::clone(&d.accepted))))
        })
        .ok_or(())?;
    if !view.recording || view.instance != instance {
        return Err(());
    }
    let Some((offset, compare)) = snapshot else {
        return Ok(None);
    };
    let generation = view.generation;
    let fail = |reason: &str| {
        state.change(app, id, |d| {
            if d.matches(instance, generation) {
                d.failed(now, reason)
            }
        });
        Ok(None)
    };
    let local_busy = || {
        !view
            .endpoint
            .as_ref()
            .is_some_and(|e| e.provider.is_cloud())
            && app.state::<Arc<ProcessingManager>>().summary_active()
    };
    if finished.is_none() && local_busy() {
        return Ok(None);
    }
    let live = app.state::<Arc<LiveManager>>();
    let Ok(transcript) = live.transcript(&store, id) else {
        return fail("Longhand couldn’t read the transcript. It will retry.");
    };
    if transcript.state == Some(LiveState::Unavailable) {
        return fail("Live transcription is unavailable for this recording.");
    }
    if let Some(accepted) = compare {
        let previous = source::published(&accepted);
        let rows = source::snapshot(transcript, previous, offset);
        state.change(app, id, |draft| {
            if draft.matches(instance, generation) {
                draft.observe(&rows);
            }
        });
        return Ok(None);
    }
    // A second Resume can follow an interrupted extension. Only the original
    // segments are covered by the published transcript.
    let mut offset = offset;
    if offset > 0
        && let Some(old) =
            pipeline::old_audio::old_segments(&capture.session_dir(id)).map_err(|_| ())?
    {
        let segments = store.lock().map_err(|_| ())?.segments(id).map_err(|_| ())?;
        if let Some(first_new) = segments.get(old.len()) {
            offset = offset.min(first_new.offset_ms);
        }
    }
    let saved = match record.home_path {
        Some(home) if offset > 0 => match source::saved(home.into(), offset) {
            Ok(rows) => rows,
            Err(_) => {
                return fail("Longhand couldn’t read the previous transcript. It will retry.");
            }
        },
        _ => vec![],
    };
    let rows = source::snapshot(transcript, &saved, offset);
    if !capture.recording_audio(id) {
        return Ok(None);
    }
    let (_, ready) = state
        .change(app, id, |d| {
            if !d.matches(instance, generation) {
                return false;
            }
            d.offset = offset;
            if let Some((work, result)) = finished
                && work.generation == generation
                && let Err(reason) = d.finish(work, result, &rows)
            {
                d.failed(now, reason);
                return false;
            }
            d.observe(&rows);
            d.ready(now, &rows)
        })
        .ok_or(())?;
    if !ready || local_busy() {
        return Ok(None);
    }
    let secrets = app.state::<SecretsManager>().store();
    let Ok(endpoint) =
        processing::endpoint_from_settings(settings, |location| location.read(secrets.as_ref()))
    else {
        return fail("Check your AI provider and API key in Settings. Longhand will retry.");
    };
    if !capture.recording_audio(id) {
        return Ok(None);
    }
    let notes = store.lock().map_err(|_| ())?.notes(id).map_err(|_| ())?;
    let (_, work) = state
        .change(app, id, |d| {
            if !d.matches(instance, generation) || !d.due(now) {
                return None;
            }
            if !notes.starts_with(&d.notes) {
                d.rebuild();
            }
            d.next = now + d.interval();
            d.manual = false;
            Some(Work {
                generation,
                cancel: d.cancel.clone(),
                endpoint,
                prompt: inputs.prompt,
                notes,
                rows,
                prior: d.accepted.clone(),
                previous: (!d.accepted.is_empty()).then(|| d.view.markdown.clone()),
                overlap: d.view.overlap_minutes,
            })
        })
        .ok_or(())?;
    Ok(work)
}

impl Draft {
    fn ready(&mut self, now: Instant, rows: &[Row]) -> bool {
        if !self.due(now) {
            return false;
        }
        if rows.is_empty() || (!self.view.behind && !self.manual) {
            self.next = now + self.interval();
            self.manual = false;
            self.view.updating = false;
            return false;
        }
        self.view.updating = true;
        true
    }

    fn allowed(&self, s: &settings::Settings, inputs: &Inputs) -> bool {
        self.disclosed
            && self.view.on
            && !self.paused
            && self.inputs.as_ref() == Some(inputs)
            && self.view.interval_minutes == s.live_summary_refresh_minutes
            && self.view.overlap_minutes == s.live_summary_overlap_minutes
            && self
                .override_on
                .unwrap_or_else(|| s.live_summary_enabled_for_type(inputs.note_type.as_deref()))
    }

    fn configure(&mut self, s: &settings::Settings, inputs: &Inputs, transcribes: bool) {
        let on = self
            .override_on
            .unwrap_or_else(|| s.live_summary_enabled_for_type(inputs.note_type.as_deref()));
        let endpoint = EndpointView::of(s);
        let changed = self.inputs.as_ref() != Some(inputs);
        if changed
            || self.view.on != on
            || self.view.interval_minutes != s.live_summary_refresh_minutes
            || self.view.overlap_minutes != s.live_summary_overlap_minutes
        {
            if self.view.on != on
                || self.view.endpoint != endpoint
                || self.view.interval_minutes != s.live_summary_refresh_minutes
            {
                self.invalidate();
            } else {
                self.cancel_work();
            }
            if changed {
                self.rebuild();
            }
            self.inputs = Some(inputs.clone());
            self.view.on = on;
            self.view.endpoint = endpoint;
            self.view.interval_minutes = s.live_summary_refresh_minutes;
            self.view.overlap_minutes = s.live_summary_overlap_minutes;
        }
        self.view.unavailable = if !transcribes {
            Some("Live Summary needs live transcription.".into())
        } else if self.view.endpoint.is_none() {
            Some("Choose an AI provider and model in Settings.".into())
        } else {
            None
        };
    }
    fn observe(&mut self, rows: &[Row]) {
        if !source::extends(rows, &self.accepted) {
            self.rebuild();
        }
        self.view.behind = self.view.revising || rows != self.accepted.as_ref();
    }

    fn rebuild(&mut self) {
        self.accepted = Arc::default();
        self.view.revising = !self.view.markdown.is_empty();
    }

    fn finish(
        &mut self,
        work: Work,
        result: Result<String, &'static str>,
        rows: &[Row],
    ) -> Result<(), &'static str> {
        if !source::extends(rows, &work.rows) {
            self.rebuild();
            self.manual = true;
            return Ok(());
        }
        self.view.updating = false;
        let markdown = result?;
        self.view.coverage_ms = work.rows.iter().map(|r| r.end).max().unwrap_or_default();
        self.accepted = work.rows.into();
        self.notes = work.notes;
        self.view.markdown = markdown;
        self.view.updated_at_ms = Some(chrono::Utc::now().timestamp_millis());
        self.view.revising = false;
        self.failures = 0;
        self.view.error = None;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::managers::live::{LivePartText, LiveTranscript};

    fn setup() -> (Draft, settings::Settings, Inputs) {
        let mut s = settings::Settings::default();
        s.choose_provider(Some(summarize::Provider::LmStudio));
        s.set_provider_model(summarize::Provider::LmStudio, "model");
        let inputs = Inputs::read(&s, None);
        let mut d = Draft::new("note", 1, 0);
        d.configure(&s, &inputs, true);
        (d, s, inputs)
    }

    #[test]
    fn a_changed_shared_prompt_cancels_only_work_with_different_inputs() {
        let (mut draft, mut settings, previous) = setup();
        settings.live_summary = true;
        draft.configure(&settings, &previous, true);
        draft.disclose(Instant::now());
        let cancel = draft.cancel.clone();
        for id in [
            summarize::prompts::TOPIC_SUMMARY_ID,
            summarize::prompts::PLAY_BY_PLAY_ID,
        ] {
            settings
                .type_prompts
                .insert(id.into(), summarize::prompts::built_in(id).unwrap());
            settings.default_live_prompt_id = Some(id.into());
            let next = Inputs::read(&settings, None);
            draft.configure(&settings, &next, true);
            assert_eq!(cancel.is_cancelled(), id != previous.prompt.id);
            assert_eq!(
                draft.allowed(&settings, &previous),
                id == previous.prompt.id
            );
        }
    }

    #[test]
    fn manual_update_before_speech_does_not_block_the_next_request() {
        let (mut draft, mut s, inputs) = setup();
        s.live_summary = true;
        draft.configure(&s, &inputs, true);
        let now = Instant::now();
        draft.disclose(now);
        draft.request_update();
        assert!(draft.view.updating);
        assert!(!draft.ready(now, &[]));
        assert!(!draft.view.updating);
        assert!(!draft.due(now));
        draft.request_update();
        assert!(draft.ready(now, &rows("Hello")));
    }

    #[test]
    fn inherited_on_waits_for_disclosure_and_inherited_off_blocks_retries() {
        let (mut draft, mut s, inputs) = setup();
        let now = Instant::now();
        assert!(!draft.allowed(&s, &inputs));
        s.live_summary = true;
        draft.configure(&s, &inputs, true);
        assert!(!draft.due(now));
        draft.disclose(now);
        assert!(!draft.due(now));
        assert!(!draft.due(now + Duration::from_secs(299)));
        assert!(draft.due(now + Duration::from_secs(300)));
        assert!(draft.allowed(&s, &inputs));
        s.live_summary = false;
        assert!(!draft.allowed(&s, &inputs));
        draft.override_on = Some(true);
        assert!(draft.allowed(&s, &inputs));
        let different_type = Inputs::read(&s, Some("Client".into()));
        assert!(!draft.allowed(&s, &different_type));
        draft.suspend();
        assert!(!draft.allowed(&s, &inputs));
        assert!(draft.disclosed);
        draft.paused = false;
        assert!(draft.allowed(&s, &inputs));
    }

    fn rows(text: &str) -> Vec<Row> {
        source::snapshot(
            LiveTranscript {
                parts: vec![LivePartText {
                    segment: 0,
                    part: 0,
                    start_ms: 0,
                    end_ms: 1000,
                    offset_ms: 0,
                    text: text.to_owned(),
                    words: vec![],
                }],
                current: None,
                state: None,
                recognition: vec![],
            },
            &[],
            0,
        )
    }

    #[test]
    fn an_in_word_correction_in_flight_rebuilds_without_advancing_coverage() {
        let (mut draft, s, inputs) = setup();
        draft.view.markdown = "Last good draft".into();
        draft.view.updating = true;
        let work = Work {
            generation: draft.view.generation,
            cancel: draft.cancel.clone(),
            endpoint: processing::endpoint_from_settings(s, |_| Ok(None)).unwrap(),
            prompt: inputs.prompt,
            notes: String::new(),
            rows: rows("Budget 10"),
            prior: Arc::default(),
            previous: None,
            overlap: 0,
        };
        draft
            .finish(work, Ok("Stale draft".into()), &rows("Budget 100"))
            .unwrap();
        assert!(draft.view.revising);
        assert!(draft.manual);
        assert!(draft.view.updating);
        assert_eq!(draft.view.coverage_ms, 0);
        assert_eq!(draft.view.markdown, "Last good draft");
        assert!(draft.accepted.is_empty());
    }
}
