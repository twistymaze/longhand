//! The live outline of the note that records (KTD4 of the live outline
//! plan): when an update runs, what it sends, and what the surface shows.
//! `pipeline::outline` makes the request and applies the reply.
//!
//! One thread looks at the open note each second. It reads the live
//! transcript from a saved position, and starts an update when a minute
//! passed and enough new speech exists. One update of a note runs at a time.
//! An update that fails changes nothing: its speech goes with the next one
//! (R16). Each 15 minutes of recording, and after the last update, a tidy-up
//! gives the whole outline better topics.
//!
//! The state of each outline is in the store, so a quit does not lose it.
//! At Stop, the thread reads the speech that is left before the processing
//! stages start ([`OutlineManager::reads_last_speech`]), because they change
//! the live rows. The last update then runs next to them (R18), and the
//! outline goes to `outline.md`. Only then does the store forget it.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use asr::SAMPLES_PER_MS;
use pipeline::outline::{
    CONTEXT_BYTES, Outline, OutlineFile, Request, UpdateError, Updated, Updater, tail,
};
use pipeline::{EndpointProblem, SummaryEndpoint};
use secrets::SecretStore;
use serde::{Deserialize, Serialize};
use session_core::jobs::LIVE_OUTLINE_STATE as STATE;
use specta::Type;
use summarize::prompts::UserText;
use summarize::{Provider, SummarizeError};
use tauri::{AppHandle, Manager as _};
use tauri_specta::Event as _;

use crate::commands::session::EndpointView;
use crate::managers::capture::CaptureManager;
use crate::managers::live::{LiveManager, LiveRecognitionPhase, LiveTranscript};
use crate::managers::processing::{ProcessingManager, current_endpoint};
use crate::managers::settings;

/// The time from one update to the next while the note records (R15).
const UPDATE_EVERY: Duration = Duration::from_secs(60);
/// The least new speech for an update while the note records.
const MIN_SPEECH_CHARS: usize = 400;
/// More speech than this is a backlog: its steps run with no wait (KTD5).
const BACKLOG_BYTES: usize = 8_000;
/// The recording time from one tidy-up to the next.
const TIDY_EVERY_MS: u64 = 15 * 60_000;
/// The time between two reads of the live transcript.
const READ_EVERY: Duration = Duration::from_secs(5);
/// The waits before each new try of the last update after Stop.
const LAST_WAITS: [Duration; 3] = [
    Duration::from_secs(20),
    Duration::from_secs(60),
    Duration::from_secs(180),
];
/// The wait before a new try of a provider or a storage folder that is not
/// available.
const UNAVAILABLE_WAIT: Duration = Duration::from_secs(30);
/// The failed updates in a row before the surface shows a message (R16).
const SHOWN_FAILURES: u32 = 3;
/// The ticks in which the last speech can fail to read after Stop.
const STOP_TRIES: u32 = 60;
/// A summary can take much longer, but the updates of a note wait for each
/// other. A slow local model must have the time for a tidy-up.
const REQUEST_LIMIT: Duration = Duration::from_secs(5 * 60);
const TICK: Duration = Duration::from_secs(1);

/// A position in the live transcript. The text before it was read.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Cursor {
    segment: u32,
    part: u32,
    /// Characters of the part.
    chars: usize,
    /// The note sample after the last native row.
    sample: u64,
}

/// What the store keeps for a note from its start until its outline is in
/// `outline.md`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Saved {
    on: bool,
    /// The user used the control on the note, so the switch of the note
    /// type does not apply any more (R23).
    #[serde(default)]
    user_set: bool,
    outline: Outline,
    /// `None` after Stop: the processing stages change the live rows, so an
    /// old position has no meaning in them.
    cursor: Option<Cursor>,
    /// The speech that was read and is not in the outline.
    waiting: String,
    /// The speech that the outline has, last part only: the context of the
    /// next update.
    #[serde(default)]
    earlier: String,
    /// The note time, in milliseconds, at the end of the speech that was
    /// read, and up to which the outline has the speech.
    #[serde(default)]
    heard_ms: u64,
    #[serde(default)]
    covers_ms: u64,
    #[serde(default)]
    tidied_ms: u64,
    /// The last update after Stop did not succeed.
    #[serde(default)]
    end_missing: bool,
    /// The text of a person before the first topic of `outline.md`.
    #[serde(default)]
    preamble: String,
    /// The outline has a change that `outline.md` does not have.
    #[serde(default)]
    unwritten: bool,
    /// The fingerprint of the `outline.md` that this computer last read or
    /// wrote. A file with another fingerprint is from another computer.
    #[serde(default)]
    file: Option<String>,
    /// `outline.md` could not be read at the start of the recording, so the
    /// outline waits for it, and no write replaces it.
    #[serde(default)]
    unread_file: bool,
    /// `transcript.md` could not be read at the start of the recording, so
    /// the outline waits for the earlier speech.
    #[serde(default)]
    unread_transcript: bool,
    /// The note time of the first live speech of the recording.
    #[serde(default)]
    live_start_ms: Option<u64>,
    /// The fingerprint of the file that a write started. A write can fail
    /// after the file is in place, so that file is also from this computer.
    #[serde(default)]
    writing: Option<String>,
}

impl Saved {
    /// The state from `outline.md` of an earlier recording (R29).
    fn load(&mut self, (file, fingerprint): (pipeline::outline::OutlineFile, String)) {
        self.file = Some(fingerprint);
        self.outline = file.outline;
        self.covers_ms = file.covers_ms;
        self.tidied_ms = file.covers_ms;
        self.heard_ms = self.heard_ms.max(file.covers_ms);
        self.on = file.on;
        self.user_set = file.user_set;
        self.end_missing = file.end_missing;
        self.preamble = file.preamble;
    }

    /// The note recorded when the app quit: its position in the live rows is
    /// still right, and its last speech is in them.
    fn was_recording(&self) -> bool {
        self.cursor.is_some()
    }
}

