//! The live outline of the note that records (KTD4 of the live outline
//! plan): when an update runs, what it sends, and what the surface shows.
//! `pipeline::outline` makes the request and applies the reply.
//!
//! One thread looks at the open note each second. It reads the live
//! transcript from a saved position, and starts an update when a minute
//! passed and enough new speech exists. One update of a note runs at a time.
//! An update that fails changes nothing: its speech goes with the next one
//! (R16).
//!
//! At Stop, the thread reads the text that is left before the processing
//! stages start ([`OutlineManager::reads_last_speech`]), because they change
//! the live rows. The last update then runs next to them (R18).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use pipeline::outline::{Outline, Request, UpdateError, Updated, Updater};
use pipeline::{EndpointProblem, SummaryEndpoint};
use secrets::SecretStore;
use serde::{Deserialize, Serialize};
use specta::Type;
use summarize::Provider;
use summarize::prompts::UserText;
use tauri::{AppHandle, Manager as _};
use tauri_specta::Event as _;

use crate::managers::capture::CaptureManager;
use crate::managers::live::{LiveManager, LiveRecognitionPhase, LiveTranscript};
use crate::managers::processing::{ProcessingManager, current_endpoint};
use crate::managers::settings;

/// The time from one update to the next while the note records (R15).
const UPDATE_EVERY: Duration = Duration::from_secs(60);
/// The least new speech for an update while the note records, in characters.
const MIN_SPEECH: usize = 400;
/// More speech than this is a backlog: its steps run with no wait (KTD5).
const BACKLOG: usize = 8_000;
/// The time between two reads of the live transcript.
const READ_EVERY: Duration = Duration::from_secs(5);
/// The wait before a new try of the last update, and the number of tries.
const LAST_RETRY: Duration = Duration::from_secs(20);
const LAST_TRIES: u32 = 3;
/// The failed updates in a row before the surface shows a message (R16).
const SHOWN_FAILURES: u32 = 3;
const TICK: Duration = Duration::from_secs(1);

/// The `result_state` key of the outline of a note that records.
const STATE: &str = "live-outline";

/// A position in the live transcript. The text before it was read.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
struct Cursor {
    segment: u32,
    part: u32,
    /// Characters of the part.
    chars: usize,
    /// The note sample after the last native row.
    sample: u64,
}

/// What the store keeps while the note records, so that a restart does not
/// lose the outline.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Saved {
    on: bool,
    outline: Outline,
    /// `None` after Stop: the processing stages change the live rows, so an
    /// old position has no meaning in them.
    cursor: Option<Cursor>,
    /// The speech that was read and is not in the outline.
    waiting: String,
}

/// The final text of `live` after `from`, and the position after it. A note
/// has saved and open parts, or the native rows of the NeMo route. The live
/// view has the same rule.
fn new_speech(live: &LiveTranscript, from: Cursor) -> (String, Cursor) {
    let mut parts: Vec<(u32, u32, &str)> = live
        .parts
        .iter()
        .map(|p| (p.segment, p.part, p.text.as_str()))
        .collect();
    if let Some(open) = &live.current
        && !parts
            .iter()
            .any(|p| (p.0, p.1) == (open.segment, open.part))
    {
        parts.push((open.segment, open.part, &open.committed));
    }
    if parts.iter().any(|p| !p.2.trim().is_empty()) {
        parts.sort_by_key(|p| (p.0, p.1));
        let mut at = from;
        let mut lines = Vec::new();
        for (segment, part, text) in parts {
            if (segment, part) < (from.segment, from.part) {
                continue;
            }
            let read = if (segment, part) == (from.segment, from.part) {
                from.chars
            } else {
                0
            };
            let new: String = text.chars().skip(read).collect();
            if !new.trim().is_empty() {
                lines.push(new.trim().to_string());
            }
            at = Cursor {
                segment,
                part,
                chars: text.chars().count().max(read),
                ..at
            };
        }
        return (lines.join("\n"), at);
    }
    let mut rows: Vec<_> = live
        .recognition
        .iter()
        .filter(|event| event.phase == LiveRecognitionPhase::Patch)
        .flat_map(|event| &event.rows)
        .filter(|row| row.text_final && row.start_sample >= from.sample)
        .filter_map(|row| Some((row, row.text.as_deref()?.trim())))
        .filter(|(_, text)| !text.is_empty())
        .collect();
    rows.sort_by_key(|(row, _)| (row.start_sample, row.end_sample));
    let mut speech = String::new();
    let mut at = from;
    let mut speaker = None;
    for (row, text) in rows {
        if !speech.is_empty() {
            // A new line where the speaker changes. The labels are not
            // reliable, so they do not go with the text.
            speech.push(if speaker == Some(&row.speaker) {
                ' '
            } else {
                '\n'
            });
        }
        speaker = Some(&row.speaker);
        speech.push_str(text);
        at.sample = at.sample.max(row.end_sample);
    }
    (speech, at)
}

