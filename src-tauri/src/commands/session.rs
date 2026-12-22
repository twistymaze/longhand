//! The session list and each session's state, notes and saved documents,
//! read from the job store and the home folder, which are the truth: a
//! window shown mid-processing rebuilds from these, then follows events
//! (U12, AE4).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use pipeline::folder_rename::FolderRename;
use serde::Serialize;
use session_core::folder::{SessionDoc, Summary, SummaryMeta, Transcript, TranscriptLine};
use session_core::note_folder::{Layout, NoteFiles};
use session_core::note_record::{AutoStop, NOTE_RECORD_FILE, NoteRecord};
use session_core::{Event, SessionRecord, SessionState, Stage};
use specta::Type;
use tauri::{AppHandle, State};

use library::scan::{NoteRead, READ_TIMEOUT, Read, RemoteState, Waiting, read_note, read_timed};
use library::status::LibraryStatus;

use super::blocking;
use crate::managers::capture::CaptureManager;
use crate::managers::live::{LiveManager, LiveTranscript};
use crate::managers::outline::{OutlineManager, OutlineView};
use crate::managers::processing::{ProcessingManager, SpeakerProgressView, WaitView, stage_name};
use crate::managers::settings;
use crate::managers::watched_folder::WatchedFolderStatus;
use pipeline::import::Notices;
use pipeline::runner::Waits;

#[derive(Serialize, Clone, Type)]
pub struct SessionEntry {
    pub id: String,
    /// When the first segment began (RFC 3339), or when the session was made.
    pub started: String,
    /// Recorded time, gaps excluded.
    pub duration_ms: u64,
    /// The lifecycle state's name: capturing, interrupted, queued,
    /// processing, blocked, processing_failed, awaiting_destination, saved.
    pub state: String,
    /// The stage started last: the running one, or the one a failed
    /// session stopped at.
    pub stage: Option<String>,
    /// The proposed or typed title, if the session has one (R28).
    pub title: Option<String>,
    /// The number of speakers that processing found (KTD11). `None` before
    /// the join, or when the transcript has no speaker marks.
    pub found_speakers: Option<u32>,
    /// The note's storage folder is unavailable, or its `session.md` cannot
    /// be read now (R16). Opening it and its actions wait.
    pub storage_unavailable: bool,
    /// Work on the note on another computer, as the latest library scan
    /// found it (KTD5). `None` when no other computer works on the note,
    /// and always for a note that is not Saved on this computer.
    pub remote: Option<RemoteView>,
    /// The note type that the app shows (KTD3): a type change that waits
    /// for its move, else the type folder that holds the home folder.
    /// `None` is General.
    pub note_type: Option<String>,
    /// The tags of the note, as their exact texts (R9, R11).
    pub tags: Vec<String>,
    /// A file of the note folder gives no note (R6). The actions that
    /// write to the note wait. `None` for a note whose files are valid.
    pub problem: Option<NoteProblemView>,
    /// What the note waits for before its next stage can run, from the
    /// runner (KTD10). `None` when it waits for nothing: its stage runs,
    /// or it has no work.
    pub waits_for: Option<WaitView>,
}

/// What the user can do about a file of a note folder that gives no note
/// (R6).
#[derive(Serialize, Clone, Copy, PartialEq, Eq, Debug, Type)]
#[serde(rename_all = "snake_case")]
pub enum ProblemKindView {
    /// `session.md` does not parse. The user can correct it.
    UserFile,
    /// `longhand.json` does not parse or is not there: wait for the sync,
    /// or update Longhand on the other computer.
    Record,
    /// A newer Longhand wrote `longhand.json`: update Longhand.
    NewerRecord,
}

/// A file of a note folder that gives no note (R6).
#[derive(Serialize, Clone, PartialEq, Eq, Debug, Type)]
pub struct NoteProblemView {
    pub kind: ProblemKindView,
    pub file: String,
    /// The line of the error in the file, when the parse tells it.
    pub line: Option<u32>,
    /// Why the actions wait, and what the user can do.
    pub reason: String,
}

impl From<&library::scan::FileProblem> for NoteProblemView {
    fn from(problem: &library::scan::FileProblem) -> Self {
        use library::scan::ProblemKind;
        Self {
            kind: match problem.kind {
                ProblemKind::UserFile => ProblemKindView::UserFile,
                ProblemKind::Record => ProblemKindView::Record,
                ProblemKind::NewerRecord => ProblemKindView::NewerRecord,
            },
            file: problem.file.to_string(),
            line: problem.line.and_then(|line| u32::try_from(line).ok()),
            reason: crate::managers::processing::problem_reason(problem),
        }
    }
}

/// Work on a note on another computer (KTD5). Record, Resume, Transcribe
/// Again, Regenerate Summary, Remove Audio and Delete wait for it (R21),
/// except as R23 allows.
#[derive(Serialize, Clone, Copy, PartialEq, Eq, Debug, Type)]
#[serde(rename_all = "snake_case")]
pub enum RemoteView {
    /// Another computer records into or processes the note (R12, R20).
    InUse,
    /// Another computer recorded into the note and stopped before it saved
    /// the recording: "Not finished on another computer" (R23). Notes
    /// edits, and Delete after a confirmation, are available.
    NotFinished,
}

impl From<RemoteState> for RemoteView {
    fn from(state: RemoteState) -> Self {
        match state {
            RemoteState::InUse => Self::InUse,
            RemoteState::NotFinished => Self::NotFinished,
        }
    }
}

/// A part of a note that the sync has not delivered yet (R6).
#[derive(Serialize, Clone, Copy, PartialEq, Eq, Debug, Type)]
#[serde(rename_all = "snake_case")]
pub enum WaitingPart {
    Transcript,
    Summary,
    Notes,
    Audio,
}

/// The audio of a note, from its folder (KTD9). The note page shows no
/// mark for it. It gives the reason of an unavailable action only (R14).
#[derive(Serialize, Clone, Copy, PartialEq, Eq, Debug, Type)]
#[serde(rename_all = "snake_case")]
pub enum AudioView {
    /// Every segment has its audio file.
    Present,
    /// At least one segment has a removal marker. The audio does not come
    /// back.
    Removed,
    /// At least one segment has no audio file yet: the sync can still
    /// deliver it.
    Waiting,
}

impl From<pipeline::save::AudioState> for AudioView {
    fn from(state: pipeline::save::AudioState) -> Self {
        use pipeline::save::AudioState;
        match state {
            AudioState::Present => Self::Present,
            AudioState::Removed => Self::Removed,
            AudioState::Waiting => Self::Waiting,
        }
    }
}

/// The transcript of a note, from the store flag (KTD11 of the transcript
/// removal plan). The note page shows no mark for it. It gives the reason
/// of an unavailable action only (R15).
#[derive(Serialize, Clone, Copy, PartialEq, Eq, Debug, Type)]
#[serde(rename_all = "snake_case")]
pub enum TranscriptView {
    /// The note keeps its transcript.
    Present,
    /// The transcript was removed. It does not come back.
    Removed,
}

impl From<bool> for TranscriptView {
    /// The view of the store flag `removed`.
    fn from(removed: bool) -> Self {
        if removed {
            Self::Removed
        } else {
            Self::Present
        }
    }
}

/// What the one recording button of the note page does (R11).
#[derive(Serialize, Clone, Copy, PartialEq, Eq, Debug, Type)]
#[serde(rename_all = "snake_case")]
pub enum RecordKind {
    /// "Record": the note has no audio. The button calls `record_note`.
    Record,
    /// "Resume": the note has audio. The button calls `resume_recording`.
    Resume,
}

/// The recording button of the note page (R11, R12).
#[derive(Serialize, Clone, PartialEq, Eq, Debug, Type)]
pub struct RecordButton {
    pub kind: RecordKind,
    /// Record or Resume can start now.
    pub available: bool,
    /// Why the button is unavailable. `None` while it is available.
    pub reason: Option<String>,
}

/// The reason of a note that records or is processed on another computer
/// (R12, R21).
const IN_USE_ELSEWHERE: &str =
    "This note is recording or being processed on another computer. Try again when it is done.";

/// The reason of a note whose recording another computer did not save
/// (R12, R23).
const NOT_FINISHED_ELSEWHERE: &str =
    "Another computer recorded into this note and did not save the recording.";

/// The reason of a note whose audio was removed (AE3).
const AUDIO_REMOVED: &str = "The audio of this note was removed.";

/// The reason of a note whose transcript was removed (R14, R15 of the
/// transcript removal plan).
const TRANSCRIPT_REMOVED: &str = "The transcript of this note was removed.";

const CANNOT_RESUME: &str = "This note can’t be resumed.";

const CANNOT_RECORD: &str = "This note can’t record now.";

/// What the recording button reads to find its state.
#[derive(Debug, Clone, Copy)]
struct RecordCheck<'a> {
    kind: RecordKind,
    /// The state machine allows the event now, and no save has begun.
    allowed: bool,
    audio: AudioView,
    transcript: TranscriptView,
    storage_unavailable: bool,
    waiting: &'a [WaitingPart],
    remote: Option<RemoteView>,
}

/// Why Record or Resume cannot start now (R12), or `None` when it can.
/// The work of another computer comes first, then the storage folder, the
/// transcript, the audio and the sync.
fn record_refusal(check: &RecordCheck) -> Option<&'static str> {
    match check.remote {
        Some(RemoteView::InUse) => return Some(IN_USE_ELSEWHERE),
        Some(RemoteView::NotFinished) => return Some(NOT_FINISHED_ELSEWHERE),
        None => {}
    }
    if check.storage_unavailable {
        return Some(FOLDER_UNAVAILABLE);
    }
    // A removed transcript comes before removed audio: the removal removed
    // both (R14 of the transcript removal plan).
    if check.kind == RecordKind::Resume && check.transcript == TranscriptView::Removed {
        return Some(TRANSCRIPT_REMOVED);
    }
    if check.kind == RecordKind::Resume && check.audio == AudioView::Removed {
        return Some(AUDIO_REMOVED);
    }
    if !check.waiting.is_empty() {
        return Some(crate::managers::processing::WAIT_FOR_SYNC);
    }
    if !check.allowed {
        return Some(match check.kind {
            RecordKind::Record => CANNOT_RECORD,
            RecordKind::Resume => CANNOT_RESUME,
        });
    }
    None
}

/// The recording button of the note of `record`, or `None` while the note
/// records, is interrupted (the recording bar owns those), is discarded, or
/// is imported (only rename and delete are available). `saving`: the save
/// of the note has begun.
fn record_button(
    record: &SessionRecord,
    has_segments: bool,
    saving: bool,
    audio: pipeline::save::AudioState,
    transcript: TranscriptView,
    status: &LibraryStatus,
) -> Option<RecordButton> {
    if matches!(
        record.state,
        SessionState::Capturing
            | SessionState::Interrupted { .. }
            | SessionState::Discarded
            | SessionState::Importing
    ) {
        return None;
    }
    let (kind, event) = if has_segments {
        let event = Event::UserResume {
            space_ok: true,
            audio_intact: audio == pipeline::save::AudioState::Present,
        };
        (RecordKind::Resume, event)
    } else {
        (RecordKind::Record, Event::UserRecord { has_segments })
    };
    let note = status.note(&record.id);
    let waiting = waiting_parts(&note.waiting);
    let reason = record_refusal(&RecordCheck {
        kind,
        allowed: !saving && record.state.transition(&event).is_ok(),
        audio: audio.into(),
        transcript,
        storage_unavailable: storage_unavailable(status, record),
        waiting: &waiting,
        remote: status.remote(record).map(RemoteView::from),
    });
    // A file of the folder that gives no note holds the recording too (R6).
    // The work of another computer still comes first.
    let reason = match (reason, &note.problem) {
        (Some(IN_USE_ELSEWHERE | NOT_FINISHED_ELSEWHERE), _) | (_, None) => {
            reason.map(str::to_string)
        }
        (_, Some(problem)) => Some(crate::managers::processing::problem_reason(problem)),
    };
    Some(RecordButton {
        kind,
        available: reason.is_none(),
        reason,
    })
}

/// The checks of Record for the note `id` at `now` (R12, R21, R23): the
/// recording button must be Record and available, and no in-use marker of
/// another computer's run in the home folder is fresh. `own_runs` are
/// this computer's runs ([`ProcessingManager::own_runs`]). Returns the
/// reason of a refusal. Reads the folder with no store lock.
pub(crate) fn check_record(
    store: &pipeline::SharedStore,
    status: &LibraryStatus,
    own_runs: &[String],
    id: &str,
    now: chrono::DateTime<chrono::FixedOffset>,
) -> Result<(), String> {
    let e = |e: pipeline::StageError| e.to_string();
    let (record, button) = {
        let store = store.lock().unwrap_or_else(|e| e.into_inner());
        let record = store
            .session(id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("no note {id}"))?;
        let has_segments = !store.segments(id).map_err(|e| e.to_string())?.is_empty();
        let saving =
            record.state != SessionState::Saved && pipeline::save::begun(&store, id).map_err(e)?;
        let audio = pipeline::save::audio_state(&store, id).map_err(e)?;
        let transcript = transcript_view(&store, id)?;
        let button = record_button(&record, has_segments, saving, audio, transcript, status);
        (record, button)
    };
    match button {
        Some(RecordButton {
            kind: RecordKind::Record,
            available: true,
            ..
        }) => {}
        Some(RecordButton {
            kind: RecordKind::Resume,
            ..
        }) => return Err("This note has audio. Use Resume to record more.".to_string()),
        Some(RecordButton { reason, .. }) => {
            return Err(reason.unwrap_or_else(|| CANNOT_RECORD.to_string()));
        }
        None => return Err(CANNOT_RECORD.to_string()),
    }
    refuse_other_computer(&record, status, own_runs, now)
}

/// The checks of Resume for the note `id` at `now` (R12, R21, R23): no
/// other computer records into the note, processes it or did not finish
/// its recording, and the transcript of the note was not removed (R14 of
/// the transcript removal plan). An interrupted or recording note is the
/// work of this
/// computer, so its folder is not read. A stopped note is not open here:
/// after this computer's work on it ends, another computer can use its
/// folder, so its folder is read. `own_runs` are this computer's
/// runs. Returns the reason of a refusal. Reads the folder with no store
/// lock.
pub(crate) fn check_resume(
    store: &pipeline::SharedStore,
    status: &LibraryStatus,
    own_runs: &[String],
    id: &str,
    now: chrono::DateTime<chrono::FixedOffset>,
) -> Result<(), String> {
    let (record, flag) = {
        let store = store.lock().unwrap_or_else(|e| e.into_inner());
        let record = store
            .session(id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("no note {id}"))?;
        (record, transcript_view(&store, id)?)
    };
    if matches!(
        record.state,
        SessionState::Capturing | SessionState::Interrupted { .. }
    ) {
        return Ok(());
    }
    refuse_other_computer(&record, status, own_runs, now)?;
    // The marker can arrive before a scan sets the store flag (KTD10 of
    // the transcript removal plan).
    let marker = record
        .home_path
        .as_deref()
        .is_some_and(|home| session_core::folder::transcript_removed(Path::new(home)));
    if flag == TranscriptView::Removed || marker {
        return Err(TRANSCRIPT_REMOVED.to_string());
    }
    Ok(())
}

/// Why the work of another computer on the note of `record` refuses
/// Record or Resume at `now` (R21, R23): the latest scan shows it, or a
/// fresh in-use marker of a run that is not in `own_runs` shows it. Reads
/// the folder.
fn refuse_other_computer(
    record: &SessionRecord,
    status: &LibraryStatus,
    own_runs: &[String],
    now: chrono::DateTime<chrono::FixedOffset>,
) -> Result<(), String> {
    match status.remote(record).map(RemoteView::from) {
        Some(RemoteView::InUse) => return Err(IN_USE_ELSEWHERE.to_string()),
        Some(RemoteView::NotFinished) => return Err(NOT_FINISHED_ELSEWHERE.to_string()),
        None => {}
    }
    match folder_in_use(record, own_runs, now) {
        Ok(false) => Ok(()),
        Ok(true) => Err(IN_USE_ELSEWHERE.to_string()),
        Err(()) => Err(FOLDER_UNAVAILABLE.to_string()),
    }
}

/// Whether an in-use marker of a run that is not in `own_runs` is fresh in
/// the home folder of `record` at `now` (KTD5): another computer records
/// into or processes the note. The latest library scan can be older than
/// that work, so the actions of R21 read the folder too. `own_runs` are
/// this computer's runs. A folder that is not there (the early write
/// waits, or the folder was removed) is not in use. `Err` when the folder
/// cannot be read.
fn folder_in_use(
    record: &SessionRecord,
    own_runs: &[String],
    now: chrono::DateTime<chrono::FixedOffset>,
) -> Result<bool, ()> {
    let Some(home) = record.home_path.as_deref() else {
        return Ok(false);
    };
    match pipeline::in_use::in_use_except(Path::new(home), own_runs, now) {
        Ok(used) => Ok(used),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(()),
    }
}

/// The transcript of the note `id`, from the store flag (KTD11).
fn transcript_view(store: &session_core::Store, id: &str) -> Result<TranscriptView, String> {
    store
        .transcript_removed(id)
        .map(TranscriptView::from)
        .map_err(|e| e.to_string())
}

/// The parts that `waiting` names, in its order, each one time.
fn waiting_parts(waiting: &[Waiting]) -> Vec<WaitingPart> {
    let mut parts = Vec::new();
    for w in waiting {
        let part = match w {
            Waiting::Transcript => WaitingPart::Transcript,
            Waiting::Summary => WaitingPart::Summary,
            Waiting::Notes => WaitingPart::Notes,
            Waiting::Audio(_) => WaitingPart::Audio,
        };
        if !parts.contains(&part) {
            parts.push(part);
        }
    }
    parts
}

/// The names of the other versions of a note: conflict copies and other
/// folders with the same note id (R15).
fn file_names(paths: &[PathBuf]) -> Vec<String> {
    paths
        .iter()
        .map(|p| {
            p.file_name()
                .map_or_else(|| p.to_string_lossy(), |n| n.to_string_lossy())
                .into_owned()
        })
        .collect()
}

#[derive(Serialize, Type, Debug, Clone, PartialEq, Eq)]
pub struct EndpointView {
    /// The active provider (R22).
    pub provider: summarize::Provider,
    pub host: String,
    pub model: String,
    /// False when the transcript would cross the network unencrypted:
    /// plain HTTP to another computer. Plain HTTP to this computer is
    /// local (R21).
    pub encrypted: bool,
}