/// The final speech of `live` after `from`, the position after it, and the
/// note time at its end. A note has saved and open parts, or the native rows
/// of the NeMo route. The live view has the same rule. `after_ms` leaves out
/// the speech that ends before that note time.
fn new_speech(live: &LiveTranscript, from: Cursor, after_ms: u64) -> (String, Cursor, u64) {
    let mut parts: Vec<(u32, u32, &str, u64)> = live
        .parts
        .iter()
        .map(|p| (p.segment, p.part, p.text.as_str(), p.offset_ms + p.end_ms))
        .collect();
    if let Some(open) = &live.current
        && !parts
            .iter()
            .any(|p| (p.0, p.1) == (open.segment, open.part))
    {
        let end = open.words.last().map_or(0, |w| w.end_ms);
        parts.push((
            open.segment,
            open.part,
            &open.committed,
            open.offset_ms + end,
        ));
    }
    let mut heard = 0;
    if parts.iter().any(|p| !p.2.trim().is_empty()) {
        parts.sort_by_key(|p| (p.0, p.1));
        let mut at = from;
        let mut lines = Vec::new();
        for (segment, part, text, end_ms) in parts {
            heard = heard.max(end_ms);
            if (segment, part) < (from.segment, from.part) {
                continue;
            }
            let read = if (segment, part) == (from.segment, from.part) {
                from.chars
            } else {
                0
            };
            let new: String = text.chars().skip(read).collect();
            if !new.trim().is_empty() && (after_ms == 0 || end_ms > after_ms) {
                lines.push(new.trim().to_string());
            }
            at = Cursor {
                segment,
                part,
                chars: text.chars().count().max(read),
                ..at
            };
        }
        return (lines.join("\n"), at, heard);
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
        at.sample = at.sample.max(row.end_sample);
        heard = heard.max(row.end_sample / SAMPLES_PER_MS);
        if after_ms > 0 && row.end_sample / SAMPLES_PER_MS <= after_ms {
            continue;
        }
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
    }
    (speech, at, heard)
}

/// The note time of the first live speech, in milliseconds. The speech
/// before it is in the saved transcript.
fn live_start_ms(live: &LiveTranscript) -> Option<u64> {
    let parts = live.parts.iter().map(|p| p.offset_ms + p.start_ms);
    let open = live.current.iter().map(|o| o.offset_ms);
    let rows = live
        .recognition
        .iter()
        .flat_map(|e| &e.rows)
        .map(|r| r.start_sample / SAMPLES_PER_MS);
    parts.chain(open).chain(rows).min()
}

/// The text of the saved transcript in `home` from `from_ms` to `to_ms`, and
/// the note time after its last turn.
///
/// With `cut`, the outline stopped at `from_ms` in the middle of the speech:
/// the turn that started before it can continue after it, so it goes in
/// again.
fn transcript_text(
    home: &Path,
    from_ms: u64,
    to_ms: Option<u64>,
    cut: bool,
) -> Result<(String, u64), String> {
    use library::scan::{Read, read_outline_source};
    use summarize::chunk::Line;
    let bytes = match read_outline_source(home, pipeline::join::TRANSCRIPT_FILE) {
        Read::Bytes(bytes) => bytes,
        Read::Missing => return Ok((String::new(), 0)),
        Read::Failed(why) => return Err(why.to_string()),
    };
    let text = String::from_utf8_lossy(&bytes);
    let turns: Vec<_> = pipeline::summarize::lines_of(&text)
        .into_iter()
        .filter(|line| matches!(line, Line::Turn(_)))
        .collect();
    let before = turns
        .iter()
        .filter(|line| matches!(line, Line::Turn(t) if t.position_ms < from_ms))
        .count();
    let first = before.saturating_sub(usize::from(cut));
    let (mut lines, mut end) = (Vec::new(), 0);
    for line in turns.into_iter().skip(first) {
        if let Line::Turn(turn) = &line
            && to_ms.is_none_or(|to| turn.position_ms < to)
        {
            end = turn.position_ms + 1;
            lines.push(summarize::chunk::render_line(&line));
        }
    }
    Ok((lines.join("\n"), end))
}

enum Job {
    Update {
        outline: Outline,
        earlier: String,
        speech: String,
    },
    Tidy {
        outline: Outline,
    },
}

#[derive(Debug)]
enum Failure {
    /// The provider could not be reached, or the key store is locked. It
    /// does not count as a try.
    Unavailable(String),
    Failed(String),
}

impl Failure {
    fn text(&self) -> &str {
        match self {
            Self::Unavailable(text) | Self::Failed(text) => text,
        }
    }
}

fn waited(since: Option<Instant>, now: Instant, wait: Duration) -> bool {
    since.is_none_or(|since| now.saturating_duration_since(since) >= wait)
}

/// The outline of one note, from its start until it is in `outline.md`.
struct Note {
    id: String,
    saved: Saved,
    /// False after the last speech was read.
    recording: bool,
    running: bool,
    read_at: Option<Instant>,
    updated_at: Option<Instant>,
    /// No request before this time: a wait after a failure.
    wait_until: Option<Instant>,
    write_at: Option<Instant>,
    failures: u32,
    error: Option<String>,
    /// The note type at the last look, for a type change (KTD10).
    note_type: Option<String>,
    tidies: u32,
    /// Update now, including the last short part of a split request.
    asked: bool,
    /// The last update that the user asked for failed.
    asked_failed: bool,
    /// The update that runs started after the user asked.
    answering: bool,
    /// The note started to record again while its last request ran.
    resumed: bool,
    /// Reads of the last speech that failed after Stop.
    stop_tries: u32,
    /// When the outline last got the speech so far, in Unix milliseconds.
    current_at_ms: Option<i64>,
    /// What the surface last showed about the provider.
    shown_setup: Option<(Option<String>, Option<EndpointView>)>,
}

impl Note {
    fn new(id: &str, saved: Saved, recording: bool) -> Self {
        Self {
            id: id.to_string(),
            saved,
            recording,
            running: false,
            read_at: None,
            updated_at: None,
            wait_until: None,
            write_at: None,
            failures: 0,
            error: None,
            note_type: None,
            tidies: 0,
            asked: false,
            asked_failed: false,
            answering: false,
            resumed: false,
            stop_tries: 0,
            current_at_ms: None,
            shown_setup: None,
        }
    }

    /// Update as soon as possible, with no wait for the minute or for more
    /// speech.
    /// The files of the note were read, so the outline can change.
    fn ready(&self) -> bool {
        !self.saved.unread_file && !self.saved.unread_transcript
    }

    fn ask(&mut self) {
        self.asked = true;
        self.wait_until = None;
    }

    /// The user asked for an update, and the outline has all speech.
    fn answer_with_no_speech(&mut self) -> bool {
        let answered = self.asked && !self.running && self.saved.waiting.trim().is_empty();
        if answered {
            self.asked = false;
            self.asked_failed = false;
            self.current_at_ms = Some(now_ms());
        }
        answered
    }

    /// Whether to read the live transcript now.
    fn reads(&self, now: Instant) -> bool {
        self.recording
            && self.saved.on
            && !self.running
            && (self.asked
                || waited(self.updated_at, now, UPDATE_EVERY)
                    && waited(self.read_at, now, READ_EVERY))
    }

    fn take(&mut self, live: &LiveTranscript, now: Instant) {
        let (speech, cursor, heard) = new_speech(live, self.saved.cursor.unwrap_or_default(), 0);
        if !speech.is_empty() {
            if !self.saved.waiting.is_empty() {
                self.saved.waiting.push('\n');
            }
            self.saved.waiting.push_str(&speech);
        }
        self.saved.cursor = Some(cursor);
        self.saved.heard_ms = self.saved.heard_ms.max(heard);
        self.read_at = Some(now);
    }