/// The outline of one note, from its start until its last update is saved.
struct Note {
    id: String,
    saved: Saved,
    /// False after the last speech was read.
    recording: bool,
    /// An update runs.
    running: bool,
    read_at: Option<Instant>,
    updated_at: Option<Instant>,
    failures: u32,
    error: Option<String>,
    /// The outline has a change that `outline.md` does not have.
    unwritten: bool,
}

impl Note {
    fn new(id: &str, saved: Saved) -> Self {
        Self {
            id: id.to_string(),
            saved,
            recording: true,
            running: false,
            read_at: None,
            updated_at: None,
            failures: 0,
            error: None,
            unwritten: false,
        }
    }

    /// Whether to read the live transcript now. A read during an update
    /// would change the text that the update sent.
    fn reads(&self, now: Instant) -> bool {
        self.recording
            && self.saved.on
            && !self.running
            && self.waited(self.updated_at, now, UPDATE_EVERY)
            && self.waited(self.read_at, now, READ_EVERY)
    }

    fn waited(&self, since: Option<Instant>, now: Instant, wait: Duration) -> bool {
        since.is_none_or(|since| now.saturating_duration_since(since) >= wait)
    }

    fn take(&mut self, live: &LiveTranscript, now: Instant) {
        let (speech, cursor) = new_speech(live, self.saved.cursor.unwrap_or_default());
        if !speech.is_empty() {
            if !self.saved.waiting.is_empty() {
                self.saved.waiting.push('\n');
            }
            self.saved.waiting.push_str(&speech);
        }
        self.saved.cursor = Some(cursor);
        self.read_at = Some(now);
    }

    /// Whether an update runs now (R15, R18, KTD5).
    fn due(&self, now: Instant) -> bool {
        if !self.saved.on || self.running || self.saved.waiting.trim().is_empty() {
            return false;
        }
        if !self.recording {
            return self.failures == 0 || self.waited(self.updated_at, now, LAST_RETRY);
        }
        let backlog = self.failures == 0 && self.saved.waiting.len() > BACKLOG;
        backlog
            || (self.saved.waiting.chars().count() >= MIN_SPEECH
                && self.waited(self.updated_at, now, UPDATE_EVERY))
    }

    /// Apply the result of the update that ran. The result of an update that
    /// the user turned off is dropped, and its speech waits (R12).
    fn finish_update(&mut self, result: Result<Updated, String>, now: Instant) {
        self.updated_at = Some(now);
        if !self.saved.on {
            return;
        }
        match result {
            Ok(updated) => {
                self.saved.outline = updated.outline;
                self.saved.waiting.drain(..updated.used);
                self.failures = 0;
                self.error = None;
                self.unwritten = true;
            }
            Err(error) => {
                self.failures += 1;
                self.error = Some(error);
            }
        }
        if !self.recording && self.failures >= LAST_TRIES {
            self.saved.waiting.clear();
        }
    }

    /// The last speech was read: no more comes from the live transcript.
    fn stop(&mut self) {
        self.recording = false;
        self.saved.cursor = None;
        self.failures = 0;
        if !self.saved.on {
            self.saved.waiting.clear();
        }
    }

    /// Nothing is left to do after Stop.
    fn done(&self) -> bool {
        !self.recording && !self.running && !self.unwritten && self.saved.waiting.trim().is_empty()
    }
}

/// The outline of a note as the surface shows it.
#[derive(Serialize, Clone, Debug, Type, PartialEq, Eq)]
pub struct OutlineView {
    pub topics: Vec<OutlineTopic>,
    /// The bullet that the newest speech is about, while the note records.
    pub current: Option<u32>,
    /// `None` when the note does not record.
    pub live: Option<OutlineLive>,
}