impl EndpointView {
    /// The view of the active provider in `s`. `None` when no provider with
    /// an address and a model is active (R11).
    pub(crate) fn of(s: &settings::Settings) -> Option<Self> {
        let provider = s.active_provider.filter(|_| s.provider_configured())?;
        let address = s.provider_address(provider);
        Some(Self {
            provider,
            host: settings::host_of(&address),
            model: s.providers.get(provider).model.clone(),
            encrypted: !summarize::client::crosses_network_unencrypted(&address),
        })
    }
}

#[derive(Serialize, Type)]
pub struct SessionDetail {
    pub entry: SessionEntry,
    /// Stages whose work is complete.
    pub done: Vec<String>,
    /// The stage started last.
    pub current: Option<String>,
    pub windows_done: Option<u32>,
    pub windows_total: Option<u32>,
    /// The speaker stage's last saved progress while that stage runs.
    pub speakers: Option<SpeakerProgressView>,
    /// The stage a failed session stopped at.
    pub failed_stage: Option<String>,
    /// Why it failed, is blocked, or is waiting for its destination.
    pub message: Option<String>,
    /// Why the summary is missing, when the session will be saved with a stub.
    pub summary_problem: Option<String>,
    /// The last check of the transcript found voiced time with no text.
    /// The note was saved; the Transcript tab shows a short warning.
    pub low_coverage: bool,
    /// The state machine allows Resume now (R6a).
    pub resumable: bool,
    /// The recording button of the note page: Record or Resume, whether it
    /// is available, and why not (R11, R12). `None` while the note records
    /// or is interrupted. The work of another computer is in
    /// `entry.remote`.
    pub record: Option<RecordButton>,
    pub home_path: Option<String>,
    /// Where the summary goes, and what is sent: the transcript and notes (R30).
    pub endpoint: Option<EndpointView>,
    pub audio_kept: bool,
    pub transcript_kept: bool,
    /// The audio of the note (KTD9). Transcribe Again, Resume and Retry
    /// read it for their reason.
    pub audio: AudioView,
    /// The transcript of the note (KTD11 of the transcript removal plan).
    /// A removed transcript has no Transcript tab. Regenerate Summary,
    /// Transcribe Again and Resume read it for their reason.
    pub transcript: TranscriptView,
    /// The recognition model that the note recorded when it started
    /// (KTD2). `None` for a note that started before the update.
    pub asr_model: Option<String>,
    /// The note records a live transcript (R8, R18). The Transcript tab
    /// reads this, not the model selected now (R9).
    pub live_transcript: bool,
    /// A Transcribe Again run waits or runs (KTD14). It has no live text.
    pub transcribe_again: bool,
    /// A summary regeneration waits or runs. It continues when the user
    /// leaves the note, so the page reads it here when the user comes back.
    pub regenerating: bool,
    /// The same stage failed again after a Retry. The next Retry starts
    /// over from the recorded audio, after the user confirms.
    pub retry_starts_over: bool,
    /// Why the last Transcribe Again run failed. The note kept its
    /// previous transcript and summary (R19).
    pub transcribe_again_error: Option<String>,
    /// Why the last Transcribe Again run kept the previous summary with
    /// the new transcript (R19).
    pub summary_not_updated: Option<String>,
    /// The parts that the sync has not delivered yet (R6). Notes edits,
    /// Regenerate Summary, Transcribe Again and Resume wait for them.
    pub waiting: Vec<WaitingPart>,
    /// The file or folder names of other versions of the note, which the
    /// user resolves in Finder (R15).
    pub conflict_files: Vec<String>,
    /// Why the first write of the note's home folder waits, while it
    /// tries again: the storage folder is not available, for example
    /// (KTD4). The page shows "Not saved yet". `None` when the write is
    /// done or has no problem.
    pub not_saved_yet: Option<String>,
    /// The checks in the prompt when Longhand stopped the note (R8, KTD8
    /// of the forgotten-recording plan). `None` for a note that the user
    /// stopped. A saved note takes it from its `longhand.json`, so a note
    /// that another computer stopped has it too.
    pub auto_stop: Option<AutoStopView>,
}

/// The checks in the prompt when Longhand stopped a note, with the time of
/// each check from the note's settings snapshot.
#[derive(Serialize, Type, Debug, Clone, PartialEq, Eq)]
pub struct AutoStopView {
    pub silence_check_minutes: Option<u32>,
    pub time_limit_hours: Option<u32>,
}

impl From<AutoStop> for AutoStopView {
    fn from(reason: AutoStop) -> Self {
        Self {
            silence_check_minutes: reason.silence_check_minutes,
            time_limit_hours: reason.time_limit_hours,
        }
    }
}

/// The stop reason that the note page shows (R8). A saved note takes it
/// from the note record in `home`: another computer can have stopped the
/// note. A note that is not saved takes `stored`, the store value: its
/// record does not have the reason yet, or has the reason of an earlier
/// recording. A record that cannot be read gives `stored`.
fn auto_stop_of(
    state: &SessionState,
    home: Option<&Path>,
    stored: Option<AutoStop>,
) -> Option<AutoStopView> {
    let from_record = match (state, home) {
        (SessionState::Saved, Some(home)) => {
            match read_timed(home.join(NOTE_RECORD_FILE), READ_TIMEOUT) {
                Read::Bytes(bytes) => String::from_utf8(bytes)
                    .ok()
                    .and_then(|text| NoteRecord::parse(&text).ok())
                    .and_then(|read| read.current())
                    .map(|record| record.auto_stop),
                Read::Missing | Read::Failed(_) => None,
            }
        }
        _ => None,
    };
    from_record.unwrap_or(stored).map(AutoStopView::from)
}

#[derive(Serialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DocLine {
    Turn {
        position_ms: u64,
        speaker: Option<u32>,
        text: String,
    },
    /// Between segments; `at_ms` is where the earlier segment ends, and
    /// `wall_start` (RFC 3339) is when the next segment started (KTD12).
    Gap {
        at_ms: u64,
        duration_ms: u64,
        wall_start: Option<String>,
    },
    /// Between segments, where the user paused the note (KTD5 of the pause
    /// plan).
    Pause {
        duration_ms: u64,
    },
    Silence {
        duration_ms: u64,
    },
    /// A line in free text, for example from an agent edit (R7, KTD7). It
    /// has no time.
    Text {
        text: String,
    },
}

#[derive(Serialize, Type)]
pub struct SummaryView {
    /// Markdown.
    pub body: String,
    /// Summarization failed and this stands in for it.
    pub stub: bool,
    pub host: Option<String>,
    pub model: Option<String>,
    /// The name of the prompt that made the summary. A summary made before
    /// prompts had names, and a stub, have none.
    pub prompt: Option<String>,
    /// The id of the prompt that made the summary (KTD4). A summary made
    /// before prompt ids were recorded, and a stub, have none.
    pub prompt_id: Option<String>,
}

#[derive(Serialize, Type)]
pub struct SessionDocument {
    pub has_speakers: bool,
    pub lines: Vec<DocLine>,
    /// The text of `transcript.md`, which the Transcript tab copies (R17).
    /// Empty, with no `lines`, when the note has no `transcript.md`.
    pub transcript_markdown: String,
    pub summary: Option<SummaryView>,
}

/// The entry of `record`. The storage flag and the remote state come from
/// the latest library scan in `status`: the entry reads no folder.
fn entry(
    record: &SessionRecord,
    segments: &[session_core::Segment],
    stage: Option<Stage>,
    status: &LibraryStatus,
    waits: &Waits,
) -> SessionEntry {
    let waits_for = waits
        .of(&record.id, &record.state, stage)
        .map(WaitView::from);
    let stage = match &record.state {
        SessionState::ProcessingFailed { stage, .. } => Some(*stage),
        SessionState::Processing { .. } => stage,
        _ => None,
    };
    SessionEntry {
        id: record.id.clone(),
        started: record.start(segments).to_rfc3339(),
        duration_ms: segments.iter().map(|s| s.duration_ms).sum(),
        state: record.state.name().to_string(),
        stage: stage.map(stage_name),
        title: record.title.as_ref().map(|t| t.text.clone()),
        found_speakers: record.found_speakers,
        storage_unavailable: storage_unavailable(status, record),
        remote: status.remote(record).map(RemoteView::from),
        note_type: pipeline::type_move::shown_type(record).0,
        tags: record.tags.clone(),
        problem: status
            .note(&record.id)
            .problem
            .as_ref()
            .map(NoteProblemView::from),
        waits_for,
    }
}

fn storage_unavailable(status: &LibraryStatus, record: &SessionRecord) -> bool {
    status.storage_unavailable(&record.id, record.home_path.as_deref().map(Path::new))
}

/// Every session but the discarded ones: the switcher's list, newest first.
/// The storage flag comes from the latest library scan: the list reads no
/// folder.
#[tauri::command]
pub async fn list_sessions(
    capture: State<'_, Arc<CaptureManager>>,
    processing: State<'_, Arc<ProcessingManager>>,
) -> Result<Vec<SessionEntry>, String> {
    let (capture, processing) = (Arc::clone(&capture), Arc::clone(&processing));
    blocking(move || session_entries(&capture, &processing)).await
}

/// The body of [`list_sessions`]. It runs on a blocking thread.
fn session_entries(
    capture: &CaptureManager,
    processing: &ProcessingManager,
) -> Result<Vec<SessionEntry>, String> {
    let status = processing.library_status();
    // The waits read the capture state, so they come before the store lock.
    let waits = processing.waits();
    let store = capture.shared_store();
    let store = store.lock().unwrap_or_else(|e| e.into_inner());
    let records = store.sessions().map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for record in records.iter().rev() {
        if record.state != SessionState::Discarded {
            let segments = store.segments(&record.id).map_err(|e| e.to_string())?;
            let stage = store.current_stage(&record.id).map_err(|e| e.to_string())?;
            out.push(entry(record, &segments, stage, status, &waits));
        }
    }
    Ok(out)
}

/// A note folder whose files give no note, in the notice on Home (R6).
#[derive(Serialize, Clone, PartialEq, Eq, Debug, Type)]
pub struct ProblemNote {
    /// The title of the note, or the name of its folder when the note has
    /// no known title.
    pub name: String,
    pub problem: NoteProblemView,
}

/// A note that the last conversion could not convert (R10).
#[derive(Serialize, Clone, PartialEq, Eq, Debug, Type)]
pub struct FailedNote {
    /// The title of the note, or the name of its folder.
    pub name: String,
    pub reason: String,
}

/// The Convert notice of Home (R11, F3). It shows only while the storage
/// folder has a note in the old layout.
#[derive(Serialize, Clone, PartialEq, Eq, Debug, Type)]
pub struct ConversionNotice {
    /// The number of notes in the old layout.
    pub old_notes: u32,
    /// A conversion runs now.
    pub running: bool,
    /// The number of notes that the last conversion skipped, because a
    /// computer worked on them. A later run converts them.
    pub skipped: u32,
    /// The notes that the last conversion could not convert and that are
    /// still old.
    pub failed: Vec<FailedNote>,
}

/// The library notices of Home, from the latest library scans (KTD14).
/// In the normal case each part is empty, and Home then shows nothing.
#[derive(Serialize, Clone, PartialEq, Eq, Debug, Type)]
pub struct LibraryNotices {
    /// `None` when the storage folder has no note in the old layout: then
    /// no conversion control shows (R11).
    pub conversion: Option<ConversionNotice>,
    /// The note folders whose files have given no note for about one
    /// minute, sorted by folder (R6).
    pub problems: Vec<ProblemNote>,
    /// The notices of the audio import.
    pub imports: ImportNotices,
}

/// The notices of the audio import (R20, R22). Each part shows only when
/// the user must act or an import failed. An import that waits for a
/// download or a recording shows no notice (R21).
#[derive(Serialize, Clone, PartialEq, Eq, Debug, Default, Type)]
pub struct ImportNotices {
    /// The path of the watched folder when it stays unavailable after
    /// several scans. `None` when the folder is watched or off.
    pub watched_folder: Option<String>,
    /// The names of the files whose import waits for free space (KTD9).
    pub waiting_for_space: Vec<String>,
    /// The files that the decoder refused on this computer since the
    /// launch, and that the user did not dismiss (R12a).
    pub failed: Vec<FailedImport>,
}

/// A file that the decoder refused (R12a).
#[derive(Serialize, Clone, PartialEq, Eq, Debug, Type)]
pub struct FailedImport {
    /// The id of the attempt. Dismiss uses it.
    pub note_id: String,
    /// The name of the file, with no folder.
    pub file_name: String,
}

/// The import notices from the facts of the import worker (`notices`) and
/// the watched folder status (`watched`). `name_of` gives the file name of
/// an import note; a note with no name shows nothing.
fn import_notices_of(
    notices: &Notices,
    watched: &WatchedFolderStatus,
    name_of: impl Fn(&str) -> Option<String>,
) -> ImportNotices {
    ImportNotices {
        watched_folder: match watched {
            WatchedFolderStatus::Unavailable { path } => Some(path.clone()),
            WatchedFolderStatus::Off | WatchedFolderStatus::Watching { .. } => None,
        },
        waiting_for_space: notices.disk.iter().filter_map(|id| name_of(id)).collect(),
        failed: notices
            .failed
            .iter()
            .map(|f| FailedImport {
                note_id: f.note_id.clone(),
                file_name: f.file_name.clone(),
            })
            .collect(),
    }
}

/// The state of the conversion on this computer (U5). It stays in memory
/// only.
#[derive(Default)]
pub struct Conversion(std::sync::Mutex<ConversionState>);

#[derive(Default, Clone)]
struct ConversionState {
    running: bool,
    /// The notes that the last run skipped.
    skipped: Vec<String>,
    /// The notes that the last run could not convert, with their folders
    /// and reasons.
    failed: Vec<(String, PathBuf, String)>,
}