    fn may_try(&self, now: Instant) -> bool {
        self.wait_until.is_none_or(|until| now >= until)
    }

    /// Whether an update runs now (R15, R18, KTD5).
    fn due(&self, now: Instant) -> bool {
        if !self.saved.on
            || self.running
            || !self.ready()
            || self.saved.waiting.trim().is_empty()
            || !self.may_try(now)
        {
            return false;
        }
        if !self.recording || self.asked {
            return true;
        }
        let backlog = self.failures == 0 && self.saved.waiting.len() > BACKLOG_BYTES;
        backlog
            || (self.saved.waiting.chars().count() >= MIN_SPEECH_CHARS
                && waited(self.updated_at, now, UPDATE_EVERY))
    }

    /// Whether a tidy-up runs now: each 15 minutes of recording, when no
    /// backlog waits, and one time after the last update.
    fn tidy_due(&self, now: Instant) -> bool {
        let since = self.saved.covers_ms.saturating_sub(self.saved.tidied_ms);
        let wanted = if self.recording {
            self.saved.waiting.len() <= BACKLOG_BYTES && since >= TIDY_EVERY_MS
        } else {
            self.wants_last_tidy()
        };
        wanted
            && self.saved.on
            && self.ready()
            && !self.running
            && self.may_try(now)
            && !self.saved.outline.is_empty()
    }

    fn wants_last_tidy(&self) -> bool {
        !self.recording
            && self.saved.on
            && self.saved.waiting.trim().is_empty()
            && !self.saved.outline.is_empty()
            && self.saved.covers_ms > self.saved.tidied_ms
    }

    /// Apply the result of the update that ran. The result of an update that
    /// the user turned off is dropped, and its speech waits (R12).
    fn finish_update(&mut self, result: Result<Updated, Failure>, now: Instant) {
        self.updated_at = Some(now);
        if std::mem::take(&mut self.answering) {
            self.asked = false;
            self.asked_failed = result.is_err();
        }
        if !self.saved.on {
            return;
        }
        match result {
            Ok(updated) => {
                self.saved.outline = updated.outline;
                let used = updated.used.min(self.saved.waiting.len());
                let used: String = self.saved.waiting.drain(..used).collect();
                self.saved.earlier.push_str(&used);
                self.saved.earlier.push('\n');
                self.saved.earlier = tail(&self.saved.earlier, CONTEXT_BYTES).to_string();
                if self.saved.waiting.trim().is_empty() {
                    self.saved.covers_ms = self.saved.heard_ms;
                } else if self.recording && self.saved.waiting.chars().count() < MIN_SPEECH_CHARS {
                    // The provider took only part of the batch. Finish it even
                    // if the speaker says nothing else.
                    self.ask();
                }
                self.saved.unwritten = true;
                self.current_at_ms = Some(now_ms());
                self.failures = 0;
                self.error = None;
                self.wait_until = None;
            }
            Err(failure) => self.failed(failure, now),
        }
    }

    fn finish_tidy(&mut self, result: Result<Updated, Failure>, now: Instant) {
        self.saved.tidied_ms = self.saved.covers_ms;
        match result {
            Ok(updated) if self.saved.on => {
                self.saved.outline = updated.outline;
                self.saved.unwritten = true;
                self.tidies += 1;
            }
            Ok(_) => {}
            Err(failure) => {
                log::warn!(
                    "the tidy-up of the outline of {} failed: {}",
                    self.id,
                    failure.text()
                );
                if matches!(failure, Failure::Unavailable(_)) {
                    self.wait_until = Some(now + UNAVAILABLE_WAIT);
                }
            }
        }
    }

    /// While the note records, each failure counts, and the next update tries
    /// again after the minute. After Stop, a provider that cannot be reached
    /// does not count, and other failures get three new tries.
    fn failed(&mut self, failure: Failure, now: Instant) {
        self.error = Some(failure.text().to_string());
        if self.recording {
            self.failures += 1;
            return;
        }
        if matches!(failure, Failure::Unavailable(_)) {
            self.wait_until = Some(now + UNAVAILABLE_WAIT);
            return;
        }
        self.failures += 1;
        match LAST_WAITS.get(self.failures as usize - 1) {
            Some(wait) => self.wait_until = Some(now + *wait),
            None => self.give_up(),
        }
    }

    /// The end of the recording does not go into the outline.
    fn give_up(&mut self) {
        if self.saved.on && !self.saved.waiting.trim().is_empty() {
            self.saved.end_missing = true;
            self.saved.unwritten = true;
        }
        self.saved.waiting.clear();
    }

    /// The transcript was removed, so the speech goes too, and the end of
    /// the recording is not in the outline.
    fn drop_speech(&mut self) {
        if self.saved.waiting.is_empty() && self.saved.earlier.is_empty() {
            return;
        }
        self.give_up();
        self.saved.earlier.clear();
        self.saved.tidied_ms = self.saved.covers_ms;
        self.wait_until = None;
    }

    /// The last speech was read: no more comes from the live transcript.
    fn stop(&mut self) {
        self.recording = false;
        self.saved.cursor = None;
        self.failures = 0;
        self.wait_until = None;
        self.saved.unwritten = true;
        if !self.saved.on {
            self.saved.waiting.clear();
        }
    }

    /// No update and no tidy-up of this note comes any more.
    fn complete(&self) -> bool {
        !self.recording
            && !self.running
            && self.saved.waiting.trim().is_empty()
            && !self.wants_last_tidy()
    }

    /// Whether the outline goes to `outline.md` now: at Stop, and again after
    /// the last update.
    fn writes(&self, now: Instant) -> bool {
        !self.recording
            && !self.running
            && !self.saved.unread_file
            && (self.saved.unwritten || self.complete())
            && self.write_at.is_none_or(|at| now >= at)
    }

    fn file(&self) -> OutlineFile {
        OutlineFile {
            outline: self.saved.outline.clone(),
            covers_ms: self.saved.covers_ms,
            on: self.saved.on,
            user_set: self.saved.user_set,
            end_missing: self.saved.end_missing,
            preamble: self.saved.preamble.clone(),
        }
    }
}

/// The outline of a note as the surface shows it.
#[derive(Serialize, Clone, Debug, Type, PartialEq, Eq)]
pub struct OutlineView {
    pub topics: Vec<OutlineTopic>,
    /// The bullet that the newest speech is about, while the note records.
    pub current: Option<u32>,
    /// The number of tidy-ups.
    pub tidies: u32,
    /// The last update after Stop did not succeed.
    pub end_missing: bool,
    /// `None` when the note does not record.
    pub live: Option<OutlineLive>,
    /// The outline as Markdown, in the form of `outline.md`, for Copy.
    pub markdown: String,
}