/// The controls and the state of the outline while the note records.
#[derive(Serialize, Clone, Debug, Type, PartialEq, Eq)]
pub struct OutlineLive {
    pub on: bool,
    /// Why the outline cannot run, as UI text (R14).
    pub unavailable: Option<String>,
    /// The provider that receives the text (R17).
    pub provider: Option<Provider>,
    /// Earlier speech is not in the outline yet (KTD5).
    pub catching_up: bool,
    /// The updates continue to fail (R16).
    pub error: Option<String>,
}

#[derive(Serialize, Clone, Debug, Type, PartialEq, Eq)]
pub struct OutlineTopic {
    pub id: u32,
    pub title: String,
    pub bullets: Vec<OutlineBullet>,
}

#[derive(Serialize, Clone, Debug, Type, PartialEq, Eq)]
pub struct OutlineBullet {
    pub id: u32,
    pub text: String,
    /// The paragraphs of the detail.
    pub detail: Vec<String>,
}

fn topics(outline: &Outline) -> Vec<OutlineTopic> {
    outline
        .topics
        .iter()
        .map(|topic| OutlineTopic {
            id: topic.id,
            title: topic.title.clone(),
            bullets: topic
                .bullets
                .iter()
                .map(|bullet| OutlineBullet {
                    id: bullet.id,
                    text: bullet.text.clone(),
                    detail: bullet
                        .detail
                        .split("\n\n")
                        .filter(|p| !p.is_empty())
                        .map(str::to_string)
                        .collect(),
                })
                .collect(),
        })
        .collect()
}

/// The outline of a note changed, or its live state.
#[derive(Serialize, Clone, Type, tauri_specta::Event)]
pub struct OutlineChanged {
    pub note_id: String,
    pub view: OutlineView,
}

pub struct OutlineManager {
    app: AppHandle,
    capture: Arc<CaptureManager>,
    live: Arc<LiveManager>,
    secrets: Arc<SecretStore>,
    notes: Mutex<Vec<Note>>,
}

impl OutlineManager {
    pub fn new(
        app: &AppHandle,
        capture: &Arc<CaptureManager>,
        live: &Arc<LiveManager>,
        secrets: Arc<SecretStore>,
    ) -> Self {
        Self {
            app: app.clone(),
            capture: Arc::clone(capture),
            live: Arc::clone(live),
            secrets,
            notes: Mutex::default(),
        }
    }

    fn notes(&self) -> MutexGuard<'_, Vec<Note>> {
        self.notes.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn start(self: &Arc<Self>) {
        let manager = Arc::clone(self);
        let spawned = std::thread::Builder::new()
            .name("live-outline".into())
            .spawn(move || {
                loop {
                    std::thread::sleep(TICK);
                    manager.tick(Instant::now());
                }
            });
        if let Err(e) = spawned {
            log::error!("could not start the live outline: {e}");
        }
    }

    /// True from Stop until the last speech was read. The processing stages
    /// wait for it.
    pub fn reads_last_speech(&self) -> bool {
        self.notes().iter().any(|n| n.recording)
    }

    fn tick(self: &Arc<Self>, now: Instant) {
        let open = self.capture.open_id();
        if let Some(id) = &open
            && !self
                .notes()
                .iter()
                .any(|n| n.id == *id && (n.recording || n.running))
        {
            let saved = self.saved_at_start(id);
            let mut notes = self.notes();
            // A note that is resumed during its last update starts after
            // that update, from what the store has.
            notes.retain(|n| n.id != *id);
            notes.push(Note::new(id, saved));
            drop(notes);
            self.emit(id);
        }
        let ids: Vec<(String, bool)> = self
            .notes()
            .iter()
            .map(|n| (n.id.clone(), n.recording))
            .collect();
        for (id, recording) in ids {
            if recording && open.as_ref() != Some(&id) {
                // The live worker saves its last part after Stop.
                if open.is_none() && self.live.busy() {
                    continue;
                }
                self.stop(&id, now);
            } else if self.with(&id, |n| n.reads(now)) == Some(true) {
                self.read(&id, now);
            }
            if self.with(&id, |n| n.due(now)) == Some(true) && self.may_send(&id) {
                self.update(&id);
            }
            if self.with(&id, |n| n.unwritten && !n.running) == Some(true) {
                self.write(&id);
            }
        }
        self.notes().retain(|n| !n.done());
    }

    fn with<T>(&self, id: &str, f: impl FnOnce(&mut Note) -> T) -> Option<T> {
        self.notes().iter_mut().find(|n| n.id == id).map(f)
    }