impl Conversion {
    fn lock(&self) -> std::sync::MutexGuard<'_, ConversionState> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// The title of the row `id` in `records`, else the name of `folder`.
fn note_name(records: &[SessionRecord], id: Option<&str>, folder: &Path) -> String {
    id.and_then(|id| records.iter().find(|r| r.id == id))
        .and_then(|r| r.title.as_ref().map(|t| t.text.clone()))
        .unwrap_or_else(|| {
            folder.file_name().map_or_else(
                || folder.to_string_lossy().into_owned(),
                |n| n.to_string_lossy().into_owned(),
            )
        })
}

/// The notices of the library: the old notes and the last conversion
/// (`conversion`), and the reported problems in `status`. Each note is
/// named by the title of its row in `records`, else by its folder name.
fn library_notices_of(
    status: &LibraryStatus,
    conversion: &ConversionState,
    records: &[SessionRecord],
    imports: ImportNotices,
) -> LibraryNotices {
    let old = status.old_layout_notes();
    let still_old = |id: &str| old.iter().any(|(old_id, _)| old_id == id);
    let conversion = (!old.is_empty()).then(|| ConversionNotice {
        old_notes: u32::try_from(old.len()).unwrap_or(u32::MAX),
        running: conversion.running,
        skipped: u32::try_from(conversion.skipped.iter().filter(|id| still_old(id)).count())
            .unwrap_or(u32::MAX),
        failed: conversion
            .failed
            .iter()
            .filter(|(id, _, _)| still_old(id))
            .map(|(id, folder, reason)| FailedNote {
                name: note_name(records, Some(id), folder),
                reason: reason.clone(),
            })
            .collect(),
    });
    let problems = status
        .problems()
        .into_iter()
        .map(|reported| ProblemNote {
            name: note_name(records, reported.known_id.as_deref(), &reported.path),
            problem: NoteProblemView::from(&reported.problem),
        })
        .collect();
    LibraryNotices {
        conversion,
        problems,
        imports,
    }
}

/// The library notices of Home (KTD14). They come from the latest library
/// scan: the command reads no folder.
#[tauri::command]
pub async fn library_notices(
    capture: State<'_, Arc<CaptureManager>>,
    processing: State<'_, Arc<ProcessingManager>>,
    conversion: State<'_, Conversion>,
) -> Result<LibraryNotices, String> {
    let (capture, processing) = (Arc::clone(&capture), Arc::clone(&processing));
    let state = conversion.lock().clone();
    blocking(move || {
        let facts = processing.imports().notices();
        let watched = processing.watched_folder_status();
        let named = named_note_ids(processing.library_status(), &state);
        let (records, imports) = {
            let store = capture.shared_store();
            let store = store.lock().unwrap_or_else(|e| e.into_inner());
            let imports = import_notices_of(&facts, &watched, |id| {
                store
                    .import_source(id)
                    .ok()
                    .flatten()
                    .map(|source| source.source_name)
            });
            let records = named
                .iter()
                .filter_map(|id| store.session(id).transpose())
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?;
            (records, imports)
        };
        Ok(library_notices_of(
            processing.library_status(),
            &state,
            &records,
            imports,
        ))
    })
    .await
}

/// The ids of the notes that the library notices can name: the notes that
/// the last conversion could not convert, and the notes of the reported
/// problems.
fn named_note_ids(status: &LibraryStatus, conversion: &ConversionState) -> Vec<String> {
    let mut ids: Vec<String> = conversion
        .failed
        .iter()
        .map(|(id, _, _)| id.clone())
        .chain(status.problems().into_iter().filter_map(|p| p.known_id))
        .collect();
    ids.sort();
    ids.dedup();
    ids
}

/// The user dismissed the notice of the failed import `note_id`. The
/// notice does not come back; a new attempt of the file gives a new one.
#[tauri::command]
pub fn dismiss_import_failure(processing: State<'_, Arc<ProcessingManager>>, note_id: String) {
    processing.imports().dismiss(&note_id);
}

/// Convert the notes in the old layout to the new layout (U5, R10, R12).
/// Only the user starts it, from the Convert notice. A note that a
/// computer works on now is skipped. The notices show the result: the
/// conversion sends a library change when it ends.
#[tauri::command]
pub async fn convert_old_notes(
    processing: State<'_, Arc<ProcessingManager>>,
    conversion: State<'_, Conversion>,
) -> Result<(), String> {
    {
        let mut state = conversion.lock();
        if state.running {
            return Ok(());
        }
        state.running = true;
    }
    let processing = Arc::clone(&processing);
    let report = tauri::async_runtime::spawn_blocking(move || processing.convert_old_notes()).await;
    let mut state = conversion.lock();
    state.running = false;
    let report = report.map_err(|e| e.to_string())?;
    state.skipped = report.skipped;
    state.failed = report.failed;
    Ok(())
}

fn has_files(dir: &Path) -> bool {
    std::fs::read_dir(dir).is_ok_and(|mut d| d.next().is_some())
}

#[tauri::command]
pub async fn session_detail(
    app: AppHandle,
    capture: State<'_, Arc<CaptureManager>>,
    processing: State<'_, Arc<ProcessingManager>>,
    note_id: String,
) -> Result<SessionDetail, String> {
    let (capture, processing) = (Arc::clone(&capture), Arc::clone(&processing));
    blocking(move || detail_of(app, capture, processing, note_id)).await
}

/// The body of [`session_detail`]. It runs on a blocking thread.
fn detail_of(
    app: AppHandle,
    capture: Arc<CaptureManager>,
    processing: Arc<ProcessingManager>,
    note_id: String,
) -> Result<SessionDetail, String> {
    let shared = capture.shared_store();
    let e = |e: pipeline::StageError| e.to_string();
    // The waits read the capture state, so they come before the store lock.
    let waits = processing.waits();
    let (record, segments, saving, audio, transcript, again, stored_stop) = {
        let store = shared.lock().unwrap_or_else(|e| e.into_inner());
        let record = store
            .session(&note_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("no note {note_id}"))?;
        let segments = store.segments(&note_id).map_err(|e| e.to_string())?;
        // A completed session has finished saving; only one still saving
        // refuses a resume.
        let saving = record.state != SessionState::Saved
            && pipeline::save::begun(&store, &note_id).map_err(e)?;
        let audio = pipeline::save::audio_state(&store, &note_id).map_err(e)?;
        let transcript = transcript_view(&store, &note_id)?;
        let again = store
            .transcribe_again_marks(&note_id)
            .map_err(|e| e.to_string())?;
        let stored_stop = store.auto_stop(&note_id).map_err(|e| e.to_string())?;
        (
            record,
            segments,
            saving,
            audio,
            transcript,
            again,
            stored_stop,
        )
    };
    // The record read is outside the store lock: the storage folder can be
    // slow.
    let auto_stop = auto_stop_of(
        &record.state,
        record.home_path.as_deref().map(Path::new),
        stored_stop,
    );
    let audio_intact = audio == pipeline::save::AudioState::Present;
    let snapshot = pipeline::progress::snapshot(&shared, &note_id).map_err(e)?;

    let resumable = !saving
        && record
            .state
            .transition(&Event::UserResume {
                space_ok: true,
                audio_intact,
            })
            .is_ok()
        && !matches!(record.state, SessionState::Capturing);

    let (failed_stage, message) = match &record.state {
        SessionState::ProcessingFailed { stage, .. } => (
            Some(*stage),
            pipeline::progress::error(&shared, &note_id, *stage).map_err(e)?,
        ),
        SessionState::Blocked { .. } => (
            None,
            pipeline::progress::error(&shared, &note_id, Stage::Summarize).map_err(e)?,
        ),
        SessionState::AwaitingDestination { problem, .. } => (None, Some(problem.clone())),
        _ => (None, None),
    };
    let summary_problem: Option<String> = pipeline::checkpoint::get(
        &shared,
        &note_id,
        Stage::Summarize,
        pipeline::save::SUMMARY_FAILED,
    )
    .map_err(e)?;

    let s = settings::get_settings(&app);
    let endpoint = EndpointView::of(&s);

    let working = capture.working_root().join(&note_id);
    let (audio_kept, transcript_kept) = match &record.home_path {
        Some(path) => (
            has_files(&Path::new(path).join("audio")),
            Path::new(path)
                .join(pipeline::join::TRANSCRIPT_FILE)
                .exists(),
        ),
        None => (
            has_files(&working.join("audio")) || has_files(&working.join(pipeline::RECOVERY_DIR)),
            working.join(pipeline::join::TRANSCRIPT_FILE).exists(),
        ),
    };

    let status = processing.library_status();
    let note = status.note(&note_id);
    let record_button = record_button(
        &record,
        !segments.is_empty(),
        saving,
        audio,
        transcript,
        status,
    );
    Ok(SessionDetail {
        entry: entry(&record, &segments, snapshot.current, status, &waits),
        done: snapshot.done.into_iter().map(stage_name).collect(),
        current: snapshot.current.map(stage_name),
        windows_done: snapshot.windows.map(|(d, _)| d as u32),
        windows_total: snapshot.windows.map(|(_, t)| t as u32),
        speakers: snapshot.speakers.map(SpeakerProgressView::from),
        failed_stage: failed_stage.map(stage_name),
        message,
        summary_problem,
        low_coverage: pipeline::verify::low_coverage(&shared, &note_id).map_err(e)?,
        resumable,
        record: record_button,
        home_path: record.home_path.clone(),
        endpoint,
        audio_kept,
        transcript_kept,
        audio: audio.into(),
        transcript,
        asr_model: record.asr_model.clone(),
        live_transcript: record.live_transcript == Some(true),
        transcribe_again: again.model.is_some(),
        regenerating: processing.is_regenerating(&note_id),
        transcribe_again_error: again.error,
        retry_starts_over: pipeline::runner::retry_starts_over(&shared, &note_id).map_err(e)?,
        summary_not_updated: again.summary_error,
        waiting: waiting_parts(&note.waiting),
        conflict_files: file_names(&note.other_versions),
        not_saved_yet: processing.early_homes().problem(&note_id),
        auto_stop,
    })
}

/// A session's notes document and the fingerprint of the `notes.md` that
/// holds it. The editor sends the fingerprint back with each save
/// (KTD10).
#[derive(Serialize, Type)]
pub struct LoadedNotes {
    pub markdown: String,
    pub fingerprint: String,
}

/// A session's notes document, editable whatever its state (R20), with the
/// fingerprint that [`save_session_notes`] checks.
#[tauri::command]
pub async fn load_session_notes(
    capture: State<'_, Arc<CaptureManager>>,
    note_id: String,
) -> Result<LoadedNotes, String> {
    let capture = Arc::clone(&capture);
    blocking(move || {
        let markdown = capture.session_notes(&note_id).map_err(|e| e.to_string())?;
        Ok(LoadedNotes {
            fingerprint: pipeline::save::notes_fingerprint(&markdown),
            markdown,
        })
    })
    .await
}

/// What a notes save did.
#[derive(Serialize, Type)]
#[cfg_attr(test, derive(Debug, PartialEq, Eq))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum NotesSaveResult {
    /// `fingerprint` is the fingerprint of the saved document, which the
    /// editor sends with its next save.
    Saved { fingerprint: String },
    /// Another computer changed `notes.md` after the editor loaded it. The
    /// file keeps that text, and the edit is in the draft file `draft`
    /// beside it. The editor loads the notes again.
    Conflict { draft: String },
    /// Another computer removed the folder of this note with no audio
    /// (R24). The text is in the new note `note_id`, with no audio, and
    /// the old note is gone from Longhand. The page tells the user and
    /// opens the new note. `fingerprint` is the fingerprint of the saved
    /// document.
    NewNote {
        note_id: String,
        fingerprint: String,
    },
}

/// Replace a session's notes document. The editor sends the whole
/// document; on a saved session the home folder's `notes.md` follows (R20).
/// When another computer removed the folder of a note with no audio, the
/// text goes into a new note (R24). The write runs off the main thread,
/// since it can reach a synced folder. `loaded_fingerprint` is the
/// fingerprint that [`load_session_notes`] gave for the document that the
/// editor changed; `None` skips the check.
#[tauri::command]
pub async fn save_session_notes(
    capture: State<'_, Arc<CaptureManager>>,
    processing: State<'_, Arc<ProcessingManager>>,
    note_id: String,
    markdown: String,
    loaded_fingerprint: Option<String>,
) -> Result<NotesSaveResult, String> {
    let capture = Arc::clone(&capture);
    let processing = Arc::clone(&processing);
    tauri::async_runtime::spawn_blocking(move || {
        save_notes_keeping_text(
            &capture,
            &processing,
            &note_id,
            &markdown,
            loaded_fingerprint.as_deref(),
        )
    })
    .await
    .map_err(|e| e.to_string())?
}

/// The notes save of [`save_session_notes`]. A folder that has another
/// name gets one more save; a folder that is gone makes the new note.
fn save_notes_keeping_text(
    capture: &CaptureManager,
    processing: &Arc<ProcessingManager>,
    note_id: &str,
    markdown: &str,
    loaded: Option<&str>,
) -> Result<NotesSaveResult, String> {
    let claims = processing.claims();
    let store = capture.shared_store();
    let early_homes = processing.early_homes();
    keep_notes_text(
        note_id,
        pipeline::save::notes_fingerprint(markdown),
        || {
            capture
                .save_session_notes(note_id, markdown, loaded, &claims)
                .map_err(|e| e.to_string())
        },
        |new_id| {
            let now = chrono::Local::now().fixed_offset();
            pipeline::save::rescue_notes(&store, note_id, new_id, now).map_err(|e| e.to_string())
        },
        |step| match step {
            EarlyHomeStep::Cancel(id) => early_homes.cancel(id),
            EarlyHomeStep::Start(id) => early_homes.start(id),
        },
    )
}