/// The controls and the state of the outline while the note records.
#[derive(Serialize, Clone, Debug, Type, PartialEq, Eq)]
pub struct OutlineLive {
    pub on: bool,
    /// Why the outline cannot run, as UI text (R14).
    pub unavailable: Option<String>,
    /// Where the text goes (R17).
    pub endpoint: Option<EndpointView>,
    /// Earlier speech is not in the outline yet (KTD5).
    pub catching_up: bool,
    /// The updates continue to fail (R16), or the update that the user
    /// asked for failed.
    pub error: Option<String>,
    /// An update that the user asked for is not done yet.
    pub updating: bool,
    /// When the outline last got the speech so far, in Unix milliseconds.
    pub updated_at_ms: Option<i64>,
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
                    detail: bullet.paragraphs().map(str::to_string).collect(),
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
    /// The manager, with the outlines that the store has from before a quit.
    /// They load before processing starts, so the processing of a note
    /// that recorded waits for its last speech.
    pub fn new(
        app: &AppHandle,
        capture: &Arc<CaptureManager>,
        live: &Arc<LiveManager>,
        secrets: Arc<SecretStore>,
    ) -> Self {
        let manager = Self {
            app: app.clone(),
            capture: Arc::clone(capture),
            live: Arc::clone(live),
            secrets,
            notes: Mutex::default(),
        };
        manager.load();
        manager
    }