    /// The state of a note that starts to record: what the store has, else
    /// the outline of its folder (R29). An outline that starts in a resumed
    /// note gets the saved transcript first (R13).
    fn saved_at_start(&self, id: &str) -> Saved {
        let store = self.capture.shared_store();
        let (stored, record) = {
            let store = pipeline::lock(&store);
            let stored = store.result_state(id, STATE).unwrap_or_else(|e| {
                log::warn!("could not read the live outline of {id}: {e}");
                None
            });
            (stored, store.session(id).ok().flatten())
        };
        let stored: Option<Saved> = stored.and_then(|v| serde_json::from_value(v).ok());
        if let Some(saved) = &stored
            && saved.cursor.is_some()
        {
            return saved.clone();
        }
        let note_type = record
            .as_ref()
            .and_then(|r| pipeline::type_move::shown_type(r).0);
        let home = record.and_then(|r| r.home_path).map(PathBuf::from);
        let mut saved = stored.unwrap_or_default();
        // A note that has an outline keeps the choice of the user.
        if saved.outline.is_empty() {
            saved.on = settings::get_settings(&self.app)
                .outline
                .on_for_type(note_type.as_deref());
        }
        if saved.outline.is_empty()
            && let Some(home) = &home
        {
            match pipeline::outline::read(home) {
                Ok(outline) => saved.outline = outline.unwrap_or_default(),
                Err(e) => log::warn!("could not read the outline of {id}: {e}"),
            }
        }
        let earlier = home.as_deref().map(transcript_text).unwrap_or_default();
        if saved.outline.is_empty() && earlier.is_empty() {
            return saved;
        }
        // The rows of the earlier recording are in the outline or in the
        // saved transcript.
        if saved.outline.is_empty() {
            saved.waiting = earlier;
        }
        saved.cursor = Some(match self.live.transcript(&store, id) {
            Ok(live) => new_speech(&live, Cursor::default()).1,
            Err(_) => Cursor::default(),
        });
        saved
    }

    fn read(&self, id: &str, now: Instant) {
        match self.live.transcript(&self.capture.shared_store(), id) {
            Ok(live) => {
                self.with(id, |n| n.take(&live, now));
            }
            Err(e) => log::warn!("could not read the live transcript of {id} for its outline: {e}"),
        }
    }

    fn stop(&self, id: &str, now: Instant) {
        // A running update used the start of the waiting text. The rest goes
        // after it.
        if self.with(id, |n| n.saved.on) == Some(true) {
            self.read(id, now);
        }
        let available = self.available(id);
        self.with(id, |n| {
            n.stop();
            if !available {
                n.saved.waiting.clear();
            }
        });
        self.store_state(id);
        self.emit(id);
        if let Some(processing) = self.app.try_state::<Arc<ProcessingManager>>() {
            processing.wake();
        }
    }

    /// Whether the note can have an outline (R14).
    fn available(&self, id: &str) -> bool {
        let store = self.capture.shared_store();
        let live_transcript = pipeline::lock(&store)
            .session(id)
            .ok()
            .flatten()
            .is_some_and(|r| r.live_transcript == Some(true));
        let provider = settings::get_settings(&self.app).provider_configured();
        unavailable(live_transcript, provider).is_none()
    }

    /// Whether an update can go to the provider now. A provider on this
    /// computer shares the machine with the summary and with the live
    /// transcript, so an update waits for them (KTD6).
    fn may_send(&self, id: &str) -> bool {
        let local = settings::get_settings(&self.app)
            .active_provider
            .is_some_and(Provider::is_local);
        self.available(id)
            && !(local
                && (self.live.behind()
                    || self
                        .app
                        .try_state::<Arc<ProcessingManager>>()
                        .is_some_and(|p| p.summary_active())))
    }

    fn update(self: &Arc<Self>, id: &str) {
        let Some((outline, speech)) = self.with(id, |n| {
            n.running = true;
            (n.saved.outline.clone(), n.saved.waiting.clone())
        }) else {
            return;
        };
        let (manager, id) = (Arc::clone(self), id.to_string());
        tauri::async_runtime::spawn(async move {
            let result = manager.request(&id, &outline, &speech).await;
            match &result {
                Ok(updated) => log::info!(
                    "updated the outline of {id}: {} characters of speech, {} input and {} output tokens",
                    updated.used,
                    updated.completion.usage.input_tokens.unwrap_or(0),
                    updated.completion.usage.output_tokens.unwrap_or(0),
                ),
                Err(e) => log::warn!("the outline of {id} was not updated: {e}"),
            }
            manager.with(&id, |n| n.finish_update(result, Instant::now()));
            let task = Arc::clone(&manager);
            let written = tauri::async_runtime::spawn_blocking(move || {
                task.store_state(&id);
                task.with(&id, |n| n.running = false);
                task.emit(&id);
            })
            .await;
            if let Err(e) = written {
                log::error!("the state of the outline was not saved: {e}");
            }
        });
    }