/// A step of [`keep_notes_text`] on the early write job of a note.
#[derive(Debug, Clone, PartialEq, Eq)]
enum EarlyHomeStep<'a> {
    /// Stop the job of the note.
    Cancel(&'a str),
    /// Start the job of the note again, or for the first time.
    Start(&'a str),
}

/// The steps of [`save_notes_keeping_text`] for the note `note_id`,
/// with the notes save `save`, the rescue `rescue` of the notes into the
/// new note that it gets, and the steps `early_home` on the early write
/// jobs. `fingerprint` is the fingerprint of the document that the editor
/// sends.
fn keep_notes_text(
    note_id: &str,
    fingerprint: String,
    mut save: impl FnMut() -> Result<pipeline::save::NotesSave, String>,
    rescue: impl FnOnce(&str) -> Result<pipeline::save::NotesRescue, String>,
    mut early_home: impl FnMut(EarlyHomeStep<'_>),
) -> Result<NotesSaveResult, String> {
    use pipeline::save::{NotesRescue, NotesSave};
    let mut saved = save()?;
    if saved == NotesSave::FolderGone {
        // The early write job must not write into the folder of the note
        // while the rescue reads the storage folder.
        early_home(EarlyHomeStep::Cancel(note_id));
        let new_id = uuid::Uuid::new_v4().to_string();
        let rescued = rescue(&new_id);
        if !matches!(rescued, Ok(NotesRescue::NewNote)) {
            // The note stays: its job syncs the folder again when it can.
            early_home(EarlyHomeStep::Start(note_id));
        }
        match rescued? {
            NotesRescue::Moved => saved = save()?,
            // The store keeps the text until the folder is available.
            NotesRescue::Unavailable => return Err(FOLDER_UNAVAILABLE.to_string()),
            NotesRescue::NewNote => {
                early_home(EarlyHomeStep::Start(&new_id));
                return Ok(NotesSaveResult::NewNote {
                    note_id: new_id,
                    fingerprint,
                });
            }
        }
    }
    Ok(match saved {
        NotesSave::Saved { .. } => NotesSaveResult::Saved { fingerprint },
        NotesSave::Conflict { draft } => NotesSaveResult::Conflict {
            draft: draft.to_string_lossy().into_owned(),
        },
        NotesSave::FolderGone => return Err(FOLDER_UNAVAILABLE.to_string()),
    })
}

/// What a rename did to the session's folder. The title changes in every
/// case.
#[derive(Serialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FolderRenameResult {
    /// The folder already has the name the title gives.
    Unchanged,
    /// The session records, waits, processes or regenerates its summary:
    /// the folder takes the new name when that ends.
    Later,
    /// The folder has the new name at `path`.
    Moved { path: String },
    /// The folder could not be renamed and keeps its old name.
    Kept { message: String },
}

impl From<FolderRename> for FolderRenameResult {
    fn from(rename: FolderRename) -> Self {
        match rename {
            FolderRename::Unchanged => Self::Unchanged,
            FolderRename::Later => Self::Later,
            FolderRename::Moved(path) => Self::Moved {
                path: path.to_string_lossy().into_owned(),
            },
            FolderRename::Kept(message) => Self::Kept { message },
        }
    }
}

/// Rename a session (R9, R35): `title` is stored as the user's title, and
/// an empty title clears it. The folder of a saved, idle session takes
/// the new name now; any other session's folder takes it later. The rename
/// runs off the main thread, since it can reach a synced folder.
#[tauri::command]
pub async fn rename_session(
    processing: State<'_, Arc<ProcessingManager>>,
    note_id: String,
    title: String,
) -> Result<FolderRenameResult, String> {
    let processing = Arc::clone(&processing);
    tauri::async_runtime::spawn_blocking(move || {
        processing
            .rename_session(&note_id, &title)
            .map(FolderRenameResult::from)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// What a type change did (R5). The note has the new type in every case
/// but `Unchanged`.
#[derive(Serialize, Type, Debug, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TypeChangeResult {
    /// The note has this type already. A waiting change back to the type
    /// of its folder is cleared.
    Unchanged,
    /// The home folder is in the folder of the new type, or is made there
    /// when the note writes its folder.
    Done,
    /// A computer records or processes the note: its folder moves when the
    /// note is free.
    Later,
    /// The folder could not move now. It moves later. The text says why.
    Kept { message: String },
}

impl From<pipeline::type_move::TypeChange> for TypeChangeResult {
    fn from(change: pipeline::type_move::TypeChange) -> Self {
        use pipeline::type_move::TypeChange;
        match change {
            TypeChange::Unchanged => Self::Unchanged,
            TypeChange::NoFolder | TypeChange::Moved(_) => Self::Done,
            TypeChange::Later => Self::Later,
            TypeChange::Kept(message) => Self::Kept { message },
        }
    }
}

/// Change the type of a note to `note_type`, or to General for `None`
/// (R5). The type must be a valid type of the effective list (KTD8,
/// KTD9). The app shows the new type at once. The folder of a note that no
/// computer works on moves now, and any other folder moves later. The
/// change runs off the main thread, since it can reach a synced folder.
#[tauri::command]
pub async fn set_note_type(
    app: AppHandle,
    processing: State<'_, Arc<ProcessingManager>>,
    shared: State<'_, Arc<crate::managers::shared::SharedSettingsManager>>,
    note_id: String,
    note_type: Option<String>,
) -> Result<TypeChangeResult, String> {
    let to = match note_type {
        None => None,
        Some(name) => {
            let folders = crate::commands::settings::storage_folders(&app)?;
            Some(crate::commands::capture::named_type(
                &shared.note_types(&folders),
                &name,
            )?)
        }
    };
    let processing = Arc::clone(&processing);
    tauri::async_runtime::spawn_blocking(move || {
        processing
            .change_note_type(&note_id, to.as_deref())
            .map(TypeChangeResult::from)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Add the tags `add` to a note and remove the tags `remove` (R10, R15).
/// This works during a recording and during processing. A tag of `add`
/// whose key the note has already changes nothing, and `remove` removes the
/// tags with the same key (R30). Returns the tags of the note after the
/// edit. The edit runs off the main thread, since it can reach a synced
/// folder.
#[tauri::command]
pub async fn set_note_tags(
    processing: State<'_, Arc<ProcessingManager>>,
    note_id: String,
    add: Vec<String>,
    remove: Vec<String>,
) -> Result<Vec<String>, String> {
    let add = add
        .iter()
        .map(|tag| pipeline::tags::check_tag(tag))
        .collect::<Result<Vec<_>, _>>()?;
    let processing = Arc::clone(&processing);
    tauri::async_runtime::spawn_blocking(move || processing.set_note_tags(&note_id, &add, &remove))
        .await
        .map_err(|e| e.to_string())?
}

/// One tag of the tag list (R12, KTD10).
#[derive(Serialize, Clone, Debug, PartialEq, Eq, Type)]
pub struct TagEntry {
    /// The spelling on the note with the earliest start that has the tag
    /// (R30).
    pub text: String,
    /// The key of the tag: the text with no spaces at its ends or around
    /// `::`, in lower case. Two tags with one key are the same tag.
    pub key: String,
    /// The number of notes with the tag (R31).
    pub count: u32,
}

impl From<pipeline::tags::TagCount> for TagEntry {
    fn from(tag: pipeline::tags::TagCount) -> Self {
        Self {
            text: tag.text,
            key: tag.key,
            count: u32::try_from(tag.count).unwrap_or(u32::MAX),
        }
    }
}

/// The tag list (R12): each tag that is on at least one note, sorted by its
/// text. This reads the store only.
#[tauri::command]
pub async fn list_tags(capture: State<'_, Arc<CaptureManager>>) -> Result<Vec<TagEntry>, String> {
    let store = capture.shared_store();
    blocking(move || tag_entries(&store)).await
}

/// The tag list of the store `store`.
pub fn tag_entries(store: &pipeline::SharedStore) -> Result<Vec<TagEntry>, String> {
    let store = pipeline::lock(store);
    pipeline::tags::tag_list(&store)
        .map(|list| list.into_iter().map(TagEntry::from).collect())
        .map_err(|e| e.to_string())
}

/// The live transcript of a note so far: its saved parts and the text of
/// the open part (KTD10). The Transcript tab reads it when it opens during
/// recording, and then follows the live events.
#[tauri::command]
pub async fn live_transcript(
    capture: State<'_, Arc<CaptureManager>>,
    live: State<'_, Arc<LiveManager>>,
    note_id: String,
) -> Result<LiveTranscript, String> {
    let (store, live) = (capture.shared_store(), Arc::clone(&live));
    blocking(move || live.transcript(&store, &note_id)).await
}

/// The outline of a note: the live outline while the note records, else the
/// saved outline (R1, R19 of the live outline plan).
#[tauri::command]
pub async fn note_outline(
    outline: State<'_, Arc<OutlineManager>>,
    note_id: String,
) -> Result<OutlineView, String> {
    let outline = Arc::clone(&outline);
    blocking(move || outline.view(&note_id)).await
}

/// Turn the live outline of the note that records on or off (R12).
#[tauri::command]
pub async fn set_live_outline(
    outline: State<'_, Arc<OutlineManager>>,
    note_id: String,
    on: bool,
) -> Result<OutlineView, String> {
    let outline = Arc::clone(&outline);
    blocking(move || outline.set_on(&note_id, on)).await
}

/// Put the newest speech into the live outline now, with no wait for the
/// next update.
#[tauri::command]
pub async fn update_live_outline(
    outline: State<'_, Arc<OutlineManager>>,
    note_id: String,
) -> Result<OutlineView, String> {
    let outline = Arc::clone(&outline);
    blocking(move || outline.update_now(&note_id)).await
}

/// The saved transcript and summary, read from the session's folder.
#[tauri::command]
pub async fn session_document(
    capture: State<'_, Arc<CaptureManager>>,
    note_id: String,
) -> Result<SessionDocument, String> {
    let store = capture.shared_store();
    blocking(move || {
        let home = {
            let store = store.lock().unwrap_or_else(|e| e.into_inner());
            store
                .session(&note_id)
                .map_err(|e| e.to_string())?
                .and_then(|r| r.home_path)
                .ok_or_else(|| "this note has not finished processing yet".to_string())?
        };
        read_document(Path::new(&home))
    })
    .await
}

/// The documents of the note folder `folder`, as they are on disk. While
/// the sync delivers the files, a document can differ from its fingerprint
/// in `session.md`. The note then shows the file that is there, with no
/// error (R6). Each read stops after [`READ_TIMEOUT`].
fn read_document(folder: &Path) -> Result<SessionDocument, String> {
    // `None` when the file is not there.
    let text = |name: &str| match read_timed(folder.join(name), READ_TIMEOUT) {
        Read::Bytes(bytes) => String::from_utf8(bytes)
            .map(Some)
            .map_err(|e| e.to_string()),
        Read::Missing => Ok(None),
        Read::Failed(why) => Err(format!(
            "could not read {name} in {}: {why}",
            folder.display()
        )),
    };
    let files = match read_note(folder, READ_TIMEOUT) {
        NoteRead::Note(files) => *files,
        NoteRead::Unreadable(why) => {
            return Err(format!(
                "could not read the note in {}: {why}",
                folder.display()
            ));
        }
        NoteRead::Invalid(invalid) => {
            return Err(format!(
                "could not read the note in {}: {invalid}",
                folder.display()
            ));
        }
        NoteRead::NotANote | NoteRead::WaitingForRecord => {
            return Err(format!("{NOTE_RECORD_FILE} is not in {}", folder.display()));
        }
    };
    let summary_markdown = text(pipeline::summarize::SUMMARY_FILE).ok().flatten();
    let summary = summary_of(&files, summary_markdown.as_deref()).map(summary_view);
    // A note whose transcript was removed has no `transcript.md`. The note
    // then shows its summary, with no transcript and no lines (KTD11 of the
    // transcript removal plan).
    let Some(transcript_markdown) = text(pipeline::join::TRANSCRIPT_FILE)? else {
        return Ok(SessionDocument {
            has_speakers: false,
            lines: Vec::new(),
            transcript_markdown: String::new(),
            summary,
        });
    };
    let transcript = Transcript::parse(&transcript_markdown);
    Ok(SessionDocument {
        has_speakers: transcript.has_speakers,
        lines: doc_lines(&files.doc, transcript),
        transcript_markdown,
        summary,
    })
}

/// The summary of a note, from its `summary.md` text. In the new layout,
/// the summary data comes from `longhand.json` and the file is the body
/// (R1). In the old layout, the data is the frontmatter of `summary.md`
/// (KTD6). `None` when the note has no summary or no summary data.
fn summary_of(files: &NoteFiles, text: Option<&str>) -> Option<Summary> {
    let text = text?;
    match files.layout {
        Layout::New => Some(Summary {
            meta: files.record.summary.clone()?,
            // A frontmatter that an agent added is not shown (KTD7).
            body: Summary::body_of(text).to_string(),
        }),
        Layout::Old => Summary::parse(text).ok(),
    }
}

/// Transcript lines, each gap placed at the end of the segment before it
/// and given the wall-clock start of the segment after it. Gap and pause
/// lines pair in order with the segment pairs that have such a line. Next
/// to a cut, the gap starts after the audio removed from the end of the
/// segment before it, and ends before the audio removed from the start of
/// the segment after it (KTD21 of the forgotten-recording plan).
fn doc_lines(doc: &SessionDoc, transcript: Transcript) -> Vec<DocLine> {
    let mut ordered: Vec<session_core::Segment> = doc
        .segments
        .iter()
        .map(session_core::Segment::from)
        .collect();
    ordered.sort_by_key(|s| s.offset_ms);
    let pairs: Vec<(u64, String)> = ordered
        .windows(2)
        .filter(|pair| session_core::folder::rest_between(&pair[0], &pair[1]).is_some())
        .map(|pair| {
            let wall_start =
                pair[1].wall_start - chrono::TimeDelta::milliseconds(pair[1].cut_before_ms as i64);
            (
                pair[0].end_ms() + pair[0].cut_after_ms,
                wall_start.to_rfc3339(),
            )
        })
        .collect();
    let mut gaps = pairs.into_iter();
    transcript
        .lines
        .into_iter()
        .map(|line| match line {
            TranscriptLine::Turn {
                position_ms,
                speaker,
                text,
            } => DocLine::Turn {
                position_ms,
                speaker,
                text,
            },
            TranscriptLine::Gap { duration_ms } => {
                let (at_ms, wall_start) =
                    gaps.next().map_or((0, None), |(at, wall)| (at, Some(wall)));
                DocLine::Gap {
                    at_ms,
                    duration_ms,
                    wall_start,
                }
            }
            TranscriptLine::Pause { duration_ms } => {
                // A pause line is also between two segments: it takes its
                // pair, so that a later gap gets the pair after it.
                gaps.next();
                DocLine::Pause { duration_ms }
            }
            TranscriptLine::Silence { duration_ms } => DocLine::Silence { duration_ms },
            TranscriptLine::Text { text } => DocLine::Text { text },
        })
        .collect()
}

fn summary_view(summary: Summary) -> SummaryView {
    let body = summary.body;
    match summary.meta {
        SummaryMeta::Complete {
            endpoint_host,
            model,
            prompt_name,
            prompt_id,
        } => SummaryView {
            body,
            stub: false,
            host: Some(endpoint_host),
            model: Some(model),
            prompt: prompt_name,
            prompt_id,
        },
        SummaryMeta::Stub { .. } => SummaryView {
            body,
            stub: true,
            host: None,
            model: None,
            prompt: None,
            prompt_id: None,
        },
    }
}

/// Why a delete did not complete (R8, R33). Nothing after the failed step
/// changed.
#[derive(Debug, Serialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DeleteSessionError {
    /// The session records, is processed, or has its summary regenerated.
    /// Nothing changed.
    Busy { message: String },
    /// `path` cannot go to the Trash (R33). It and the session remain, and
    /// `delete_session_permanently` can delete them. When `path` is the home
    /// folder, which goes first, nothing changed.
    CannotMoveToTrash { path: String, reason: String },
    /// A permanent delete or the store failed.
    Failed { message: String },
}

fn busy_message(state: &str) -> String {
    match state {
        "capturing" => "This note is recording. Stop the recording before you delete it.",
        "interrupted" => {
            "This note's recording was interrupted. Stop it before you delete the note."
        }
        "queued" => {
            "This note is waiting to be processed. You can delete it when processing is done."
        }
        "regenerating" => {
            "This note's summary is being made again. You can delete it when that is done."
        }
        "moving" => {
            "This note is being moved to the new storage folder. You can delete it when that is done."
        }
        IN_USE_REASON => {
            "This note is recording or being processed on another computer. You can delete it when that is done."
        }
        _ => "This note is being processed. You can delete it when processing is done.",
    }
    .to_string()
}

/// How a delete removes a directory.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Removal {
    Trash,
    Permanent,
}

fn delete_error(error: session_core::DeleteError, removal: Removal) -> DeleteSessionError {
    use session_core::DeleteError;
    match error {
        DeleteError::Busy { state } => DeleteSessionError::Busy {
            message: busy_message(state),
        },
        DeleteError::Remove { path, message } if removal == Removal::Trash => {
            DeleteSessionError::CannotMoveToTrash {
                path: path.to_string_lossy().into_owned(),
                reason: message,
            }
        }
        DeleteError::Remove { path, message } => DeleteSessionError::Failed {
            message: format!("Could not delete {}: {message}", path.display()),
        },
        DeleteError::InvalidId => DeleteSessionError::Failed {
            message: "This note cannot be deleted in Longhand.".to_string(),
        },
        DeleteError::Store(e) => DeleteSessionError::Failed {
            message: e.to_string(),
        },
    }
}

/// Move a directory to the Trash (KTD9). On macOS, NSFileManager does it:
/// the default Finder method runs AppleScript and asks for Automation
/// permission.
pub(crate) fn move_to_trash(path: &Path) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    let context = {
        use trash::macos::{DeleteMethod, TrashContextExtMacos};
        let mut context = trash::TrashContext::default();
        context.set_delete_method(DeleteMethod::NsFileManager);
        context
    };
    #[cfg(not(target_os = "macos"))]
    let context = trash::TrashContext::default();
    context.delete(path).map_err(|e| match e {
        trash::Error::Unknown { description } | trash::Error::Os { description, .. } => description,
        other => other.to_string(),
    })
}

fn remove_permanently(path: &Path) -> Result<(), String> {
    std::fs::remove_dir_all(path).map_err(|e| e.to_string())
}

/// The work on the note `id` on another computer, as the latest library
/// scan found it (KTD5).
fn remote_of(
    store: &pipeline::SharedStore,
    status: &LibraryStatus,
    id: &str,
) -> Option<RemoteView> {
    let record = store
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .session(id)
        .ok()
        .flatten()?;
    status.remote(&record).map(RemoteView::from)
}

/// Whether a saved note `id` is in use on another computer at `now`, from
/// its folder: Delete waits for it (R21). A note that records or is
/// processed on this computer has the marker of one of `own_runs`, which
/// does not count.
/// A folder that cannot be read does not refuse the delete: the delete
/// then reports what it cannot do. Delete of a note that another computer
/// did not finish is allowed (R23): it has no fresh marker.
fn in_use_elsewhere(
    store: &pipeline::SharedStore,
    own_runs: &[String],
    id: &str,
    now: chrono::DateTime<chrono::FixedOffset>,
) -> bool {
    let record = store
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .session(id)
        .ok()
        .flatten();
    record.is_some_and(|r| {
        r.state == SessionState::Saved && folder_in_use(&r, own_runs, now) == Ok(true)
    })
}

/// Remove a session on a blocking thread: the Trash call on Windows uses
/// COM, and a folder on a network volume can be slow.
async fn delete(
    capture: &CaptureManager,
    processing: &ProcessingManager,
    note_id: String,
    removal: Removal,
) -> Result<(), DeleteSessionError> {
    let store = capture.shared_store();
    let working = capture.working_root().join(&note_id);
    let claims = processing.claims();
    let early_homes = Arc::clone(processing.early_homes());
    let imports = Arc::clone(processing.imports());
    let in_use_by_scan =
        remote_of(&store, processing.library_status(), &note_id) == Some(RemoteView::InUse);
    let own_runs = processing.own_runs().to_vec();
    let remove = match removal {
        Removal::Trash => move_to_trash,
        Removal::Permanent => remove_permanently,
    };
    tauri::async_runtime::spawn_blocking(move || {
        let now = chrono::Local::now().fixed_offset();
        if in_use_by_scan || in_use_elsewhere(&store, &own_runs, &note_id, now) {
            return Err(delete_error(
                session_core::DeleteError::Busy {
                    state: IN_USE_REASON,
                },
                removal,
            ));
        }
        // The early write job writes nothing more into the folder of the
        // note after this (KTD4).
        early_homes.cancel(&note_id);
        // An importing note: the journal records the delete first. The
        // import worker stops its conversion and records the file after the
        // row is gone, so the file does not come back. When the delete
        // fails, the import continues (KTD6 of the audio import plan).
        imports
            .delete_note(&note_id, || {
                session_core::jobs::delete_session(&store, &note_id, &working, &claims, remove)
            })
            .map_err(|e| {
                log::error!("could not record the delete of the import of {note_id}: {e}");
                DeleteSessionError::Failed {
                    message: IMPORT_DELETE_FAILED.to_string(),
                }
            })?
            .inspect(|()| log::info!("deleted session {note_id} ({removal:?})"))
            .map_err(|e| delete_error(e, removal))
    })
    .await
    .map_err(|e| DeleteSessionError::Failed {
        message: e.to_string(),
    })?
}

/// The message when the delete of an importing note cannot be recorded.
const IMPORT_DELETE_FAILED: &str =
    "Longhand could not delete this note while it imports. Try again.";

/// Move the session's folder to the Trash and remove the session from
/// Longhand (R8). Refused while it records or is processed.
#[tauri::command]
pub async fn delete_session(
    capture: State<'_, Arc<CaptureManager>>,
    processing: State<'_, Arc<ProcessingManager>>,
    note_id: String,
) -> Result<(), DeleteSessionError> {
    delete(&capture, &processing, note_id, Removal::Trash).await
}

/// Delete the session's folder permanently, for a folder that cannot go
/// to the Trash (R33).
#[tauri::command]
pub async fn delete_session_permanently(
    capture: State<'_, Arc<CaptureManager>>,
    processing: State<'_, Arc<ProcessingManager>>,
    note_id: String,
) -> Result<(), DeleteSessionError> {
    delete(&capture, &processing, note_id, Removal::Permanent).await
}

/// What leaving a note did (R18).
#[derive(Debug, Serialize, Type, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LeaveOutcome {
    /// The note was empty: the note and its home folder are gone.
    Removed,
    /// The note stays: it is not empty, or another computer can have used
    /// it, or its storage folder is not available.
    Kept,
}

/// The user left the note `note_id` (R18): the main window shows
/// another view or closes, or the user starts a new note. An empty note
/// that this computer started goes, with its home folder, when every check
/// passes. The frontend calls it when the shown note changes and when the
/// main window hides or closes. The note stays when [`ShownNote`] names it:
/// the user opened the note again before the removal ended.
#[tauri::command]
pub async fn leave_note(
    capture: State<'_, Arc<CaptureManager>>,
    processing: State<'_, Arc<ProcessingManager>>,
    shown: State<'_, ShownNote>,
    note_id: String,
) -> Result<LeaveOutcome, String> {
    let capture = Arc::clone(&capture);
    let processing = Arc::clone(&processing);
    let shown = shown.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        leave(&capture, &processing, &note_id, &|id| shown.shows(id))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// [`leave_note`] on the calling thread, for a note that is left while the
/// main window still shows it. The recording shortcut calls it for the
/// shown note before it starts a new note. It reads the storage folder:
/// call it off the main thread.
pub fn leave_note_now(
    capture: &CaptureManager,
    processing: &ProcessingManager,
    note_id: &str,
) -> Result<LeaveOutcome, String> {
    leave(capture, processing, note_id, &|_| false)
}

/// Leave the note `note_id`. The note stays while `shown(note_id)` is
/// true.
fn leave(
    capture: &CaptureManager,
    processing: &ProcessingManager,
    note_id: &str,
    shown: &dyn Fn(&str) -> bool,
) -> Result<LeaveOutcome, String> {
    Ok(match processing.leave_note_unless_shown(note_id, shown)? {
        pipeline::empty_note::Leave::Removed => {
            // The working folder of a note with no audio is normally gone
            // already.
            let _ = std::fs::remove_dir_all(capture.session_dir(note_id));
            LeaveOutcome::Removed
        }
        pipeline::empty_note::Leave::Kept(why) => {
            log::debug!("the note {note_id} stays after the user left it: {why:?}");
            LeaveOutcome::Kept
        }
    })
}

/// The note that the main window shows (KTD7). The main window keeps its
/// view in the frontend, so the frontend reports each change with
/// [`set_shown_note`]. The recording shortcut reads it (R10) and uses it
/// only while the main window is visible and not minimized. The removal
/// of empty notes reads it too: a note that the window shows stays. A
/// clone reads the same state.
#[derive(Default, Clone)]
pub struct ShownNote(Arc<std::sync::Mutex<Option<String>>>);

impl ShownNote {
    pub fn get(&self) -> Option<String> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// True when the frontend reports that the main window shows `id`.
    pub fn shows(&self, id: &str) -> bool {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).as_deref() == Some(id)
    }

    fn set(&self, id: Option<String>) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = id;
    }
}

/// The main window shows the note `note_id`, or no note (KTD7). The
/// frontend calls it on each view change, and with `None` when the main
/// window hides or closes.
#[tauri::command]
pub fn set_shown_note(shown: State<'_, ShownNote>, note_id: Option<String>) {
    shown.set(note_id);
}

/// Why Remove Audio (R13) or Remove Transcript (R17 of the transcript
/// removal plan) did not complete.
#[derive(Debug, Serialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RemoveAudioFailure {
    /// The removal did not start. Nothing changed.
    Refused { message: String },
    /// The removal started and did not complete for each segment. A
    /// segment that has its marker counts as removed, and the next pass
    /// deletes its file (KTD2).
    Failed { message: String },
}

/// The reason that the guard gives while a Move runs or is paused.
const MOVE_OPEN_REASON: &str = "move open";

/// The reason that the guard gives while another computer uses the note.
const IN_USE_REASON: &str = "in use";

/// The text of a refusal of Remove Audio. `reason` is a state name, a
/// claim name or a guard reason.
fn removal_refusal(reason: &str) -> String {
    refusal_of(reason, "audio")
}

/// The text of a refusal of Remove Audio or Remove Transcript. `thing` is
/// what the action removes: "audio" or "transcript".
fn refusal_of(reason: &str, thing: &str) -> String {
    match reason {
        "capturing" => {
            format!("This note is recording. Stop the recording before you remove its {thing}.")
        }
        "interrupted" => {
            format!("This note’s recording was interrupted. Stop it before you remove its {thing}.")
        }
        "queued" | "processing" | "blocked" => format!(
            "This note is being processed. You can remove its {thing} when processing is done."
        ),
        "regenerating" => format!(
            "This note’s summary is being made again. You can remove its {thing} when that is done."
        ),
        "moving" | MOVE_OPEN_REASON => format!(
            "Longhand is moving your notes. You can remove the {thing} when the move is done."
        ),
        "converting" => format!(
            "Longhand is updating this note’s files. You can remove its {thing} when that is done."
        ),
        "deleting" => "This note is being deleted.".to_string(),
        IN_USE_REASON => "This note is in use on another computer. Try again later.".to_string(),
        _ => format!("You can remove the {thing} of this note only after it is saved."),
    }
}

/// The text of a note whose storage folder is unavailable (R16).
const FOLDER_UNAVAILABLE: &str = "The storage folder for this note is unavailable.";

/// The checks of Remove Audio that the removal step does after its claim
/// and its check that the note is saved. The folder check runs with no
/// store lock, and the store check runs under the store lock.
fn removal_guard() -> pipeline::remove_audio::Guard<
    pipeline::remove_audio::FolderCheck,
    pipeline::remove_audio::StoreCheck,