    fn load(&self) {
        let store = self.capture.shared_store();
        let stored = pipeline::lock(&store).result_states(STATE);
        let stored = match stored {
            Ok(stored) => stored,
            Err(e) => {
                log::warn!("could not read the live outlines: {e}");
                return;
            }
        };
        let mut notes = self.notes();
        for (id, value) in stored {
            match serde_json::from_value::<Saved>(value) {
                Ok(saved) => {
                    let recording = saved.was_recording();
                    notes.push(Note::new(&id, saved, recording));
                }
                Err(e) => log::warn!("the live outline of {id} cannot be read: {e}"),
            }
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
        self.notes().iter().any(|n| n.recording || n.resumed)
    }

    fn tick(self: &Arc<Self>, now: Instant) {
        let open = self.capture.open_id();
        if let Some(id) = &open {
            // The last request of the note runs: the new recording starts
            // after it, and its speech waits in the live rows until then.
            self.with(id, |n| n.resumed |= n.running && !n.recording);
        }
        let start = open.clone().or_else(|| {
            let notes = self.notes();
            let resumed = notes.iter().find(|n| n.resumed && !n.running);
            resumed.map(|n| n.id.clone())
        });
        if let Some(id) = &start
            && !self
                .notes()
                .iter()
                .any(|n| n.id == *id && (n.recording || n.running))
        {
            let note_type = self.note_type(id);
            let saved = self.saved_at_start(id);
            let mut notes = self.notes();
            // A note that is resumed during its last update starts after
            // that update, from what the store has.
            notes.retain(|n| n.id != *id);
            let mut note = Note::new(id, saved, true);
            note.note_type = note_type;
            notes.push(note);
            drop(notes);
            self.store_state(id);
            self.emit(id);
        }
        let ids: Vec<(String, bool)> = self
            .notes()
            .iter()
            .map(|n| (n.id.clone(), n.recording))
            .collect();
        for (id, recording) in ids {
            if !recording && self.transcript_removed(&id) {
                self.with(&id, Note::drop_speech);
            }
            if recording && open.as_ref() != Some(&id) {
                if self.live.busy() {
                    continue;
                }
                self.stop(&id, now);
            }
            self.read_files(&id, now);
            if recording && open.as_ref() == Some(&id) {
                self.follow_type(&id);
                self.show_setup_changes(&id);
                if self.with(&id, |n| n.reads(now)) == Some(true) {
                    self.read(&id, now);
                    if self.with(&id, Note::answer_with_no_speech) == Some(true) {
                        self.emit(&id);
                    }
                }
            }
            let may_send = || self.may_send(&id);
            if self.with(&id, |n| n.due(now)) == Some(true) && may_send() {
                self.update(&id);
            } else if self.with(&id, |n| n.tidy_due(now)) == Some(true) && may_send() {
                self.tidy(&id);
            }
            if self.with(&id, |n| n.writes(now)) == Some(true) {
                self.write(&id, now);
            }
        }
    }

    fn with<T>(&self, id: &str, f: impl FnOnce(&mut Note) -> T) -> Option<T> {
        self.notes().iter_mut().find(|n| n.id == id).map(f)
    }

    /// A change of the provider in Settings sends no event of the outline,
    /// so the open note learns of it here.
    fn show_setup_changes(&self, id: &str) {
        let settings = settings::get_settings(&self.app);
        let live_transcript = self
            .record(id)
            .is_some_and(|r| r.live_transcript == Some(true));
        let setup = (
            unavailable(live_transcript, settings.provider_configured()),
            EndpointView::of(&settings),
        );
        let changed = self.with(id, |n| {
            let changed = n.shown_setup.as_ref().is_some_and(|shown| *shown != setup);
            n.shown_setup = Some(setup);
            changed
        });
        if changed == Some(true) {
            self.emit(id);
        }
    }

    fn transcript_removed(&self, id: &str) -> bool {
        let store = self.capture.shared_store();
        let removed = pipeline::lock(&store).transcript_removed(id);
        removed.unwrap_or(false)
    }

    fn record(&self, id: &str) -> Option<session_core::SessionRecord> {
        let store = self.capture.shared_store();
        let record = pipeline::lock(&store).session(id);
        record.ok().flatten()
    }

    fn note_type(&self, id: &str) -> Option<String> {
        self.record(id)
            .and_then(|r| pipeline::type_move::shown_type(&r).0)
    }

    /// A change of the note type changes the switch, until the user uses the
    /// control (KTD10).
    fn follow_type(&self, id: &str) {
        let note_type = self.note_type(id);
        let changed = self.with(id, |n| {
            let changed = n.note_type != note_type;
            n.note_type.clone_from(&note_type);
            changed && !n.saved.user_set
        });
        if changed == Some(true) {
            let on = settings::get_settings(&self.app)
                .outline
                .on_for_type(note_type.as_deref());
            self.turn(id, on);
        }
    }

    /// The state of a note that starts to record: what the store has, else
    /// the outline of its folder (R29), else the switch of its type (R23).
    fn saved_at_start(&self, id: &str) -> Saved {
        let store = self.capture.shared_store();
        let stored = pipeline::lock(&store)
            .result_state(id, STATE)
            .unwrap_or_else(|e| {
                log::warn!("could not read the live outline of {id}: {e}");
                None
            });
        let mut saved: Saved = stored
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default();
        if saved.was_recording() {
            return saved;
        }
        if saved == Saved::default() {
            let record = self.record(id);
            let home = home_of(record.as_ref());
            let note_type = record
                .as_ref()
                .and_then(|r| pipeline::type_move::shown_type(r).0);
            saved.on = settings::get_settings(&self.app)
                .outline
                .on_for_type(note_type.as_deref());
            match home
                .as_deref()
                .map(pipeline::outline::read_with_fingerprint)
            {
                Some(Ok(Some(file))) => saved.load(file),
                Some(Ok(None)) | None => {}
                Some(Err(e)) => {
                    log::warn!("could not read the outline of {id}: {e}");
                    saved.unread_file = true;
                }
            }
        }
        // The live rows and the saved transcript have the speech of the
        // earlier recordings. It waits also when the outline is off, so that
        // it goes in first when the user turns the outline on (R13, R29). A
        // save deletes the live rows of a recording, so the speech of a
        // saved recording is in `transcript.md`.
        // The speech that waited is in the turn that started before
        // `covers_ms`, so that turn goes in again.
        let cut = !saved.on || saved.end_missing || !saved.waiting.trim().is_empty();
        saved.end_missing = false;
        let live = match self.live.transcript(&store, id) {
            Ok(live) => live,
            Err(e) => {
                log::warn!("could not read the live transcript of {id} for its outline: {e}");
                saved.cursor = Some(Cursor::default());
                return saved;
            }
        };
        let (speech, cursor, heard) = new_speech(&live, Cursor::default(), saved.covers_ms);
        saved.waiting = speech;
        saved.heard_ms = saved.covers_ms.max(heard);
        saved.cursor = Some(cursor);
        saved.live_start_ms = live_start_ms(&live);
        saved.unread_transcript = true;
        if !saved.unread_file {
            self.read_earlier(id, &mut saved, cut);
        }
        saved
    }

    /// Put the speech of the earlier recordings, from `transcript.md`,
    /// before the speech that waits.
    fn read_earlier(&self, id: &str, saved: &mut Saved, cut: bool) {
        let Some(home) = home_of(self.record(id).as_ref()) else {
            saved.unread_transcript = false;
            return;
        };
        match transcript_text(&home, saved.covers_ms, saved.live_start_ms, cut) {
            Ok((earlier, end)) => {
                if !earlier.trim().is_empty() {
                    saved.waiting = [earlier, std::mem::take(&mut saved.waiting)]
                        .into_iter()
                        .filter(|text| !text.trim().is_empty())
                        .collect::<Vec<_>>()
                        .join("\n");
                }
                saved.heard_ms = saved.heard_ms.max(end);
                saved.unread_transcript = false;
            }
            Err(e) => log::warn!("could not read the transcript of {id} for its outline: {e}"),
        }
    }

    /// Try again to read the files that could not be read at the start.
    fn read_files(&self, id: &str, now: Instant) {
        let Some(saved) = self.with(id, |n| {
            let due = !n.ready() && !n.running && n.may_try(now);
            if due {
                n.wait_until = Some(now + UNAVAILABLE_WAIT);
            }
            due.then(|| n.saved.clone())
        }) else {
            return;
        };
        let Some(mut saved) = saved else {
            return;
        };
        let saved = &mut saved;
        if saved.unread_file {
            let Some(home) = home_of(self.record(id).as_ref()) else {
                return;
            };
            match pipeline::outline::read_with_fingerprint(&home) {
                Ok(file) => {
                    if let Some(file) = file {
                        let (on, user_set) = (saved.on, saved.user_set);
                        saved.load(file);
                        // A choice on the switch during this recording stays.
                        if user_set {
                            (saved.on, saved.user_set) = (on, true);
                        }
                    }
                    saved.unread_file = false;
                }
                Err(e) => {
                    log::warn!("could not read the outline of {id}: {e}");
                    return;
                }
            }
        }
        let cut = !saved.on || saved.end_missing;
        saved.end_missing = false;
        self.read_earlier(id, saved, cut);
        // Only this thread changes the speech, and no request runs before
        // the files are read. The switch can change meanwhile.
        let saved = saved.clone();
        self.with(id, |n| {
            let (on, user_set) = (n.saved.on, n.saved.user_set);
            n.saved = saved;
            if user_set {
                (n.saved.on, n.saved.user_set) = (on, true);
            }
            n.wait_until = None;
        });
        self.store_state(id);
        self.emit(id);
    }

    fn read(&self, id: &str, now: Instant) -> bool {
        match self.live.transcript(&self.capture.shared_store(), id) {
            Ok(live) => {
                self.with(id, |n| n.take(&live, now));
                true
            }
            Err(e) => {
                log::warn!("could not read the live transcript of {id} for its outline: {e}");
                false
            }
        }
    }

    fn stop(&self, id: &str, now: Instant) {
        if self.with(id, |n| n.saved.on) == Some(true) && !self.read(id, now) {
            // Processing waits while the note is `recording`, so it cannot
            // delete the live rows before the outline has them. After
            // a minute, the summary does not wait any more.
            let tries = self.with(id, |n| {
                n.stop_tries += 1;
                n.stop_tries
            });
            if tries.unwrap_or(u32::MAX) < STOP_TRIES {
                return;
            }
            self.with(id, |n| {
                n.saved.end_missing = true;
                n.saved.unwritten = true;
            });
        }
        let available = self.available(id, &settings::get_settings(&self.app));
        self.with(id, |n| {
            n.stop();
            if !available {
                n.give_up();
                n.saved.tidied_ms = n.saved.covers_ms;
            }
        });
        self.store_state(id);
        self.emit(id);
        if let Some(processing) = self.app.try_state::<Arc<ProcessingManager>>() {
            processing.wake();
        }
    }

    /// Whether the note can have an outline (R14).
    fn available(&self, id: &str, settings: &settings::Settings) -> bool {
        let live_transcript = self
            .record(id)
            .is_some_and(|r| r.live_transcript == Some(true));
        unavailable(live_transcript, settings.provider_configured()).is_none()
    }

    /// Whether an update can go to the provider now. A provider on this
    /// computer shares the machine with the summary, so an update waits for
    /// it (KTD6).
    fn may_send(&self, id: &str) -> bool {
        if self.capture.paused_for(id) {
            return false;
        }
        let settings = settings::get_settings(&self.app);
        let local = settings.active_provider.is_some_and(|provider| {
            provider.is_local()
                || (provider == Provider::Custom
                    && summarize::client::on_this_computer(&settings.provider_address(provider)))
        });
        self.available(id, &settings)
            && !(local
                && self
                    .app
                    .try_state::<Arc<ProcessingManager>>()
                    .is_some_and(|p| p.summary_active()))
    }

    fn update(self: &Arc<Self>, id: &str) {
        let Some((outline, earlier, speech, minutes)) = self.with(id, |n| {
            n.running = true;
            n.answering = n.asked;
            (
                n.saved.outline.clone(),
                n.saved.earlier.clone(),
                n.saved.waiting.clone(),
                minutes(n.saved.heard_ms),
            )
        }) else {
            return;
        };
        let (manager, id) = (Arc::clone(self), id.to_string());
        tauri::async_runtime::spawn(async move {
            let job = Job::Update {
                outline,
                earlier,
                speech,
            };
            let result = manager.request_in_time(&id, minutes, job).await;
            match &result {
                Ok(updated) => log::info!(
                    "updated the outline of {id}: {} characters of speech, {} input and {} output tokens",
                    updated.used,
                    updated.completion.usage.input_tokens.unwrap_or(0),
                    updated.completion.usage.output_tokens.unwrap_or(0),
                ),
                Err(e) => log::warn!("the outline of {id} was not updated: {}", e.text()),
            }
            manager.with(&id, |n| n.finish_update(result, Instant::now()));
            manager.finish(id).await;
        });
    }

    fn tidy(self: &Arc<Self>, id: &str) {
        let Some((outline, minutes)) = self.with(id, |n| {
            n.running = true;
            (n.saved.outline.clone(), minutes(n.saved.heard_ms))
        }) else {
            return;
        };
        let (manager, id) = (Arc::clone(self), id.to_string());
        tauri::async_runtime::spawn(async move {
            let result = manager
                .request_in_time(&id, minutes, Job::Tidy { outline })
                .await;
            if result.is_ok() {
                log::info!("tidied the outline of {id}");
            }
            manager.with(&id, |n| n.finish_tidy(result, Instant::now()));
            manager.finish(id).await;
        });
    }

    async fn finish(self: Arc<Self>, id: String) {
        let task = Arc::clone(&self);
        let written = tauri::async_runtime::spawn_blocking(move || {
            task.store_state(&id);
            task.with(&id, |n| n.running = false);
            task.emit(&id);
        })
        .await;
        if let Err(e) = written {
            log::error!("the state of the outline was not saved: {e}");
        }
    }

    async fn request_in_time(
        self: &Arc<Self>,
        id: &str,
        minutes: u32,
        job: Job,
    ) -> Result<Updated, Failure> {
        tokio::time::timeout(REQUEST_LIMIT, self.request(id, minutes, job))
            .await
            .unwrap_or_else(|_| Err(Failure::Failed("The AI provider took too long.".into())))
    }

    /// Send one request with the endpoint, the prompt and the details of
    /// the note now.
    async fn request(
        self: &Arc<Self>,
        id: &str,
        minutes: u32,
        job: Job,
    ) -> Result<Updated, Failure> {
        let (manager, note) = (Arc::clone(self), id.to_string());
        // The key store and the job store can wait.
        let (endpoint, details) = tauri::async_runtime::spawn_blocking(move || {
            let endpoint: Result<SummaryEndpoint, EndpointProblem> =
                current_endpoint(&manager.app, &manager.secrets);
            let details = pipeline::summarize::note_details(&manager.capture.shared_store(), &note);
            (endpoint, details)
        })
        .await
        .map_err(|e| Failure::Failed(e.to_string()))?;
        let endpoint = endpoint.map_err(|problem| match problem {
            EndpointProblem::Unconfigured(why) => Failure::Failed(why),
            EndpointProblem::Locked(why) => Failure::Unavailable(why),
        })?;
        let details = details.map_err(|e| Failure::Failed(e.to_string()))?;
        // Read for each request, so a change of the type changes the prompt
        // (KTD10).
        let prompt = settings::get_settings(&self.app)
            .outline
            .prompt_for_type(details.note_type.as_deref());
        let background = settings::get_background(&self.app);
        let updater = Updater::connect(&endpoint, id).await.map_err(failure)?;
        let request = Request {
            note_id: id,
            prompt: &prompt,
            user: UserText {
                background: &background,
                details: &details,
            },
            minutes,
        };
        let done = match &job {
            Job::Update {
                outline,
                earlier,
                speech,
            } => updater.update(outline, earlier, speech, request).await,
            Job::Tidy { outline } => updater.tidy(outline, request).await,
        };
        done.map_err(|e| match e {
            UpdateError::Request(e) => failure(e),
            UpdateError::TooSmall => {
                Failure::Failed("The context of the AI model is too small.".into())
            }
            UpdateError::Reply(e) => {
                log::warn!("the outline of {id}: {e}");
                Failure::Failed("The AI model gave a reply that Longhand can’t use.".into())
            }
        })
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

    /// Write `outline.md` after Stop, then forget the state. A note with no
    /// folder yet, or a storage folder that is not available, tries again
    /// later (R19). A file that another computer changed stays.
    fn write(&self, id: &str, now: Instant) {
        let _guard = pipeline::early_home::guard(id);
        let Some(record) = self.record(id) else {
            self.forget(id);
            return;
        };
        let Some(home) = home_of(Some(&record)).filter(|h| h.is_dir()) else {
            self.with(id, |n| n.write_at = Some(now + UNAVAILABLE_WAIT));
            return;
        };
        let Some((file, known, empty)) = self.with(id, |n| {
            (n.file(), n.saved.file.clone(), n.saved.outline.is_empty())
        }) else {
            return;
        };
        let current = match pipeline::outline::fingerprint(&home) {
            Ok(current) => current,
            Err(e) => {
                log::warn!("could not read the outline of {id}: {e}");
                self.with(id, |n| n.write_at = Some(now + UNAVAILABLE_WAIT));
                return;
            }
        };
        let pending = self.with(id, |n| n.saved.writing.clone()).flatten();
        if current.is_some() && current != known && current != pending {
            log::info!("the outline of {id} changed on another computer; it stays");
            self.forget(id);
            self.emit(id);
            return;
        }
        // The front matter keeps the choice of the user for a resume (R29).
        let written = if empty && current.is_none() && !file.user_set {
            Ok(None)
        } else {
            let text = file.render();
            self.with(id, |n| {
                n.saved.writing = Some(session_core::folder::fingerprint(text.as_bytes()));
            });
            self.store_state(id);
            pipeline::outline::write(&home, &file, current.as_deref()).map(Some)
        };
        match written {
            Ok(fingerprint) => {
                let complete = self.with(id, |n| {
                    n.saved.file = fingerprint;
                    n.saved.writing = None;
                    n.saved.unwritten = false;
                    n.complete()
                });
                if complete == Some(true) {
                    self.forget(id);
                    self.emit(id);
                } else {
                    self.store_state(id);
                }
            }
            Err(e) => {
                log::warn!("could not write the outline of {id}: {e}");
                self.with(id, |n| n.write_at = Some(now + UNAVAILABLE_WAIT));
            }
        }
    }

    fn forget(&self, id: &str) {
        let store = self.capture.shared_store();
        let store = pipeline::lock(&store);
        if let Err(e) = store.clear_result_state(id, STATE) {
            log::warn!("could not remove the live outline of {id}: {e}");
            return;
        }
        // The WAL can still hold the speech of earlier states.
        if !matches!(store.checkpoint_wal(), Ok(true)) {
            log::warn!("the store WAL can still hold the live outline of {id}");
        }
        drop(store);
        self.notes().retain(|n| n.id != id || n.recording);
    }

    /// The user turned the outline on or off (R12).
    pub fn set_on(&self, id: &str, on: bool) -> Result<OutlineView, String> {
        if self.with(id, |n| n.recording) != Some(true) {
            return Err("This note is not recording.".into());
        }
        self.with(id, |n| n.saved.user_set = true);
        self.turn(id, on);
        self.view(id)
    }

    /// The user wants the newest speech in the outline now.
    pub fn update_now(&self, id: &str) -> Result<OutlineView, String> {
        let on = self.with(id, |n| {
            let on = n.recording && n.saved.on;
            if on {
                n.ask();
            }
            on
        });
        if on != Some(true) {
            return Err("Live Outline is not on for this note.".into());
        }
        self.view(id)
    }

    /// The position in the live transcript does not move while the outline is
    /// off, so the next read gets all speech since then (R13).
    fn turn(&self, id: &str, on: bool) {
        self.with(id, |n| {
            if n.saved.on == on {
                return;
            }
            n.saved.on = on;
            n.asked = false;
            n.asked_failed = false;
            n.failures = 0;
            n.error = None;
            n.wait_until = None;
            n.updated_at = None;
        });
        self.store_state(id);
        self.emit(id);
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
        let record = self.record(id);
        let live_transcript = record
            .as_ref()
            .is_some_and(|r| r.live_transcript == Some(true));
        let settings = settings::get_settings(&self.app);
        let view = self.with(id, |n| OutlineView {
            topics: topics(&n.saved.outline),
            current: n.saved.outline.current.filter(|_| n.recording),
            tidies: n.tidies,
            end_missing: n.saved.end_missing,
            markdown: n.saved.outline.render(),
            live: n.recording.then(|| OutlineLive {
                on: n.saved.on,
                unavailable: unavailable(live_transcript, settings.provider_configured()),
                endpoint: EndpointView::of(&settings),
                catching_up: n.saved.on && (!n.ready() || n.saved.waiting.len() > BACKLOG_BYTES),
                error: n
                    .error
                    .clone()
                    .filter(|_| n.failures >= SHOWN_FAILURES || n.asked_failed),
                updating: n.asked,
                updated_at_ms: n.current_at_ms,
            }),
        });
        if let Some(view) = view {
            return Ok(view);
        }
        let file = match home_of(record.as_ref()) {
            Some(home) => pipeline::outline::read(&home)?,
            None => None,
        };
        Ok(OutlineView {
            topics: file
                .as_ref()
                .map(|f| topics(&f.outline))
                .unwrap_or_default(),
            current: None,
            tidies: 0,
            markdown: file
                .as_ref()
                .map(|f| f.outline.render())
                .unwrap_or_default(),
            end_missing: file.is_some_and(|f| f.end_missing),
            live: None,
        })
    }
}

fn home_of(record: Option<&session_core::SessionRecord>) -> Option<PathBuf> {
    record?.home_path.as_ref().map(PathBuf::from)
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn minutes(heard_ms: u64) -> u32 {
    u32::try_from(heard_ms / 60_000).unwrap_or(u32::MAX).max(1)
}

/// A request error as a [`Failure`]. A provider that cannot be reached is
/// not a failure of the update.
/// The text of the failure is for the log and the surface. A reply of the
/// provider can quote the speech, so the text holds only the kind of error.
fn failure(error: SummarizeError) -> Failure {
    let text = summarize::client::error_text(&error);
    match error {
        SummarizeError::Transport(_) => Failure::Unavailable(text),
        _ => Failure::Failed(text),
    }
}

fn unavailable(live_transcript: bool, provider: bool) -> Option<String> {
    if !live_transcript {
        return Some("Live Outline needs a live transcript. This note is transcribed after you stop recording.".into());
    }
    (!provider).then(|| "Set up an AI provider in Settings to use Live Outline.".into())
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

    fn ok(used: usize) -> Result<Updated, Failure> {
        let reply = r#"{"topics": [{"title": "Plan", "bullets": [{"text": "Go."}]}]}"#;
        Ok(Updated {
            outline: Outline::default().merge(reply).unwrap(),
            used,
            completion: completion(),
        })
    }

    fn failed() -> Result<Updated, Failure> {
        Err(Failure::Failed("no reply".into()))
    }

    fn on() -> Note {
        let saved = Saved {
            on: true,
            ..Saved::default()
        };
        Note::new("a", saved, true)
    }

    fn after(start: Instant, seconds: u64) -> Instant {
        start + Duration::from_secs(seconds)
    }

    #[test]
    fn each_word_of_the_live_parts_is_read_one_time() {
        let first = live(&[(0, 0, "One two.")], Some((0, 1, "Three")));
        let (speech, at, _) = new_speech(&first, Cursor::default(), 0);
        assert_eq!(speech, "One two.\nThree");
        assert_eq!(new_speech(&first, at, 0).0, "");
        // The open part was saved with more words, and a segment started.
        let next = live(
            &[(0, 0, "One two."), (0, 1, "Three four.")],
            Some((1, 0, "Five")),
        );
        assert_eq!(new_speech(&next, at, 0).0, "four.\nFive");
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
        let (speech, at, _) = new_speech(&transcript, Cursor::default(), 0);
        assert_eq!(speech, "Hello there.\nHi.");
        transcript.recognition = vec![event(vec![row(60, "Now.", "2", true)])];
        assert_eq!(new_speech(&transcript, at, 0).0, "Now.");
    }

    #[test]
    fn the_speech_that_the_outline_has_is_not_read_again() {
        let mut transcript = live(&[(0, 0, "Old."), (1, 0, "New.")], None);
        transcript.parts[0].end_ms = 1_000;
        transcript.parts[1].offset_ms = 5_000;
        transcript.parts[1].end_ms = 1_000;
        let (speech, _, heard) = new_speech(&transcript, Cursor::default(), 2_000);
        assert_eq!(speech, "New.");
        assert_eq!(heard, 6_000);
        assert_eq!(live_start_ms(&transcript), Some(0));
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
        assert!(note.saved.earlier.contains("word word"));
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
        note.finish_update(failed(), start);
        assert_eq!(note.saved.waiting, speech);
        assert!(note.failures < SHOWN_FAILURES);
        assert!(!note.due(after(start, 59)));
        assert!(note.due(after(start, 60)));
        note.finish_update(ok(speech.len()), after(start, 61));
        assert_eq!((note.failures, note.error.as_deref()), (0, None));
        assert!(note.saved.waiting.is_empty());
    }

    #[test]
    fn unread_files_hold_the_updates_and_the_write() {
        let start = Instant::now();
        let mut note = on();
        note.saved.waiting = "word ".repeat(200);
        note.saved.unread_file = true;
        note.saved.unread_transcript = true;
        assert!(!note.due(start));
        note.stop();
        note.saved.unwritten = true;
        assert!(!note.writes(start));
        note.saved.unread_file = false;
        assert!(!note.due(start));
        note.saved.unread_transcript = false;
        assert!(note.due(start) && note.writes(start));
    }

    #[test]
    fn a_click_during_an_update_waits_for_the_next_one() {
        let start = Instant::now();
        let mut note = on();
        note.running = true;
        note.ask();
        note.finish_update(ok(0), start);
        note.running = false;
        assert!(note.asked);
    }

    #[test]
    fn an_update_that_the_user_asks_for_does_not_wait() {
        let start = Instant::now();
        let mut note = on();
        note.finish_update(ok(0), start);
        note.saved.waiting = "Short.".into();
        assert!(!note.reads(start) && !note.due(start));
        note.ask();
        assert!(note.reads(start) && note.due(start));
        note.answering = true;
        note.finish_update(failed(), start);
        assert!(note.asked_failed && !note.asked && !note.due(start));
        // With no new speech, the outline has all of it already.
        note.saved.waiting.clear();
        note.ask();
        assert!(!note.due(start) && note.answer_with_no_speech());
        assert!(!note.asked && !note.asked_failed);
    }

    #[test]
    fn speech_read_during_an_update_waits_for_the_next_one() {
        let start = Instant::now();
        let mut note = on();
        note.saved.waiting = "First.".into();
        note.running = true;
        note.take(&live(&[(0, 0, "Second.")], None), start);
        note.finish_update(ok(6), start);
        assert_eq!(note.saved.waiting.trim(), "Second.");
    }

    #[test]
    fn a_provider_that_cannot_be_reached_is_not_a_failed_try() {
        let start = Instant::now();
        let mut note = on();
        note.saved.waiting = "Bye.".into();
        note.stop();
        for i in 0..10 {
            note.finish_update(
                Err(Failure::Unavailable("offline".into())),
                after(start, i * 30),
            );
        }
        assert_eq!(note.failures, 0);
        assert!(!note.saved.end_missing);
        assert!(!note.due(after(start, 9 * 30 + 29)));
        assert!(note.due(after(start, 10 * 30)));
    }

    #[test]
    fn a_provider_that_cannot_be_reached_shows_an_error_while_the_note_records() {
        let start = Instant::now();
        let mut note = on();
        note.saved.waiting = "word ".repeat(100);
        for i in 0..3 {
            let at = after(start, i * 60);
            assert!(note.due(at));
            note.finish_update(Err(Failure::Unavailable("offline".into())), at);
        }
        assert_eq!(note.failures, SHOWN_FAILURES);
        assert_eq!(note.error.as_deref(), Some("offline"));
    }

    #[test]
    fn a_stop_that_clears_the_speech_of_a_running_update_is_safe() {
        let start = Instant::now();
        let mut note = on();
        note.saved.waiting = "word ".repeat(100);
        note.stop();
        note.give_up();
        assert!(note.saved.end_missing);
        note.finish_update(ok(500), start);
        assert_eq!(note.saved.outline.topics.len(), 1);
    }

    #[test]
    fn the_saved_transcript_gives_the_turns_that_the_outline_does_not_have() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join(pipeline::join::TRANSCRIPT_FILE),
            "# Transcript\n\n- [00:00:05] Speaker 1: Old.\n- [00:01:00] Speaker 1: New.\n- [00:02:00] Speaker 1: Live.\n",
        )
        .unwrap();
        let (text, end) = transcript_text(home.path(), 6_000, Some(120_000), false).unwrap();
        assert!(text.contains("New.") && !text.contains("Old.") && !text.contains("Live."));
        let (text, _) = transcript_text(home.path(), 6_000, Some(120_000), true).unwrap();
        assert!(text.contains("New.") && text.contains("Old."));
        assert_eq!(end, 60_001);
        assert_eq!(
            transcript_text(home.path(), 120_001, None, false),
            Ok((String::new(), 0))
        );
    }

    #[test]
    fn a_short_last_step_does_not_need_new_speech() {
        let start = Instant::now();
        let mut note = on();
        note.saved.waiting = "word ".repeat(2400) + "Last point.";
        note.finish_update(ok(12_000), start);
        assert!(note.due(start));
        note.answering = note.asked;
        note.finish_update(ok(11), start);
        assert!(!note.asked && !note.due(start));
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
    fn a_tidy_up_runs_each_15_minutes_of_speech() {
        let start = Instant::now();
        let mut note = on();
        note.saved.waiting = "word ".repeat(100);
        note.saved.heard_ms = 14 * 60_000;
        note.finish_update(ok(500), start);
        assert!(!note.tidy_due(start));
        note.saved.waiting = "word ".repeat(100);
        note.saved.heard_ms = 15 * 60_000;
        note.finish_update(ok(500), start);
        assert!(note.tidy_due(start));
        let tidied = Outline::default()
            .replace(r#"{"topics": [{"title": "All", "bullets": [{"text": "Go."}]}]}"#)
            .unwrap();
        let tidied = Updated {
            outline: tidied,
            used: 0,
            completion: completion(),
        };
        note.finish_tidy(Ok(tidied), start);
        assert_eq!(
            (note.tidies, note.saved.outline.topics[0].title.as_str()),
            (1, "All")
        );
        assert!(!note.tidy_due(start));
    }

    #[test]
    fn a_last_tidy_up_runs_after_the_last_update() {
        let start = Instant::now();
        let mut note = on();
        note.saved.waiting = "Bye.".into();
        note.saved.heard_ms = 60_000;
        note.stop();
        assert!(!note.tidy_due(start));
        note.finish_update(ok(4), start);
        assert!(note.tidy_due(start) && !note.complete());
        // A tidy-up that fails is not tried again.
        note.finish_tidy(failed(), start);
        assert!(!note.tidy_due(start) && note.complete());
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
        assert!(note.writes(start));
        assert!(!note.file().on);
        assert_eq!(note.file().outline, outline);
    }

    #[test]
    fn the_last_update_tries_three_times_with_longer_waits() {
        let start = Instant::now();
        let mut note = on();
        note.updated_at = Some(start);
        note.take(&live(&[(0, 0, "Bye.")], None), start);
        assert!(!note.due(start));
        note.stop();
        assert!(note.due(start));
        // The file gets the outline at Stop, and again after the last update.
        assert!(note.writes(start) && !note.complete());
        note.saved.unwritten = false;
        assert!(!note.writes(start));
        note.finish_update(failed(), start);
        assert!(!note.due(after(start, 19)));
        assert!(note.due(after(start, 20)));
        note.finish_update(failed(), after(start, 20));
        assert!(!note.due(after(start, 79)));
        note.finish_update(failed(), after(start, 80));
        assert!(!note.saved.end_missing);
        note.finish_update(failed(), after(start, 260));
        assert!(note.saved.end_missing && note.file().end_missing);
        assert!(note.writes(after(start, 260)) && note.complete());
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