    async fn request(
        self: &Arc<Self>,
        id: &str,
        outline: &Outline,
        speech: &str,
    ) -> Result<Updated, String> {
        let (manager, note) = (Arc::clone(self), id.to_string());
        // The key store and the job store can wait.
        let (endpoint, details) = tauri::async_runtime::spawn_blocking(move || {
            let endpoint: Result<SummaryEndpoint, EndpointProblem> =
                current_endpoint(&manager.app, &manager.secrets);
            let details = pipeline::summarize::note_details(&manager.capture.shared_store(), &note);
            (endpoint, details)
        })
        .await
        .map_err(|e| e.to_string())?;
        let endpoint = endpoint.map_err(|problem| match problem {
            EndpointProblem::Unconfigured(why) | EndpointProblem::Locked(why) => why,
        })?;
        let details = details.map_err(|e| e.to_string())?;
        // Read for each update, so a change of the type changes the prompt
        // (KTD10).
        let prompt = settings::get_settings(&self.app)
            .outline
            .prompt_for_type(details.note_type.as_deref());
        let background = settings::get_background(&self.app);
        let updater = Updater::connect(&endpoint, id)
            .await
            .map_err(|e| e.to_string())?;
        let request = Request {
            note_id: id,
            prompt: &prompt,
            user: UserText {
                background: &background,
                details: &details,
            },
        };
        updater
            .update(outline, speech, request)
            .await
            .map_err(|e: UpdateError| e.to_string())
    }

    fn store_state(&self, id: &str) {
        let Some(saved) = self.with(id, |n| n.saved.clone()) else {
            return;
        };
        let store = self.capture.shared_store();
        let result = serde_json::to_value(&saved)
            .map_err(|e| e.to_string())
            .and_then(|value| {
                pipeline::lock(&store)
                    .set_result_state(id, STATE, &value)
                    .map_err(|e| e.to_string())
            });
        if let Err(e) = result {
            log::warn!("could not save the live outline of {id}: {e}");
        }
    }

    /// Write `outline.md`. A note with no folder yet keeps the change for a
    /// later tick (R19).
    fn write(&self, id: &str) {
        let store = self.capture.shared_store();
        // A folder rename and a first Save also take this guard.
        let _guard = pipeline::early_home::guard(id);
        let record = pipeline::lock(&store).session(id);
        let Ok(Some(record)) = record else {
            // The note was deleted.
            self.notes().retain(|n| n.id != id || n.recording);
            return;
        };
        let Some(home) = record.home_path.map(PathBuf::from).filter(|h| h.is_dir()) else {
            return;
        };
        let Some(outline) = self.with(id, |n| n.saved.outline.clone()) else {
            return;
        };
        match pipeline::outline::write(&home, &outline) {
            Ok(()) => {
                self.with(id, |n| {
                    if n.saved.outline == outline {
                        n.unwritten = false;
                    }
                });
            }
            Err(e) => log::warn!("could not write the outline of {id}: {e}"),
        }
    }

    pub fn set_on(&self, id: &str, on: bool) -> Result<OutlineView, String> {
        let changed = self.with(id, |n| {
            if !n.recording {
                return false;
            }
            n.saved.on = on;
            n.failures = 0;
            n.error = None;
            // The first update after "on" does not wait for the minute.
            n.updated_at = None;
            true
        });
        if changed != Some(true) {
            return Err("This note is not recording.".into());
        }
        self.store_state(id);
        self.emit(id);
        self.view(id)
    }

    fn emit(&self, id: &str) {
        match self.view(id) {
            Ok(view) => {
                let _ = OutlineChanged {
                    note_id: id.to_string(),
                    view,
                }
                .emit(&self.app);
            }
            Err(e) => log::warn!("could not show the outline of {id}: {e}"),
        }
    }