> {
    pipeline::remove_audio::Guard {
        folder: |record| removal_folder_checks(record, chrono::Local::now().fixed_offset()),
        store: |store, _| removal_store_checks(store),
    }
}

/// The store checks of Remove Audio. The removal pass uses them too (KTD5).
/// The caller holds the store lock.
pub(crate) fn removal_store_checks(store: &session_core::Store) -> Result<(), &'static str> {
    // A Move changes the home folders of the notes (KTD11). When the
    // journal cannot be read, the guard also refuses.
    if !matches!(store.move_journal(), Ok(None)) {
        return Err(MOVE_OPEN_REASON);
    }
    Ok(())
}

/// The folder checks of Remove Audio at the time `now`. The removal pass
/// uses them too (KTD5). They read the home folder, so the caller holds no
/// store lock.
pub(crate) fn removal_folder_checks(
    record: &SessionRecord,
    now: chrono::DateTime<chrono::FixedOffset>,
) -> Result<(), &'static str> {
    // A fresh in-use marker shows that a computer records into or processes
    // the note (KTD4). A folder that cannot be read also refuses. A missing
    // folder is not in use: the step then refuses it as unavailable.
    if let Some(home) = record.home_path.as_deref() {
        match pipeline::in_use::in_use(std::path::Path::new(home), now) {
            Ok(false) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Ok(true) | Err(_) => return Err(IN_USE_REASON),
        }
    }
    Ok(())
}

/// Remove the audio of the note `note_id` with the checks of Remove
/// Audio. The setting of audio removal has no effect here (R13). `sync`
/// controls only the delete of `recognition.jsonl` (KTD8).
fn run_removal(
    store: &pipeline::SharedStore,
    claims: &session_core::jobs::Claims,
    note_id: &str,
    sync: pipeline::remove_audio::NoteSync,
) -> Result<(), RemoveAudioFailure> {
    use pipeline::remove_audio::RemoveAudioError;
    let removal =
        pipeline::remove_audio::remove_audio(store, claims, note_id, removal_guard(), sync)
            .map_err(|e| match e {
                RemoveAudioError::Busy(reason) => RemoveAudioFailure::Refused {
                    message: removal_refusal(reason),
                },
                RemoveAudioError::NoFolder => RemoveAudioFailure::Refused {
                    message: FOLDER_UNAVAILABLE.to_string(),
                },
                RemoveAudioError::Failed(message) => RemoveAudioFailure::Failed {
                    message: format!("Could not remove the audio of this note: {message}"),
                },
            })?;
    if removal.complete() {
        log::info!("removed the audio of session {note_id}");
        return Ok(());
    }
    for segment in &removal.segments {
        log::warn!(
            "the audio {} of session {note_id} was not removed: {:?}",
            segment.audio_file,
            segment.outcome
        );
    }
    Err(RemoveAudioFailure::Failed {
        message: "Some of the audio of this note could not be removed.".to_string(),
    })
}

/// Remove the audio of a saved note now, whether the setting of audio
/// removal is on or off (R13). The transcript, summary and notes stay.
/// Refused while the note is busy, while a Move runs or is paused, or while
/// its storage folder is unavailable.
#[tauri::command]
pub async fn remove_audio(
    capture: State<'_, Arc<CaptureManager>>,
    processing: State<'_, Arc<ProcessingManager>>,
    note_id: String,
) -> Result<(), RemoveAudioFailure> {
    let store = capture.shared_store();
    let home = {
        let store = store.lock().unwrap_or_else(|e| e.into_inner());
        store
            .session(&note_id)
            .map_err(|e| RemoveAudioFailure::Failed {
                message: e.to_string(),
            })?
            .and_then(|r| r.home_path)
    };
    if processing
        .library_status()
        .storage_unavailable(&note_id, home.as_deref().map(Path::new))
    {
        return Err(RemoveAudioFailure::Refused {
            message: FOLDER_UNAVAILABLE.to_string(),
        });
    }
    let sync = crate::managers::audio_removal::note_sync(processing.library_status(), &note_id);
    let claims = processing.claims();
    // A folder on a network volume can be slow.
    tauri::async_runtime::spawn_blocking(move || run_removal(&store, &claims, &note_id, sync))
        .await
        .map_err(|e| RemoveAudioFailure::Failed {
            message: e.to_string(),
        })?
}

/// Remove the transcript of the note `note_id`, and any audio that is
/// left, with the checks of Remove Audio (R17, R18 of the transcript
/// removal plan). The transcript removal setting has no effect here, and
/// a note whose summary failed is removed too (R28).
fn run_transcript_removal(
    store: &pipeline::SharedStore,
    claims: &session_core::jobs::Claims,
    note_id: &str,
) -> Result<(), RemoveAudioFailure> {
    use pipeline::remove_transcript::RemoveTranscriptError;
    pipeline::remove_transcript::remove_transcript(store, claims, note_id, removal_guard())
        .map_err(|e| match e {
            RemoveTranscriptError::Busy(reason) => RemoveAudioFailure::Refused {
                message: refusal_of(reason, "transcript"),
            },
            RemoveTranscriptError::NoFolder => RemoveAudioFailure::Refused {
                message: FOLDER_UNAVAILABLE.to_string(),
            },
            RemoveTranscriptError::AudioLeft(segments) => {
                for segment in &segments {
                    log::warn!(
                        "the audio {} of session {note_id} was not removed: {:?}",
                        segment.audio_file,
                        segment.outcome
                    );
                }
                RemoveAudioFailure::Failed {
                    message: "Some of the audio of this note could not be removed, so its transcript stays.".to_string(),
                }
            }
            RemoveTranscriptError::Failed(message) => RemoveAudioFailure::Failed {
                message: format!("Could not remove the transcript of this note: {message}"),
            },
        })?;
    log::info!("removed the transcript of session {note_id}");
    Ok(())
}

/// Remove the transcript of a saved note now, and any audio that is left,
/// whether the transcript removal setting is on or off (R17, R18 of the
/// transcript removal plan). The summary, notes, title and tags stay.
/// Refused while the note is busy, while a Move runs or is paused, or while
/// its storage folder is unavailable. A failure after the transcript
/// marker is written counts as removed, and the next pass finishes it
/// (KTD3).
#[tauri::command]
pub async fn remove_transcript(
    capture: State<'_, Arc<CaptureManager>>,
    processing: State<'_, Arc<ProcessingManager>>,
    note_id: String,
) -> Result<(), RemoveAudioFailure> {
    let store = capture.shared_store();
    let home = {
        let store = store.lock().unwrap_or_else(|e| e.into_inner());
        store
            .session(&note_id)
            .map_err(|e| RemoveAudioFailure::Failed {
                message: e.to_string(),
            })?
            .and_then(|r| r.home_path)
    };
    if processing
        .library_status()
        .storage_unavailable(&note_id, home.as_deref().map(Path::new))
    {
        return Err(RemoveAudioFailure::Refused {
            message: FOLDER_UNAVAILABLE.to_string(),
        });
    }
    let claims = processing.claims();
    // A folder on a network volume can be slow.
    tauri::async_runtime::spawn_blocking(move || run_transcript_removal(&store, &claims, &note_id))
        .await
        .map_err(|e| RemoveAudioFailure::Failed {
            message: e.to_string(),
        })?
}

#[cfg(test)]
mod remove_audio_tests {
    use super::*;
    use pipeline::remove_audio::NoteSync;
    use session_core::folder::{SessionDoc, fingerprint};
    use session_core::jobs::{Adoption, Claims};
    use session_core::recognition::ARTIFACT_FILE;

    const ID: &str = "20260901-0900-abcd";

    struct Note {
        _root: tempfile::TempDir,
        home: PathBuf,
        store: pipeline::SharedStore,
    }

    /// A saved note folder with the audio file of its one segment, and its
    /// row in the store.
    fn saved_note() -> Note {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().canonicalize().unwrap().join("Planning");
        std::fs::create_dir_all(home.join("audio")).unwrap();
        let end = chrono::DateTime::parse_from_rfc3339("2026-09-01T09:01:00-05:00").unwrap();
        let segments = [session_core::Segment {
            index: 0,
            offset_ms: 0,
            duration_ms: 60_000,
            wall_start: end - chrono::TimeDelta::minutes(1),
            wall_end: end,
            audio_file: "audio/segment-01.opus".into(),
            channels: 1,
            ends_in_pause: false,
            cut_before_ms: 0,
            cut_after_ms: 0,
        }];
        let transcript = "# Transcript\n\n- [00:00:01] Speaker 1: Hello.\n";
        let summary = "---\nstatus: stub\nfailed_stage: summarize\n---\n\nNo summary.\n";
        let mut doc = SessionDoc::new(ID, None, &segments).unwrap();
        doc.transcript_fingerprint = Some(fingerprint(transcript.as_bytes()));
        doc.summary_fingerprint = Some(fingerprint(summary.as_bytes()));
        session_save::note_files::write_doc(&home, &doc).unwrap();
        std::fs::write(home.join("transcript.md"), transcript).unwrap();
        std::fs::write(home.join("summary.md"), summary).unwrap();
        std::fs::write(home.join("notes.md"), "My notes\n").unwrap();
        std::fs::write(home.join("audio/segment-01.opus"), b"opus").unwrap();
        let mut store = session_core::Store::open_in_memory().unwrap();
        let adoption = Adoption::from_doc(
            &doc,
            "My notes\n".into(),
            home.to_string_lossy().into_owned(),
            Some(fingerprint(transcript.as_bytes())),
        );
        assert!(store.adopt(&adoption).unwrap());
        Note {
            _root: root,
            home,
            store: Arc::new(std::sync::Mutex::new(store)),
        }
    }

    fn refused(result: Result<(), RemoveAudioFailure>) -> String {
        match result {
            Err(RemoveAudioFailure::Refused { message }) => message,
            other => panic!("{other:?}"),
        }
    }

    // Covers AE8: the command reads no setting, so it removes the audio
    // whether the setting is on or off.
    #[test]
    fn remove_audio_removes_the_audio_and_keeps_the_documents() {
        let note = saved_note();
        run_removal(&note.store, &Claims::default(), ID, NoteSync::Synced).unwrap();
        assert!(!note.home.join("audio/segment-01.opus").exists());
        for name in [
            "session.md",
            "longhand.json",
            "transcript.md",
            "summary.md",
            "notes.md",
        ] {
            assert!(note.home.join(name).is_file(), "{name}");
        }
        let store = note.store.lock().unwrap();
        assert_eq!(
            pipeline::save::audio_state(&store, ID).unwrap(),
            pipeline::save::AudioState::Removed
        );
    }

    // Covers R11, KTD8: Remove Audio deletes `recognition.jsonl` with the
    // audio, except while the note waits for a sync.
    #[test]
    fn remove_audio_deletes_recognition_jsonl_unless_the_note_waits_for_a_sync() {
        for (sync, stays) in [(NoteSync::Synced, false), (NoteSync::Waiting, true)] {
            let note = saved_note();
            std::fs::write(note.home.join(ARTIFACT_FILE), b"{\"version\":1}\n").unwrap();
            let written = std::fs::read(note.home.join("session.md")).unwrap();
            run_removal(&note.store, &Claims::default(), ID, sync).unwrap();
            assert!(!note.home.join("audio/segment-01.opus").exists());
            assert_eq!(note.home.join(ARTIFACT_FILE).exists(), stays, "{sync:?}");
            assert_eq!(
                std::fs::read(note.home.join("session.md")).unwrap(),
                written
            );
        }
    }

    #[test]
    fn an_open_move_refuses_with_a_reason_and_keeps_the_audio() {
        let note = saved_note();
        note.store
            .lock()
            .unwrap()
            .open_move(Path::new("/old"), Path::new("/new"))
            .unwrap();
        let message = refused(run_removal(
            &note.store,
            &Claims::default(),
            ID,
            NoteSync::Synced,
        ));
        assert!(message.contains("moving your notes"), "{message}");
        assert!(note.home.join("audio/segment-01.opus").is_file());
    }

    #[test]
    fn a_fresh_in_use_marker_of_another_computer_refuses_and_keeps_the_audio() {
        let note = saved_note();
        let now = chrono::Local::now().fixed_offset();
        assert!(pipeline::in_use::write_marker(&note.home, "other-computer", now).unwrap());
        let message = refused(run_removal(
            &note.store,
            &Claims::default(),
            ID,
            NoteSync::Synced,
        ));
        assert!(message.contains("in use on another computer"), "{message}");
        assert!(note.home.join("audio/segment-01.opus").is_file());
    }

    #[test]
    fn a_busy_note_refuses_with_a_reason_and_keeps_the_audio() {
        let note = saved_note();
        let claims = Claims::default();
        let _claim = claims.regenerate(ID).unwrap();
        let message = refused(run_removal(&note.store, &claims, ID, NoteSync::Synced));
        assert!(message.contains("summary"), "{message}");
        assert!(note.home.join("audio/segment-01.opus").is_file());
    }

    #[test]
    fn a_missing_folder_refuses_as_an_unavailable_storage_folder() {
        let note = saved_note();
        std::fs::remove_dir_all(&note.home).unwrap();
        let message = refused(run_removal(
            &note.store,
            &Claims::default(),
            ID,
            NoteSync::Synced,
        ));
        assert_eq!(message, FOLDER_UNAVAILABLE);
        assert!(!note.home.exists(), "the step makes no folder");
    }

    #[test]
    fn each_refusal_says_why_in_plain_words() {
        for (reason, word) in [
            ("capturing", "recording"),
            ("interrupted", "interrupted"),
            ("queued", "processed"),
            ("processing", "processed"),
            ("regenerating", "summary"),
            ("moving", "moving"),
            (MOVE_OPEN_REASON, "moving"),
            ("deleting", "deleted"),
            (IN_USE_REASON, "another computer"),
            ("processing_failed", "saved"),
            ("awaiting_destination", "saved"),
        ] {
            let message = removal_refusal(reason);
            assert!(message.contains(word), "{reason}: {message}");
        }
    }

    // ------------------------------------------------- Remove Transcript

    /// A saved note in a storage folder with its library marker. The
    /// transcript step deletes only in a folder that has one.
    fn marked_note() -> Note {
        let note = saved_note();
        assert!(library::scan::write_marker(note.home.parent().unwrap()));
        note
    }

    // Covers AE6, R17, R18: with the setting off, Remove Transcript removes
    // the transcript and the audio at once, and the summary, notes and
    // records stay.
    #[test]
    fn remove_transcript_removes_the_transcript_and_the_audio() {
        let note = marked_note();
        std::fs::write(note.home.join(ARTIFACT_FILE), b"{\"version\":1}\n").unwrap();
        let kept: Vec<Vec<u8>> = ["session.md", "summary.md", "notes.md"]
            .iter()
            .map(|name| std::fs::read(note.home.join(name)).unwrap())
            .collect();

        run_transcript_removal(&note.store, &Claims::default(), ID).unwrap();

        assert!(session_core::folder::transcript_removed(&note.home));
        assert!(!note.home.join("transcript.md").exists());
        assert!(!note.home.join(ARTIFACT_FILE).exists());
        assert!(!note.home.join("audio/segment-01.opus").exists());
        let after: Vec<Vec<u8>> = ["session.md", "summary.md", "notes.md"]
            .iter()
            .map(|name| std::fs::read(note.home.join(name)).unwrap())
            .collect();
        assert_eq!(after, kept);
        assert!(note.store.lock().unwrap().transcript_removed(ID).unwrap());
    }

    // R28: the action removes the transcript of a note whose summary
    // failed.
    #[test]
    fn remove_transcript_removes_the_transcript_of_a_note_whose_summary_failed() {
        let note = marked_note();
        let mut record = session_core::note_folder::NoteFiles::read(&note.home)
            .unwrap()
            .record;
        record.summary = Some(session_core::folder::SummaryMeta::Stub {
            failed_stage: "summarize".into(),
        });
        session_save::note_files::write_record(&note.home, &record).unwrap();

        run_transcript_removal(&note.store, &Claims::default(), ID).unwrap();

        assert!(!note.home.join("transcript.md").exists());
    }

    fn transcript_kept(note: &Note) -> bool {
        note.home.join("transcript.md").is_file()
            && !session_core::folder::transcript_removed(&note.home)
    }

    #[test]
    fn remove_transcript_refuses_an_open_move_a_busy_note_and_a_missing_folder() {
        let note = marked_note();
        note.store
            .lock()
            .unwrap()
            .open_move(Path::new("/old"), Path::new("/new"))
            .unwrap();
        let message = refused(run_transcript_removal(&note.store, &Claims::default(), ID));
        assert!(message.contains("moving your notes"), "{message}");
        assert!(message.contains("transcript"), "{message}");
        assert!(transcript_kept(&note));

        let note = marked_note();
        let claims = Claims::default();
        let _claim = claims.regenerate(ID).unwrap();
        let message = refused(run_transcript_removal(&note.store, &claims, ID));
        assert!(message.contains("summary"), "{message}");
        assert!(transcript_kept(&note));

        let note = marked_note();
        let now = chrono::Local::now().fixed_offset();
        assert!(pipeline::in_use::write_marker(&note.home, "other-computer", now).unwrap());
        let message = refused(run_transcript_removal(&note.store, &Claims::default(), ID));
        assert!(message.contains("in use on another computer"), "{message}");
        assert!(transcript_kept(&note));

        let note = marked_note();
        std::fs::remove_dir_all(&note.home).unwrap();
        let message = refused(run_transcript_removal(&note.store, &Claims::default(), ID));
        assert_eq!(message, FOLDER_UNAVAILABLE);
        assert!(!note.home.exists(), "the step makes no folder");
    }
}

#[cfg(test)]
mod delete_tests {
    use super::*;
    use session_core::DeleteError;

    #[test]
    fn a_trash_failure_is_a_typed_error_naming_the_folder() {
        let e = delete_error(
            DeleteError::Remove {
                path: "/d/Budget review".into(),
                message: "no Trash on this volume".into(),
            },
            Removal::Trash,
        );
        assert!(
            matches!(&e, DeleteSessionError::CannotMoveToTrash { path, reason }
                if path == "/d/Budget review" && reason == "no Trash on this volume"),
            "{e:?}"
        );
        let e = delete_error(
            DeleteError::Remove {
                path: "/d/x".into(),
                message: "denied".into(),
            },
            Removal::Permanent,
        );
        assert!(matches!(e, DeleteSessionError::Failed { .. }), "{e:?}");
    }

