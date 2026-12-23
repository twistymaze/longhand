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
use pipeline::summarize::{LiveSummaryError, LiveSummaryInput, SummaryEndpoint, live_summary};
use source::Row;

#[derive(Clone, PartialEq)]
pub(super) struct Inputs {
    note_type: Option<String>,
    prompt: summarize::Prompt,
    provider: Option<(summarize::Provider, settings::ProviderEntry)>,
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
    async fn send(&self) -> Result<String, &'static str> {
        let (earlier, new_speech) = source::split(&self.rows, &self.prior, self.overlap.into());
        let input = LiveSummaryInput {
            previous: self.previous.as_deref(),
            earlier: &earlier,
            new_speech: &new_speech,
            prompt: &self.prompt,
            notes: &self.notes,
        };
        self.cancel
            .run_until_cancelled(live_summary(&self.endpoint, input))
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
                let result = work.send().await;
                finished = Some((work, result));
            }
            Ok(Ok(None)) => {
                finished = None;
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            _ => break,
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
    let note_type = pipeline::type_move::shown_type(&record).0;
    let settings = settings::get_settings(app);
    let mut prompt = settings.live_summary_prompt_for_type(note_type.as_deref());
    prompt.background = settings.background.clone();
    let inputs = Inputs {
        provider: settings
            .active_provider
            .map(|p| (p, settings.providers.get(p).clone())),
        prompt,
        note_type,
    };
    let now = Instant::now();
    let (view, offset) = state
        .change(app, id, |d| {
            if !d.view.recording || d.view.instance != instance {
                return None;
            }
            d.configure(&settings, &inputs, record.live_transcript != Some(false));
            if !active {
                if d.view.updating {
                    d.invalidate();
                }
                d.paused = true;
                return None;
            }
            if d.paused {
                d.manual = true;
                d.paused = false;
            }
            if !d.view.on || !d.disclosed || d.view.unavailable.is_some() {
                return None;
            }
            let replying = finished
                .as_ref()
                .is_some_and(|(work, _)| work.generation == d.view.generation);
            (replying || d.due(now)).then_some(d.offset)
        })
        .ok_or(())?;
    if !view.recording || view.instance != instance {
        return Err(());
    }
    let Some(offset) = offset else {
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
    if finished.is_none() && app.state::<Arc<ProcessingManager>>().summary_active() {
        return Ok(None);
    }
    let live = app.state::<Arc<LiveManager>>();
    let Ok(transcript) = live.transcript(&store, id) else {
        return fail("Longhand couldn’t read the transcript. It will retry.");
    };
    if transcript.state == Some(LiveState::Unavailable) {
        return fail("Live transcription is unavailable for this recording.");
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
            if let Some((work, result)) = finished
                && work.generation == generation
                && let Err(reason) = d.finish(work, result, &rows)
            {
                d.failed(now, reason);
                return false;
            }
            if !source::extends(&rows, &d.accepted) {
                d.rebuild();
            }
            d.view.behind = d.view.revising || rows.as_slice() != d.accepted.as_ref();
            if rows.is_empty() || (!d.view.behind && !d.manual) {
                d.next = now + d.interval();
                d.manual = false;
                return false;
            }
            d.due(now)
        })
        .ok_or(())?;
    if !ready || app.state::<Arc<ProcessingManager>>().summary_active() {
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
    let current = settings::get_settings(app);
    let current_record = store
        .lock()
        .map_err(|_| ())?
        .session(id)
        .map_err(|_| ())?
        .ok_or(())?;
    let mut current_prompt = current.live_summary_prompt_for_type(inputs.note_type.as_deref());
    current_prompt.background = current.background.clone();
    if pipeline::type_move::shown_type(&current_record).0 != inputs.note_type
        || current_record.live_transcript == Some(false)
        || current_prompt != inputs.prompt
        || current
            .active_provider
            .map(|p| (p, current.providers.get(p).clone()))
            != inputs.provider
    {
        return Ok(None);
    }
    let store_notes = store.lock().map_err(|_| ())?.notes(id).map_err(|_| ())?;
    let (_, work) = state
        .change(app, id, |d| {
            if !d.matches(instance, generation) {
                return None;
            }
            d.configure(&current, &inputs, true);
            if !d.due(now) {
                return None;
            }
            if d.notes != store_notes {
                d.rebuild();
            }
            let notes = store_notes;
            d.view.updating = true;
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
            self.invalidate();
            if changed {
                self.rebuild();
            }
            self.manual = self.inputs.is_some() && on && !self.view.on;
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
        self.view.updating = false;
        if !source::extends(rows, &work.rows) {
            self.rebuild();
            self.manual = true;
            return Ok(());
        }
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