    pub fn view(&self, id: &str) -> Result<OutlineView, String> {
        let store = self.capture.shared_store();
        let record = pipeline::lock(&store)
            .session(id)
            .map_err(|e| e.to_string())?;
        let live_transcript = record
            .as_ref()
            .is_some_and(|r| r.live_transcript == Some(true));
        let settings = settings::get_settings(&self.app);
        let view = self.with(id, |n| OutlineView {
            topics: topics(&n.saved.outline),
            current: n.saved.outline.current.filter(|_| n.recording),
            live: n.recording.then(|| OutlineLive {
                on: n.saved.on,
                unavailable: unavailable(live_transcript, settings.provider_configured()),
                provider: settings.active_provider,
                catching_up: n.saved.on && n.saved.waiting.len() > BACKLOG,
                error: n.error.clone().filter(|_| n.failures >= SHOWN_FAILURES),
            }),
        });
        if let Some(view) = view {
            return Ok(view);
        }
        let saved = match record.and_then(|r| r.home_path) {
            Some(home) => pipeline::outline::read(Path::new(&home))?,
            None => None,
        };
        Ok(OutlineView {
            topics: saved.as_ref().map(topics).unwrap_or_default(),
            current: None,
            live: None,
        })
    }
}

fn unavailable(live_transcript: bool, provider: bool) -> Option<String> {
    if !live_transcript {
        return Some("The outline needs a live transcript. This note is transcribed after you stop recording.".into());
    }
    (!provider).then(|| "Set up an AI provider in Settings to use the outline.".into())
}