    #[test]
    fn a_refusal_says_why_in_plain_words() {
        for (state, word) in [
            ("capturing", "recording"),
            ("interrupted", "interrupted"),
            ("queued", "waiting"),
            ("processing", "processed"),
            ("regenerating", "summary"),
            ("moving", "moved"),
        ] {
            match delete_error(DeleteError::Busy { state }, Removal::Trash) {
                DeleteSessionError::Busy { message } => {
                    assert!(message.contains(word), "{state}: {message}")
                }
                other => panic!("{other:?}"),
            }
        }
    }

    #[test]
    fn a_permanent_delete_removes_the_folder_and_the_rows() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let working = dir.path().join("working");
        std::fs::create_dir_all(home.join("audio")).unwrap();
        std::fs::write(home.join("audio").join("segment-01.opus"), "x").unwrap();
        std::fs::create_dir_all(&working).unwrap();
        let mut store = session_core::Store::open_in_memory().unwrap();
        let created = chrono::DateTime::parse_from_rfc3339("2026-09-22T14:00:00+00:00").unwrap();
        store.create_session("s", created, None).unwrap();
        store
            .apply(
                "s",
                &session_core::Event::UserStop {
                    at: created,
                    retained_audio: false,
                },
            )
            .unwrap();
        store.set_home_path("s", home.to_str().unwrap()).unwrap();
        let store = std::sync::Mutex::new(store);
        let claims = session_core::jobs::Claims::default();
        session_core::jobs::delete_session(&store, "s", &working, &claims, remove_permanently)
            .unwrap();
        assert!(!home.exists() && !working.exists());
        assert!(store.lock().unwrap().session("s").unwrap().is_none());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use summarize::Provider;

    fn view(provider: Provider, address: Option<&str>) -> Option<EndpointView> {
        let mut s = settings::Settings::default();
        s.choose_provider(Some(provider));
        s.set_provider_model(provider, "m");
        if let Some(address) = address {
            s.set_provider_address(provider, address).unwrap();
        }
        EndpointView::of(&s)
    }

    /// A note folder whose `longhand.json` has the stop reason `reason`.
    fn folder_with_stop(reason: Option<AutoStop>) -> tempfile::TempDir {
        let folder = tempfile::tempdir().unwrap();
        let started = chrono::DateTime::parse_from_rfc3339("2026-11-16T14:00:00+00:00").unwrap();
        let mut record = session_core::note_record::NoteRecord::new("s", started);
        record.auto_stop = reason;
        std::fs::write(folder.path().join(NOTE_RECORD_FILE), record.render()).unwrap();
        folder
    }

    fn silence(minutes: u32) -> AutoStop {
        AutoStop {
            silence_check_minutes: Some(minutes),
            time_limit_hours: None,
        }
    }

    // Covers R8, KTD8 (U7): another computer stopped the note. This
    // computer's store has no stop reason, and the line comes from the
    // note record.
    #[test]
    fn a_saved_note_takes_the_stop_reason_from_the_note_record() {
        let folder = folder_with_stop(Some(AutoStop {
            silence_check_minutes: Some(45),
            time_limit_hours: Some(8),
        }));
        assert_eq!(
            auto_stop_of(&SessionState::Saved, Some(folder.path()), None),
            Some(AutoStopView {
                silence_check_minutes: Some(45),
                time_limit_hours: Some(8),
            })
        );
    }

    // Covers R8 (U7): a note that the user stopped shows no line.
    #[test]
    fn a_saved_note_that_the_user_stopped_has_no_stop_reason() {
        let folder = folder_with_stop(None);
        assert_eq!(
            auto_stop_of(&SessionState::Saved, Some(folder.path()), None),
            None
        );
    }

    // Covers R8 (U7): before the save, the record does not have the stop
    // reason yet, so the store gives it.
    #[test]
    fn a_note_that_is_not_saved_yet_takes_the_stop_reason_from_the_store() {
        let stopped_at = chrono::DateTime::parse_from_rfc3339("2026-11-16T15:00:00+00:00").unwrap();
        assert_eq!(
            auto_stop_of(
                &SessionState::Processing { stopped_at },
                None,
                Some(silence(30))
            ),
            Some(AutoStopView {
                silence_check_minutes: Some(30),
                time_limit_hours: None,
            })
        );
    }

    // Covers R8 (U7): a new recording into a saved note removes the stop
    // reason from the store. The old reason in the record does not show
    // until the next save writes the record again.
    #[test]
    fn a_new_recording_hides_the_old_stop_reason_of_the_record() {
        let folder = folder_with_stop(Some(silence(30)));
        assert_eq!(
            auto_stop_of(&SessionState::Capturing, Some(folder.path()), None),
            None
        );
    }

    // Covers R8 (U7): a record that cannot be read gives the store value.
    #[test]
    fn a_saved_note_with_no_record_takes_the_stop_reason_from_the_store() {
        let folder = tempfile::tempdir().unwrap();
        assert_eq!(
            auto_stop_of(&SessionState::Saved, Some(folder.path()), Some(silence(30))),
            Some(AutoStopView {
                silence_check_minutes: Some(30),
                time_limit_hours: None,
            })
        );
    }

    #[test]
    fn the_endpoint_view_names_the_provider_and_treats_loopback_http_as_local() {
        assert_eq!(
            view(Provider::Ollama, None),
            Some(EndpointView {
                provider: Provider::Ollama,
                host: "localhost:11434".into(),
                model: "m".into(),
                encrypted: true,
            })
        );
        let lm_studio = view(Provider::LmStudio, Some("http://127.0.0.1:1234/v1")).unwrap();
        assert!(lm_studio.encrypted);
        let other = view(Provider::Custom, Some("http://192.168.1.20:4000/v1")).unwrap();
        assert_eq!(other.provider, Provider::Custom);
        assert_eq!(other.host, "192.168.1.20:4000");
        assert!(!other.encrypted);
        let anthropic = view(Provider::Anthropic, None).unwrap();
        assert_eq!(anthropic.host, "api.anthropic.com");
        assert!(anthropic.encrypted);
    }

    #[test]
    fn with_no_provider_or_no_model_there_is_no_endpoint_view() {
        // Covers AE2: the processing page then says that no provider is set.
        assert_eq!(EndpointView::of(&settings::Settings::default()), None);
        assert_eq!(view(Provider::Custom, None), None);
    }

    #[test]
    fn a_clone_of_the_shown_note_sees_each_new_report() {
        // The leave check holds a clone while the frontend reports a
        // reopen.
        let shown = ShownNote::default();
        let check = shown.clone();
        assert!(!check.shows("a"));
        shown.set(Some("a".into()));
        assert!(check.shows("a"));
        assert!(!check.shows("b"));
        shown.set(None);
        assert!(!check.shows("a"));
    }

    #[test]
    fn gaps_sit_at_the_end_of_the_segment_before_them() {
        let text = "---\nsession_id: s\nstarted: 2026-09-22T14:00:00+00:00\nsegments:\n- index: 0\n  wall_start: 2026-09-22T14:00:00+00:00\n  wall_end: 2026-09-22T14:10:00+00:00\n  offset_ms: 0\n  duration_ms: 600000\n  audio: audio/segment-01.opus\n- index: 1\n  wall_start: 2026-09-22T14:20:00+00:00\n  wall_end: 2026-09-22T14:30:00+00:00\n  offset_ms: 1200000\n  duration_ms: 600000\n  audio: audio/segment-02.opus\n---\n";
        let doc = SessionDoc::parse(text).unwrap();
        let transcript = Transcript {
            has_speakers: false,
            lines: vec![
                TranscriptLine::Turn {
                    position_ms: 1_000,
                    speaker: None,
                    text: "a".into(),
                },
                TranscriptLine::Gap {
                    duration_ms: 600_000,
                },
                TranscriptLine::Turn {
                    position_ms: 1_201_000,
                    speaker: None,
                    text: "b".into(),
                },
            ],
        };
        let lines = doc_lines(&doc, transcript);
        assert!(matches!(
            &lines[1],
            DocLine::Gap {
                at_ms: 600_000,
                duration_ms: 600_000,
                wall_start: Some(w),
            } if w == "2026-09-22T14:20:00+00:00"
        ));
    }

    #[test]
    fn a_pause_line_takes_its_segment_pair_so_a_later_gap_keeps_its_start() {
        let segment = |index: u32, start: &str, end: &str, offset_ms: u64| {
            format!(
                "- index: {index}\n  wall_start: 2026-09-22T{start}:00+00:00\n  wall_end: 2026-09-22T{end}:00+00:00\n  offset_ms: {offset_ms}\n  duration_ms: 600000\n  audio: audio/segment-0{}.opus\n",
                index + 1
            )
        };
        let text = format!(
            "---\nsession_id: s\nstarted: 2026-09-22T14:00:00+00:00\nsegments:\n{}{}{}---\n",
            segment(0, "14:00", "14:10", 0) + "  ends_in_pause: true\n",
            segment(1, "14:25", "14:35", 1_500_000),
            segment(2, "16:00", "16:10", 6_600_000),
        );
        let doc = SessionDoc::parse(&text).unwrap();
        let turn = |position_ms: u64| TranscriptLine::Turn {
            position_ms,
            speaker: None,
            text: "a".into(),
        };
        let transcript = Transcript {
            has_speakers: false,
            lines: vec![
                turn(1_000),
                TranscriptLine::Pause {
                    duration_ms: 900_000,
                },
                turn(1_501_000),
                TranscriptLine::Gap {
                    duration_ms: 4_500_000,
                },
                turn(6_601_000),
            ],
        };
        let lines = doc_lines(&doc, transcript);
        assert!(matches!(
            &lines[1],
            DocLine::Pause {
                duration_ms: 900_000
            }
        ));
        assert!(matches!(
            &lines[3],
            DocLine::Gap {
                at_ms: 2_100_000,
                duration_ms: 4_500_000,
                wall_start: Some(w),
            } if w == "2026-09-22T16:00:00+00:00"
        ));
    }

    // Covers KTD21 of the forgotten-recording plan: a cut between two parts
    // has no gap line, so a later gap line pairs with the segment pair
    // after the cut. A gap after a removed end starts where the removed
    // audio ends, and a gap before a removed start ends where the removed
    // audio starts.
    #[test]
    fn a_gap_after_a_cut_gets_the_wall_clock_of_its_own_segment_pair() {
        let segment = |index: u32, start: &str, offset_ms: u64, cut: &str| {
            format!(
                "- index: {index}\n  wall_start: 2026-09-22T{start}:00+00:00\n  wall_end: 2026-09-22T{start}:00+00:00\n  offset_ms: {offset_ms}\n  duration_ms: 600000\n  audio: audio/segment-0{}.opus\n{cut}",
                index + 1
            )
        };
        let text = format!(
            "---\nsession_id: s\nstarted: 2026-09-22T14:00:00+00:00\nsegments:\n{}{}{}{}---\n",
            // Parts of one recording with a 20-minute cut between them.
            segment(0, "14:00", 0, "  cut_after_ms: 1200000\n"),
            // A 10-minute cut at the end, then a Resume 1 hour later.
            segment(1, "14:30", 1_800_000, "  cut_after_ms: 600000\n"),
            // A 5-minute cut at the start of the resumed recording.
            segment(2, "15:55", 6_600_000, "  cut_before_ms: 300000\n"),
            segment(3, "17:00", 10_000_000, ""),
        );
        let doc = SessionDoc::parse(&text).unwrap();
        let turn = |position_ms: u64| TranscriptLine::Turn {
            position_ms,
            speaker: None,
            text: "a".into(),
        };
        let silence = |duration_ms: u64| TranscriptLine::Silence { duration_ms };
        let transcript = Transcript {
            has_speakers: false,
            lines: vec![
                turn(1_000),
                silence(1_200_000),
                turn(1_801_000),
                silence(600_000),
                TranscriptLine::Gap {
                    duration_ms: 3_300_000,
                },
                silence(300_000),
                turn(6_601_000),
                TranscriptLine::Gap {
                    duration_ms: 2_800_000,
                },
                turn(10_001_000),
            ],
        };
        let lines = doc_lines(&doc, transcript);
        assert!(matches!(
            &lines[4],
            DocLine::Gap {
                at_ms: 3_000_000,
                duration_ms: 3_300_000,
                wall_start: Some(w),
            } if w == "2026-09-22T15:50:00+00:00"
        ));
        assert!(matches!(
            &lines[7],
            DocLine::Gap {
                at_ms: 7_200_000,
                duration_ms: 2_800_000,
                wall_start: Some(w),
            } if w == "2026-09-22T17:00:00+00:00"
        ));
    }

    #[test]
    fn a_summary_view_carries_the_recorded_prompt_name_and_id() {
        let complete = |prompt: Option<(&str, &str)>| Summary {
            meta: SummaryMeta::Complete {
                endpoint_host: "api.example.com".into(),
                model: "m".into(),
                prompt_name: prompt.map(|p| p.0.into()),
                prompt_id: prompt.map(|p| p.1.into()),
            },
            body: "We agreed.".into(),
        };
        let named = summary_view(complete(Some(("Team sync", "b1"))));
        assert_eq!(named.prompt.as_deref(), Some("Team sync"));
        assert_eq!(named.prompt_id.as_deref(), Some("b1"));
        assert_eq!(named.host.as_deref(), Some("api.example.com"));
        let older = summary_view(complete(None));
        assert!(older.prompt.is_none());
        assert!(older.prompt_id.is_none());
    }

    // Covers AE1 (R6).
    #[test]
    fn a_document_that_waits_for_the_sync_shows_the_files_as_they_are() {
        use session_core::folder::fingerprint;
        let folder = tempfile::tempdir().unwrap();
        let text = "---\nsession_id: s\nstarted: 2026-09-22T14:00:00+00:00\nsegments:\n- index: 0\n  wall_start: 2026-09-22T14:00:00+00:00\n  wall_end: 2026-09-22T14:10:00+00:00\n  offset_ms: 0\n  duration_ms: 600000\n  audio: audio/segment-01.opus\n---\n";
        let transcript = "# Transcript\n\n- [00:00:01] Speaker 1: We start with the plan.\n";
        let old_summary = "---\nstatus: stub\nfailed_stage: summarize\n---\n\nThe old summary.\n";
        // The new session.md and transcript.md arrived. The new summary.md
        // did not, and an older build named copies that did not arrive.
        let mut doc = SessionDoc::parse(text).unwrap();
        doc.transcript_fingerprint = Some(fingerprint(transcript.as_bytes()));
        doc.summary_fingerprint = Some(fingerprint(b"# Summary\n\nThe new summary.\n"));
        let session = doc.render().replacen(
            "---\n",
            &format!(
                "---\nresult_generation:\n  id: committed-1\n  files:\n    transcript.md: {}\n    summary.md: {}\n",
                fingerprint(transcript.as_bytes()),
                fingerprint(b"# Summary\n\nThe new summary.\n"),
            ),
            1,
        );
        std::fs::write(folder.path().join("session.md"), session).unwrap();
        std::fs::write(folder.path().join("transcript.md"), transcript).unwrap();
        std::fs::write(folder.path().join("summary.md"), old_summary).unwrap();

        let document = read_document(folder.path()).unwrap();
        assert_eq!(document.transcript_markdown, transcript);
        let summary = document.summary.unwrap();
        assert!(summary.stub);
        assert_eq!(summary.body.trim(), "The old summary.");
    }

    // R1: in the new layout, the summary data comes from `longhand.json`,
    // and `summary.md` is the body only.
    #[test]
    fn a_new_layout_summary_takes_its_data_from_longhand_json() {
        let folder = tempfile::tempdir().unwrap();
        let started = chrono::DateTime::parse_from_rfc3339("2026-09-22T14:00:00+00:00").unwrap();
        let mut record = session_core::note_record::NoteRecord::new("s", started);
        record.summary = Some(SummaryMeta::Complete {
            endpoint_host: "api.example.com".into(),
            model: "m".into(),
            prompt_name: Some("Team sync".into()),
            prompt_id: Some("b1".into()),
        });
        std::fs::write(folder.path().join("session.md"), "---\ntitle: Plan\n---\n").unwrap();
        std::fs::write(folder.path().join("longhand.json"), record.render()).unwrap();
        std::fs::write(folder.path().join("transcript.md"), "# Transcript\n").unwrap();
        std::fs::write(
            folder.path().join("summary.md"),
            "# Summary\n\nWe agreed.\n",
        )
        .unwrap();

        let summary = read_document(folder.path()).unwrap().summary.unwrap();
        assert!(!summary.stub);
        assert_eq!(summary.body, "# Summary\n\nWe agreed.");
        assert_eq!(summary.host.as_deref(), Some("api.example.com"));
        assert_eq!(summary.prompt.as_deref(), Some("Team sync"));
        assert_eq!(summary.prompt_id.as_deref(), Some("b1"));
    }

    // Covers R15, R16, KTD11 of the transcript removal plan (U6): a note
    // with no `transcript.md` opens with its summary.
    #[test]
    fn a_note_with_no_transcript_gives_its_summary() {
        let folder = tempfile::tempdir().unwrap();
        let started = chrono::DateTime::parse_from_rfc3339("2026-09-22T14:00:00+00:00").unwrap();
        let mut record = session_core::note_record::NoteRecord::new("s", started);
        record.summary = Some(SummaryMeta::Complete {
            endpoint_host: "api.example.com".into(),
            model: "m".into(),
            prompt_name: None,
            prompt_id: None,
        });
        std::fs::write(folder.path().join("session.md"), "---\ntitle: Plan\n---\n").unwrap();
        std::fs::write(folder.path().join("longhand.json"), record.render()).unwrap();
        std::fs::write(
            folder.path().join("summary.md"),
            "# Summary\n\nWe agreed.\n",
        )
        .unwrap();

        let document = read_document(folder.path()).unwrap();
        assert_eq!(document.summary.unwrap().body, "# Summary\n\nWe agreed.");
        assert!(document.lines.is_empty());
        assert_eq!(document.transcript_markdown, "");
        assert!(!document.has_speakers);
    }

    // Covers R15, KTD11 (U6): the transcript state comes from the store
    // flag.
    #[test]
    fn the_transcript_view_follows_the_store_flag() {
        let mut store = session_core::Store::open_in_memory().unwrap();
        store
            .create_notes_only("n", chrono::Local::now().fixed_offset(), None)
            .unwrap();
        assert_eq!(transcript_view(&store, "n"), Ok(TranscriptView::Present));
        store.set_transcript_removed("n", true).unwrap();
        assert_eq!(transcript_view(&store, "n"), Ok(TranscriptView::Removed));
    }