/// The saved transcript of the note in `home`, for an outline that starts
/// after it. Empty when the note has none.
fn transcript_text(home: &Path) -> String {
    use library::scan::{READ_TIMEOUT, Read, read_timed};
    match read_timed(home.join(pipeline::join::TRANSCRIPT_FILE), READ_TIMEOUT) {
        Read::Bytes(bytes) => pipeline::summarize::lines_of(&String::from_utf8_lossy(&bytes))
            .iter()
            .map(summarize::chunk::render_line)
            .collect::<Vec<_>>()
            .join("\n"),
        Read::Missing | Read::Failed(_) => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::managers::live::{
        LiveCurrent, LivePartText, LiveRecognitionEvent, LiveRecognitionRow, LiveState,
    };
    use summarize::client::Completion;

    fn live(parts: &[(u32, u32, &str)], open: Option<(u32, u32, &str)>) -> LiveTranscript {
        LiveTranscript {
            recognition: vec![],
            parts: parts
                .iter()
                .map(|(segment, part, text)| LivePartText {
                    segment: *segment,
                    part: *part,
                    offset_ms: 0,
                    start_ms: 0,
                    end_ms: 0,
                    text: text.to_string(),
                    words: vec![],
                })
                .collect(),
            current: open.map(|(segment, part, text)| LiveCurrent {
                segment,
                part,
                offset_ms: 0,
                committed: text.into(),
                tentative: "maybe".into(),
                words: vec![],
            }),
            state: Some(LiveState::Running),
        }
    }

    fn row(start: u64, text: &str, speaker: &str, text_final: bool) -> LiveRecognitionRow {
        LiveRecognitionRow {
            start_sample: start,
            end_sample: start + 10,
            text: Some(text.into()),
            speaker: Some(speaker.into()),
            text_final,
            speaker_final: true,
        }
    }

    fn completion() -> Completion {
        Completion {
            text: String::new(),
            finish_reason: None,
            usage: Default::default(),
            cost: None,
        }
    }

    fn ok(used: usize) -> Result<Updated, String> {
        let reply = r#"{"topics": [{"title": "Plan", "bullets": [{"text": "Go."}]}]}"#;
        Ok(Updated {
            outline: Outline::default().merge(reply).unwrap(),
            used,
            completion: completion(),
        })
    }

    fn on() -> Note {
        let saved = Saved {
            on: true,
            ..Saved::default()
        };
        Note::new("a", saved)
    }

    fn after(start: Instant, seconds: u64) -> Instant {
        start + Duration::from_secs(seconds)
    }

    #[test]
    fn each_word_of_the_live_parts_is_read_one_time() {
        let first = live(&[(0, 0, "One two.")], Some((0, 1, "Three")));
        let (speech, at) = new_speech(&first, Cursor::default());
        assert_eq!(speech, "One two.\nThree");
        assert_eq!(new_speech(&first, at).0, "");
        // The open part was saved with more words, and a segment started.
        let next = live(
            &[(0, 0, "One two."), (0, 1, "Three four.")],
            Some((1, 0, "Five")),
        );
        assert_eq!(new_speech(&next, at).0, "four.\nFive");
    }

    #[test]
    fn native_rows_are_read_when_their_text_is_final() {
        let mut transcript = live(&[], None);
        let event = |rows| LiveRecognitionEvent {
            note_id: "a".into(),
            phase: LiveRecognitionPhase::Patch,
            key: "k".into(),
            generation: "g".into(),
            epoch: 0,
            revision: 0,
            rows,
        };
        transcript.recognition = vec![event(vec![
            row(20, "there.", "1", true),
            row(0, "Hello", "1", true),
            row(40, "Hi.", "2", true),
            row(60, "Not yet", "2", false),
        ])];
        let (speech, at) = new_speech(&transcript, Cursor::default());
        assert_eq!(speech, "Hello there.\nHi.");
        transcript.recognition = vec![event(vec![row(60, "Now.", "2", true)])];
        assert_eq!(new_speech(&transcript, at).0, "Now.");
    }

    #[test]
    fn an_update_needs_a_minute_and_enough_speech() {
        let start = Instant::now();
        let mut note = on();
        note.take(&live(&[(0, 0, "Short.")], None), start);
        assert!(!note.due(start));
        note.take(&live(&[(0, 0, &"word ".repeat(100))], None), start);
        assert!(note.due(start));
        note.running = true;
        assert!(!note.due(start));
        assert!(!note.reads(after(start, 90)));
        let used = note.saved.waiting.len();
        note.finish_update(ok(used), start);
        note.running = false;
        assert!(!note.reads(after(start, 59)));
        assert!(note.reads(after(start, 60)));
        // Silence: there is no new speech.
        assert!(!note.due(after(start, 600)));
    }

    #[test]
    fn a_failed_update_keeps_its_speech_and_shows_no_message_at_first() {
        let start = Instant::now();
        let mut note = on();
        note.take(&live(&[(0, 0, &"word ".repeat(100))], None), start);
        let speech = note.saved.waiting.clone();
        note.finish_update(Err("no reply".into()), start);
        assert_eq!(note.saved.waiting, speech);
        assert!(note.failures < SHOWN_FAILURES);
        assert!(!note.due(after(start, 59)));
        assert!(note.due(after(start, 60)));
        note.finish_update(ok(speech.len()), after(start, 61));
        assert_eq!((note.failures, note.error.as_deref()), (0, None));
        assert!(note.saved.waiting.is_empty());
    }

    #[test]
    fn a_backlog_runs_its_steps_with_no_wait() {
        let start = Instant::now();
        let mut note = on();
        note.saved.waiting = "word ".repeat(5_000);
        note.finish_update(ok(10_000), start);
        assert!(note.due(start));
        note.finish_update(ok(10_000), start);
        assert!(!note.due(start));
        assert!(note.due(after(start, 60)));
    }

    #[test]
    fn off_keeps_the_outline_and_drops_the_update_that_runs() {
        let start = Instant::now();
        let mut note = on();
        note.saved.waiting = "First.".into();
        note.finish_update(ok(6), start);
        let outline = note.saved.outline.clone();
        note.saved.waiting = "word ".repeat(100);
        note.saved.on = false;
        note.finish_update(ok(100), start);
        assert_eq!(note.saved.outline, outline);
        assert!(!note.reads(after(start, 600)));
        assert!(!note.due(after(start, 600)));
        note.stop();
        note.unwritten = false;
        assert!(note.done());
        assert_eq!(note.saved.outline, outline);
    }

    #[test]
    fn stop_sends_the_last_speech_at_once_and_gives_up_after_some_tries() {
        let start = Instant::now();
        let mut note = on();
        note.updated_at = Some(start);
        note.take(&live(&[(0, 0, "Bye.")], None), start);
        assert!(!note.due(start));
        note.stop();
        assert!(note.due(start));
        for i in 0..LAST_TRIES {
            assert!(!note.done());
            note.finish_update(Err("no reply".into()), after(start, u64::from(i) * 20));
        }
        assert!(note.done());
    }

    #[test]
    fn the_reason_names_the_live_transcript_before_the_provider() {
        assert!(
            unavailable(false, false)
                .unwrap()
                .contains("live transcript")
        );
        assert!(unavailable(true, false).unwrap().contains("AI provider"));
        assert_eq!(unavailable(true, true), None);
    }
}