    // Covers R7, KTD7: an agent added a free-text line to `transcript.md`
    // and a frontmatter to `summary.md`. The line shows as plain text, and
    // the summary shows only its body.
    #[test]
    fn agent_edits_of_the_transcript_and_the_summary_still_show() {
        let folder = tempfile::tempdir().unwrap();
        let started = chrono::DateTime::parse_from_rfc3339("2026-09-22T14:00:00+00:00").unwrap();
        let mut record = session_core::note_record::NoteRecord::new("s", started);
        record.summary = Some(SummaryMeta::Stub {
            failed_stage: "summarize".into(),
        });
        std::fs::write(folder.path().join("session.md"), "---\ntitle: Plan\n---\n").unwrap();
        std::fs::write(folder.path().join("longhand.json"), record.render()).unwrap();
        std::fs::write(
            folder.path().join("transcript.md"),
            "# Transcript\n\n- [00:00:01] Speaker 1: We start.\nA note from the agent.\n",
        )
        .unwrap();
        std::fs::write(
            folder.path().join("summary.md"),
            "---\naliases: [Plan]\n---\n\nWe agreed.\n",
        )
        .unwrap();

        let document = read_document(folder.path()).unwrap();
        assert!(matches!(
            document.lines.last(),
            Some(DocLine::Text { text }) if text == "A note from the agent."
        ));
        assert_eq!(document.summary.unwrap().body, "We agreed.");
    }

    // Covers AE4, R10, R11 (U5): the Convert notice shows only while an old
    // note exists, with the failures of the last run that are still old.
    #[test]
    fn the_convert_notice_shows_only_while_an_old_note_exists() {
        use library::reconcile::{Reconciler, Target};
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        assert!(library::scan::write_marker(&root));
        let store = std::sync::Mutex::new(session_core::Store::open_in_memory().unwrap());
        let mut reconciler = Reconciler::default();
        let target = Target::Full(vec![root.clone()]);
        let start = std::time::Instant::now();
        reconciler
            .run_at(&store, &target, &|_| false, start)
            .unwrap();
        let status = Arc::clone(reconciler.status());
        let failed = ConversionState {
            running: false,
            skipped: vec!["o".into(), "gone".into()],
            failed: vec![(
                "o".into(),
                root.join("Old note"),
                "the frontmatter cannot change".into(),
            )],
        };
        // No old note: no conversion control.
        assert_eq!(
            library_notices_of(&status, &failed, &[], ImportNotices::default()).conversion,
            None
        );

        let folder = root.join("Old note");
        std::fs::create_dir(&folder).unwrap();
        let started = chrono::DateTime::parse_from_rfc3339("2026-09-22T14:00:00+00:00").unwrap();
        let doc = SessionDoc::without_audio("o", started, None);
        std::fs::write(folder.join("session.md"), doc.render()).unwrap();
        reconciler
            .run_at(&store, &target, &|_| false, start)
            .unwrap();

        let idle = library_notices_of(
            &status,
            &ConversionState::default(),
            &[],
            ImportNotices::default(),
        );
        let notice = idle.conversion.unwrap();
        assert_eq!(notice.old_notes, 1);
        assert!(!notice.running && notice.skipped == 0 && notice.failed.is_empty());

        let notice = library_notices_of(&status, &failed, &[], ImportNotices::default())
            .conversion
            .unwrap();
        assert_eq!(notice.skipped, 1);
        assert_eq!(
            notice.failed,
            [FailedNote {
                name: "Old note".into(),
                reason: "the frontmatter cannot change".into(),
            }]
        );
    }

    // Covers R6, KTD14: the notice names a note with no known title by its
    // folder, and says what the user can do. Before the wait it is empty.
    #[test]
    fn the_library_notices_name_a_folder_with_no_known_title() {
        use library::reconcile::{Reconciler, Target};
        use library::status::PROBLEM_WAIT;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        assert!(library::scan::write_marker(&root));
        let folder = root.join("Planning");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("session.md"), "---\ntitle: Planning\n---\n").unwrap();
        let store = std::sync::Mutex::new(session_core::Store::open_in_memory().unwrap());
        let mut reconciler = Reconciler::default();
        let target = Target::Full(vec![root]);
        let start = std::time::Instant::now();
        reconciler
            .run_at(&store, &target, &|_| false, start)
            .unwrap();
        let status = Arc::clone(reconciler.status());
        assert!(
            library_notices_of(
                &status,
                &ConversionState::default(),
                &[],
                ImportNotices::default()
            )
            .problems
            .is_empty()
        );

        reconciler
            .run_at(&store, &target, &|_| false, start + PROBLEM_WAIT)
            .unwrap();
        let notices = library_notices_of(
            &status,
            &ConversionState::default(),
            &[],
            ImportNotices::default(),
        );
        assert_eq!(notices.problems.len(), 1);
        assert_eq!(notices.problems[0].name, "Planning");
        assert_eq!(notices.problems[0].problem.kind, ProblemKindView::Record);
        assert_eq!(
            notices.problems[0].problem.reason,
            "This note waits for longhand.json to sync. If it does not sync, update Longhand on the other computer."
        );
    }

    // Covers R20, R22, AE8: the import notices name the files and the
    // folder that stays unavailable.
    #[test]
    fn the_import_notices_name_the_files_and_the_unavailable_folder() {
        use pipeline::import::{Failure, Notices};
        let at = chrono::DateTime::parse_from_rfc3339("2026-10-24T09:00:00+02:00").unwrap();
        let notices = Notices {
            disk: vec!["waits".into(), "gone".into()],
            failed: vec![Failure {
                note_id: "failed".into(),
                identity: "a".repeat(64),
                file_name: "Damaged.m4a".into(),
                at,
            }],
        };
        let unavailable = WatchedFolderStatus::Unavailable {
            path: "/Users/a/Phone".into(),
        };
        let name_of = |id: &str| (id == "waits").then(|| "Team sync.m4a".to_string());
        let view = import_notices_of(&notices, &unavailable, name_of);
        assert_eq!(view.watched_folder.as_deref(), Some("/Users/a/Phone"));
        // A note that is gone has no name and shows nothing.
        assert_eq!(view.waiting_for_space, ["Team sync.m4a"]);
        assert_eq!(
            view.failed,
            [FailedImport {
                note_id: "failed".into(),
                file_name: "Damaged.m4a".into(),
            }]
        );
    }

    // Covers R20, R21: normal behaviour shows no import notice.
    #[test]
    fn a_watched_or_off_folder_with_no_failure_shows_no_import_notice() {
        use pipeline::import::Notices;
        for status in [
            WatchedFolderStatus::Off,
            WatchedFolderStatus::Watching {
                path: "/Users/a/Phone".into(),
            },
        ] {
            assert_eq!(
                import_notices_of(&Notices::default(), &status, |_| None),
                ImportNotices::default()
            );
        }
    }
}

#[cfg(test)]
mod entry_tests {
    use super::*;
    use session_core::{Title, TitleSource};

    #[test]
    fn an_entry_carries_the_title_and_the_found_speaker_count() {
        let created = chrono::DateTime::parse_from_rfc3339("2026-09-22T14:00:00+00:00").unwrap();
        let record = SessionRecord {
            id: "s".into(),
            created_at: created,
            state: SessionState::Saved,
            queue_seq: None,
            speaker_count: None,
            asr_model: None,
            recognition_snapshot: None,
            home_path: None,
            title: Some(Title {
                text: "Budget review".into(),
                source: TitleSource::Proposed,
            }),
            found_speakers: Some(3),
            live_transcript: None,
            transcribe_again_model: None,
            started_at: None,
            note_type: None,
            tags: Vec::new(),
            pending_type: None,
        };
        let status: Arc<LibraryStatus> = Arc::default();
        let e = entry(&record, &[], None, &status, &Waits::default());
        assert!(!e.storage_unavailable);
        assert_eq!(e.remote, None);
        assert_eq!(e.title.as_deref(), Some("Budget review"));
        assert_eq!(e.found_speakers, Some(3));
        // A scan finds the storage folder of the note missing.
        let gone = tempfile::tempdir().unwrap().path().join("gone");
        let store = Arc::new(std::sync::Mutex::new(
            session_core::Store::open_in_memory().unwrap(),
        ));
        library::reconcile::Reconciler::default()
            .with_status(Arc::clone(&status))
            .run(
                &store,
                &library::reconcile::Target::Full(vec![gone.clone()]),
                &|_| false,
            )
            .unwrap();
        let e = entry(
            &SessionRecord {
                title: None,
                found_speakers: None,
                home_path: Some(gone.join("note").to_string_lossy().into_owned()),
                ..record
            },
            &[],
            None,
            &status,
            &Waits::default(),
        );
        assert!(e.storage_unavailable);
        assert_eq!(e.title, None);
        assert_eq!(e.found_speakers, None);
    }

    // KTD3: the entry shows a waiting type change while the folder is still
    // in the `from` folder, else the type of the folder.
    #[test]
    fn an_entry_shows_the_waiting_type_while_the_folder_is_in_the_old_type_folder() {
        let at = chrono::DateTime::parse_from_rfc3339("2026-10-07T14:00:00+00:00").unwrap();
        let record = SessionRecord {
            id: "s".into(),
            created_at: at,
            state: SessionState::Saved,
            queue_seq: None,
            speaker_count: None,
            asr_model: None,
            recognition_snapshot: None,
            home_path: None,
            title: None,
            found_speakers: None,
            live_transcript: None,
            transcribe_again_model: None,
            started_at: None,
            note_type: Some("Pathfinder".into()),
            tags: vec!["Person::Nathan".into(), "follow-up".into()],
            pending_type: Some(session_core::folder::PendingType {
                to: Some("D&D".into()),
                from: Some("pathfinder".into()),
                by: "computer-b".into(),
                at,
            }),
        };
        let status: Arc<LibraryStatus> = Arc::default();
        let e = entry(&record, &[], None, &status, &Waits::default());
        assert_eq!(e.note_type.as_deref(), Some("D&D"));
        assert_eq!(
            e.tags,
            vec!["Person::Nathan".to_string(), "follow-up".into()]
        );
        // A person moved the folder: the folder wins.
        let moved = SessionRecord {
            note_type: Some("Board".into()),
            ..record
        };
        let e = entry(&moved, &[], None, &status, &Waits::default());
        assert_eq!(e.note_type.as_deref(), Some("Board"));
    }

    #[test]
    fn a_type_change_result_names_what_the_move_did() {
        use pipeline::type_move::TypeChange;
        assert_eq!(
            TypeChangeResult::from(TypeChange::Moved("/x".into())),
            TypeChangeResult::Done
        );
        assert_eq!(
            TypeChangeResult::from(TypeChange::NoFolder),
            TypeChangeResult::Done
        );
        assert_eq!(
            TypeChangeResult::from(TypeChange::Later),
            TypeChangeResult::Later
        );
        assert_eq!(
            TypeChangeResult::from(TypeChange::Kept("in use".into())),
            TypeChangeResult::Kept {
                message: "in use".into()
            }
        );
    }

    // Covers R12, R20, R23 (KTD5): the entry carries what the latest scan
    // found about work on the note on another computer, for a Saved row
    // only.
    #[test]
    fn an_entry_carries_the_remote_state_of_a_saved_note_only() {
        let root = tempfile::tempdir().unwrap();
        library::scan::write_marker(root.path());
        let home = root.path().join("2026-09-25 0900 Longhand session");
        std::fs::create_dir(&home).unwrap();
        let opened = chrono::DateTime::parse_from_rfc3339("2026-09-25T09:00:00-05:00").unwrap();
        let mut doc = SessionDoc::without_audio("s", opened, None);
        doc.result = Some(session_core::folder::ResultFlag::NotSaved);
        session_save::note_files::write_doc(&home, &doc).unwrap();
        std::fs::write(home.join("notes.md"), "").unwrap();
        let store = Arc::new(std::sync::Mutex::new(
            session_core::Store::open_in_memory().unwrap(),
        ));
        let status: Arc<LibraryStatus> = Arc::default();
        library::reconcile::Reconciler::default()
            .with_status(Arc::clone(&status))
            .run(
                &store,
                &library::reconcile::Target::Full(vec![root.path().to_path_buf()]),
                &|_| false,
            )
            .unwrap();
        let record = store.lock().unwrap().session("s").unwrap().unwrap();

        let e = entry(&record, &[], None, &status, &Waits::default());
        assert_eq!(e.remote, Some(RemoteView::InUse));
        assert!(!e.storage_unavailable);
        let here = SessionRecord {
            state: SessionState::Capturing,
            ..record
        };
        assert_eq!(
            entry(&here, &[], None, &status, &Waits::default()).remote,
            None
        );
    }
}

#[cfg(test)]
mod record_tests {
    use super::*;
    use pipeline::save::AudioState;

    const RUN: &str = "this-run";
    const EARLIER_RUN: &str = "earlier-run";

    /// This computer's runs: this run and its earlier run.
    fn own() -> Vec<String> {
        vec![RUN.to_string(), EARLIER_RUN.to_string()]
    }

    fn opened() -> chrono::DateTime<chrono::FixedOffset> {
        chrono::DateTime::parse_from_rfc3339("2026-09-30T09:00:00-05:00").unwrap()
    }

    fn segment() -> session_core::Segment {
        session_core::Segment {
            index: 0,
            offset_ms: 0,
            duration_ms: 60_000,
            wall_start: opened(),
            wall_end: opened() + chrono::TimeDelta::minutes(1),
            audio_file: "audio/segment-01.opus".into(),
            channels: 1,
            ends_in_pause: false,
            cut_before_ms: 0,
            cut_after_ms: 0,
        }
    }

    /// A saved note: with a segment when `audio`, else a notes-only note.
    fn saved(audio: bool) -> SessionRecord {
        let mut store = session_core::Store::open_in_memory().unwrap();
        if audio {
            store.create_session("s", opened(), None).unwrap();
            store.put_segment("s", &segment()).unwrap();
            store
                .apply(
                    "s",
                    &Event::UserStop {
                        at: opened(),
                        retained_audio: true,
                    },
                )
                .unwrap();
            store.apply("s", &Event::Dequeued).unwrap();
            store.apply("s", &Event::Saved).unwrap();
        } else {
            store.create_notes_only("s", opened(), None).unwrap();
        }
        store.session("s").unwrap().unwrap()
    }

    fn button(record: &SessionRecord, has_segments: bool, audio: AudioState) -> RecordButton {
        let status: Arc<LibraryStatus> = Arc::default();
        record_button(
            record,
            has_segments,
            false,
            audio,
            TranscriptView::Present,
            &status,
        )
        .unwrap()
    }

    // Covers AE3 and R11, R12.
    #[test]
    fn the_button_says_record_or_resume_and_why_it_is_unavailable() {
        let with_audio = button(&saved(true), true, AudioState::Present);
        assert_eq!(
            with_audio,
            RecordButton {
                kind: RecordKind::Resume,
                available: true,
                reason: None,
            }
        );
        let no_audio = button(&saved(false), false, AudioState::Present);
        assert_eq!(
            no_audio,
            RecordButton {
                kind: RecordKind::Record,
                available: true,
                reason: None,
            }
        );
        let removed = button(&saved(true), true, AudioState::Removed);
        assert_eq!(
            removed,
            RecordButton {
                kind: RecordKind::Resume,
                available: false,
                reason: Some(AUDIO_REMOVED.to_string()),
            }
        );
    }

    #[test]
    fn a_note_that_records_or_is_interrupted_has_no_button() {
        let status: Arc<LibraryStatus> = Arc::default();
        let capturing = SessionRecord {
            state: SessionState::Capturing,
            ..saved(false)
        };
        assert_eq!(
            record_button(
                &capturing,
                false,
                false,
                AudioState::Present,
                TranscriptView::Present,
                &status
            ),
            None
        );
        // A note whose save has begun cannot resume.
        let queued = SessionRecord {
            state: SessionState::Queued {
                stopped_at: opened(),
            },
            ..saved(true)
        };
        let saving = record_button(
            &queued,
            true,
            true,
            AudioState::Present,
            TranscriptView::Present,
            &status,
        )
        .unwrap();
        assert_eq!(saving.reason.as_deref(), Some(CANNOT_RESUME));
        let waiting = record_button(
            &queued,
            true,
            false,
            AudioState::Present,
            TranscriptView::Present,
            &status,
        )
        .unwrap();
        assert!(waiting.available);
    }

    /// An importing note offers only rename and delete: it has no
    /// recording button.
    #[test]
    fn an_importing_note_has_no_button() {
        let status: Arc<LibraryStatus> = Arc::default();
        let importing = SessionRecord {
            state: SessionState::Importing,
            ..saved(false)
        };
        assert_eq!(
            record_button(
                &importing,
                false,
                false,
                AudioState::Present,
                TranscriptView::Present,
                &status
            ),
            None
        );
    }

    // Covers R12, R21, R23: the work of another computer comes first, then
    // the storage folder and the sync.
    #[test]
    fn each_refusal_of_the_button_has_its_reason() {
        let check = |remote, storage_unavailable, waiting: &[WaitingPart]| {
            record_refusal(&RecordCheck {
                kind: RecordKind::Record,
                allowed: true,
                audio: AudioView::Present,
                transcript: TranscriptView::Present,
                storage_unavailable,
                waiting,
                remote,
            })
        };
        assert_eq!(check(None, false, &[]), None);
        assert_eq!(
            check(Some(RemoteView::InUse), true, &[]),
            Some(IN_USE_ELSEWHERE)
        );
        assert_eq!(
            check(Some(RemoteView::NotFinished), false, &[]),
            Some(NOT_FINISHED_ELSEWHERE)
        );
        assert_eq!(check(None, true, &[]), Some(FOLDER_UNAVAILABLE));
        assert_eq!(
            check(None, false, &[WaitingPart::Notes]),
            Some(crate::managers::processing::WAIT_FOR_SYNC)
        );
        let not_allowed = record_refusal(&RecordCheck {
            kind: RecordKind::Record,
            allowed: false,
            audio: AudioView::Present,
            transcript: TranscriptView::Present,
            storage_unavailable: false,
            waiting: &[],
            remote: None,
        });
        assert_eq!(not_allowed, Some(CANNOT_RECORD));
        for reason in [IN_USE_ELSEWHERE, NOT_FINISHED_ELSEWHERE, CANNOT_RECORD] {
            assert!(!reason.contains("session"), "{reason}");
        }
    }

    // Covers R14, AE7 of the transcript removal plan (U6): Resume gives the
    // transcript reason ahead of the audio reason. A note with only removed
    // audio still gives the audio reason.
    #[test]
    fn resume_gives_the_transcript_reason_ahead_of_the_audio_reason() {
        let check = |audio, transcript| {
            record_refusal(&RecordCheck {
                kind: RecordKind::Resume,
                allowed: false,
                audio,
                transcript,
                storage_unavailable: false,
                waiting: &[],
                remote: None,
            })
        };
        assert_eq!(
            check(AudioView::Removed, TranscriptView::Removed),
            Some(TRANSCRIPT_REMOVED)
        );
        assert_eq!(
            check(AudioView::Present, TranscriptView::Removed),
            Some(TRANSCRIPT_REMOVED)
        );
        assert_eq!(
            check(AudioView::Removed, TranscriptView::Present),
            Some(AUDIO_REMOVED)
        );
    }

    // Covers R14, KTD10 of the transcript removal plan (U6): the Resume
    // command refuses a saved note whose transcript was removed, by the
    // store flag or by the marker before a scan sets the flag.
    #[test]
    fn resume_is_refused_for_a_note_whose_transcript_was_removed() {
        let status: Arc<LibraryStatus> = Arc::default();
        let now = chrono::Local::now().fixed_offset();
        let (_root, _home, store) = placed_note();
        assert_eq!(check_resume(&store, &status, &own(), "n", now), Ok(()));
        store
            .lock()
            .unwrap()
            .set_transcript_removed("n", true)
            .unwrap();
        assert_eq!(
            check_resume(&store, &status, &own(), "n", now),
            Err(TRANSCRIPT_REMOVED.to_string())
        );

        let (_root, home, store) = placed_note();
        std::fs::write(
            home.join(session_core::folder::TRANSCRIPT_REMOVED_MARKER),
            session_core::folder::TRANSCRIPT_REMOVED_TEXT,
        )
        .unwrap();
        assert_eq!(
            check_resume(&store, &status, &own(), "n", now),
            Err(TRANSCRIPT_REMOVED.to_string())
        );
    }

    /// A store with the notes-only note "n" whose home folder is in a
    /// temporary storage folder.
    fn placed_note() -> (tempfile::TempDir, PathBuf, pipeline::SharedStore) {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("2026-09-30 0900");
        std::fs::create_dir(&home).unwrap();
        let mut store = session_core::Store::open_in_memory().unwrap();
        store
            .create_notes_only("n", opened(), Some(home.to_str().unwrap()))
            .unwrap();
        (root, home, Arc::new(std::sync::Mutex::new(store)))
    }

    // Covers R12, R21: Record waits while another computer records into
    // the note, also before a library scan found it.
    #[test]
    fn record_is_refused_while_another_computer_records_into_the_note() {
        let (_root, home, store) = placed_note();
        let status: Arc<LibraryStatus> = Arc::default();
        let now = chrono::Local::now().fixed_offset();
        assert_eq!(check_record(&store, &status, &own(), "n", now), Ok(()));
        // This run's own marker does not count.
        assert!(pipeline::in_use::write_marker(&home, RUN, now).unwrap());
        assert_eq!(check_record(&store, &status, &own(), "n", now), Ok(()));

        assert!(pipeline::in_use::write_marker(&home, "other-computer", now).unwrap());
        assert_eq!(
            check_record(&store, &status, &own(), "n", now),
            Err(IN_USE_ELSEWHERE.to_string())
        );
    }

    #[test]
    fn record_is_refused_for_a_note_with_audio_and_a_note_that_records() {
        let (_root, _home, store) = placed_note();
        let status: Arc<LibraryStatus> = Arc::default();
        let now = chrono::Local::now().fixed_offset();
        store.lock().unwrap().put_segment("n", &segment()).unwrap();
        let e = check_record(&store, &status, &own(), "n", now).unwrap_err();
        assert!(e.contains("Resume"), "{e}");

        let (_root, _home, store) = placed_note();
        store
            .lock()
            .unwrap()
            .apply(
                "n",
                &Event::UserRecord {
                    has_segments: false,
                },
            )
            .unwrap();
        assert_eq!(
            check_record(&store, &status, &own(), "n", now),
            Err(CANNOT_RECORD.to_string())
        );
    }

    // Covers R21, R23: Delete waits while another computer uses the note,
    // and a note that another computer did not finish can be deleted.
    #[test]
    fn delete_waits_while_another_computer_uses_the_note() {
        let (_root, home, store) = placed_note();
        let now = chrono::Local::now().fixed_offset();
        assert!(!in_use_elsewhere(&store, &own(), "n", now));
        assert!(pipeline::in_use::write_marker(&home, RUN, now).unwrap());
        assert!(!in_use_elsewhere(&store, &own(), "n", now));
        assert!(pipeline::in_use::write_marker(&home, "other-computer", now).unwrap());
        assert!(in_use_elsewhere(&store, &own(), "n", now));
        assert!(busy_message(IN_USE_REASON).contains("another computer"));

        // Not finished on another computer: its marker is old.
        let (_root, home, store) = placed_note();
        let old = now - pipeline::in_use::FRESH_FOR - chrono::TimeDelta::hours(1);
        assert!(pipeline::in_use::write_marker(&home, "other-computer", old).unwrap());
        assert!(!in_use_elsewhere(&store, &own(), "n", now));
    }

    // A relaunch: the earlier run on this computer quit while the note
    // recorded or processed, and its marker is still fresh. This run
    // finished the work and the note is Saved. Record and Delete are not
    // refused. A fresh marker of another computer still refuses them.
    #[test]
    fn a_fresh_marker_of_an_earlier_run_on_this_computer_refuses_nothing() {
        let (_root, home, store) = placed_note();
        let status: Arc<LibraryStatus> = Arc::default();
        let now = chrono::Local::now().fixed_offset();
        assert!(pipeline::in_use::write_marker(&home, EARLIER_RUN, now).unwrap());
        assert_eq!(check_record(&store, &status, &own(), "n", now), Ok(()));
        assert!(!in_use_elsewhere(&store, &own(), "n", now));
        // Without the earlier run in this computer's runs, the marker
        // counts as work on another computer.
        let this_run = [RUN.to_string()];
        assert!(in_use_elsewhere(&store, &this_run, "n", now));

        assert!(pipeline::in_use::write_marker(&home, "other-computer", now).unwrap());
        assert_eq!(
            check_record(&store, &status, &own(), "n", now),
            Err(IN_USE_ELSEWHERE.to_string())
        );
        assert!(in_use_elsewhere(&store, &own(), "n", now));
    }

    // Covers R12, R21: Resume waits while another computer records into
    // or processes the note, also before a library scan found it.
    #[test]
    fn resume_is_refused_while_another_computer_uses_the_note() {
        let (_root, home, store) = placed_note();
        store.lock().unwrap().put_segment("n", &segment()).unwrap();
        let status: Arc<LibraryStatus> = Arc::default();
        let now = chrono::Local::now().fixed_offset();
        assert_eq!(check_resume(&store, &status, &own(), "n", now), Ok(()));
        // This run's own marker does not count.
        assert!(pipeline::in_use::write_marker(&home, RUN, now).unwrap());
        assert_eq!(check_resume(&store, &status, &own(), "n", now), Ok(()));

        assert!(pipeline::in_use::write_marker(&home, "other-computer", now).unwrap());
        assert_eq!(
            check_resume(&store, &status, &own(), "n", now),
            Err(IN_USE_ELSEWHERE.to_string())
        );
    }

    /// The saved note "n" with audio, whose folder in a storage folder
    /// says that its recording is not saved, and the library status after
    /// a scan of that folder. `aged`: the records of the folder are older
    /// than the time that a marker stays fresh.
    fn not_saved_elsewhere(
        aged: bool,
    ) -> (tempfile::TempDir, pipeline::SharedStore, Arc<LibraryStatus>) {
        use session_core::folder::ResultFlag;
        let root = tempfile::tempdir().unwrap();
        assert!(library::scan::write_marker(root.path()));
        let home = root.path().join("2026-09-30 0900 n");
        std::fs::create_dir(&home).unwrap();
        let mut doc = SessionDoc::without_audio("n", opened(), None);
        doc.result = Some(ResultFlag::NotSaved);
        session_save::note_files::write_doc(&home, &doc).unwrap();
        if aged {
            let age =
                pipeline::in_use::FRESH_FOR.to_std().unwrap() + std::time::Duration::from_secs(60);
            std::fs::File::options()
                .write(true)
                .open(home.join(NOTE_RECORD_FILE))
                .unwrap()
                .set_modified(std::time::SystemTime::now() - age)
                .unwrap();
        }
        let mut store = session_core::Store::open_in_memory().unwrap();
        store
            .create_notes_only("n", opened(), Some(home.to_str().unwrap()))
            .unwrap();
        store.put_segment("n", &segment()).unwrap();
        let scan = library::scan::scan(
            &[root.path().to_path_buf()],
            &library::scan::Known::default(),
            &library::scan::ScanOptions::default(),
        );
        let status: Arc<LibraryStatus> = Arc::default();
        status.apply(
            &scan,
            &library::reconcile::Coverage::Full,
            &store.sessions().unwrap(),
            &Default::default(),
            &Default::default(),
            std::time::Instant::now(),
        );
        (root, Arc::new(std::sync::Mutex::new(store)), status)
    }

    // Covers R12, R21, R23: Resume waits while the latest scan shows the
    // note in use on another computer, and stays unavailable while another
    // computer did not finish its recording.
    #[test]
    fn resume_is_refused_for_a_note_that_another_computer_uses_or_did_not_finish() {
        let now = chrono::Local::now().fixed_offset();
        let (_root, store, status) = not_saved_elsewhere(false);
        assert_eq!(
            check_resume(&store, &status, &own(), "n", now),
            Err(IN_USE_ELSEWHERE.to_string())
        );
        let (_root, store, status) = not_saved_elsewhere(true);
        assert_eq!(
            check_resume(&store, &status, &own(), "n", now),
            Err(NOT_FINISHED_ELSEWHERE.to_string())
        );
    }

    #[test]
    fn resume_is_refused_when_the_folder_of_a_saved_note_cannot_be_read() {
        let (_root, home, store) = placed_note();
        store.lock().unwrap().put_segment("n", &segment()).unwrap();
        // A file in the place of the folder: its names cannot be listed.
        std::fs::remove_dir(&home).unwrap();
        std::fs::write(&home, b"").unwrap();
        let status: Arc<LibraryStatus> = Arc::default();
        let now = chrono::Local::now().fixed_offset();
        assert_eq!(
            check_resume(&store, &status, &own(), "n", now),
            Err(FOLDER_UNAVAILABLE.to_string())
        );
    }

    // An earlier run on this computer quit while the note recorded, and
    // its marker is still fresh. The note is interrupted, and the user
    // can resume it, also when its folder cannot be read.
    #[test]
    fn a_note_that_this_computer_left_interrupted_can_be_resumed() {
        let (_root, home, store) = placed_note();
        {
            let mut store = store.lock().unwrap();
            store.put_segment("n", &segment()).unwrap();
            store
                .apply(
                    "n",
                    &Event::UserRecord {
                        has_segments: false,
                    },
                )
                .unwrap();
            store
                .apply(
                    "n",
                    &Event::CaptureLost {
                        reason: session_core::InterruptReason::Crash,
                        at: opened(),
                    },
                )
                .unwrap();
        }
        let status: Arc<LibraryStatus> = Arc::default();
        let now = chrono::Local::now().fixed_offset();
        assert!(pipeline::in_use::write_marker(&home, EARLIER_RUN, now).unwrap());
        assert_eq!(check_resume(&store, &status, &own(), "n", now), Ok(()));

        std::fs::remove_dir_all(&home).unwrap();
        std::fs::write(&home, b"").unwrap();
        assert_eq!(check_resume(&store, &status, &own(), "n", now), Ok(()));
    }

    /// The note "n" in its home folder, recorded on this computer and
    /// stopped, with failed processing.
    fn failed_note() -> (tempfile::TempDir, PathBuf, pipeline::SharedStore) {
        let (root, home, store) = placed_note();
        {
            let mut store = store.lock().unwrap();
            store.put_segment("n", &segment()).unwrap();
            for event in [
                Event::UserRecord {
                    has_segments: false,
                },
                Event::UserStop {
                    at: opened(),
                    retained_audio: true,
                },
                Event::Dequeued,
                Event::StageFailed(session_core::Stage::Transcribe),
            ] {
                store.apply("n", &event).unwrap();
            }
        }
        (root, home, store)
    }

    // Covers R12, R21: a stopped note that permits Resume is not open on
    // this computer. After this computer's work on it ends, another
    // computer can use its folder, so Resume waits for that work.
    #[test]
    fn resume_of_a_note_with_failed_processing_waits_while_another_computer_uses_it() {
        let (_root, home, store) = failed_note();
        let status: Arc<LibraryStatus> = Arc::default();
        let now = chrono::Local::now().fixed_offset();
        assert!(pipeline::in_use::write_marker(&home, RUN, now).unwrap());
        assert_eq!(check_resume(&store, &status, &own(), "n", now), Ok(()));

        assert!(pipeline::in_use::write_marker(&home, "other-computer", now).unwrap());
        assert_eq!(
            check_resume(&store, &status, &own(), "n", now),
            Err(IN_USE_ELSEWHERE.to_string())
        );
    }

    // A stopped note whose folder is not there yet is not in use on
    // another computer.
    #[test]
    fn a_stopped_note_with_no_folder_can_be_resumed() {
        let (_root, home, store) = failed_note();
        std::fs::remove_dir(&home).unwrap();
        let status: Arc<LibraryStatus> = Arc::default();
        let now = chrono::Local::now().fixed_offset();
        assert_eq!(check_resume(&store, &status, &own(), "n", now), Ok(()));
    }
}

#[cfg(test)]
mod notes_save_tests {
    use super::*;
    use pipeline::save::{NotesRescue, NotesSave};
    use std::cell::RefCell;
    use std::collections::VecDeque;

    /// What one run of [`keep_notes_text`] did.
    struct Run {
        result: Result<NotesSaveResult, String>,
        /// The steps on the early write jobs: `true` for a start.
        steps: Vec<(bool, String)>,
        saves: usize,
        /// The id that the rescue got for the new note.
        rescued: Option<String>,
    }

    /// Run [`keep_notes_text`] for the note "n". The saves give `saves` in
    /// order, and the rescue gives `rescue`.
    fn run(saves: Vec<NotesSave>, rescue: Result<NotesRescue, String>) -> Run {
        let saves = RefCell::new(VecDeque::from(saves));
        let count = RefCell::new(0);
        let rescued = RefCell::new(None);
        let steps = RefCell::new(Vec::new());
        let result = keep_notes_text(
            "n",
            "fp".to_string(),
            || {
                *count.borrow_mut() += 1;
                Ok(saves.borrow_mut().pop_front().expect("one more save"))
            },
            |new_id| {
                *rescued.borrow_mut() = Some(new_id.to_string());
                rescue
            },
            |step| {
                let step = match step {
                    EarlyHomeStep::Cancel(id) => cancel(id),
                    EarlyHomeStep::Start(id) => start(id),
                };
                steps.borrow_mut().push(step);
            },
        );
        Run {
            result,
            steps: steps.into_inner(),
            saves: count.into_inner(),
            rescued: rescued.into_inner(),
        }
    }

    fn cancel(id: &str) -> (bool, String) {
        (false, id.to_string())
    }

    fn start(id: &str) -> (bool, String) {
        (true, id.to_string())
    }

    fn saved() -> Result<NotesSaveResult, String> {
        Ok(NotesSaveResult::Saved {
            fingerprint: "fp".into(),
        })
    }

    #[test]
    fn a_save_that_finds_its_folder_saves_with_no_rescue() {
        let run = run(
            vec![NotesSave::Saved { written: true }],
            Ok(NotesRescue::Moved),
        );
        assert_eq!(run.result, saved());
        assert_eq!(run.saves, 1);
        assert_eq!(run.rescued, None);
        assert!(run.steps.is_empty());
    }

    // R24: the folder has another name. The job of the note starts again,
    // and the second save writes the notes.
    #[test]
    fn a_moved_folder_gets_one_more_save() {
        let run = run(
            vec![NotesSave::FolderGone, NotesSave::Saved { written: true }],
            Ok(NotesRescue::Moved),
        );
        assert_eq!(run.result, saved());
        assert_eq!(run.saves, 2);
        assert_eq!(run.steps, [cancel("n"), start("n")]);
    }

    // The second save after Moved finds the folder gone again: the store
    // keeps the text, and no second rescue runs.
    #[test]
    fn a_folder_gone_again_after_the_move_is_unavailable() {
        let run = run(
            vec![NotesSave::FolderGone, NotesSave::FolderGone],
            Ok(NotesRescue::Moved),
        );
        assert_eq!(run.result, Err(FOLDER_UNAVAILABLE.to_string()));
        assert_eq!(run.saves, 2);
        assert_eq!(run.steps, [cancel("n"), start("n")]);
    }

    #[test]
    fn an_unavailable_storage_folder_keeps_the_note_and_its_job() {
        let run = run(vec![NotesSave::FolderGone], Ok(NotesRescue::Unavailable));
        assert_eq!(run.result, Err(FOLDER_UNAVAILABLE.to_string()));
        assert_eq!(run.saves, 1);
        assert_eq!(run.steps, [cancel("n"), start("n")]);
    }

    #[test]
    fn a_failed_rescue_keeps_the_note_and_its_job() {
        let run = run(vec![NotesSave::FolderGone], Err("disk".to_string()));
        assert_eq!(run.result, Err("disk".to_string()));
        assert_eq!(run.steps, [cancel("n"), start("n")]);
    }

    // R24: the folder is gone. The text is in the new note, and the job of
    // the new note starts. The job of the old note does not start again.
    #[test]
    fn a_gone_folder_makes_the_new_note_and_starts_its_job() {
        let run = run(vec![NotesSave::FolderGone], Ok(NotesRescue::NewNote));
        let new_id = run.rescued.clone().expect("the rescue ran");
        assert_ne!(new_id, "n");
        assert_eq!(
            run.result,
            Ok(NotesSaveResult::NewNote {
                note_id: new_id.clone(),
                fingerprint: "fp".into(),
            })
        );
        assert_eq!(run.saves, 1);
        assert_eq!(run.steps, [cancel("n"), start(&new_id)]);
    }

    #[test]
    fn a_conflict_gives_the_draft_with_no_rescue() {
        let draft = PathBuf::from("/notes/draft.md");
        let run = run(
            vec![NotesSave::Conflict {
                draft: draft.clone(),
            }],
            Ok(NotesRescue::Moved),
        );
        assert_eq!(
            run.result,
            Ok(NotesSaveResult::Conflict {
                draft: draft.to_string_lossy().into_owned(),
            })
        );
        assert_eq!(run.rescued, None);
        assert!(run.steps.is_empty());
    }
}
