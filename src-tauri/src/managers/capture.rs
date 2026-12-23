//! Owns capture: the microphone, the segment being recorded, and the
//! hand-off of segment open and close to the session core (KTD3, KTD4, KTD9).
//!
//! Each segment records on a thread of its own, which also holds the
//! idle-sleep assertion (U22): it must be created and dropped by the thread
//! that owns active capture. A crash leaves the open segment's
//! chunks on disk under their names; those names, not the job store, are
//! what launch recovery rebuilds the segment from (R8).
//!
//! A segment that ends on its own is restarted within the source budget
//! (U14): the session stays Capturing across the attempts, and only an
//! exhausted budget interrupts it. While it is Interrupted(device) the
//! system's inputs are polled for the microphone's return; anarlog listens
//! for platform device events instead, through a crate this does not take.
//!
//! A note records from its chosen microphone (KTD1–KTD3 of the system audio
//! plan). A chosen microphone that is missing is replaced by the system
//! default at once, and the capture watcher moves the note back when the
//! chosen microphone is present in two polls in a row. Each input change
//! is a segment boundary through `reopen`.
//!
//! A note records the audio of the apps in its app set (R6, R21 of the app
//! audio plan). A new note takes a copy of the Settings list; Continue,
//! Resume and every reopen use the set that the store holds. While the note
//! is one channel and its set is not empty, a watch stream reads the app
//! audio on a thread of its own. Its first frame above
//! [`FIRST_SOUND_PEAK`] starts the change to two channels (KTD6): `reopen`
//! starts a stereo segment with the watch stream attached, the microphone
//! on the left and the app audio on the right. After that the note's stereo
//! mark is set, and every segment of the note is stereo. An app that starts
//! or quits, and a change of the set in the note menu, do not split the
//! segment. An app stream that ends leaves silence on the right, and the
//! capture watcher opens a new one.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc as std_mpsc;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use audio::CaptureStream;
use audio_cpal::{CpalAudio, Input, Inputs, MicChoice};
use audio_system::{AppSet, Permission};
use chrono::{DateTime, FixedOffset, Local};
use pipeline::live::LiveEnd;
use pipeline::recover::segment_audio_file;
use recorder::speech::{EarshotDetector, GuardFeed, GuardMeter, VoiceDetector};
use recorder::storage::DISK_RESERVE_BYTES;
use recorder::{
    ChunkedWriter, Frame, SegmentArgs, SegmentEnd, SegmentInput, SegmentOutcome, SpeakerCommand,
};
use serde::Serialize;
use session_core::jobs::{Claims, RECORDED_INTO};
use session_core::note_record::AutoStop;
use session_core::{
    CaptureChoice, Closed, Event, InterruptReason, Microphone, RecordedApp, RecordingModel,
    SessionState, SpeakerCount, Store, Timeline,
};
use specta::Type;
use supervisor::{SOURCE_RESTART_BUDGET, SourceRestarts};
use tauri::{AppHandle, Manager};
use tauri_specta::Event as _;
use tokio_util::sync::CancellationToken;

use crate::audio::AppAudio;
use crate::managers::alerts::{self, AlertsManager};
use crate::managers::guard::{self, Action as GuardAction, Prompt};
use crate::managers::live::{DeferredLive, LiveManager};
use crate::managers::models::ModelsManager;
use crate::managers::processing::ProcessingManager;
use crate::managers::settings::{self, ListedApp, MicrophoneChoice, RecordingGuards, Settings};

/// Frames of 20 ms: small enough for a responsive level meter (U7), large
/// enough to keep per-frame overhead negligible.
const FRAMES_PER_SECOND: u32 = 50;

/// The peak above which an app frame is app sound: the first such frame of
/// the watch stream turns the note two-channel (R12, KTD6). An open audio
/// stream alone sends silence or a very low level. This value is
/// provisional: U1 measures the peak of idle apps on real hardware, and
/// sets the value from that measurement. 0.001 is -60 dBFS.
const FIRST_SOUND_PEAK: f32 = 0.001;

/// How often the inputs are compared while waiting for a lost microphone.
const DEVICE_POLL: Duration = Duration::from_secs(2);

pub use pipeline::RECOVERY_DIR;

#[derive(Debug, thiserror::Error)]
pub enum CaptureError {
    #[error("a session is already recording")]
    AlreadyCapturing,
    #[error("nothing is recording")]
    NotCapturing,
    #[error(
        "Longhand is restarting to install an update. Start the note again when Longhand opens."
    )]
    Restarting,
    #[error("microphone: {0}")]
    Audio(#[from] audio::Error),
    #[error(transparent)]
    Recorder(#[from] recorder::RecorderError),
    #[error(transparent)]
    Store(#[from] session_core::StoreError),
    #[error(transparent)]
    Timeline(#[from] session_core::TimelineError),
    #[error("this session is already moving to its destination and can no longer be resumed")]
    Save,
    /// Audio of the note stays with no segment row. `interrupted` is true
    /// when this made the note Interrupted. The text goes to the UI, so it
    /// has no note id and no raw cause: the code that makes this error
    /// logs them.
    #[error("Some recorded audio could not be added to the note. It is kept.")]
    Unregistered { interrupted: bool },
    #[error("{0}")]
    Other(String),
}

/// A quarter-second of capture: level and position (R9). Ticks follow frame
/// arrival, so their absence is what a stalled input looks like.
#[derive(Serialize, Clone, Type, tauri_specta::Event)]
pub struct CaptureTick {
    pub note_id: String,
    /// The microphone's peak, 0.0 to 1.0.
    pub peak: f32,
    /// The app audio peak of a stereo segment, 0.0 to 1.0. `None` while
    /// the segment is mono.
    pub speaker_peak: Option<f32>,
    /// On the session timeline, gaps between segments included: where a
    /// note typed now is anchored.
    pub position_ms: u64,
    /// Audio recorded in the session so far, gaps excluded: the elapsed
    /// time shown while recording, which a resume continues rather than
    /// jumping by the time spent away.
    pub recorded_ms: u64,
}

/// A session started, stopped, or resumed recording.
#[derive(Serialize, Clone, Type, tauri_specta::Event)]
pub struct RecordingChanged {
    /// The session now recording; `None` once nothing is.
    pub note_id: Option<String>,
    /// A segment opened for the session: a start, or a resume after a
    /// stop, a pause or an interruption. The main window then shows the
    /// note. A pause, a device switch or a restart gives `false`.
    pub opened: bool,
}

#[derive(Serialize, Clone, Type, Debug)]
pub struct RecordingStatus {
    /// The open session: recording, or interrupted and resumable.
    pub note_id: Option<String>,
    pub state: Option<String>,
    /// A note is open: a segment records, a restart reopens the
    /// microphone, or the note is paused.
    pub recording: bool,
    /// The user paused the open note (KTD1): no segment records, and the
    /// stored state stays Capturing.
    pub paused: bool,
    /// The audio that the kept segments of the open note hold, gaps
    /// excluded. While paused, it is the elapsed time that the page shows.
    pub recorded_ms: u64,
    /// The microphone went away and is being reopened (U14); the session
    /// still counts as recording.
    pub reconnecting: bool,
    /// Why the open session stopped recording, while it is interrupted: the
    /// failed-capture state, with Resume and Stop (R5c).
    pub interruption: Option<Interruption>,
    /// Free bytes where audio is being written.
    pub working_free_bytes: Option<u64>,
    /// What a four-hour session at the microphone's rate needs there, its
    /// processing included (R7b); `None` until the microphone is prepared.
    pub session_demand_bytes: Option<u64>,
    /// What each recorded second will need once processing begins.
    pub processing_bytes_per_second: u64,
    /// The free-space floor recording stops at (R7a).
    pub reserve_bytes: u64,
    /// The name of the input that the segment records from, while a
    /// segment records (R2, R4).
    pub microphone: Option<String>,
    /// The note's chosen microphone is missing, and the system default
    /// records in its place (R4, R5).
    pub microphone_fallback: bool,
    /// The microphone that the open note chose. With no note open, the
    /// microphone that the next note uses. `None` is "System default".
    pub microphone_choice: Option<MicrophoneChoice>,
    /// The app set of the open note (R10, R21). Empty with no note open.
    pub note_apps: Vec<ListedApp>,
    /// The app audio state of the segment that records (R16). `None` when
    /// no segment records or the note's app set is empty.
    pub app_audio: Option<AppAudioState>,
    /// The open prompt "Keep recording?" of the note (R5, R9).
    pub prompt: Option<Prompt>,
}

/// The app audio state of the segment that records (R16).
#[derive(Serialize, Clone, Copy, Type, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AppAudioState {
    /// The note records its apps. An app that does not run or makes no
    /// sound is normal.
    Recording,
    /// The macOS permission is denied, or its prompt waits for an answer:
    /// the app audio is silence. The microphone records.
    NotAllowed,
    /// The app stream ended or did not open, and the reopen of the capture
    /// watcher also failed. The microphone records, and the watcher tries
    /// again.
    Failed,
}

#[derive(Serialize, Clone, Type, Debug)]
pub struct Interruption {
    pub headline: String,
    /// A disk interruption resumes only once space is freed (R7a).
    pub disk: bool,
}

/// Capture stopped on its own: the device went away or the disk filled.
/// Interruption handling (U14, U15) consumes it.
#[derive(Serialize, Clone, Type, tauri_specta::Event)]
pub struct CaptureEnded {
    pub note_id: String,
    pub reason: String,
}

/// What a Stop did to the note (R19).
#[derive(Serialize, Clone, Type, Debug, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StopOutcome {
    /// The note kept audio and waits for processing.
    Recorded { note_id: String },
    /// No segment was kept: every segment was under a second. The note
    /// stays as a note with no audio, because it existed before this
    /// recording or its notes have text.
    NotesOnly { note_id: String },
    /// No segment was kept, the note started with this recording, and its
    /// notes have no text. The note is a note with no audio now; the check
    /// of empty notes removes it when the user leaves it (U6).
    EmptyNote { note_id: String },
    /// The Stop cancelled the microphone open of a new note. No note was
    /// made, and no note stopped.
    Cancelled,
    /// Some audio could not be added to the note, so the note is
    /// Interrupted with its audio, and a later Stop or launch tries again.
    /// The failed-capture alert tells the user: the page shows nothing.
    Interrupted { note_id: String },
}

/// Stop the note `id` in the store at `at`: queued for processing when it
/// kept a segment. With no segment, the note becomes a note with no audio
/// again (R19): the outcome tells whether it is an empty note. Its
/// segment must already be closed.
fn stop_note(
    store: &mut Store,
    id: &str,
    at: DateTime<FixedOffset>,
) -> Result<StopOutcome, CaptureError> {
    let note_id = id.to_string();
    if !store.segments(id)?.is_empty() {
        store.apply(
            id,
            &Event::UserStop {
                at,
                retained_audio: true,
            },
        )?;
        return Ok(StopOutcome::Recorded { note_id });
    }
    store.apply(id, &Event::RecordingDropped)?;
    let existed = store.result_state(id, RECORDED_INTO)?.is_some();
    let text = !store.notes(id)?.trim().is_empty();
    Ok(if existed || text {
        StopOutcome::NotesOnly { note_id }
    } else {
        StopOutcome::EmptyNote { note_id }
    })
}

/// Stop the note `id`, whose working folder is `session_dir`, in the store
/// at `at` (see [`stop_note`]). Its segment must already be closed. First
/// its chunks that have no segment row are registered, so that the rows
/// are complete before the decision (KTD3 of the capture recovery plan).
/// A note that kept no audio loses its working folder.
///
/// When audio stays with no row, the note becomes Interrupted (disk) and
/// keeps its folder, and the result is an error. A later Stop or launch
/// tries again. The caller holds no store guard.
fn settle_stop(
    store: &pipeline::SharedStore,
    session_dir: &Path,
    id: &str,
    at: DateTime<FixedOffset>,
) -> Result<StopOutcome, CaptureError> {
    let registered = pipeline::recover::register_chunks(store, id, session_dir, None);
    let mut guard = pipeline::lock(store);
    if pipeline::recover::unregistered_audio(session_dir, &guard.segments(id)?) {
        log::error!(
            "the audio of {id} could not be registered at stop ({}); it stays",
            unregistered_cause(&registered)
        );
        let interrupted = keep_unregistered(&mut guard, id, at)?;
        return Err(CaptureError::Unregistered { interrupted });
    }
    if let Err(e) = registered {
        log::warn!("registering the chunks of {id} failed, but no audio is left out: {e}");
    }
    let outcome = stop_note(&mut guard, id, at)?;
    drop(guard);
    if !matches!(outcome, StopOutcome::Recorded { .. }) {
        let _ = std::fs::remove_dir_all(session_dir);
    }
    Ok(outcome)
}

/// The note `id` keeps audio with no segment row. A note that records
/// becomes Interrupted (disk) as of the end of its last stored segment, or
/// `at` when it has none. An Interrupted note does not change. Returns true
/// when the note became Interrupted: the caller raises the failed-capture
/// alert.
fn keep_unregistered(
    store: &mut Store,
    id: &str,
    at: DateTime<FixedOffset>,
) -> Result<bool, CaptureError> {
    let Some(record) = store.session(id)? else {
        return Ok(false);
    };
    if record.state != SessionState::Capturing {
        return Ok(false);
    }
    let since = pipeline::recover::last_segment_end(&store.segments(id)?).unwrap_or(at);
    store.apply(
        id,
        &Event::CaptureLost {
            reason: InterruptReason::Disk,
            at: since,
        },
    )?;
    log::warn!("session {id} keeps audio with no segment row and is interrupted");
    Ok(true)
}

/// Put the type `note_type` in the new row of `id`, and begin its early
/// write. The early write reads the type from the row and makes the home
/// folder in the type folder (U7 of the note types plan). The caller holds
/// the store lock that made the row. The early write begins also when the
/// type cannot be recorded: the note is then in General.
fn begin_home(store: &Store, id: &str, note_type: Option<&str>) -> Result<(), CaptureError> {
    let typed = match note_type {
        Some(_) => store.set_note_type(id, note_type),
        None => Ok(()),
    };
    pipeline::early_home::begin(store, id).map_err(|e| CaptureError::Other(e.to_string()))?;
    typed?;
    Ok(())
}

/// Make the row of the note `id` that opened at `opened` with no recording,
/// with the type `note_type`, and begin its early write in the same store
/// lock (KTD2, KTD4). The job of `early_homes` then writes the home
/// folder; the call does not wait for it.
fn open_notes_only(
    store: &pipeline::SharedStore,
    early_homes: Option<&Arc<pipeline::early_home::EarlyHomes>>,
    id: &str,
    opened: DateTime<FixedOffset>,
    note_type: Option<&str>,
) -> Result<(), CaptureError> {
    {
        let mut store = store.lock().unwrap_or_else(|e| e.into_inner());
        store.create_notes_only(id, opened, None)?;
        begin_home(&store, id, note_type)?;
    }
    if let Some(homes) = early_homes {
        homes.start(id);
    }
    Ok(())
}

/// The user left the empty notes `ids` (R18): the removal of empty notes
/// runs for each one on another thread, so a start never waits for the
/// storage folder (R1).
fn leave_in_background(app: &AppHandle, ids: Vec<String>) {
    if ids.is_empty() {
        return;
    }
    let app = app.clone();
    let spawned = std::thread::Builder::new()
        .name("leave-note".into())
        .spawn(move || {
            let Some(processing) = app.try_state::<Arc<ProcessingManager>>() else {
                return;
            };
            for id in ids {
                if let Err(e) = processing.leave_note(&id) {
                    log::warn!("could not check the empty note {id}: {e}");
                }
            }
        });
    if let Err(e) = spawned {
        log::error!("could not start the check of empty notes: {e}");
    }
}

/// A Start of the new note `id` failed after its segment stopped or did not
/// open, and the new note has no row: its working folder goes. The note
/// that the Start ended, `ended`, is already closed: it is stopped and
/// queued, as the new note would have done, so that it does not stay
/// Capturing with nothing recording (R4 of the capture recovery plan).
/// Returns that note and the result of its Stop. The caller holds no store
/// guard.
fn abandon_start(
    store: &pipeline::SharedStore,
    working_root: &Path,
    id: &str,
    ended: Option<&str>,
) -> Option<(String, Result<StopOutcome, CaptureError>)> {
    let _ = std::fs::remove_dir_all(working_root.join(id));
    let other = ended?;
    let outcome = settle_stop(store, &working_root.join(other), other, now());
    Some((other.to_string(), outcome))
}

/// Before a Start decides from the segment rows, register the audio of each
/// note that records or is interrupted (KTD3). Returns the notes that still
/// keep audio with no segment row. Of these, a note that records becomes
/// Interrupted (disk), and a later launch registers its audio. The caller
/// holds no store guard.
fn hold_unregistered(store: &pipeline::SharedStore, working_root: &Path) -> Hold {
    let mut ids = Vec::new();
    for name in ["capturing", "interrupted"] {
        match pipeline::lock(store).sessions_in(name) {
            Ok(records) => ids.extend(records.into_iter().map(|r| r.id)),
            Err(e) => log::warn!("could not list the {name} notes: {e}"),
        }
    }
    let mut held = Hold::default();
    for id in ids {
        let session_dir = working_root.join(&id);
        let registered = pipeline::recover::register_chunks(store, &id, &session_dir, None);
        if let Err(e) = &registered {
            log::error!("could not register the chunks of {id}: {e}");
        }
        let mut guard = pipeline::lock(store);
        let cause = match guard.segments(&id) {
            Ok(segments) => pipeline::recover::unregistered_audio(&session_dir, &segments)
                .then(|| unregistered_cause(&registered)),
            Err(e) => {
                log::warn!("could not read the segments of {id} ({e}); its audio stays");
                Some(e.to_string())
            }
        };
        if let Some(cause) = cause {
            log::error!("the audio of {id} could not be registered at a start ({cause}); it stays");
            match keep_unregistered(&mut guard, &id, now()) {
                Ok(true) => held.interrupted.push(id.clone()),
                Ok(false) => {}
                Err(e) => {
                    log::error!("could not interrupt {id}, which keeps unregistered audio: {e}")
                }
            }
            held.ids.push(id);
        }
    }
    held
}

/// The notes that a Start leaves as they are, because they keep audio with
/// no segment row (see [`hold_unregistered`]).
#[derive(Default)]
struct Hold {
    ids: Vec<String>,
    /// The notes that the Start made Interrupted.
    interrupted: Vec<String>,
}

/// The notification text of the failed-capture alert for audio with no
/// segment row. It has no raw error text: the code logs the cause.
const UNREGISTERED_DETAIL: &str = "Some recorded audio could not be added to the note";

/// Raise the failed-capture alert for the note `id`, which the app made
/// Interrupted (disk) because its audio has no segment row (R8 of the
/// capture recovery plan).
fn alert_unregistered(app: &AppHandle, id: &str) {
    let (Some(alerts), Some(capture)) = (
        app.try_state::<Arc<AlertsManager>>(),
        app.try_state::<Arc<CaptureManager>>(),
    ) else {
        return;
    };
    alerts.raise(
        app,
        &capture,
        id,
        InterruptReason::Disk,
        Some(UNREGISTERED_DETAIL),
        true,
    );
}

/// The notes that record or are interrupted and have no segment, which a
/// new start stops. The notes in `held` keep audio with no segment row and
/// are not listed. A store error lists none: the start then stops them as
/// before.
fn open_with_no_segments(store: &Store, held: &[String]) -> Vec<String> {
    let mut ids = Vec::new();
    for name in ["capturing", "interrupted"] {
        match store.sessions_in(name) {
            Ok(records) => ids.extend(
                records
                    .into_iter()
                    .filter(|r| !held.contains(&r.id))
                    .filter(|r| store.segments(&r.id).is_ok_and(|s| s.is_empty()))
                    .map(|r| r.id),
            ),
            Err(e) => log::warn!("could not list the {name} notes: {e}"),
        }
    }
    ids
}

struct ActiveSegment {
    note_id: String,
    segment: u32,
    stop: CancellationToken,
    outcome: std_mpsc::Receiver<SegmentOutcome>,
    thread: JoinHandle<()>,
    /// The segment's live worker, when the note is in live mode (U6).
    live: Option<DeferredLive>,
    /// The name of the input that the segment records from.
    input: String,
    /// The note's chosen microphone is missing, and the system default
    /// records in its place (R4, R5).
    fallback: bool,
    /// An input change opened the segment. It is kept when it closes, even
    /// when it is shorter than a second (KTD3).
    opened_at_switch: bool,
    /// 1 for a mono segment, 2 for a stereo segment (KTD6).
    channels: u16,
    /// The native rate of the microphone, which the speaker stream is
    /// resampled to (KTD5).
    rate: u32,
    /// The note's app set, as the capture manager knows it (R10). The app
    /// stream of the segment reads it, so a change reaches the stream with
    /// no new segment.
    apps: AppSet,
    /// The speaker side of a stereo segment: the app stream. `None` for a
    /// mono segment.
    speaker: Option<SpeakerLink>,
    /// The watch stream of a mono segment whose app set is not empty
    /// (KTD6). `None` for a stereo segment and for an empty set.
    watch: Option<AppWatch>,
}

impl ActiveSegment {
    /// The segment records the audio of at least one app.
    fn records_apps(&self) -> bool {
        !self.apps.get().is_empty()
    }

    /// The state of the app stream: of the speaker side, or of the watch
    /// stream.
    fn app_shared(&self) -> Option<&Arc<SpeakerShared>> {
        match (&self.speaker, &self.watch) {
            (Some(link), _) => Some(&link.shared),
            (None, Some(watch)) => Some(&watch.shared),
            (None, None) => None,
        }
    }
}

/// The speaker side of a stereo segment, shared with its segment thread
/// (KTD18).
struct SpeakerLink {
    commands: tokio::sync::mpsc::UnboundedSender<SpeakerCommand>,
    shared: Arc<SpeakerShared>,
}

/// The watch stream of a mono segment (KTD6). Its thread reads the app
/// stream until the first app sound. Drop cancels the thread, so a closed
/// segment leaves no watch stream open.
struct AppWatch {
    cancel: CancellationToken,
    shared: Arc<SpeakerShared>,
}

impl Drop for AppWatch {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

/// What the thread of a watch stream reads (KTD6).
struct WatchStream {
    id: String,
    segment: u32,
    rate: u32,
    apps: AppSet,
    shared: Arc<SpeakerShared>,
    /// The generation of `shared` that this watch stream has. A newer
    /// generation means that a newer watch stream replaced it.
    generation: u64,
    cancel: CancellationToken,
    /// The capture watcher opens the watch stream again after a loss.
    reopen: bool,
}

/// What the stream thread and the capture manager both know about the app
/// stream: the attached stream of a stereo segment, or the watch stream.
#[derive(Default)]
struct SpeakerShared {
    /// The stream ended or did not open. The capture watcher opens it again.
    lost: AtomicBool,
    /// The reopen of the capture watcher failed (R16): the stream did not
    /// open, or it ended before its first frame. The backends open with no
    /// tap or client and end the stream later when none starts, so an end
    /// before the first frame is a failed reopen too. It clears at the
    /// first frame, or when a stream opens that is not a reopen.
    failed: AtomicBool,
    /// The capture watcher opened the stream after a loss, and the stream
    /// has sent no frame yet.
    reopened: AtomicBool,
    /// The generation of the stream now. Each attach, loss and new watch
    /// stream increments it, so a report of an older stream does not
    /// match.
    generation: AtomicU64,
    /// The generation of the last speaker stream that ended. The segment
    /// thread sets it just before it reports the loss.
    ended: AtomicU64,
}

impl SpeakerShared {
    /// Start a new generation, and return it.
    fn next_generation(&self) -> u64 {
        self.generation.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// A report of generation `reported` is about the stream now.
    fn is_current(&self, reported: u64) -> bool {
        loss_is_current(reported, self.generation.load(Ordering::Relaxed))
    }

    /// A stream opened. `reopen`: the capture watcher opened it after a
    /// loss, so "failed" stays until its first frame.
    fn opened(&self, reopen: bool) {
        self.lost.store(false, Ordering::Relaxed);
        self.reopened.store(reopen, Ordering::Relaxed);
        if !reopen {
            self.failed.store(false, Ordering::Relaxed);
        }
    }

    /// The stream sent a frame.
    fn frame(&self) {
        if self.reopened.load(Ordering::Relaxed) || self.failed.load(Ordering::Relaxed) {
            self.reopened.store(false, Ordering::Relaxed);
            self.failed.store(false, Ordering::Relaxed);
        }
    }

    /// The stream ended or did not open. The capture watcher opens it again.
    /// A reopened stream that ends before its first frame failed (R16).
    fn lose(&self) {
        self.next_generation();
        self.lost.store(true, Ordering::Relaxed);
        if self.reopened.swap(false, Ordering::Relaxed) {
            self.failed.store(true, Ordering::Relaxed);
        }
    }

    /// The reopen of the capture watcher did not open a stream (R16).
    fn fail(&self) {
        self.lose();
        self.failed.store(true, Ordering::Relaxed);
    }

    fn lost(&self) -> bool {
        self.lost.load(Ordering::Relaxed)
    }

    fn failed(&self) -> bool {
        self.failed.load(Ordering::Relaxed)
    }
}

/// A speaker stream that records its generation in `shared.ended` when it
/// fails or ends.
struct Generation {
    stream: CaptureStream,
    generation: u64,
    shared: Arc<SpeakerShared>,
}

impl futures_util::Stream for Generation {
    type Item = Result<audio::CaptureFrame, audio::Error>;

    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        let next = std::pin::Pin::new(&mut self.stream).poll_next(cx);
        match &next {
            std::task::Poll::Ready(None | Some(Err(_))) => {
                self.shared.ended.store(self.generation, Ordering::Relaxed);
            }
            std::task::Poll::Ready(Some(Ok(_))) => self.shared.frame(),
            std::task::Poll::Pending => {}
        }
        next
    }
}

/// A watch stream that tells `shared` about each frame, so a reopened
/// stream that sends a frame is no longer "failed".
struct FrameSeen {
    stream: CaptureStream,
    shared: Arc<SpeakerShared>,
}

impl futures_util::Stream for FrameSeen {
    type Item = Result<audio::CaptureFrame, audio::Error>;

    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        let next = std::pin::Pin::new(&mut self.stream).poll_next(cx);
        if let std::task::Poll::Ready(Some(Ok(_))) = &next {
            self.shared.frame();
        }
        next
    }
}

/// A loss report of generation `reported` is about the speaker stream of
/// generation `current`: only then does it mark the speaker side as lost.
fn loss_is_current(reported: u64, current: u64) -> bool {
    reported == current
}

impl SpeakerLink {
    /// A loss report of generation `reported` is about the stream attached
    /// now.
    fn loss_is_current(&self, reported: u64) -> bool {
        self.shared.is_current(reported)
    }

    /// Attach a new app stream. It replaces an attached stream. `reopen`:
    /// the capture watcher opened it after a loss.
    fn attach(&self, stream: CaptureStream, reopen: bool) {
        let generation = self.shared.next_generation();
        self.shared.opened(reopen);
        let stream = CaptureStream::new(Generation {
            stream,
            generation,
            shared: Arc::clone(&self.shared),
        });
        if self.commands.send(SpeakerCommand::Attach(stream)).is_err() {
            log::warn!("the segment thread ended before the app stream attached");
        }
    }
}

/// The result of the watch stream (KTD6).
enum FirstSound {
    /// A frame above [`FIRST_SOUND_PEAK`] arrived. The stream holds the
    /// frames after it.
    Heard,
    /// The stream ended or failed before the first app sound.
    Ended(audio::Error),
    /// The watch stream was cancelled.
    Cancelled,
}

/// True when a frame of app audio holds sound above [`FIRST_SOUND_PEAK`].
fn is_app_sound(samples: &[f32]) -> bool {
    samples.iter().any(|s| s.abs() > FIRST_SOUND_PEAK)
}

/// Read `stream` until its first frame above [`FIRST_SOUND_PEAK`] (KTD6).
/// A frame below it changes nothing. `cancel` ends the read: a stream with
/// no app that plays sends no frames.
async fn first_sound(stream: &mut CaptureStream, cancel: &CancellationToken) -> FirstSound {
    use futures_util::StreamExt as _;
    let mut frames = std::pin::pin!(stream.take_until(cancel.cancelled()));
    while let Some(next) = frames.next().await {
        match next {
            Ok(frame) if is_app_sound(&frame.raw_speaker) => return FirstSound::Heard,
            Ok(_) => {}
            Err(e) => return FirstSound::Ended(e),
        }
    }
    if cancel.is_cancelled() {
        FirstSound::Cancelled
    } else {
        FirstSound::Ended(audio::Error::SpeakerStreamEnded)
    }
}

/// What [`CaptureManager::open_segment`] opens.
struct Opening<'a> {
    note_id: &'a str,
    segment: u32,
    offset_ms: u64,
    /// The model of a note in live mode (U6).
    live: Option<&'a str>,
    /// The resolved snapshot before the new session row exists.
    recognition: Option<&'a models::recognition::ExecutionSpec>,
    /// The note's microphone. `None` is "System default".
    choice: Option<&'a MicChoice>,
    /// An input change opens the segment (KTD3).
    at_switch: bool,
    /// The note's app set (R21).
    apps: AppSet,
    /// The note's stereo mark is set: the segment is stereo also with an
    /// empty app set (KTD3).
    stereo_mark: bool,
    /// The watch stream that heard the first app sound (KTD6). The segment
    /// is stereo and attaches it. With a stereo segment, a set that is not
    /// empty and no stream here, the app stream opens on a thread of its
    /// own after the segment.
    speaker: Option<EarlySpeaker>,
}

fn opening_recognition(
    store: &pipeline::SharedStore,
    note_id: &str,
    initial: Option<&models::recognition::ExecutionSpec>,
) -> Result<Option<models::recognition::ExecutionSpec>, CaptureError> {
    if let Some(spec) = initial {
        return Ok(Some(spec.clone()));
    }
    pipeline::recognition::snapshot(store, note_id)
        .map_err(|error| CaptureError::Other(error.to_string()))
}

/// The watch stream of a mono segment that heard the first app sound
/// (KTD6). The stereo segment attaches it, so the gap at the change stays
/// short.
struct EarlySpeaker {
    /// The rate the stream opened at: the rate of the mono segment that
    /// closed.
    rate: u32,
    /// The app set that the stream reads. The stereo segment keeps it.
    apps: AppSet,
    stream: CaptureStream,
}

/// The early stream that a segment at `rate` can attach. The segment thread
/// takes a stream only at the microphone's rate. A stream at another rate
/// is dropped, and `None` tells the segment to open a new stream at its
/// rate.
fn early_speaker_at(early: Option<EarlySpeaker>, rate: u32) -> Option<CaptureStream> {
    let early = early?;
    if early.rate != rate {
        log::info!(
            "the app stream opened at {} Hz, but the new segment records at {rate} Hz; it opens again",
            early.rate
        );
        return None;
    }
    Some(early.stream)
}

/// An input resolved ahead of the open (R1b, R3), or the input that opened:
/// its name and native rate.
#[derive(Debug, Clone)]
struct Prepared {
    input: Input,
    rate: u32,
    /// The choice did not resolve, and `input` is the system default.
    fallback: bool,
}

/// The session whose timeline this process has been measuring.
struct Clock {
    note_id: String,
    timeline: Timeline,
    /// The monotonic origin of the timeline, while this process holds it.
    epoch: Instant,
    /// Restarts after a loss, across the session: a microphone that keeps
    /// dropping runs the budget out rather than resetting it at each drop.
    /// The budget is full again once capture recorded for 30 s after it
    /// came back.
    restarts: SourceRestarts,
}

impl Clock {
    fn new(note_id: &str, timeline: Timeline, epoch: Instant) -> Self {
        Self {
            note_id: note_id.to_string(),
            timeline,
            epoch,
            restarts: SourceRestarts::new(),
        }
    }
}

/// Background work on a session's behalf that a user action supersedes.
struct Pending {
    note_id: String,
    cancel: CancellationToken,
}

impl Pending {
    fn new(note_id: &str) -> Self {
        Self {
            note_id: note_id.to_string(),
            cancel: CancellationToken::new(),
        }
    }
}

/// The cancel of the microphone open that runs now (KTD1). The field has
/// its own lock, outside `inner`, so Stop and Start can fire the token
/// while an open holds `inner`. No code takes `inner` while it holds this
/// lock.
#[derive(Default)]
struct OpenCancel(Mutex<OpenCancelState>);

#[derive(Default)]
struct OpenCancelState {
    token: CancellationToken,
    /// The Stops that fired the token and wait for `inner`.
    stops: usize,
}

impl OpenCancel {
    fn state(&self) -> std::sync::MutexGuard<'_, OpenCancelState> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The token of a new open. Each open gets a new token, so a cancel
    /// cannot reach a later open. While a Stop waits for `inner`, the token
    /// is already fired: a background open that takes `inner` before the
    /// Stop fails at once.
    fn next(&self) -> CancellationToken {
        let mut state = self.state();
        state.token = CancellationToken::new();
        if state.stops > 0 {
            state.token.cancel();
        }
        state.token.clone()
    }

    /// Cancel the open that runs now.
    fn fire(&self) {
        self.state().token.cancel();
    }

    /// A Stop begins: cancel the open that runs now, and each open that
    /// starts before the Stop has `inner`.
    fn stop_begins(&self) {
        let mut state = self.state();
        state.stops += 1;
        state.token.cancel();
    }

    /// The Stop has `inner`: opens run normally again.
    fn stop_has_lock(&self) {
        let mut state = self.state();
        state.stops = state.stops.saturating_sub(1);
    }

    /// Whether a Stop fired the token and waits for `inner`.
    fn stop_waits(&self) -> bool {
        self.state().stops > 0
    }
}

/// Whether an open failed because a Stop or a new start cancelled it
/// (KTD2). A cancelled open raises no alert, starts no device watch and
/// starts no restart: the command that cancelled it decides. A timed-out
/// open is an ordinary open error.
fn open_cancelled(e: &CaptureError) -> bool {
    matches!(e, CaptureError::Audio(audio::Error::MicStartCancelled))
}

/// What a failed reopen of the microphone does to its note.
#[derive(Debug, PartialEq, Eq)]
enum AfterFailedReopen {
    /// Record of a note with no audio: the note is a note with no audio
    /// again (R19).
    EndRecording,
    /// The open was cancelled (KTD2): the note is paused again, with no
    /// alert, for the command that cancelled it. `tray` is true when the
    /// tray showed the note as recording.
    Paused { tray: bool },
    /// The note is interrupted, with its alert and the device watch.
    Interrupted,
}

fn after_failed_reopen(reopen: Reopen, cancelled: bool) -> AfterFailedReopen {
    match (reopen, cancelled) {
        (Reopen::Record, _) => AfterFailedReopen::EndRecording,
        (reopen, true) => AfterFailedReopen::Paused {
            tray: reopen == Reopen::Continue,
        },
        (_, false) => AfterFailedReopen::Interrupted,
    }
}

/// Why a segment ended on its own.
struct Loss {
    reason: InterruptReason,
    message: String,
    /// Whether a restart can help: a full disk stays full (R7a).
    restartable: bool,
}

impl Loss {
    fn of(end: &SegmentEnd) -> Option<Self> {
        match end {
            SegmentEnd::Stopped => None,
            SegmentEnd::SourceLost(e) => Some(Self {
                reason: InterruptReason::Device,
                message: format!("microphone: {e}"),
                restartable: true,
            }),
            SegmentEnd::Storage(e @ recorder::RecorderError::LowDisk { .. }) => Some(Self {
                reason: InterruptReason::Disk,
                message: e.to_string(),
                restartable: false,
            }),
            SegmentEnd::Storage(e) => Some(Self {
                reason: InterruptReason::Disk,
                message: e.to_string(),
                restartable: true,
            }),
        }
    }
}

/// Whether the open error `e` is the disk floor.
fn low_disk(e: &CaptureError) -> bool {
    matches!(
        e,
        CaptureError::Recorder(recorder::RecorderError::LowDisk { .. })
    )
}

/// Why a note stops when the open of its next segment failed with `e`
/// (KTD7 of the capture recovery plan). The disk floor stops it for the
/// disk: a full disk stays full, so no restart and no device watch. Every
/// other error stops it for the microphone.
fn open_loss(e: &CaptureError) -> Loss {
    if low_disk(e) {
        return Loss {
            reason: InterruptReason::Disk,
            message: e.to_string(),
            restartable: false,
        };
    }
    Loss {
        reason: InterruptReason::Device,
        message: format!("the microphone could not be opened: {e}"),
        restartable: false,
    }
}

/// Why a note stops when the restart attempts for `loss` ran out.
/// `last_low_disk` is true when the last open failed on the disk floor:
/// the note then stops for the disk (KTD7).
fn exhausted_loss(loss: Loss, last_low_disk: bool) -> Loss {
    if !last_low_disk {
        return loss;
    }
    Loss {
        reason: InterruptReason::Disk,
        restartable: false,
        ..loss
    }
}

/// What [`CaptureManager::interrupt`] does after the store write.
struct InterruptSteps {
    alert: bool,
    watch_device: bool,
}

/// The steps after the store write of an interrupt for `loss`. `written`
/// tells whether the write succeeded. The alert does not depend on the
/// write (KTD6). The device watch waits for an Interrupted (device) note,
/// so it starts only after the write.
fn interrupt_steps(loss: &Loss, written: bool) -> InterruptSteps {
    InterruptSteps {
        alert: loss.reason != InterruptReason::Sleep,
        watch_device: written && loss.reason == InterruptReason::Device,
    }
}

/// Interrupt the note `id` in the store for `loss`, and return the steps
/// that follow.
fn record_loss(store: &mut Store, id: &str, loss: &Loss) -> InterruptSteps {
    let lost = Event::CaptureLost {
        reason: loss.reason,
        at: now(),
    };
    let applied = apply_lost(store, id, &lost);
    if let Err(e) = &applied {
        log::error!("interrupting {id} failed: {e}");
    }
    interrupt_steps(loss, applied.is_ok())
}

/// Apply the interrupt `event` of [`record_loss`] to the note `id`.
fn apply_lost(store: &mut Store, id: &str, event: &Event) -> Result<(), CaptureError> {
    #[cfg(test)]
    if faults::take(&faults::LOST) {
        return Err(CaptureError::Other(
            "test: the interrupt write failed".into(),
        ));
    }
    store.apply(id, event)?;
    Ok(())
}

/// The cause of audio that stays with no segment row, from the result
/// `registered` of the chunk registration.
fn unregistered_cause(registered: &Result<(), pipeline::StageError>) -> String {
    match registered {
        Err(e) => e.to_string(),
        Ok(()) => "a partial chunk could not be repaired".into(),
    }
}

/// The result of a Stop of the note `id` after [`settle_stop`] gave
/// `outcome`, and whether the Stop raises the failed-capture alert. When
/// the Stop made the note Interrupted, the alert tells the user, and the
/// Stop returns [`StopOutcome::Interrupted`], so the page shows no second
/// message. A note that was Interrupted before had its alert: the error
/// goes to the page, and no alert is raised.
fn stop_result(
    id: &str,
    outcome: Result<StopOutcome, CaptureError>,
) -> (bool, Result<StopOutcome, CaptureError>) {
    match outcome {
        Err(CaptureError::Unregistered { interrupted: true }) => (
            true,
            Ok(StopOutcome::Interrupted {
                note_id: id.to_string(),
            }),
        ),
        outcome => (false, outcome),
    }
}

/// Before a Resume of the note `id`, whose working folder is
/// `session_dir`: register its chunks that have no segment row, so that
/// the next segment gets an index that no audio has. While audio stays
/// with no row, the Resume is refused and the note does not change. The
/// caller holds no store guard.
fn register_before_resume(
    store: &pipeline::SharedStore,
    session_dir: &Path,
    id: &str,
) -> Result<(), CaptureError> {
    let registered = pipeline::recover::register_chunks(store, id, session_dir, None);
    let segments = pipeline::lock(store).segments(id)?;
    if pipeline::recover::unregistered_audio(session_dir, &segments) {
        log::error!(
            "the audio of {id} could not be registered at resume ({}); the resume is refused",
            unregistered_cause(&registered)
        );
        return Err(CaptureError::Unregistered { interrupted: false });
    }
    if let Err(e) = registered {
        log::warn!("registering the chunks of {id} failed, but no audio is left out: {e}");
    }
    Ok(())
}

#[derive(Default)]
struct Inner {
    active: Option<ActiveSegment>,
    clock: Option<Clock>,
    /// The input that the next open uses, when it matches the choice.
    prepared: Option<Prepared>,
    /// A lost segment being restarted.
    recovering: Option<Pending>,
    /// An Interrupted(device) session waiting for its microphone.
    watching: Option<Pending>,
    /// The capture watcher of the recording note (KTD3): it polls while the
    /// note records on a fallback, to move back to the chosen microphone.
    capture_watch: Option<Pending>,
    /// A microphone chosen on the recording page before the note's row
    /// exists (KTD2). The next start writes it with the row. The inner
    /// `None` is "System default".
    held_microphone: Option<Option<MicrophoneChoice>>,
    /// The last permission check while the recording segment records apps
    /// (R15, R16). `None` while it records no app.
    permission: Option<Permission>,
    /// True after the update manager claimed a restart. No recording
    /// starts after that, because the app restarts (KD6).
    restart_claimed: bool,
    /// The note that the user paused (KTD1). No segment records, the
    /// microphone is closed, and `clock` keeps the note's timeline. The
    /// stored state stays Capturing.
    paused: Option<String>,
    /// What a Start or a Record left when the Stop that waits for `inner`
    /// cancelled its open (KTD8 of the capture recovery plan). That Stop
    /// returns it.
    cancelled_open: Option<StopOutcome>,
    /// The counters of the silence check and the time limit of the note
    /// (KTD6 of the forgotten-recording plan). Each segment thread of the
    /// note adds to them. A new recording gets a new meter, and Continue
    /// sets the silence time to zero (R3, R4).
    guard: Arc<GuardMeter>,
}

/// What [`CaptureManager::status`] reads under the inner lock.
struct StatusSnapshot {
    recording: bool,
    paused: bool,
    reconnecting: bool,
    sample_rate: Option<u32>,
    /// The input name and the fallback flag of the recording segment.
    input: Option<(String, bool)>,
    held: Option<Option<MicrophoneChoice>>,
    app_audio: Option<AppAudioState>,
}

impl Inner {
    /// Forget the permission check: the note's app set becomes empty, or the
    /// note stops, is superseded or is new.
    fn reset_app_audio_checks(&mut self) {
        self.permission = None;
    }

    /// Stop any restart, device watch or capture watch: a user action
    /// decides now.
    fn supersede(&mut self) -> Option<String> {
        if let Some(watch) = self.watching.take() {
            watch.cancel.cancel();
        }
        self.stop_capture_watch();
        self.reset_app_audio_checks();
        self.recovering.take().map(|p| {
            p.cancel.cancel();
            p.note_id
        })
    }

    /// Stop the capture watcher: Stop, sleep, supersede and restart do this
    /// (KTD3).
    fn stop_capture_watch(&mut self) {
        if let Some(watch) = self.capture_watch.take() {
            watch.cancel.cancel();
        }
    }

    /// A note is open (KTD3): a segment records, a restart reopens a lost
    /// microphone, or the note is paused. Every guard and status reader
    /// that means "a note is open" reads this. It reads only `Inner`, so
    /// the caller takes no store lock first.
    fn note_open(&self) -> bool {
        self.active.is_some() || self.recovering.is_some() || self.paused.is_some()
    }

    /// Whether the note `id` is open here: its segment records, its lost
    /// segment restarts, or it is paused.
    fn holds(&self, id: &str) -> bool {
        self.active.as_ref().is_some_and(|a| a.note_id == id)
            || self.recovering.as_ref().is_some_and(|p| p.note_id == id)
            || self.paused.as_deref() == Some(id)
    }

    /// The part of the status that [`CaptureManager::status`] reads under
    /// the inner lock.
    fn snapshot(&self) -> StatusSnapshot {
        StatusSnapshot {
            recording: self.note_open(),
            paused: self.paused.is_some(),
            reconnecting: self.recovering.is_some(),
            sample_rate: self.prepared.as_ref().map(|p| p.rate),
            input: self.active.as_ref().map(|a| (a.input.clone(), a.fallback)),
            held: self.held_microphone.clone(),
            app_audio: self
                .active
                .as_ref()
                .and_then(|a| app_audio_state(a, self.permission)),
        }
    }
}

/// The app audio state of the segment `active` (R16). A permission problem
/// shows at once. A failure shows only after the reopen of the capture
/// watcher failed. `None` when the segment records no app.
fn app_audio_state(
    active: &ActiveSegment,
    permission: Option<Permission>,
) -> Option<AppAudioState> {
    if !active.records_apps() {
        return None;
    }
    let shared = active.app_shared()?;
    Some(match permission {
        Some(Permission::Denied | Permission::NotAsked) => AppAudioState::NotAllowed,
        _ if shared.failed() => AppAudioState::Failed,
        _ => AppAudioState::Recording,
    })
}

/// What a Pause does (R1, R5).
#[derive(Debug, Clone, PartialEq, Eq)]
enum PauseStep {
    /// Close the segment that records in the note, and keep the clock.
    Close(String),
    /// The note is already paused, or no segment records: interrupted,
    /// restarting, stopped, or no note.
    Nothing,
}

fn pause_step(inner: &Inner) -> PauseStep {
    match &inner.active {
        Some(active) if inner.recovering.is_none() && inner.paused.is_none() => {
            PauseStep::Close(active.note_id.clone())
        }
        _ => PauseStep::Nothing,
    }
}

/// What a Continue does (KTD8).
#[derive(Debug, Clone, PartialEq, Eq)]
enum ContinueStep {
    /// Open the next segment of the paused note.
    Open(String),
    /// No note is paused.
    Nothing,
}

/// The guard meter of a new recording: Start, Resume or Record into a note
/// (R3). Audio that the note recorded before does not count.
fn meter_at_start(inner: &mut Inner) {
    inner.guard = Arc::default();
}

/// The guard meter at an open of the next segment by the user (R3, R4).
/// Continue keeps the recording time and starts the silence check again.
/// A reopen after a microphone change, a restart or the first app sound
/// does not come here, so it keeps both counters (KTD6).
fn meter_at_reopen(inner: &mut Inner, reopen: Reopen) {
    match reopen {
        Reopen::Resume | Reopen::Record => meter_at_start(inner),
        Reopen::Continue => inner.guard.reset_silence(),
    }
}

/// Store the settings snapshot `guards` of a new recording of the note `id`
/// (KTD14 of the forgotten-recording plan), and remove the stop reason of an
/// earlier recording (KTD8). `None` keeps the snapshot that the note has: a
/// Resume of an interrupted note keeps its snapshot.
fn begin_recording(
    store: &Store,
    id: &str,
    guards: Option<&RecordingGuards>,
) -> Result<(), CaptureError> {
    if let Some(guards) = guards {
        let text = serde_json::to_string(guards).map_err(|e| CaptureError::Other(e.to_string()))?;
        store.set_recording_guards(id, Some(&text))?;
    }
    store.set_auto_stop(id, None)?;
    Ok(())
}

/// [`begin_recording`], with an error only in the log: the recording does
/// not stop for it.
fn begin_recording_or_log(store: &Store, id: &str, guards: Option<&RecordingGuards>) {
    if let Err(e) = begin_recording(store, id, guards) {
        log::error!("could not store the recording checks of {id}: {e}");
    }
}

/// The settings snapshot of the note `id` (KTD14). A note with no snapshot,
/// or with a snapshot that does not parse, gets no checks.
fn stored_guards(store: &Store, id: &str) -> Option<RecordingGuards> {
    store
        .read_recording_guards(id)
        .inspect_err(|e| log::warn!("could not read the recording checks of {id}: {e}"))
        .ok()?
}

/// The open note in the store: Capturing, else Interrupted.
fn open_note(store: &Store) -> Result<Option<(String, SessionState)>, CaptureError> {
    for name in ["capturing", "interrupted"] {
        if let Some(record) = store.sessions_in(name)?.into_iter().next() {
            return Ok(Some((record.id, record.state)));
        }
    }
    Ok(None)
}

/// Whether a stop of `note_id` from its prompt applies (KTD7 of the
/// forgotten-recording plan): the note is open here, or the store has it
/// Capturing or Interrupted. When it applies, the stop reason `reason` is
/// written (KTD8). `None` is the Stop answer of the prompt, a user Stop
/// with no reason. The caller holds `inner`.
fn begin_stop(
    store: &pipeline::SharedStore,
    inner: &Inner,
    note_id: &str,
    reason: Option<&AutoStop>,
) -> Result<bool, CaptureError> {
    let store = pipeline::lock(store);
    let open = inner.holds(note_id) || open_note(&store)?.is_some_and(|(id, _)| id == note_id);
    if !open {
        return Ok(false);
    }
    store.set_auto_stop(note_id, reason)?;
    Ok(true)
}

/// The speech detector of one channel of a segment, new for each segment
/// because the rate can change (KTD1).
fn earshot_detector(rate: u32) -> Box<dyn VoiceDetector> {
    Box::new(EarshotDetector::new(rate))
}

fn continue_step(inner: &Inner) -> ContinueStep {
    match &inner.paused {
        Some(id) => ContinueStep::Open(id.clone()),
        None => ContinueStep::Nothing,
    }
}

/// Whether Resume or Record can capture a note now: no note is open, and
/// no restart for an update is claimed.
fn may_capture(inner: &Inner) -> Result<(), CaptureError> {
    if inner.note_open() {
        return Err(CaptureError::AlreadyCapturing);
    }
    if inner.restart_claimed {
        return Err(CaptureError::Restarting);
    }
    Ok(())
}

/// The note that a Stop ends when no segment records, after `supersede`
/// gave `reconnecting`: the paused note, else the note whose restart was
/// cancelled. The paused flag clears.
fn stopped_without_segment(inner: &mut Inner, reconnecting: Option<String>) -> Option<String> {
    inner.paused.take().or(reconnecting)
}

/// The note that a Stop settles, after `supersede` gave `reconnecting`.
/// The segment that records closes first. A close error is logged, and the
/// Stop continues, as a Pause does (KTD5 of the capture recovery plan).
/// The caller holds `inner` and no store guard.
fn stop_target(
    store: &pipeline::SharedStore,
    working_root: &Path,
    inner: &mut Inner,
    reconnecting: Option<String>,
) -> Result<String, CaptureError> {
    if let Some(active) = inner.active.take() {
        let id = active.note_id.clone();
        if let Err(e) = close_segment_in(store, working_root, inner, active, false) {
            log::error!("closing {id} for a stop failed: {e}");
        }
        return Ok(id);
    }
    // Stopped while paused (R4), or between restart attempts: the segment
    // is closed.
    if let Some(id) = stopped_without_segment(inner, reconnecting) {
        return Ok(id);
    }
    // Stopped from the failed-capture state, which acknowledges it (R5c).
    // A note that records while `inner` holds nothing has nothing that
    // records it: an earlier close or store write failed (KTD5).
    let store = pipeline::lock(store);
    for name in ["capturing", "interrupted"] {
        if let Some(record) = store.sessions_in(name)?.into_iter().next() {
            return Ok(record.id);
        }
    }
    Err(CaptureError::NotCapturing)
}

/// What a Stop does after it takes `inner`.
#[derive(Debug, PartialEq, Eq)]
enum StopStep {
    /// Settle this note in the store.
    Settle(String),
    /// The Stop cancelled a microphone open, and the opener left this
    /// outcome (KTD8 of the capture recovery plan).
    Done(StopOutcome),
}

/// The step of a Stop, after `supersede` gave `reconnecting`. When the
/// Stop cancelled an open, it returns what the opener left and does not
/// look for a different note (R11 of the capture recovery plan). The
/// caller holds `inner` and no store guard.
fn stop_step(
    store: &pipeline::SharedStore,
    working_root: &Path,
    inner: &mut Inner,
    reconnecting: Option<String>,
) -> Result<StopStep, CaptureError> {
    if let Some(outcome) = inner.cancelled_open.take() {
        return Ok(StopStep::Done(outcome));
    }
    stop_target(store, working_root, inner, reconnecting).map(StopStep::Settle)
}

/// What an opener whose open was cancelled leaves for the Stop. `stopped`
/// is the Stop of the note that the opener ended: the Record note, or the
/// note that a Start ended. `None` is a Start that ended no note. When that
/// Stop failed, the opener leaves nothing, and the Stop looks for the note
/// in the store.
fn left_for_stop(stopped: Option<&Result<StopOutcome, CaptureError>>) -> Option<StopOutcome> {
    match stopped {
        None => Some(StopOutcome::Cancelled),
        Some(stopped) => stopped.as_ref().ok().cloned(),
    }
}

/// The opener holds `inner`, and its open was cancelled. When a Stop waits
/// for `inner`, that Stop cancelled the open, and it returns `left` (KTD8).
/// A new start that cancelled the open leaves nothing.
fn leave_for_stop(inner: &mut Inner, opens: &OpenCancel, left: Option<StopOutcome>) {
    if opens.stop_waits() {
        inner.cancelled_open = left;
    }
}

/// Whether a background reopen (the device watch, a restart, the move back
/// to the chosen microphone) can open the microphone now (KTD9). While a
/// note is paused, the microphone stays closed (R2).
fn may_reopen(inner: &Inner) -> bool {
    inner.paused.is_none()
}

/// The audio recorded in `segments`, gaps excluded.
fn recorded_ms(segments: &[session_core::Segment]) -> u64 {
    segments.iter().map(|s| s.duration_ms).sum()
}

/// A saved choice as the capture crate takes it.
impl From<&MicrophoneChoice> for MicChoice {
    fn from(choice: &MicrophoneChoice) -> Self {
        Self {
            id: choice.id.clone(),
            label: choice.label.clone(),
        }
    }
}

impl From<&MicrophoneChoice> for Microphone {
    fn from(choice: &MicrophoneChoice) -> Self {
        Self {
            id: choice.id.clone(),
            label: choice.label.clone(),
        }
    }
}

impl From<&Microphone> for MicrophoneChoice {
    fn from(microphone: &Microphone) -> Self {
        Self {
            id: microphone.id.clone(),
            label: microphone.label.clone(),
        }
    }
}

/// The microphone of a note's capture choice as the capture crate takes
/// it. `None` is "System default".
fn mic_of(choice: &CaptureChoice) -> Option<MicChoice> {
    choice.microphone.as_ref().map(|m| MicChoice {
        id: m.id.clone(),
        label: m.label.clone(),
    })
}

/// A microphone choice needs a device ID and a name, as in Settings.
pub fn check_microphone(choice: Option<&MicrophoneChoice>) -> Result<(), String> {
    match choice {
        Some(c) if c.id.trim().is_empty() || c.label.trim().is_empty() => {
            Err("A microphone choice needs a device ID and a name.".into())
        }
        _ => Ok(()),
    }
}

/// The capture choice of a note, from the store (KTD2). A note with no
/// stored choice, or a store that cannot be read, records from the system
/// default.
fn stored_capture(store: &Store, id: &str) -> CaptureChoice {
    store.capture_choice(id).unwrap_or_else(|e| {
        log::warn!("could not read the capture choice of {id}: {e}");
        CaptureChoice::default()
    })
}

/// The capture choice that a note records when it starts (KTD2): the
/// microphone held from the recording page, else the one from Settings.
pub fn capture_choice_at_start(
    held: Option<Option<MicrophoneChoice>>,
    settings: &Settings,
) -> CaptureChoice {
    let microphone = held.unwrap_or_else(|| settings.microphone.clone());
    CaptureChoice {
        microphone: microphone.as_ref().map(Microphone::from),
    }
}

/// The app set that a new note takes (R21): a copy of the Settings list.
/// Where app audio is not `supported` (Windows before build 20348, R17),
/// the set is empty.
fn apps_at_start(settings: &Settings, supported: bool) -> Vec<RecordedApp> {
    if !supported {
        return Vec::new();
    }
    settings.apps.iter().map(recorded).collect()
}

/// The app set of a note, from the store (R21). A note from an older
/// build, a store that cannot be read, and a computer where app audio is
/// not `supported` give an empty set.
fn stored_apps(store: &Store, id: &str, supported: bool) -> Vec<RecordedApp> {
    if !supported {
        return Vec::new();
    }
    store.note_apps(id).unwrap_or_else(|e| {
        log::warn!("could not read the app set of {id}: {e}");
        Vec::new()
    })
}

/// The app IDs that the app stream reads.
fn app_ids(apps: &[RecordedApp]) -> Vec<String> {
    apps.iter().map(|app| app.id.clone()).collect()
}

fn recorded(app: &ListedApp) -> RecordedApp {
    RecordedApp {
        id: app.id.clone(),
        name: app.name.clone(),
        path: app.path.clone(),
    }
}

fn listed(app: RecordedApp) -> ListedApp {
    ListedApp {
        id: app.id,
        name: app.name,
        path: app.path,
    }
}

/// The channel count of a new segment (KTD3, KTD6): stereo when the note's
/// stereo mark is set, or when the segment opens at the first app sound.
fn segment_channels(stereo_mark: bool, first_sound: bool) -> u16 {
    if stereo_mark || first_sound { 2 } else { 1 }
}

/// How the app stream of a new segment opens (KTD6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AppStreamAtOpen {
    /// The app set is empty: no app stream opens. A stereo segment records
    /// silence on the right.
    Nothing,
    /// A mono segment opens its watch stream on a thread of its own.
    Watch,
    /// A stereo segment attaches the watch stream that heard the first app
    /// sound.
    AttachEarly,
    /// A stereo segment opens its app stream on a thread of its own, so the
    /// microphone does not wait for it (R3).
    OpenLater,
}

/// How the app stream of a segment with `channels` opens. `records_apps`:
/// the app set is not empty. `early`: the watch stream that heard the
/// first app sound is at the rate of the segment.
fn app_stream_at_open(channels: u16, records_apps: bool, early: bool) -> AppStreamAtOpen {
    match (records_apps, channels, early) {
        (false, _, _) => AppStreamAtOpen::Nothing,
        (true, 1, _) => AppStreamAtOpen::Watch,
        (true, _, true) => AppStreamAtOpen::AttachEarly,
        (true, _, false) => AppStreamAtOpen::OpenLater,
    }
}

/// What a change of the note's app set does to the segment that records
/// (R10, KTD6). No change splits a segment: only the first app sound does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AppsChange {
    /// Nothing records, or the stream that runs reads the new set: only the
    /// store and the [`AppSet`] change.
    Nothing,
    /// The set of a mono segment was empty and is not now: open the watch
    /// stream.
    Watch,
    /// The set of a mono segment is empty now: close the watch stream. The
    /// note stays one channel.
    StopWatch,
    /// The set of a stereo segment was empty and is not now: open an app
    /// stream and attach it.
    Attach,
}

fn apps_change(recording_channels: Option<u16>, was_empty: bool, empty: bool) -> AppsChange {
    match (recording_channels, was_empty, empty) {
        (Some(2), true, false) => AppsChange::Attach,
        (Some(1), true, false) => AppsChange::Watch,
        (Some(1), false, true) => AppsChange::StopWatch,
        // A stereo segment keeps its stream when the set is empty: the
        // stream sends no frames, and the right channel holds silence.
        _ => AppsChange::Nothing,
    }
}

/// Store `apps` as the app set of the note `id`, and give the IDs to the
/// app stream of the segment that records (R10). Settings does not change
/// (KD7). Returns what the segment must do, and whether the change added
/// an app.
fn apply_note_apps(
    inner: &mut Inner,
    store: &Store,
    id: &str,
    apps: &[RecordedApp],
) -> Result<(AppsChange, bool), CaptureError> {
    let before = store.note_apps(id)?;
    store.set_note_apps(id, apps)?;
    let added = apps
        .iter()
        .any(|app| !before.iter().any(|old| old.id == app.id));
    if !change_reopens(inner, id) {
        return Ok((AppsChange::Nothing, added));
    }
    let Some(active) = inner.active.as_mut() else {
        return Ok((AppsChange::Nothing, added));
    };
    let was_empty = !active.records_apps();
    active.apps.set(app_ids(apps));
    let change = apps_change(Some(active.channels), was_empty, apps.is_empty());
    if change == AppsChange::StopWatch {
        active.watch = None;
        inner.reset_app_audio_checks();
    }
    Ok((change, added))
}

/// What the capture watcher does with the app stream at a poll (KTD12 of
/// the system audio plan). `previous` is the check before this poll.
fn speaker_reopens(previous: Option<Permission>, now: Permission, lost: bool) -> bool {
    // A tap made before the grant records silence: open a new one.
    let granted = now == Permission::Allowed && previous != Some(Permission::Allowed);
    granted || lost
}

/// Open `choice` with `open`. When a chosen microphone is missing, open the
/// system default in its place (R4, KD9). Returns what `open` gave and
/// whether it is the fallback. Only a missing input falls back: another
/// failure goes to the restart path.
fn with_fallback<T>(
    choice: Option<&MicChoice>,
    mut open: impl FnMut(Option<&MicChoice>) -> Result<T, audio::Error>,
) -> Result<(T, bool), audio::Error> {
    match open(choice) {
        Err(audio::Error::NoInputDevice) if choice.is_some() => {
            log::info!("the chosen microphone is not connected; using the system default");
            open(None).map(|opened| (opened, true))
        }
        opened => opened.map(|opened| (opened, false)),
    }
}

/// Whether the system lists the chosen microphone now.
fn chosen_present(choice: Option<&MicChoice>, inputs: &Inputs) -> bool {
    choice.is_some_and(|c| audio_cpal::find_choice(&inputs.all, c).is_some())
}

/// What a segment that ended on its own does next (KTD3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AfterLoss {
    /// The chosen microphone went away and a default input exists: open the
    /// default at once, with no restart backoff (R5, KD10).
    FallBackNow,
    /// Reopen through the restart budget. When no input remains, the budget
    /// runs out and the note is Interrupted(device), as today.
    Restart,
}

/// The source selection after a loss (KTD3). A loss of the fallback input
/// uses the restart budget, so a default that keeps failing does not
/// reopen in a loop.
fn after_loss(choice: Option<&MicChoice>, was_fallback: bool, inputs: &Inputs) -> AfterLoss {
    let chosen_gone = choice.is_some() && !chosen_present(choice, inputs);
    if chosen_gone && !was_fallback && inputs.default.is_some() {
        AfterLoss::FallBackNow
    } else {
        AfterLoss::Restart
    }
}

/// The move back from a fallback (KTD3): the chosen microphone must be
/// present in two polls in a row, so a headset at the edge of its range
/// does not switch the note back and forth.
#[derive(Debug, Default)]
struct MoveBack {
    seen: u32,
}

impl MoveBack {
    /// Record one poll. True when the note moves back now.
    fn poll(&mut self, present: bool) -> bool {
        self.seen = if present { self.seen + 1 } else { 0 };
        if self.seen >= 2 {
            self.seen = 0;
            return true;
        }
        false
    }
}

/// What the capture watcher of `id` does at a poll.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WatchStep {
    /// A restart runs: do nothing at this poll.
    Wait,
    /// Watch the note. `move_back`: the note records on a fallback, so look
    /// for the chosen microphone. `speaker`: the note records apps, and the
    /// app stream was lost or the permission is not "allowed", so check
    /// the permission and open the app stream again when it helps (KTD12
    /// of the system audio plan).
    Watch { move_back: bool, speaker: bool },
    /// Nothing to watch: the watcher ends.
    End,
}

/// Whether the app stream of `active` needs the watcher.
fn speaker_needs_watch(active: &ActiveSegment, permission: Option<Permission>) -> bool {
    active.records_apps()
        && active.app_shared().is_some_and(|shared| {
            shared.lost() || permission.is_some_and(|p| p != Permission::Allowed)
        })
}

fn watch_step(inner: &Inner, id: &str) -> WatchStep {
    if inner.recovering.is_some() {
        return WatchStep::Wait;
    }
    match &inner.active {
        Some(active) if active.note_id == id => {
            let move_back = active.fallback;
            let speaker = speaker_needs_watch(active, inner.permission);
            if move_back || speaker {
                WatchStep::Watch { move_back, speaker }
            } else {
                WatchStep::End
            }
        }
        _ => WatchStep::End,
    }
}

/// What the capture watcher of `id` does next, read under the inner lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NextWatch {
    /// The watcher ends: it was cancelled, or it has nothing to watch.
    Stop,
    /// A restart runs: do nothing at this poll.
    Wait,
    /// Watch the note, as [`WatchStep::Watch`] says.
    Watch { move_back: bool, speaker: bool },
}

/// The next action of the capture watcher of `id`. A cancelled watcher
/// stops and changes nothing. A watcher with nothing to watch clears
/// `capture_watch` and stops.
fn next_watch(inner: &mut Inner, id: &str, cancel: &CancellationToken) -> NextWatch {
    if cancel.is_cancelled() {
        return NextWatch::Stop;
    }
    match watch_step(inner, id) {
        WatchStep::Wait => NextWatch::Wait,
        WatchStep::End => {
            inner.capture_watch = None;
            NextWatch::Stop
        }
        WatchStep::Watch { move_back, speaker } => NextWatch::Watch { move_back, speaker },
    }
}

/// Whether a change of `id`'s choice opens a new segment now (KTD2). Only
/// a segment that records does. During Interrupted, restart backoff or a
/// sleep pause, the next segment reads the stored choice.
fn change_reopens(inner: &Inner, id: &str) -> bool {
    inner.recovering.is_none() && inner.active.as_ref().is_some_and(|a| a.note_id == id)
}

/// Close the timeline's open segment. At a switch, a short segment is kept
/// (KTD3); otherwise a segment under a second is dropped (R35).
fn close_timeline(
    timeline: &mut Timeline,
    end_ms: u64,
    wall_end: DateTime<FixedOffset>,
    audio_file: String,
    at_switch: bool,
) -> Result<Closed, session_core::TimelineError> {
    if at_switch {
        timeline.close_at_switch(end_ms, wall_end, audio_file)
    } else {
        timeline.close(end_ms, wall_end, audio_file)
    }
}

pub struct CaptureManager {
    audio: AppAudio,
    working_root: PathBuf,
    /// Shared with the processing runner, so every lifecycle transition goes
    /// through one connection.
    store: pipeline::SharedStore,
    inner: Mutex<Inner>,
    /// The cancel of the microphone open that holds `inner` (KTD1).
    opens: OpenCancel,
    /// See [`CaptureManager::take_recovered_without_audio`].
    recovered_without_audio: Mutex<Vec<String>>,
    /// See [`CaptureManager::recovery_failed`].
    recovery_failed: Mutex<Vec<String>>,
}

fn now() -> DateTime<FixedOffset> {
    Local::now().fixed_offset()
}

/// Where a resumed segment starts on the session timeline. While this
/// process still holds the session's monotonic origin, it is the elapsed
/// time since then; across a restart the origin is gone, and the wall-clock
/// gap since the last segment ended is the best measure left (KTD9).
pub fn resume_offset(
    last_end_ms: u64,
    last_wall_end: DateTime<FixedOffset>,
    now_wall: DateTime<FixedOffset>,
    since_epoch_ms: Option<u64>,
) -> u64 {
    match since_epoch_ms {
        Some(elapsed) => elapsed.max(last_end_ms),
        None => {
            let gap = (now_wall - last_wall_end).num_milliseconds().max(0) as u64;
            last_end_ms + gap
        }
    }
}

/// The model and the live mode that a session records when it starts
/// (KTD2). The live mode is true only when the selected model streams and
/// the Live transcript switch is on (R18).
pub(super) fn recognition_count(
    count: Option<SpeakerCount>,
) -> Option<models::recognition::SpeakerCount> {
    count.map(|c| match c {
        SpeakerCount::Exact(count) => models::recognition::SpeakerCount::Exact { count },
        SpeakerCount::Range { min, max } => models::recognition::SpeakerCount::Range { min, max },
    })
}

/// The recognition that a new note records with (R18, KTD16). `in_use` is
/// the configuration in use, and `chosen` the chosen configuration when
/// this version knows it. `ready` says whether every file of a
/// configuration is on disk.
///
/// The configuration in use applies when its files are on disk. With no
/// previous model on disk, the note records with the chosen configuration
/// and with nothing live: live transcript and live speaker analysis need
/// the models during the recording. Processing then waits for the models.
/// Recording never waits for a download.
pub fn recording_spec(
    in_use: models::recognition::RecognitionConfig,
    chosen: Option<models::recognition::RecognitionConfig>,
    ready: impl Fn(&models::recognition::ExecutionSpec) -> bool,
) -> Result<models::recognition::ExecutionSpec, models::recognition::ResolveError> {
    use models::recognition::{ProcessingMode, RecognitionConfig, resolve};
    let resolved = resolve(&in_use);
    if let Ok(spec) = &resolved
        && ready(spec)
    {
        return resolved;
    }
    let after_stop = |mut config: RecognitionConfig| {
        config.processing_mode = ProcessingMode::AfterStop;
        config.speaker_processing_mode = ProcessingMode::AfterStop;
        config
    };
    if let Some(spec) = chosen.and_then(|c| resolve(&after_stop(c)).ok()) {
        return Ok(spec);
    }
    resolve(&after_stop(in_use))
}

/// The recognition that a note records with from its first segment
/// (KTD2): the execution spec, its stored form, the model and live mode,
/// and the speaker count.
struct NoteRecognition {
    spec: models::recognition::ExecutionSpec,
    snapshot: serde_json::Value,
    model: RecordingModel,
    speaker_count: Option<SpeakerCount>,
}

/// The recognition of a note that starts to record now: from `config` when
/// the caller gives one, else from `settings` with `speaker_count`.
/// `missing` gives the catalog ids of the files of a spec that are not on
/// disk. Recording never waits for a download.
fn note_recognition(
    settings: &Settings,
    speaker_count: Option<SpeakerCount>,
    config: Option<models::recognition::RecognitionConfig>,
    missing: impl Fn(&models::recognition::ExecutionSpec) -> Vec<String>,
) -> Result<NoteRecognition, CaptureError> {
    let (in_use, chosen) = match config {
        Some(config) => (config, None),
        None => {
            let count = recognition_count(speaker_count);
            let with_count = |mut config: models::recognition::RecognitionConfig| {
                config.speaker_count = count;
                config
            };
            (
                with_count(settings.recognition_config()),
                settings.chosen_config().map(with_count),
            )
        }
    };
    let spec = recording_spec(in_use, chosen, |spec| missing(spec).is_empty())
        .map_err(|e| CaptureError::Other(e.to_string()))?;
    let absent = missing(&spec);
    if !absent.is_empty() {
        log::info!(
            "the note records before its models are on disk; processing waits for {}",
            absent.join(", ")
        );
    }
    let config = &spec.config;
    let snapshot = serde_json::to_value(&spec).map_err(|e| CaptureError::Other(e.to_string()))?;
    let speaker_count = config.speaker_count.map(|c| match c {
        models::recognition::SpeakerCount::Exact { count } => SpeakerCount::Exact(count),
        models::recognition::SpeakerCount::Range { min, max } => SpeakerCount::Range { min, max },
    });
    let model = RecordingModel {
        asr_model: config.asr_model.clone(),
        live_transcript: config.processing_mode
            == models::recognition::ProcessingMode::DuringRecording
            && spec.capabilities.live_transcription,
    };
    Ok(NoteRecognition {
        spec,
        snapshot,
        model,
        speaker_count,
    })
}

/// The recognition of a note that an import makes: the configuration that
/// a recording that starts now gets, with nothing live, because the note has no recording to follow. Processing
/// waits for models that are not on disk.
pub fn import_recognition(
    settings: &Settings,
    missing: impl Fn(&models::recognition::ExecutionSpec) -> Vec<String>,
) -> Result<pipeline::import::Recognition, CaptureError> {
    use models::recognition::{ProcessingMode, RecognitionConfig};
    let after_stop = |mut config: RecognitionConfig| {
        config.processing_mode = ProcessingMode::AfterStop;
        config.speaker_processing_mode = ProcessingMode::AfterStop;
        config
    };
    let spec = recording_spec(
        after_stop(settings.recognition_config()),
        settings.chosen_config().map(after_stop),
        |spec| missing(spec).is_empty(),
    )
    .map_err(|e| CaptureError::Other(e.to_string()))?;
    let snapshot = serde_json::to_value(&spec).map_err(|e| CaptureError::Other(e.to_string()))?;
    let speaker_count = spec.config.speaker_count.map(|c| match c {
        models::recognition::SpeakerCount::Exact { count } => SpeakerCount::Exact(count),
        models::recognition::SpeakerCount::Range { min, max } => SpeakerCount::Range { min, max },
    });
    Ok(pipeline::import::Recognition {
        asr_model: spec.config.asr_model.clone(),
        snapshot: Some(snapshot),
        speaker_count,
    })
}

/// How a note that the store took to Capturing opens its next segment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reopen {
    /// Resume of a note: it keeps its recognition and its capture choice.
    Resume,
    /// Record into a note with no audio: its first segment.
    Record,
    /// Continue a paused note (KTD2). A failed open interrupts the note,
    /// as for Resume (R5).
    Continue,
}

/// Take the note `id` with no audio from Saved to Capturing in the store
/// (KTD2), with the recognition of `recognition`, the capture choice
/// `capture` and the app set `apps`, as a new note gets them now (R21). The
/// note keeps the time it opened (R16), and is marked as a note that
/// existed before its recording (R19). The caller holds the store lock.
/// Refused while a delete of the note holds its claim in `claims`.
fn record_in_store(
    store: &mut Store,
    id: &str,
    claims: &Claims,
    recognition: &NoteRecognition,
    capture: &CaptureChoice,
    apps: &[RecordedApp],
) -> Result<(), CaptureError> {
    refuse_while_deleting(claims, id)?;
    let has_segments = !store.segments(id)?.is_empty();
    if has_segments {
        return Err(CaptureError::Other(
            "This note has audio. Use Resume to record more.".to_string(),
        ));
    }
    store.apply(id, &Event::UserRecord { has_segments })?;
    store.set_recognition_snapshot(id, &recognition.snapshot)?;
    store.set_recording_model(id, &recognition.model)?;
    store.set_speaker_count(id, recognition.speaker_count)?;
    store.set_capture_choice(id, capture)?;
    store.set_note_apps(id, apps)?;
    store.set_result_state(id, RECORDED_INTO, &serde_json::Value::Bool(true))?;
    Ok(())
}

/// The processing claims, which a delete of a note takes. Empty when the
/// processing manager is not set up.
fn processing_claims(app: &AppHandle) -> Claims {
    app.try_state::<Arc<ProcessingManager>>()
        .map(|processing| processing.claims())
        .unwrap_or_default()
}

/// The refusal of Record and Resume while a delete of the note runs.
const NOTE_DELETING: &str = "This note is being deleted.";

/// Refuse when a delete of the note `id` holds its claim in `claims`. The
/// delete removes the folders of the note without the store lock, so a
/// recording that starts then would lose its audio. The delete takes its
/// claim before it reads the state under the store lock: a check under
/// the store lock sees the claim, or the delete sees the recording.
fn refuse_while_deleting(claims: &Claims, id: &str) -> Result<(), CaptureError> {
    if claims.is_deleting(id) {
        return Err(CaptureError::Other(NOTE_DELETING.to_string()));
    }
    Ok(())
}

/// Take the note `id` to the state that Resume gives in the store: Capturing
/// when the store allows the resume. The caller holds the store lock.
/// Refused while a delete of the note holds its claim in `claims`.
fn resume_in_store(
    store: &mut Store,
    id: &str,
    claims: &Claims,
    space_ok: bool,
    audio_intact: bool,
) -> Result<SessionState, CaptureError> {
    refuse_while_deleting(claims, id)?;
    Ok(store.apply(
        id,
        &Event::UserResume {
            space_ok,
            audio_intact,
        },
    )?)
}

pub fn recording_model(settings: &Settings) -> RecordingModel {
    let streams = models::model(&settings.asr_model).is_some_and(|m| m.streaming);
    RecordingModel {
        asr_model: settings.asr_model.clone(),
        live_transcript: streams && settings.live_transcript,
    }
}

/// The model that a resume records (KTD2). A session keeps its model while
/// that model is downloaded, and then this returns `None`. Otherwise the
/// session gets the selected model.
pub fn model_at_resume(
    recorded: Option<&str>,
    settings: &Settings,
    is_present: impl Fn(&str) -> bool,
) -> Option<RecordingModel> {
    match recorded {
        Some(model) if is_present(model) => None,
        _ => Some(recording_model(settings)),
    }
}

impl CaptureManager {
    pub fn new(app: &AppHandle) -> Result<Self, CaptureError> {
        let data = app
            .path()
            .app_data_dir()
            .map_err(|e| CaptureError::Other(e.to_string()))?;
        std::fs::create_dir_all(&data).map_err(|e| CaptureError::Other(e.to_string()))?;
        let store = Store::open(&data.join("longhand.db"))?;
        Ok(Self {
            audio: AppAudio::new(),
            working_root: data.join("sessions"),
            store: Arc::new(Mutex::new(store)),
            inner: Mutex::new(Inner::default()),
            opens: OpenCancel::default(),
            recovered_without_audio: Mutex::default(),
            recovery_failed: Mutex::default(),
        })
    }

    fn inner(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn store(&self) -> std::sync::MutexGuard<'_, Store> {
        self.store.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn shared_store(&self) -> pipeline::SharedStore {
        Arc::clone(&self.store)
    }

    pub fn working_root(&self) -> &Path {
        &self.working_root
    }

    pub fn session_dir(&self, note_id: &str) -> PathBuf {
        self.working_root.join(note_id)
    }

    /// At launch, before anything records: sessions a dead process left
    /// recording get their open segment back from its chunks and become
    /// Interrupted(crash). A session that kept nothing is a note with no
    /// audio again (R19), or is discarded when another computer deleted
    /// its folder (U16, R23).
    pub fn recover_at_launch(&self) {
        match pipeline::recover::recover_crashed(&self.store, &self.working_root) {
            Ok(report) => {
                for failed in report.failed {
                    log::error!(
                        "crash recovery of {} at launch failed: {}",
                        failed.note_id,
                        failed.error
                    );
                    self.recovery_failed
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push(failed.note_id);
                }
                for session in report.recovered {
                    log::warn!(
                        "recovered {} after a crash: {}",
                        session.note_id,
                        session.state.name()
                    );
                    if session.state == SessionState::Saved {
                        self.recovered_without_audio
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .push(session.note_id);
                    }
                }
            }
            Err(e) => log::error!("crash recovery at launch failed: {e}"),
        }
    }

    /// Whether the launch recovery of the note `id` failed. The restored
    /// failed-capture alert then says that some audio could not be
    /// recovered (R5).
    pub fn recovery_failed(&self, id: &str) -> bool {
        self.recovery_failed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .any(|failed| failed == id)
    }

    /// Whether the failed-capture alert of the note `id` holds (see
    /// [`alerts::alert_holds`]). It reads `inner` first, then the store,
    /// and holds no lock while it takes the other.
    pub fn alert_holds(&self, id: &str) -> bool {
        let open = self.inner().holds(id);
        alerts::alert_holds(self.session_state(id).as_ref(), open)
    }

    /// The notes that the launch recovery made notes with no audio again.
    /// Their folders still have the flag "recording not saved": the
    /// processing launch queues the flag update. A second call returns
    /// none.
    pub fn take_recovered_without_audio(&self) -> Vec<String> {
        std::mem::take(
            &mut self
                .recovered_without_audio
                .lock()
                .unwrap_or_else(|e| e.into_inner()),
        )
    }

    /// Resolve the microphone and its format ahead of the press, so pressing
    /// the shortcut only opens the stream (R1b).
    /// The microphone is the one that the next note uses: the one held from
    /// the recording page, else the one from Settings (R3).
    pub fn prepare(&self, app: &AppHandle) -> Result<u32, CaptureError> {
        let held = self.inner().held_microphone.clone();
        let microphone = held.unwrap_or_else(|| settings::get_settings(app).microphone);
        let choice = microphone.as_ref().map(MicChoice::from);
        let ((input, rate), fallback) = with_fallback(choice.as_ref(), |target| {
            self.audio.mic().prepare_input(target)
        })?;
        log::info!(
            "microphone '{}' prepared at {rate} Hz (fallback: {fallback})",
            input.name
        );
        self.inner().prepared = Some(Prepared {
            input,
            rate,
            fallback,
        });
        Ok(rate)
    }

    /// Run `f` with the recording state and the locked store. The inner
    /// lock stays held until `f` returns, so no recording can start or
    /// stop between the check and the work of `f`. The locks are taken in
    /// the usual order: inner, then store.
    pub fn with_recording_held<T>(&self, f: impl FnOnce(bool, &Store) -> T) -> T {
        let inner = self.inner();
        let recording = inner.note_open();
        let store = self.store();
        f(recording, &store)
    }

    /// Recording, reopening a lost microphone to go on recording, or
    /// paused (KTD3).
    pub fn is_capturing(&self) -> bool {
        self.inner().note_open()
    }

    pub(super) fn recording_audio(&self, id: &str) -> bool {
        self.inner()
            .active
            .as_ref()
            .is_some_and(|active| active.note_id == id)
    }

    /// Claim a restart for an update (KD6). The claim fails while a note
    /// records or is paused. The check and the claim use the lock that a
    /// start holds, so a start cannot come between them.
    pub fn claim_restart(&self) -> bool {
        let mut inner = self.inner();
        if inner.note_open() {
            return false;
        }
        inner.restart_claimed = true;
        true
    }

    /// Start a new session recording (R1, R6c), of the type `note_type`
    /// (`None` is General). A session already recording is closed first
    /// and then stopped and queued by the store.
    pub fn start_session(
        &self,
        app: &AppHandle,
        speaker_count: Option<SpeakerCount>,
        note_type: Option<&str>,
    ) -> Result<String, CaptureError> {
        self.start_session_with_config(app, speaker_count, None, note_type)
    }

    /// Apply the choices to this start request only. Other starts use defaults.
    /// The note gets the type `note_type`, which the caller checked.
    pub fn start_session_with_config(
        &self,
        app: &AppHandle,
        speaker_count: Option<SpeakerCount>,
        config: Option<models::recognition::RecognitionConfig>,
        note_type: Option<&str>,
    ) -> Result<String, CaptureError> {
        let settings = settings::get_settings(app);
        let models = app.state::<Arc<ModelsManager>>();
        let recognition = note_recognition(&settings, speaker_count, config, |spec| {
            models.missing_spec(spec)
        });
        // A Start ends the recording: an open that holds `inner` stops now,
        // and the Start does not wait for it (KTD1). A Start that the model
        // check refuses cancels nothing.
        if recognition.is_ok() {
            self.opens.fire();
        }
        let mut inner = self.inner();
        if inner.restart_claimed {
            return Err(CaptureError::Restarting);
        }
        let NoteRecognition {
            spec,
            snapshot,
            model,
            speaker_count,
        } = recognition?;
        let mut ended = inner.supersede();
        // A paused note ends as a recording note does.
        if let Some(paused) = inner.paused.take() {
            ended = Some(paused);
        }
        if let Some(active) = inner.active.take() {
            let other = active.note_id.clone();
            // The note stops below in any case (KTD5).
            if let Err(e) = self.close_segment(&mut inner, active, false) {
                log::error!("closing {other} for a start failed: {e}");
            }
            ended = Some(other);
        }
        let id = uuid::Uuid::new_v4().to_string();
        let started = now();
        let mut timeline = Timeline::new();
        let index = timeline.open(0, started)?;
        let capture = capture_choice_at_start(inner.held_microphone.clone(), &settings);
        let apps = apps_at_start(&settings, audio_system::apps::supported());
        let live = model.live_transcript.then_some(model.asr_model.as_str());
        let choice = mic_of(&capture);
        meter_at_start(&mut inner);
        let opening = Opening {
            note_id: &id,
            segment: index,
            offset_ms: 0,
            live,
            recognition: Some(&spec),
            choice: choice.as_ref(),
            at_switch: false,
            apps: AppSet::new(app_ids(&apps)),
            stereo_mark: false,
            speaker: None,
        };
        let mut active = match self.open_segment(app, &mut inner, opening) {
            Ok(active) => active,
            Err(e) => {
                let cancelled = open_cancelled(&e);
                self.finish_failed_start(app, inner, &id, ended, cancelled);
                return Err(e);
            }
        };
        // A note that this start stops and that kept no segment stays as a
        // note with no audio (R19): the new start does not discard it.
        // An empty note that it stops is left: the user starts a new note
        // (R18).
        // A note that keeps audio with no segment row stays as it is: no
        // decision from its rows deletes that audio (KTD3).
        let held = hold_unregistered(&self.store, &self.working_root);
        for other in &held.interrupted {
            alert_unregistered(app, other);
        }
        let open = open_with_no_segments(&self.store(), &held.ids);
        let mut emptied = Vec::new();
        for other in open {
            match self.stop_in_store(app, &other) {
                Ok(StopOutcome::EmptyNote { note_id }) => emptied.push(note_id),
                Ok(_) => {}
                Err(e) => log::error!("stopping {other} failed: {e}"),
            }
        }
        let stopped = {
            let mut store = self.store();
            let stopped = match store.start_session_with_recognition(
                &id,
                started,
                speaker_count,
                &model,
                &capture,
                Some(&snapshot),
                &held.ids,
            ) {
                Ok(stopped) => stopped,
                Err(e) => {
                    drop(store);
                    abandon(active);
                    self.finish_failed_start(app, inner, &id, ended, false);
                    return Err(e.into());
                }
            };
            // The early write of the home folder begins with the row, so
            // a crash before its first step still gets one folder (KTD4).
            // The row has the type first: the folder goes in the type
            // folder.
            if let Err(e) = begin_home(&store, &id, note_type) {
                log::error!("could not begin the folder write of {id}: {e}");
            }
            // The segment records the copy already. A reopen reads the
            // stored set (R21).
            if let Err(e) = store.set_note_apps(&id, &apps) {
                log::error!("could not store the app set of {id}: {e}");
            }
            // The checks and the cut read only this snapshot (KTD14).
            begin_recording_or_log(&store, &id, Some(&settings.recording_guards()));
            stopped
        };
        // The folder is written on the thread of its job: the recording
        // does not wait for the storage folder (R1).
        if let Some(processing) = app.try_state::<Arc<ProcessingManager>>() {
            processing.early_homes().start(&id);
        }
        if let Some(live) = &mut active.live {
            live.activate();
        }
        for other in stopped {
            super::live_summary::freeze(app, &other);
            self.record_model_at_stop(app, &other);
            log::info!("session {other} stopped by a new session");
        }
        inner.held_microphone = None;
        inner.active = Some(active);
        inner.clock = Some(Clock::new(&id, timeline, Instant::now()));
        super::live_summary::start(app, &id, 0);
        log::info!(
            "session {id} recording with {} (live transcript: {}, apps: {})",
            model.asr_model,
            model.live_transcript,
            apps.len()
        );
        self.watch_capture(app, &mut inner, &id);
        let checks = self.start_checks(app, &inner, &id);
        drop(inner);
        publish_checks(app, checks);
        opened(app, &id);
        leave_in_background(app, emptied);
        Ok(id)
    }

    /// The checks of a new recording of `id` begin with its stored snapshot
    /// and the new meter (R3, KTD14). The caller holds `inner`.
    fn start_checks(&self, app: &AppHandle, inner: &Inner, id: &str) -> Vec<GuardAction> {
        let Some(guard) = guard::of(app) else {
            return Vec::new();
        };
        let guards = stored_guards(&self.store(), id);
        guard.start(id, guards, Arc::clone(&inner.guard))
    }

    /// Stop the note `note_id` at the end of the countdown of the prompt
    /// `generation`, with the stop reason `reason` (R7, R8, KTD7). It takes
    /// `inner`, checks that the stop is still due and that the note is
    /// still open, writes the reason, and then stops the note as the user's
    /// Stop does. `None` when Keep Recording, a Pause or a new recording
    /// came first, or when the note is no longer open.
    pub fn stop_session_if(
        &self,
        app: &AppHandle,
        note_id: &str,
        generation: u64,
        reason: &AutoStop,
    ) -> Result<Option<StopOutcome>, CaptureError> {
        let Some(guard) = guard::of(app) else {
            return Ok(None);
        };
        let inner = self.inner();
        if !guard.stop_pending(note_id, generation) {
            return Ok(None);
        }
        log::info!("note {note_id} stops at the end of the countdown ({reason:?})");
        self.stop_open_note(app, inner, note_id, Some(reason))
    }

    /// Stop the note `note_id` for the Stop answer of its prompt (R7): a
    /// user Stop with no stop reason. It takes `inner` and checks that the
    /// note is still open, so the answer never stops a note that started
    /// later. `None` when the note is no longer open.
    pub fn stop_note_from_prompt(
        &self,
        app: &AppHandle,
        note_id: &str,
    ) -> Result<Option<StopOutcome>, CaptureError> {
        let inner = self.inner();
        self.stop_open_note(app, inner, note_id, None)
    }

    /// Stop `note_id` with the stop reason `reason` when the note is still
    /// open. The caller holds `inner`. When the stop fails, the reason is
    /// removed again, so a later user Stop has no reason.
    fn stop_open_note(
        &self,
        app: &AppHandle,
        inner: std::sync::MutexGuard<'_, Inner>,
        note_id: &str,
        reason: Option<&AutoStop>,
    ) -> Result<Option<StopOutcome>, CaptureError> {
        if !begin_stop(&self.store, &inner, note_id, reason)? {
            // The note stopped in a way that the checks did not see: its
            // checks end.
            let checks = guard::of(app)
                .map(|guard| guard.stopped(note_id))
                .unwrap_or_default();
            drop(inner);
            publish_checks(app, checks);
            return Ok(None);
        }
        let stopped = self.stop_held(app, inner);
        if stopped.is_err()
            && reason.is_some()
            && let Err(e) = pipeline::lock(&self.store).set_auto_stop(note_id, None)
        {
            log::error!("could not remove the stop reason of {note_id}: {e}");
        }
        stopped.map(Some)
    }

    /// Open a new note that does not record (KTD2): a note with no audio,
    /// whose home folder is written in the background (R1). A recording
    /// that runs continues. The note gets the type `note_type` (`None` is
    /// General), which the caller checked. Returns the id of the note.
    pub fn open_note(
        &self,
        app: &AppHandle,
        note_type: Option<&str>,
    ) -> Result<String, CaptureError> {
        let id = uuid::Uuid::new_v4().to_string();
        let early_homes = app
            .try_state::<Arc<ProcessingManager>>()
            .map(|processing| Arc::clone(processing.early_homes()));
        open_notes_only(&self.store, early_homes.as_ref(), &id, now(), note_type)?;
        log::info!("note {id} opened with no recording");
        Ok(id)
    }

    /// Stop the recording session (R6b, R35). Returns what the Stop did:
    /// the note is queued for processing, or it kept no audio and is a note
    /// with no audio again (R19).
    pub fn stop_session(&self, app: &AppHandle) -> Result<StopOutcome, CaptureError> {
        // Stop does not wait for a microphone start (KTD1): cancel it, and
        // each open that takes `inner` before this Stop.
        self.opens.stop_begins();
        let inner = self.inner();
        self.opens.stop_has_lock();
        self.stop_held(app, inner)
    }

    /// The Stop of the note that `inner` holds, or of the open note in the
    /// store. The user's Stop and the automatic stop (KTD7) go this way.
    fn stop_held(
        &self,
        app: &AppHandle,
        mut inner: std::sync::MutexGuard<'_, Inner>,
    ) -> Result<StopOutcome, CaptureError> {
        if let Some(active) = &inner.active {
            super::live_summary::freeze(app, &active.note_id);
        }
        let reconnecting = inner.supersede();
        let id = match stop_step(&self.store, &self.working_root, &mut inner, reconnecting)? {
            StopStep::Settle(id) => id,
            // The opener already ended its note, and sent the change.
            StopStep::Done(outcome) => return Ok(outcome),
        };
        // The prompt of the note closes on each surface (R9).
        let checks = guard::of(app)
            .map(|guard| guard.stopped(&id))
            .unwrap_or_default();
        let outcome = match self.stop_in_store(app, &id) {
            Ok(outcome) => outcome,
            Err(e) => {
                // Nothing records now. The note stays Interrupted or
                // Capturing, and a later Stop finds it (KTD5).
                drop(inner);
                publish_checks(app, checks);
                changed(app, None);
                return Err(e);
            }
        };
        drop(inner);
        publish_checks(app, checks);
        // A note that this Stop made Interrupted keeps the alert that the
        // Stop raised.
        if !matches!(outcome, StopOutcome::Interrupted { .. }) {
            app.state::<Arc<AlertsManager>>().clear(&id);
        }
        changed(app, None);
        Ok(outcome)
    }

    /// Pause the note that records (R1, R2, KTD2). The segment closes as
    /// for sleep, with no alert, and the microphone and the app stream
    /// close. The clock stays, so Continue puts the paused time into the
    /// timeline gap. The last kept segment gets the pause flag (KTD4). The
    /// stored state stays Capturing (KTD1). A note that is already paused,
    /// or that does not record, does not change (KTD8).
    pub fn pause_session(&self, app: &AppHandle) -> Result<(), CaptureError> {
        let mut inner = self.inner();
        let PauseStep::Close(id) = pause_step(&inner) else {
            return Ok(());
        };
        super::live_summary::pause(app, &id);
        // The device watch, a restart and the capture watcher stop: no
        // background reopen opens the microphone while paused (KTD9).
        inner.supersede();
        // Only a segment that this pause closes and keeps gets the pause
        // flag. When the segment is dropped, the last kept segment can end
        // at a Stop or an earlier pause, and its flag must not change.
        let kept = match inner.active.take() {
            Some(active) => match self.close_segment(&mut inner, active, false) {
                Ok(kept) => kept,
                Err(e) => {
                    log::error!("closing {id} for a pause failed: {e}");
                    false
                }
            },
            None => false,
        };
        inner.paused = Some(id.clone());
        if !kept {
            log::info!("session {id} paused with no new kept segment");
        } else if let Err(e) = self.store().mark_pause(&id) {
            log::error!("could not mark the pause of {id}: {e}");
        }
        // A Pause closes the prompt and counts as Keep Recording (R4).
        let checks = guard::of(app)
            .map(|guard| guard.pause())
            .unwrap_or_default();
        drop(inner);
        publish_checks(app, checks);
        log::info!("session {id} paused");
        // The note stays open: the tray and the page keep the note. The
        // tray title says "Paused" (R10).
        crate::tray::recording_paused(app, true);
        changed(app, Some(&id));
        Ok(())
    }

    /// Continue the paused note (R1, R3, KTD2): its next segment opens on
    /// the note's stored choice, after a timeline gap as long as the pause.
    /// When the microphone cannot open, the note is interrupted with its
    /// alert (R5). A note that is not paused does not change (KTD8).
    pub fn continue_session(self: &Arc<Self>, app: &AppHandle) -> Result<(), CaptureError> {
        let mut inner = self.inner();
        let ContinueStep::Open(id) = continue_step(&inner) else {
            return Ok(());
        };
        inner.paused = None;
        // The tray title shows the time again from the next tick. A failed
        // open shows the alert title.
        crate::tray::recording_paused(app, false);
        self.open_next_segment(app, inner, &id, now(), Reopen::Continue)
    }

    /// Stop `id` in the store: queued for processing, or a note with no
    /// audio again when it kept no segment (R19). Its segment must already
    /// be closed.
    fn stop_in_store(&self, app: &AppHandle, id: &str) -> Result<StopOutcome, CaptureError> {
        super::live_summary::freeze(app, id);
        let outcome = settle_stop(&self.store, &self.session_dir(id), id, now());
        self.after_stop(app, id, outcome)
    }

    /// See [`abandon_start`]. When a Stop or a new start `cancelled` the
    /// open, the Start leaves its result for that Stop (KTD8). `inner` is
    /// released before the change event.
    fn finish_failed_start(
        &self,
        app: &AppHandle,
        mut inner: std::sync::MutexGuard<'_, Inner>,
        id: &str,
        ended: Option<String>,
        cancelled: bool,
    ) {
        let stopped = abandon_start(&self.store, &self.working_root, id, ended.as_deref()).map(
            |(other, outcome)| {
                let stopped = self.after_stop(app, &other, outcome);
                match &stopped {
                    Ok(_) => log::info!("session {other} stopped by a start that failed"),
                    Err(stop) => log::error!("stopping {other} failed: {stop}"),
                }
                stopped
            },
        );
        if cancelled {
            leave_for_stop(&mut inner, &self.opens, left_for_stop(stopped.as_ref()));
        }
        if stopped.is_none() {
            return;
        }
        drop(inner);
        changed(app, None);
    }

    /// The work after [`settle_stop`] of `id` that needs the app.
    fn after_stop(
        &self,
        app: &AppHandle,
        id: &str,
        outcome: Result<StopOutcome, CaptureError>,
    ) -> Result<StopOutcome, CaptureError> {
        super::live_summary::freeze(app, id);
        let (alert, outcome) = stop_result(id, outcome);
        if alert {
            alert_unregistered(app, id);
        }
        let outcome = outcome?;
        match outcome {
            StopOutcome::Recorded { .. } => self.record_model_at_stop(app, id),
            // The note keeps its audio and its working folder.
            StopOutcome::Interrupted { .. } => {}
            StopOutcome::NotesOnly { .. }
            | StopOutcome::EmptyNote { .. }
            | StopOutcome::Cancelled => {
                super::live_summary::clear(app, id);
                // Nothing survived R35. The folder gets the flag "no
                // recording" again, and this run's in-use marker goes.
                log::info!("session {id} kept no audio and is a note with no audio");
                if let Some(processing) = app.try_state::<Arc<ProcessingManager>>() {
                    processing.early_homes().mark_pending(id);
                    processing.in_use_changed();
                }
            }
        }
        Ok(outcome)
    }

    /// A session keeps the model that it recorded at its start (KTD2). Only
    /// a session with no recorded model, one that started before the
    /// update, gets the model selected now.
    fn record_model_at_stop(&self, app: &AppHandle, id: &str) {
        let model = settings::get_settings(app).asr_model;
        match self.store().record_model_if_unset(id, &model) {
            Ok(true) => log::info!("session {id} had no model and records {model} at stop"),
            Ok(false) => {}
            Err(e) => log::warn!("could not record the model for {id}: {e}"),
        }
    }

    /// A resume keeps the session's model while that model is downloaded.
    /// Otherwise the session records the selected model and live mode
    /// (KTD2).
    fn record_model_at_resume(&self, app: &AppHandle, id: &str) {
        if self
            .store()
            .recognition_snapshot(id)
            .ok()
            .flatten()
            .is_some()
        {
            return;
        }
        let recorded = match self.store().session(id) {
            Ok(record) => record.and_then(|r| r.asr_model),
            Err(e) => {
                log::warn!("could not read the model of {id}: {e}");
                return;
            }
        };
        let models = app.state::<Arc<ModelsManager>>();
        let settings = settings::get_settings(app);
        let Some(model) = model_at_resume(recorded.as_deref(), &settings, |m| models.is_present(m))
        else {
            return;
        };
        match self.store().set_recording_model(id, &model) {
            Ok(()) => log::info!(
                "session {id} resumes with {} (live transcript: {}) in place of {recorded:?}",
                model.asr_model,
                model.live_transcript
            ),
            Err(e) => log::warn!("could not record the model for {id}: {e}"),
        }
    }

    /// Resume an interrupted session as its next segment (R6). The store
    /// decides whether the resume is allowed (window, most recent, space).
    pub fn resume_session(
        self: &Arc<Self>,
        app: &AppHandle,
        id: &str,
    ) -> Result<SessionState, CaptureError> {
        let inner = self.inner();
        may_capture(&inner)?;
        // A delete of the note removes its working folder: refuse before
        // the chunks of that folder are read. The check under the store
        // lock below settles a delete that starts after this one.
        let claims = processing_claims(app);
        refuse_while_deleting(&claims, id)?;
        // The next segment takes its index from the segment rows, so audio
        // with no row must get its row first. Nothing records now, so no
        // writer runs on the folder.
        register_before_resume(&self.store, &self.session_dir(id), id)?;
        let space_ok = recorder::storage::check(
            recorder::storage::available_space(&self.working_root),
            DISK_RESERVE_BYTES,
        )
        .is_ok();
        let resumed_at = now();
        // Under one lock with the save claim: either saving has begun and
        // the resume is refused, or the resume wins and saving stops. A
        // completed session has finished saving and resumes into its folder
        // while that holds its audio (R6d).
        let state = {
            let mut store = self.store();
            let other = |e: pipeline::StageError| CaptureError::Other(e.to_string());
            // The row follows its folder first (KTD3): the resume keeps the
            // title, notes and segments that another computer wrote, and a
            // transcript from another computer clears this computer's
            // recognition results (KTD12).
            pipeline::follow::follow_folder(&mut store, id, false).map_err(other)?;
            if let Some(value) = store.recognition_snapshot(id)? {
                let count = store.session(id)?.and_then(|record| record.speaker_count);
                let spec = pipeline::recognition::stored_spec(&value, recognition_count(count))
                    .map_err(other)?;
                let missing = app.state::<Arc<ModelsManager>>().missing_spec(&spec);
                if !missing.is_empty() {
                    return Err(CaptureError::Other(format!(
                        "Download the note's models before Resume: {}",
                        missing.join(", ")
                    )));
                }
            }
            let record = store.session(id)?;
            let completed = record
                .as_ref()
                .is_some_and(|r| r.state == SessionState::Saved);
            if !completed && pipeline::save::begun(&store, id).map_err(other)? {
                return Err(CaptureError::Save);
            }
            // A saved note in the old layout waits for the conversion: a
            // Resume changes its records (KTD6 of the safe agent edits plan).
            if completed
                && record
                    .as_ref()
                    .and_then(|r| r.home_path.as_deref())
                    .is_some_and(|home| pipeline::save::old_layout(Path::new(home)))
            {
                return Err(CaptureError::Other(pipeline::save::OLD_LAYOUT.into()));
            }
            // Removed audio refuses as missing audio does (KTD9 of the audio
            // removal plan).
            let audio_intact = pipeline::save::audio_state(&store, id).map_err(other)?
                == pipeline::save::AudioState::Present;
            let old_segments = store.segments(id)?;
            let state = resume_in_store(&mut store, id, &claims, space_ok, audio_intact)?;
            // A Resume of a saved note is a new recording with the settings
            // of now. An interrupted note keeps its snapshot (KTD14).
            if matches!(state, SessionState::Capturing) {
                let guards = completed.then(|| settings::get_settings(app).recording_guards());
                begin_recording_or_log(&store, id, guards.as_ref());
            }
            // The old segments of a saved note are listed for their copy
            // into the working location (KTD8 of the audio removal plan).
            // The list reads no audio, so the recording does not wait for
            // an online-only file. With no list, processing reads the home
            // folder and save adds no old audio, as before.
            if completed
                && matches!(state, SessionState::Capturing)
                && let Err(e) = pipeline::old_audio::begin(&self.session_dir(id), &old_segments)
            {
                log::warn!("could not list the old audio of {id} for its copy: {e}");
            }
            // A note with no recognition results on this computer takes
            // the text of its recorded segments from `transcript.md`, and
            // only the new segment is transcribed (KD3, KTD12).
            if completed
                && matches!(state, SessionState::Capturing)
                && let Some(home) = record.and_then(|r| r.home_path)
            {
                pipeline::transcribe::seed_from_transcript(&store, id, Path::new(&home))
                    .map_err(other)?;
            }
            state
        };
        if !matches!(state, SessionState::Capturing) {
            return Ok(state);
        }
        // A saved note that starts a Resume gets this run's in-use marker,
        // so another computer does not remove its audio (KTD4 of the audio
        // removal plan). The marker is written on the thread of the
        // markers, not under the capture lock.
        if let Some(processing) = app.try_state::<Arc<ProcessingManager>>() {
            processing.in_use_changed();
        }
        self.record_model_at_resume(app, id);
        self.open_next_segment(app, inner, id, resumed_at, Reopen::Resume)?;
        Ok(state)
    }

    /// Record into the note `id` that has no audio (R11, KTD2): the store
    /// takes it from Saved to Capturing with [`Event::UserRecord`], and the
    /// note records its first segment with the recognition, the microphone
    /// and the app set that a new note gets now (R21). The note keeps the
    /// time it opened (R16). The caller does the checks of the note page
    /// (R12) first.
    pub fn record_session(self: &Arc<Self>, app: &AppHandle, id: &str) -> Result<(), CaptureError> {
        let mut inner = self.inner();
        may_capture(&inner)?;
        let claims = processing_claims(app);
        refuse_while_deleting(&claims, id)?;
        let settings = settings::get_settings(app);
        let models = app.state::<Arc<ModelsManager>>();
        let count = crate::shortcut::speaker_count(settings.default_speaker_count);
        let recognition =
            note_recognition(&settings, count, None, |spec| models.missing_spec(spec))?;
        let capture = capture_choice_at_start(inner.held_microphone.clone(), &settings);
        let apps = apps_at_start(&settings, audio_system::apps::supported());
        let recorded_at = now();
        {
            let mut store = self.store();
            let other = |e: pipeline::StageError| CaptureError::Other(e.to_string());
            // The row follows its folder first (KTD3): the recording keeps
            // the title and notes that another computer wrote.
            pipeline::follow::follow_folder(&mut store, id, false).map_err(other)?;
            record_in_store(&mut store, id, &claims, &recognition, &capture, &apps)?;
            begin_recording_or_log(&store, id, Some(&settings.recording_guards()));
        }
        // This run's in-use marker, then the flag "recording not saved"
        // (KTD4). Neither write holds up the recording.
        if let Some(processing) = app.try_state::<Arc<ProcessingManager>>() {
            processing.early_homes().mark_pending(id);
            processing.in_use_changed();
        }
        inner.held_microphone = None;
        self.open_next_segment(app, inner, id, recorded_at, Reopen::Record)
    }

    /// Open the next segment of the note `id`, which the store has just
    /// taken to Capturing, at `resumed_at`. The caller holds `inner`.
    fn open_next_segment(
        self: &Arc<Self>,
        app: &AppHandle,
        mut inner: std::sync::MutexGuard<'_, Inner>,
        id: &str,
        resumed_at: DateTime<FixedOffset>,
        reopen: Reopen,
    ) -> Result<(), CaptureError> {
        inner.supersede();
        meter_at_reopen(&mut inner, reopen);
        let held = inner
            .clock
            .take()
            .filter(|c| c.note_id == id)
            .map(|c| (c.timeline, Some(c.epoch)));
        let (mut timeline, epoch) = match held {
            Some(held) => held,
            None => match self.stored_timeline(id) {
                Ok(timeline) => (timeline, None),
                Err(e) => return self.reopen_failed(app, inner, id, None, reopen, e),
            },
        };
        let offset = match timeline.segments().last() {
            Some(last) => resume_offset(
                last.end_ms(),
                last.wall_end,
                resumed_at,
                epoch.map(|e| e.elapsed().as_millis() as u64),
            ),
            None => 0,
        };
        let epoch = epoch.unwrap_or_else(|| {
            let now = Instant::now();
            now.checked_sub(Duration::from_millis(offset))
                .unwrap_or(now)
        });
        let index = match timeline.open(offset, resumed_at) {
            Ok(index) => index,
            Err(e) => {
                let clock = Some((timeline, epoch));
                return self.reopen_failed(app, inner, id, clock, reopen, e.into());
            }
        };
        let live = self.live_model(id);
        // A user resume and a crash resume keep the note's choice and its
        // app set (KTD2, R21).
        let capture = self.note_capture(id);
        let choice = mic_of(&capture);
        let opening = Opening {
            note_id: id,
            segment: index,
            offset_ms: offset,
            live: live.as_deref(),
            recognition: None,
            choice: choice.as_ref(),
            at_switch: false,
            apps: AppSet::new(self.note_app_ids(id)),
            stereo_mark: self.note_stereo(id),
            speaker: None,
        };
        let mut active = match self.open_segment(app, &mut inner, opening) {
            Ok(active) => active,
            Err(e) => {
                let clock = Some((timeline, epoch));
                return self.reopen_failed(app, inner, id, clock, reopen, e);
            }
        };
        if let Some(live) = &mut active.live {
            live.activate();
        }
        inner.active = Some(active);
        inner.clock = Some(Clock::new(id, timeline, epoch));
        if reopen != Reopen::Continue {
            super::live_summary::start(app, id, offset);
        }
        log::info!("session {id} records segment {index} at {offset} ms ({reopen:?})");
        self.copy_old_audio(id);
        self.watch_capture(app, &mut inner, id);
        // Continue keeps the checks of the recording, with the silence time
        // at zero (R4). Resume and Record begin a new recording (R3).
        let checks = match reopen {
            Reopen::Continue => {
                if let Some(guard) = guard::of(app) {
                    guard.resume();
                }
                Vec::new()
            }
            Reopen::Resume | Reopen::Record => self.start_checks(app, &inner, id),
        };
        drop(inner);
        publish_checks(app, checks);
        app.state::<Arc<AlertsManager>>().clear(id);
        opened(app, id);
        Ok(())
    }

    /// The timeline of the note `id` from its stored segments.
    fn stored_timeline(&self, id: &str) -> Result<Timeline, CaptureError> {
        Ok(Timeline::from_segments(self.store().segments(id)?)?)
    }

    /// The next segment of `id` did not open, and the store already says
    /// Capturing. A note that had no audio before is a note with no audio
    /// again, and the user can record later (R19). Every other note goes
    /// back to Interrupted, with its alert and the watch for the
    /// microphone's return, which reopens from the held clock. So no
    /// failure leaves a Capturing note with nothing open.
    fn reopen_failed(
        self: &Arc<Self>,
        app: &AppHandle,
        mut inner: std::sync::MutexGuard<'_, Inner>,
        id: &str,
        clock: Option<(Timeline, Instant)>,
        reopen: Reopen,
        e: CaptureError,
    ) -> Result<(), CaptureError> {
        let cancelled = open_cancelled(&e);
        let after = after_failed_reopen(reopen, cancelled);
        if after == AfterFailedReopen::EndRecording {
            let stopped = self.stop_in_store(app, id);
            if let Err(stop) = &stopped {
                log::error!("could not end the recording of {id}: {stop}");
            }
            if cancelled {
                leave_for_stop(&mut inner, &self.opens, left_for_stop(Some(&stopped)));
            }
            drop(inner);
            changed(app, None);
            return Err(e);
        }
        if let Some((mut timeline, epoch)) = clock {
            timeline.abandon_open();
            inner.clock = Some(Clock::new(id, timeline, epoch));
        }
        if let AfterFailedReopen::Paused { tray } = after {
            // A Stop or a new start cancelled the open (KTD2). The note is
            // paused again, so that command ends it as a paused note. No
            // alert and no device watch.
            inner.paused = Some(id.to_string());
            drop(inner);
            log::info!("the microphone open of {id} was cancelled ({reopen:?})");
            if tray {
                crate::tray::recording_paused(app, true);
            }
            return Err(e);
        }
        drop(inner);
        Arc::clone(self).interrupt(app, id, &open_loss(&e), None);
        Err(e)
    }

    /// Copy the old audio of the resumed note `id` into its working
    /// location on a background thread, while it records (KTD8 of the audio
    /// removal plan). The read can wait for an online-only file; the
    /// recording does not wait for it. A note with no list of old audio
    /// has nothing to copy.
    fn copy_old_audio(&self, id: &str) {
        let working = self.session_dir(id);
        if !working.join(pipeline::old_audio::LIST_FILE).is_file() {
            return;
        }
        let store = Arc::clone(&self.store);
        let note_id = id.to_string();
        let spawned = std::thread::Builder::new()
            .name("old-audio-copy".into())
            .spawn(
                move || match pipeline::old_audio::copy_for(&store, &note_id, &working) {
                    Ok(()) => log::info!("the old audio copy of {note_id} ended"),
                    Err(e) => log::warn!("the old audio copy of {note_id} failed: {e}"),
                },
            );
        if let Err(e) = spawned {
            log::warn!("could not start the old audio copy of {id}: {e}");
        }
    }

    /// The session a note typed now belongs to: the one recording, or the
    /// most recent one interrupted and still resumable.
    fn open_session(&self) -> Result<Option<(String, SessionState)>, CaptureError> {
        open_note(&self.store())
    }

    pub fn session_state(&self, id: &str) -> Option<SessionState> {
        self.store().session(id).ok().flatten().map(|r| r.state)
    }

    /// The session left in failed-capture, if any: interrupted by a device,
    /// the disk or a crash, and not yet acknowledged (R5c).
    pub fn failed_session(&self) -> Option<(String, InterruptReason)> {
        let sessions = self.store().sessions_in("interrupted").ok()?;
        sessions.into_iter().find_map(|r| match r.state {
            SessionState::Interrupted {
                reason,
                acknowledged: false,
                ..
            } if reason != InterruptReason::Sleep => Some((r.id, reason)),
            _ => None,
        })
    }

    pub fn status(&self, app: &AppHandle) -> Result<RecordingStatus, CaptureError> {
        let snapshot = self.inner().snapshot();
        let StatusSnapshot {
            recording,
            paused,
            reconnecting,
            sample_rate,
            input,
            held,
            app_audio,
        } = snapshot;
        let open = self.open_session()?;
        let (microphone_choice, note_apps, stereo_mark, kept_ms, next_apps) = match open.as_ref() {
            Some((id, _)) => {
                let store = self.store();
                let choice = store.capture_choice(id)?;
                (
                    choice.microphone.as_ref().map(MicrophoneChoice::from),
                    store.note_apps(id)?.into_iter().map(listed).collect(),
                    store.stereo_from(id)?.is_some(),
                    recorded_ms(&store.segments(id)?),
                    false,
                )
            }
            None => {
                let settings = settings::get_settings(app);
                let next_apps =
                    !apps_at_start(&settings, audio_system::apps::supported()).is_empty();
                (
                    held.unwrap_or(settings.microphone),
                    Vec::new(),
                    false,
                    0,
                    next_apps,
                )
            }
        };
        // A note that records apps can turn two-channel (KTD6): the demand
        // counts two channels.
        let channels = segment_channels(stereo_mark, !note_apps.is_empty() || next_apps);
        let interruption = match open.as_ref().map(|(_, state)| state) {
            Some(SessionState::Interrupted { reason, .. }) => Some(Interruption {
                headline: alerts::headline(*reason).to_string(),
                disk: *reason == InterruptReason::Disk,
            }),
            _ => None,
        };
        Ok(RecordingStatus {
            note_id: open.as_ref().map(|(id, _)| id.clone()),
            state: open.as_ref().map(|(_, state)| state.name().to_string()),
            recording,
            paused,
            recorded_ms: kept_ms,
            reconnecting,
            interruption,
            working_free_bytes: recorder::storage::available_space(
                self.working_root.parent().unwrap_or(&self.working_root),
            ),
            session_demand_bytes: sample_rate.map(|rate| {
                recorder::storage::session_demand(
                    rate,
                    channels,
                    recorder::storage::PLANNED_SESSION_SECONDS,
                )
            }),
            processing_bytes_per_second: recorder::storage::processing_bytes_per_second(channels),
            reserve_bytes: DISK_RESERVE_BYTES,
            microphone_fallback: input.as_ref().is_some_and(|(_, fallback)| *fallback),
            microphone: input.map(|(name, _)| name),
            microphone_choice,
            note_apps,
            app_audio,
            prompt: guard::of(app).and_then(|guard| guard.prompt()),
        })
    }

    /// The capture choice of a note, from the store: see [`stored_capture`].
    fn note_capture(&self, id: &str) -> CaptureChoice {
        stored_capture(&self.store(), id)
    }

    /// The app IDs of a note, from the store: see [`stored_apps`].
    fn note_app_ids(&self, id: &str) -> Vec<String> {
        app_ids(&stored_apps(
            &self.store(),
            id,
            audio_system::apps::supported(),
        ))
    }

    /// Whether the note's stereo mark is set (KTD2). A store that cannot be
    /// read gives false.
    fn note_stereo(&self, id: &str) -> bool {
        match self.store().stereo_from(id) {
            Ok(mark) => mark.is_some(),
            Err(e) => {
                log::warn!("could not read the stereo mark of {id}: {e}");
                false
            }
        }
    }

    /// Change the app set of one note from the note menu (R10, AE3).
    /// Settings does not change (KD7). The stored set changes, and the
    /// segment that records now follows it with no new segment:
    ///
    /// - The app stream of the segment reads the new set.
    /// - A mono segment whose set was empty opens its watch stream (KTD6).
    /// - A mono segment whose set becomes empty closes its watch stream.
    ///   The note stays one channel.
    /// - A stereo segment whose set was empty opens an app stream.
    ///
    /// During Interrupted, restart backoff or a sleep pause, the next
    /// segment reads the stored set. Returns true when the change added an
    /// app.
    pub fn set_note_apps(
        self: &Arc<Self>,
        app: &AppHandle,
        id: &str,
        apps: Vec<ListedApp>,
    ) -> Result<bool, CaptureError> {
        let mut apps: Vec<RecordedApp> = apps.iter().map(recorded).collect();
        let mut seen = std::collections::HashSet::new();
        apps.retain(|app| seen.insert(app.id.clone()));
        let mut inner = self.inner();
        let (change, added) = apply_note_apps(&mut inner, &self.store(), id, &apps)?;
        log::info!("session {id} records {} apps", apps.len());
        match change {
            AppsChange::Watch => self.start_watch(app, &mut inner, id, false),
            AppsChange::Attach => {
                if let Some(active) = inner.active.as_ref() {
                    self.open_speaker_later(app, id, active.segment, active.rate);
                }
            }
            AppsChange::StopWatch | AppsChange::Nothing => {}
        }
        drop(inner);
        changed(app, Some(id));
        Ok(added)
    }

    /// Open the app stream of the stereo `segment` of `id` on a thread of
    /// its own, then attach it (KTD18 of the system audio plan). A stereo
    /// segment that opens with apps does this, so the microphone does not
    /// wait for the app stream (R3).
    fn open_speaker_later(&self, app: &AppHandle, id: &str, segment: u32, rate: u32) {
        let manager = Arc::clone(&app.state::<Arc<CaptureManager>>());
        let app = app.clone();
        let id = id.to_string();
        let spawned = std::thread::Builder::new()
            .name("longhand-speaker-open".into())
            .spawn(move || {
                let permission = audio_system::permission::preflight();
                let apps = {
                    let inner = manager.inner();
                    match inner.active.as_ref() {
                        Some(a) if a.note_id == id && a.segment == segment => a.apps.clone(),
                        _ => return,
                    }
                };
                let opened =
                    manager
                        .audio
                        .open_apps(rate, (rate / FRAMES_PER_SECOND) as usize, apps);
                let mut inner = manager.inner();
                let ours = inner
                    .active
                    .as_ref()
                    .is_some_and(|a| a.note_id == id && a.segment == segment && a.records_apps());
                if !ours {
                    return;
                }
                inner.permission = Some(permission);
                attach_opened(&mut inner, opened, false);
                manager.watch_capture(&app, &mut inner, &id);
                drop(inner);
                changed(&app, Some(&id));
            });
        if let Err(e) = spawned {
            log::error!("could not start the app stream open: {e}");
        }
    }

    /// Open the watch stream of the mono segment of `id` (KTD6): a new
    /// [`AppWatch`] replaces the one that runs, and its thread opens the app
    /// stream away from the inner lock. A reopen of the capture watcher
    /// (`reopen`) that fails marks the app stream as failed (R16).
    fn start_watch(&self, app: &AppHandle, inner: &mut Inner, id: &str, reopen: bool) {
        if let Some(active) = inner
            .active
            .as_mut()
            .filter(|a| a.note_id == id && a.channels == 1 && a.records_apps())
        {
            self.start_watch_of(app, active, reopen);
        }
    }

    /// [`Self::start_watch`] for the segment `active`. The thread finds the
    /// segment in `inner`, so a segment that is not active yet must be
    /// active before the caller lets go of the inner lock.
    fn start_watch_of(&self, app: &AppHandle, active: &mut ActiveSegment, reopen: bool) {
        let shared = active
            .watch
            .as_ref()
            .map_or_else(Arc::default, |watch| Arc::clone(&watch.shared));
        let generation = shared.next_generation();
        let cancel = CancellationToken::new();
        active.watch = Some(AppWatch {
            cancel: cancel.clone(),
            shared: Arc::clone(&shared),
        });
        let watch = WatchStream {
            id: active.note_id.clone(),
            segment: active.segment,
            rate: active.rate,
            apps: active.apps.clone(),
            shared,
            generation,
            cancel,
            reopen,
        };
        let manager = Arc::clone(&app.state::<Arc<CaptureManager>>());
        let app = app.clone();
        let spawned = std::thread::Builder::new()
            .name("longhand-app-watch".into())
            .spawn(move || manager.run_app_watch(&app, watch));
        if let Err(e) = spawned {
            log::error!("could not start the app watch stream: {e}");
            active.watch = None;
        }
    }

    /// The thread of a watch stream (KTD6). It opens the app stream, reads
    /// it until the first frame above [`FIRST_SOUND_PEAK`], and then starts
    /// the change to two channels with the stream as [`EarlySpeaker`]. A
    /// stream that ends or does not open is lost, and the capture watcher
    /// opens it again. A watch stream that a newer one replaced, or that
    /// the close of its segment cancelled, changes nothing.
    fn run_app_watch(self: Arc<Self>, app: &AppHandle, watch: WatchStream) {
        let WatchStream {
            id,
            segment,
            rate,
            apps,
            shared,
            generation,
            cancel,
            reopen,
        } = watch;
        let current = |inner: &Inner| {
            !cancel.is_cancelled()
                && inner.recovering.is_none()
                && inner.active.as_ref().is_some_and(|a| {
                    a.note_id == id
                        && a.segment == segment
                        && a.watch
                            .as_ref()
                            .is_some_and(|w| Arc::ptr_eq(&w.shared, &shared))
                })
                && shared.is_current(generation)
        };
        let permission = audio_system::permission::preflight();
        let opened = self
            .audio
            .open_apps(rate, (rate / FRAMES_PER_SECOND) as usize, apps.clone());
        let mut stream = {
            let mut inner = self.inner();
            if !current(&inner) {
                return;
            }
            inner.permission = Some(permission);
            let opened = match opened {
                Ok(stream) => {
                    shared.opened(reopen);
                    Some(CaptureStream::new(FrameSeen {
                        stream,
                        shared: Arc::clone(&shared),
                    }))
                }
                Err(e) => {
                    log::warn!("the app watch stream of {id} did not open: {e}");
                    if reopen {
                        shared.fail();
                    } else {
                        shared.lose();
                    }
                    None
                }
            };
            // A permission that is not "allowed", or a lost stream: the
            // capture watcher checks it.
            self.watch_capture(app, &mut inner, &id);
            drop(inner);
            changed(app, Some(&id));
            match opened {
                Some(stream) => stream,
                None => return,
            }
        };
        let heard = match tokio::runtime::Builder::new_current_thread().build() {
            Ok(runtime) => runtime.block_on(first_sound(&mut stream, &cancel)),
            Err(e) => {
                log::error!("the app watch runtime did not start: {e}");
                FirstSound::Ended(audio::Error::SpeakerStreamEnded)
            }
        };
        let mut inner = self.inner();
        if !current(&inner) {
            return;
        }
        match heard {
            FirstSound::Heard => {
                log::info!("session {id} hears app audio; the note turns two-channel");
                let early = EarlySpeaker { rate, apps, stream };
                self.switch_to(app, &mut inner, &id, Some(early));
            }
            FirstSound::Ended(e) => {
                log::warn!("the app watch stream of {id} ended: {e}");
                shared.lose();
                self.watch_capture(app, &mut inner, &id);
                drop(inner);
                changed(app, Some(&id));
            }
            FirstSound::Cancelled => {}
        }
    }

    /// The app stream of `segment` of `id` ended (KTD3). The microphone
    /// records on, and the capture watcher opens a new app stream. A report
    /// of an older stream (a new attach came after it) changes nothing.
    fn speaker_lost(&self, app: &AppHandle, id: &str, segment: u32, generation: u64) {
        let mut inner = self.inner();
        if !lose_if_current(&inner, id, segment, generation) {
            return;
        }
        self.watch_capture(app, &mut inner, id);
        drop(inner);
        changed(app, Some(id));
    }

    /// The microphone that a note chose, from the store (KTD2). A note with
    /// no stored choice, or a store that cannot be read, records from the
    /// system default.
    fn note_microphone(&self, id: &str) -> Option<MicChoice> {
        match self.store().capture_choice(id) {
            Ok(choice) => mic_of(&choice),
            Err(e) => {
                log::warn!("could not read the capture choice of {id}: {e}");
                None
            }
        }
    }

    /// Change the microphone of one note from the recording page (R2, KTD2).
    /// Settings does not change. With no `note_id`, the choice is held
    /// for the next note and written with its row. For a note, the stored
    /// choice changes, and a segment that records now closes and the next
    /// one opens on the new choice (AE8). During Interrupted, restart
    /// backoff or a sleep pause, the next segment reads the stored choice.
    pub fn set_note_microphone(
        self: &Arc<Self>,
        app: &AppHandle,
        note_id: Option<&str>,
        microphone: Option<MicrophoneChoice>,
    ) -> Result<(), CaptureError> {
        check_microphone(microphone.as_ref()).map_err(CaptureError::Other)?;
        let Some(id) = note_id else {
            log::info!("the next note uses the microphone {microphone:?}");
            self.inner().held_microphone = Some(microphone);
            // Resolve it off the start path (R3).
            if let Err(e) = self.prepare(app) {
                log::warn!("the held microphone was not prepared: {e}");
            }
            return Ok(());
        };
        let mut inner = self.inner();
        let mut choice = self.store().capture_choice(id)?;
        let next = microphone.as_ref().map(Microphone::from);
        if choice.microphone == next {
            return Ok(());
        }
        choice.microphone = next;
        self.store().set_capture_choice(id, &choice)?;
        log::info!("session {id} changes its microphone to {microphone:?}");
        if !change_reopens(&inner, id) {
            return Ok(());
        }
        self.switch_input(app, &mut inner, id);
        Ok(())
    }

    /// Close the recording segment of `id` at an input change and open the
    /// next one on the note's choice (KTD3). When the open fails, the note
    /// restarts through the restart budget on its own thread.
    fn switch_input(&self, app: &AppHandle, inner: &mut Inner, id: &str) {
        self.switch_to(app, inner, id, None);
    }

    /// [`Self::switch_input`] with the watch stream that heard the first app
    /// sound (KTD6): the new segment is stereo and attaches it.
    fn switch_to(
        &self,
        app: &AppHandle,
        inner: &mut Inner,
        id: &str,
        speaker: Option<EarlySpeaker>,
    ) {
        if let Some(active) = inner.active.take()
            && let Err(e) = self.close_segment(inner, active, true)
        {
            log::error!("closing the segment of {id} at an input change failed: {e}");
        }
        match self.reopen(app, inner, id, true, speaker) {
            Ok(()) => changed(app, Some(id)),
            Err(e) => {
                log::warn!("the input change of {id} failed: {e}; restarting");
                let (cancel, restarts) = begin_restart(inner, id);
                let loss = Loss {
                    reason: InterruptReason::Device,
                    message: format!("the microphone could not be opened: {e}"),
                    restartable: true,
                };
                let manager = Arc::clone(&app.state::<Arc<CaptureManager>>());
                let app = app.clone();
                let id = id.to_string();
                let spawned = std::thread::Builder::new()
                    .name("longhand-restart".into())
                    .spawn(move || manager.restart(&app, &id, cancel, restarts, loss, false));
                if let Err(e) = spawned {
                    log::error!("could not start the restart: {e}");
                }
            }
        }
    }

    /// Start the capture watcher of `id` when its segment records on a
    /// fallback, or its app stream needs a check, and no watcher runs
    /// (KTD3).
    fn watch_capture(&self, app: &AppHandle, inner: &mut Inner, id: &str) {
        if !matches!(watch_step(inner, id), WatchStep::Watch { .. }) {
            return;
        }
        if inner
            .capture_watch
            .as_ref()
            .is_some_and(|w| w.note_id == id && !w.cancel.is_cancelled())
        {
            return;
        }
        inner.stop_capture_watch();
        let pending = Pending::new(id);
        let cancel = pending.cancel.clone();
        inner.capture_watch = Some(pending);
        let manager = Arc::clone(&app.state::<Arc<CaptureManager>>());
        let app = app.clone();
        let id = id.to_string();
        let spawned = std::thread::Builder::new()
            .name("longhand-capture-watch".into())
            .spawn(move || manager.run_capture_watch(&app, &id, &cancel));
        if let Err(e) = spawned {
            log::error!("could not start the capture watcher: {e}");
            inner.capture_watch = None;
        }
    }

    /// The capture watcher (KTD3, KTD12 of the system audio plan). Every
    /// [`DEVICE_POLL`]:
    ///
    /// - While the note records on a fallback, it looks for the note's
    ///   chosen microphone, and after two polls in a row it moves back, in a
    ///   new segment.
    /// - While the note records apps and the app stream was lost or the
    ///   permission is not "allowed", it checks the permission. When the
    ///   permission changes to "allowed", or the app stream was lost, it
    ///   opens only a new app stream: a tap made before the grant records
    ///   silence. A stereo segment attaches the new stream, and a mono
    ///   segment starts a new watch stream. When this reopen fails, the
    ///   status shows the failure (R16).
    ///
    /// It takes the inner lock like `reopen`, and it does nothing while a
    /// restart runs. Stop, sleep, supersede and restart cancel it.
    fn run_capture_watch(self: Arc<Self>, app: &AppHandle, id: &str, cancel: &CancellationToken) {
        let mut move_back = MoveBack::default();
        let mut watched: Option<MicChoice> = None;
        while sleep_unless(cancel, DEVICE_POLL) {
            let choice = self.note_microphone(id);
            if choice != watched {
                move_back = MoveBack::default();
                watched.clone_from(&choice);
            }
            // Read the step first, to ask the audio system only for what
            // the step needs.
            let (need_inputs, need_speaker) = {
                let mut inner = self.inner();
                match next_watch(&mut inner, id, cancel) {
                    NextWatch::Stop => return,
                    NextWatch::Wait => {
                        move_back = MoveBack::default();
                        continue;
                    }
                    NextWatch::Watch { move_back, speaker } => (move_back, speaker),
                }
            };
            // Read without the lock: each asks the audio system.
            let inputs = need_inputs.then(CpalAudio::inputs);
            let permission = need_speaker.then(audio_system::permission::preflight);
            let mut inner = self.inner();
            let (watch_move_back, watch_speaker) = match next_watch(&mut inner, id, cancel) {
                NextWatch::Stop => return,
                NextWatch::Wait => {
                    move_back = MoveBack::default();
                    continue;
                }
                NextWatch::Watch { move_back, speaker } => (move_back, speaker),
            };
            if watch_move_back {
                // The step changed after the first read: the next poll reads
                // the inputs.
                let Some(inputs) = &inputs else {
                    continue;
                };
                if move_back.poll(chosen_present(choice.as_ref(), inputs)) {
                    log::info!("the chosen microphone of {id} is back; moving back to it");
                    // The new segment opens its own app stream.
                    self.switch_input(app, &mut inner, id);
                    continue;
                }
            } else {
                move_back = MoveBack::default();
            }
            if !watch_speaker {
                continue;
            }
            // The step changed after the first read: the next poll reads the
            // permission.
            let Some(permission) = permission else {
                continue;
            };
            let Some(reopen) = poll_speaker(&mut inner, permission) else {
                continue;
            };
            let Some(reopen) = reopen else {
                drop(inner);
                changed(app, Some(id));
                continue;
            };
            log::info!("session {id} opens its app stream again");
            if reopen.channels == 1 {
                self.start_watch(app, &mut inner, id, true);
                drop(inner);
                changed(app, Some(id));
                continue;
            }
            drop(inner);
            let opened = self.audio.open_apps(
                reopen.rate,
                (reopen.rate / FRAMES_PER_SECOND) as usize,
                reopen.apps,
            );
            let mut inner = self.inner();
            if cancel.is_cancelled() {
                return;
            }
            let ours = inner.recovering.is_none()
                && inner.active.as_ref().is_some_and(|a| {
                    a.note_id == id && a.segment == reopen.segment && a.records_apps()
                });
            if ours {
                attach_opened(&mut inner, opened, true);
            }
            drop(inner);
            changed(app, Some(id));
        }
    }

    /// A session's notes document, in any state (R20).
    pub fn session_notes(&self, note_id: &str) -> Result<String, CaptureError> {
        Ok(self.store().notes(note_id)?)
    }

    /// Replace a session's notes document (KTD5), and check the `notes.md`
    /// that the editor loaded (KTD10): `loaded` is its fingerprint. On a
    /// saved session the home folder's `notes.md` is rewritten whole under
    /// the store lock (R20). When another computer changed the file since
    /// the editor loaded it, the file stays and the document goes into a
    /// draft beside it. A session id that the store does not hold is
    /// refused: the app keeps no notes outside a session (R27). While the
    /// Move holds the note for its final check, the save waits (KTD9):
    /// `claims` are the processing claims.
    pub fn save_session_notes(
        &self,
        note_id: &str,
        document: &str,
        loaded: Option<&str>,
        claims: &session_core::jobs::Claims,
    ) -> Result<pipeline::save::NotesSave, CaptureError> {
        let mut store = pipeline::move_notes::lock_unheld(&self.store, claims, note_id);
        pipeline::save::save_notes(&mut store, note_id, document, loaded)
            .map_err(|e| CaptureError::Other(e.to_string()))
    }

    /// Bound the open session's diarization (R36).
    pub fn set_speaker_count(&self, count: Option<SpeakerCount>) -> Result<(), CaptureError> {
        let (id, _) = self.open_session()?.ok_or(CaptureError::NotCapturing)?;
        let store = self.store();
        if let Some(value) = store.recognition_snapshot(&id)? {
            let current = store.session(&id)?.and_then(|record| record.speaker_count);
            let spec = pipeline::recognition::stored_spec(&value, recognition_count(current))
                .map_err(|e| CaptureError::Other(e.to_string()))?;
            spec.validate_count(recognition_count(count))
                .map_err(|e| CaptureError::Other(e.to_string()))?;
        }
        Ok(store.set_speaker_count(&id, count)?)
    }

    /// A segment ended on its own (U14). Close it; then, when a restart can
    /// help, reopen the microphone within the source budget, sleeping 1, 2
    /// and 4 s between attempts. The session stays Capturing throughout and
    /// is interrupted only once the budget runs out.
    fn segment_lost(self: Arc<Self>, app: &AppHandle, id: &str, segment: u32, loss: Loss) {
        // Read before the lock: the list queries the audio HAL.
        let inputs = CpalAudio::inputs();
        let choice = self.note_microphone(id);
        let (cancel, restarts) = {
            let mut inner = self.inner();
            let ours = inner
                .active
                .as_ref()
                .is_some_and(|a| a.note_id == id && a.segment == segment);
            // Already stopped, or replaced by a new session.
            if !ours {
                return;
            }
            let was_fallback = inner.active.as_ref().is_some_and(|a| a.fallback);
            if let Some(active) = inner.active.take()
                && let Err(e) = self.close_segment(&mut inner, active, false)
            {
                log::error!("closing the lost segment of {id} failed: {e}");
            }
            if !loss.restartable {
                drop(inner);
                self.interrupt(app, id, &loss, None);
                return;
            }
            if loss.reason == InterruptReason::Device
                && after_loss(choice.as_ref(), was_fallback, &inputs) == AfterLoss::FallBackNow
            {
                log::info!("the chosen microphone of {id} went away; using the system default");
                match self.reopen(app, &mut inner, id, true, None) {
                    Ok(()) => {
                        // The default records now: a loss before it was
                        // healthy spends the same budget.
                        if let Some(clock) = inner.clock.as_mut().filter(|c| c.note_id == id) {
                            clock.restarts.came_back_at(Instant::now());
                        }
                        drop(inner);
                        changed(app, Some(id));
                        return;
                    }
                    Err(e) => log::warn!("the fallback of {id} failed: {e}; restarting"),
                }
            }
            begin_restart(&mut inner, id)
        };
        self.restart(app, id, cancel, restarts, loss, false);
    }

    /// The system is about to sleep (U13): close the segment, so it is whole
    /// on disk before the machine stops, and pause the session without an
    /// alert. Runs on the thread delivering the notice, which sleep waits on.
    pub fn will_sleep(&self, app: &AppHandle) {
        let mut inner = self.inner();
        // A restart in progress is moot; the wake starts a fresh one. A
        // device watch carries on through the sleep.
        let reconnecting = inner.recovering.take().map(|p| {
            p.cancel.cancel();
            p.note_id
        });
        inner.stop_capture_watch();
        let id = match inner.active.take() {
            Some(active) => {
                let id = active.note_id.clone();
                if let Err(e) = self.close_segment(&mut inner, active, false) {
                    log::error!("closing {id} for sleep failed: {e}");
                }
                id
            }
            None => match reconnecting {
                Some(id) => id,
                None => return,
            },
        };
        let paused = Event::CaptureLost {
            reason: InterruptReason::Sleep,
            at: now(),
        };
        if let Err(e) = self.store().apply(&id, &paused) {
            log::error!("pausing {id} for sleep failed: {e}");
            return;
        }
        drop(inner);
        log::info!("session {id} paused for sleep");
        changed(app, None);
    }

    /// The system woke (U13). A session paused for sleep resumes as its next
    /// segment under the same budget as a lost device (U14), so a microphone
    /// that did not come back ends in Interrupted(device) and its alert. When
    /// the last open failed on the disk floor, it ends in Interrupted(disk).
    pub fn did_wake(self: Arc<Self>, app: &AppHandle) {
        let (id, cancel, restarts) = {
            let mut inner = self.inner();
            let Some(clock) = inner.clock.as_mut() else {
                return;
            };
            // The monotonic clock stands still while a Mac sleeps; the wall
            // clock is the only measure of the time away.
            if let Some(last) = clock.timeline.segments().last() {
                let away = (now() - last.wall_end).num_milliseconds().max(0) as u64;
                let elapsed = clock.epoch.elapsed().as_millis() as u64;
                let position = position_after_wake(elapsed, last.end_ms(), away);
                if position > elapsed
                    && let Some(epoch) = Instant::now().checked_sub(Duration::from_millis(position))
                {
                    clock.epoch = epoch;
                }
            }
            let id = clock.note_id.clone();
            // A paused note stays paused after a wake.
            if inner.note_open() {
                return;
            }
            // A countdown that ended in the sleep stops the note before the
            // microphone opens again (R17, KTD9 of the forgotten-recording
            // plan).
            if let Some(guard) = guard::of(app) {
                let checks = guard.wake(chrono::Utc::now());
                if !checks.is_empty() {
                    drop(inner);
                    if let Some(stop) = guard.publish(app, checks) {
                        guard.auto_stop(app, &self, stop);
                    }
                    return;
                }
            }
            // A sleep past the auto-queue wait (R5e) is taken as the end of
            // the session, whichever of the wake and the queue's tick is
            // first; it can still be resumed by hand.
            let paused = self.store().session(&id).ok().flatten().is_some_and(|r| {
                matches!(
                    r.state,
                    SessionState::Interrupted {
                        reason: InterruptReason::Sleep,
                        ..
                    }
                ) && !r.state.auto_queue_due(now())
            });
            if !paused {
                return;
            }
            if let Err(e) = self.store().apply(&id, &Event::DidWake) {
                log::error!("waking {id} failed: {e}");
                return;
            }
            if let Some(clock) = inner.clock.as_mut() {
                clock.restarts = SourceRestarts::new();
            }
            let (cancel, restarts) = begin_restart(&mut inner, &id);
            (id, cancel, restarts)
        };
        log::info!("session {id} resuming after sleep");
        let loss = Loss {
            reason: InterruptReason::Device,
            message: "the microphone did not come back after sleep".into(),
            restartable: true,
        };
        self.restart(app, &id, cancel, restarts, loss, true);
    }

    /// Reopen the microphone within the source budget, sleeping 1, 2 and 4 s
    /// before the attempts; interrupt the session once the budget runs out.
    /// `resumes` is true for a note that was interrupted: its reopen is a
    /// resume.
    fn restart(
        self: Arc<Self>,
        app: &AppHandle,
        id: &str,
        cancel: CancellationToken,
        mut restarts: SourceRestarts,
        loss: Loss,
        resumes: bool,
    ) {
        changed(app, Some(id));

        let backoff = Backoff(&cancel);
        let mut open_was_cancelled = false;
        let mut last_low_disk = false;
        let recovery = supervisor::recover(&mut restarts, &SOURCE_RESTART_BUDGET, &backoff, || {
            let mut inner = self.inner();
            if cancel.is_cancelled() {
                return Err(CaptureError::Other("superseded".into()));
            }
            let reopened = self.reopen(app, &mut inner, id, false, None);
            open_was_cancelled = reopened.as_ref().is_err_and(open_cancelled);
            last_low_disk = reopened.as_ref().is_err_and(low_disk);
            reopened
        });

        let mut inner = self.inner();
        // A stop or a new session took over; it has settled the session.
        // A Stop or a new start also cancelled the last open: it finds the
        // note in `recovering` and settles it (KTD2).
        if cancel.is_cancelled() || open_was_cancelled {
            return;
        }
        inner.recovering = None;
        if let Some(clock) = inner.clock.as_mut().filter(|c| c.note_id == id) {
            clock.restarts = restarts;
        }
        match recovery {
            supervisor::Recovery::Resumed(()) => {
                if let Err(e) = self.store().apply(id, &Event::AutoResumed) {
                    log::error!("recording the restart of {id} failed: {e}");
                }
                drop(inner);
                if resumes {
                    opened(app, id);
                } else {
                    changed(app, Some(id));
                }
            }
            supervisor::Recovery::Exhausted(last) => {
                drop(inner);
                self.interrupt(app, id, &exhausted_loss(loss, last_low_disk), last);
            }
            supervisor::Recovery::Cancelled => {}
        }
    }

    /// Capture cannot go on by itself: interrupt the session, say why, and
    /// for a lost microphone watch for its return. When the store write
    /// fails, the user still gets the alert, and a Stop settles the note
    /// (KTD6 of the capture recovery plan).
    fn interrupt(self: Arc<Self>, app: &AppHandle, id: &str, loss: &Loss, last: Option<String>) {
        let steps = record_loss(&mut self.store(), id, loss);
        if steps.watch_device {
            super::live_summary::pause(app, id);
        } else {
            super::live_summary::freeze(app, id);
        }
        let reason = match last {
            Some(last) => format!("{}; reopening it failed: {last}", loss.message),
            None => loss.message.clone(),
        };
        log::warn!("session {id} interrupted: {reason}");
        // In this order: the surface clears the reason on a change.
        changed(app, None);
        let _ = CaptureEnded {
            note_id: id.to_string(),
            reason: reason.clone(),
        }
        .emit(app);
        if steps.alert {
            app.state::<Arc<AlertsManager>>().raise(
                app,
                &self,
                id,
                loss.reason,
                Some(&reason),
                true,
            );
        }
        if steps.watch_device {
            let manager = Arc::clone(&self);
            let app = app.clone();
            let id = id.to_string();
            let spawned = std::thread::Builder::new()
                .name("longhand-device-watch".into())
                .spawn(move || manager.watch_for_device(&app, &id));
            if let Err(e) = spawned {
                log::error!("could not watch for the microphone's return: {e}");
            }
        }
    }

    /// While the session is Interrupted(device), compare the system's inputs
    /// every [`DEVICE_POLL`]; each change that leaves a default input is one
    /// attempt to resume (U14). A failed attempt waits for the next change.
    fn watch_for_device(self: Arc<Self>, app: &AppHandle, id: &str) {
        let pending = Pending::new(id);
        let cancel = pending.cancel.clone();
        if let Some(previous) = self.inner().watching.replace(pending) {
            previous.cancel.cancel();
        }
        let mut before = CpalAudio::inputs();
        while sleep_unless(&cancel, DEVICE_POLL) {
            let waiting = self.store().session(id).ok().flatten().is_some_and(|r| {
                matches!(
                    r.state,
                    SessionState::Interrupted {
                        reason: InterruptReason::Device,
                        ..
                    }
                )
            });
            if !waiting {
                break;
            }
            let inputs = CpalAudio::inputs();
            let returned = device_returned(&before, &inputs);
            before = inputs;
            if !returned {
                continue;
            }
            let mut inner = self.inner();
            if cancel.is_cancelled() {
                return;
            }
            if inner.note_open() {
                break;
            }
            log::info!("inputs changed while {id} waits for its microphone; trying it");
            if let Err(e) = self.reopen(app, &mut inner, id, false, None) {
                log::warn!("the microphone is still not usable: {e}");
                continue;
            }
            if let Err(e) = self.store().apply(id, &Event::DeviceReturned) {
                log::error!("resuming {id} failed: {e}");
                inner.stop_capture_watch();
                if let Some(active) = inner.active.take() {
                    let _ = self.close_segment(&mut inner, active, false);
                }
                break;
            }
            if let Some(clock) = inner.clock.as_mut() {
                clock.restarts = SourceRestarts::new();
            }
            inner.watching = None;
            drop(inner);
            log::info!("session {id} resumed on its microphone's return");
            app.state::<Arc<AlertsManager>>().clear(id);
            opened(app, id);
            return;
        }
        let mut inner = self.inner();
        if !cancel.is_cancelled() {
            inner.watching = None;
        }
    }

    /// Open the held session's next segment where its clock stands now, on
    /// the note's choice as the inputs are by then (KTD3), and at that
    /// input's rate. `at_switch` marks an input change: the new segment is
    /// kept when it closes, even when it is short. `speaker` is the watch
    /// stream that heard the first app sound (KTD6): the new segment is
    /// stereo, attaches it and keeps its app set. Every other reopen reads
    /// the stored app set (R21).
    fn reopen(
        &self,
        app: &AppHandle,
        inner: &mut Inner,
        id: &str,
        at_switch: bool,
        speaker: Option<EarlySpeaker>,
    ) -> Result<(), CaptureError> {
        // Every background reopen comes here: a paused note keeps the
        // microphone closed (KTD9).
        if !may_reopen(inner) {
            return Err(CaptureError::Other("the note is paused".into()));
        }
        self.audio.mic().forget();
        inner.prepared = None;
        let (index, offset) = {
            let clock = inner
                .clock
                .as_mut()
                .filter(|c| c.note_id == id)
                .ok_or_else(|| CaptureError::Other("the session's timeline is not held".into()))?;
            let last_end = clock.timeline.segments().last().map_or(0, |s| s.end_ms());
            let offset = reopen_offset(clock.epoch.elapsed().as_millis() as u64, last_end);
            (clock.timeline.open(offset, now())?, offset)
        };
        let live = self.live_model(id);
        let capture = self.note_capture(id);
        let choice = mic_of(&capture);
        let apps = match &speaker {
            Some(early) => early.apps.clone(),
            None => AppSet::new(self.note_app_ids(id)),
        };
        let opening = Opening {
            note_id: id,
            segment: index,
            offset_ms: offset,
            live: live.as_deref(),
            recognition: None,
            choice: choice.as_ref(),
            at_switch,
            apps,
            stereo_mark: self.note_stereo(id),
            speaker,
        };
        match self.open_segment(app, inner, opening) {
            Ok(mut active) => {
                if let Some(live) = &mut active.live {
                    live.activate();
                }
                inner.active = Some(active);
                log::info!("session {id} reopened as segment {index} at {offset} ms");
                self.watch_capture(app, inner, id);
                Ok(())
            }
            Err(e) => {
                if let Some(clock) = inner.clock.as_mut() {
                    clock.timeline.abandon_open();
                }
                Err(e)
            }
        }
    }

    /// The model of a note in live mode, from the store (KTD2). `None` when
    /// the note is not in live mode.
    fn live_model(&self, id: &str) -> Option<String> {
        match self.store().session(id) {
            Ok(Some(record)) if record.live_transcript == Some(true) => record.asr_model,
            Ok(_) => None,
            Err(e) => {
                log::warn!("could not read the live mode of {id}: {e}");
                None
            }
        }
    }

    /// Open the next segment. With `live`, the model of a note in live mode,
    /// a live worker streams the segment (U6); a worker that cannot start
    /// leaves the segment to a full pass after Stop.
    /// Open the microphone for `choice`, or the system default when a
    /// chosen microphone is missing (R4, KTD3). The device lookup and the
    /// config query run on the capture thread, within the start limit of
    /// `audio_cpal`. A config that `prepare` cached skips the device queries
    /// (R1b). A Stop or a new start cancels the open through [`OpenCancel`]
    /// (KTD1).
    fn open_microphone(
        &self,
        inner: &mut Inner,
        choice: Option<&MicChoice>,
    ) -> Result<(Prepared, CaptureStream), CaptureError> {
        inner.prepared = None;
        let cancel = self.opens.next();
        let cancelled = || cancel.is_cancelled();
        let opened = with_fallback(choice, |target| {
            let opened =
                self.audio
                    .mic()
                    .open_native(target.cloned(), FRAMES_PER_SECOND, &cancelled)?;
            Ok((opened.input, opened.rate, opened.stream))
        });
        match opened {
            Ok(((input, rate, stream), fallback)) => {
                let prepared = Prepared {
                    input,
                    rate,
                    fallback,
                };
                inner.prepared = Some(prepared.clone());
                Ok((prepared, stream))
            }
            // The device may have changed since `prepare`.
            Err(e) => Err(e.into()),
        }
    }

    fn open_segment(
        &self,
        app: &AppHandle,
        inner: &mut Inner,
        opening: Opening<'_>,
    ) -> Result<ActiveSegment, CaptureError> {
        let Opening {
            note_id,
            segment,
            offset_ms,
            live,
            recognition,
            choice,
            at_switch,
            apps,
            stereo_mark,
            speaker,
        } = opening;
        let (prepared, stream) = self.open_microphone(inner, choice)?;
        let rate = prepared.rate;
        // The first app sound makes the segment stereo, also when its stream
        // is at another rate and opens again.
        let channels = segment_channels(stereo_mark, speaker.is_some());
        let speaker = early_speaker_at(speaker, rate);
        let at_open = app_stream_at_open(channels, !apps.get().is_empty(), speaker.is_some());
        log::info!(
            "segment {segment} of {note_id} records from '{}' (fallback: {}, channels: {channels})",
            prepared.input.name,
            prepared.fallback
        );
        let recorded_before = recorded_ms(&self.store().segments(note_id)?);
        let capture_started_at = chrono::Utc::now().timestamp_millis().max(0) as u64;
        let writer = ChunkedWriter::create(SegmentArgs {
            dir: self.session_dir(note_id).join(RECOVERY_DIR),
            segment,
            capture_started_at,
            offset_ms,
            sample_rate: rate,
            channels,
            floor_bytes: DISK_RESERVE_BYTES,
        })?;
        // Speech detection on each channel, also with the live transcript
        // off (R1, KTD1 of the forgotten-recording plan). The cells go to
        // the sidecars and to the note's meter, which only takes atomics.
        let mut feed = GuardFeed::new(Arc::clone(&inner.guard));
        let writer = writer.with_speech(earshot_detector, move |cell| feed.cell(cell));
        // The speaker side of a stereo segment (KTD18).
        let (link, commands) = if channels == 2 {
            let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
            let link = SpeakerLink {
                commands: tx,
                shared: Arc::new(SpeakerShared::default()),
            };
            (Some(link), Some(rx))
        } else {
            (None, None)
        };
        if let (AppStreamAtOpen::AttachEarly, Some(link), Some(stream)) = (at_open, &link, speaker)
        {
            link.attach(stream, false);
        }
        let snapshot = opening_recognition(&self.store, note_id, recognition)?;
        let selected = snapshot
            .as_ref()
            .filter(|spec| spec.enabled_live_transcription || spec.enabled_live_speaker_analysis)
            .map(|spec| spec.config.asr_model.as_str())
            .or(live)
            .map(str::to_string);
        let live = selected.map(|model| {
            let app = app.clone();
            let archive = self.session_dir(note_id).join(RECOVERY_DIR);
            let note_id = note_id.to_string();
            DeferredLive::new(move || {
                app.state::<Arc<LiveManager>>().start(
                    &app, &note_id, segment, &model, rate, archive, offset_ms, snapshot,
                )
            })
        });
        let tap = live.as_ref().map(DeferredLive::tap);

        let stop = CancellationToken::new();
        let (tx, outcome) = std_mpsc::channel();
        let thread_stop = stop.clone();
        let thread_app = app.clone();
        let thread_session = note_id.to_string();
        // The loss report reads the generation of the stream that ended.
        let lost_shared = link.as_ref().map(|l| Arc::clone(&l.shared));
        let spawned = std::thread::Builder::new()
            .name(format!("longhand-segment-{segment}"))
            .spawn(move || {
                // Held by this thread for exactly as long as it records (R4, R5d).
                let _awake = power::IdleGuard::acquire();
                let runtime = match tokio::runtime::Builder::new_current_thread()
                    .enable_time()
                    .build()
                {
                    Ok(runtime) => runtime,
                    Err(e) => {
                        log::error!("segment runtime failed to start: {e}");
                        return;
                    }
                };
                let tick_app = thread_app.clone();
                let tick_session = thread_session.clone();
                let lost_app = thread_app.clone();
                let lost_session = thread_session.clone();
                let result = runtime.block_on(recorder::run_joined_segment(
                    SegmentInput {
                        mic: stream,
                        speaker: commands,
                    },
                    writer,
                    thread_stop,
                    move |tick| {
                        let recorded_ms = recorded_before + tick.segment_ms;
                        crate::tray::recording_tick(&tick_app, &tick_session, recorded_ms);
                        let _ = CaptureTick {
                            note_id: tick_session.clone(),
                            peak: tick.peak,
                            speaker_peak: tick.speaker_peak,
                            position_ms: tick.position_ms,
                            recorded_ms,
                        }
                        .emit(&tick_app);
                    },
                    // This hint never waits and carries no audio. Workers read
                    // the recorder's flushed bytes and mix on their own threads.
                    // Before activation, audio stays in that same archive.
                    move |frame: Frame<'_>| {
                        if let Some(tap) = tap.as_ref().and_then(|tap| tap.get()) {
                            tap.notify(frame.index);
                        }
                    },
                    // Runs on this thread: the manager's lock is taken on a
                    // thread of its own, because a close holds it while it
                    // waits for this thread.
                    move |e| {
                        log::warn!(
                            "the app stream of segment {segment} of {lost_session} ended: {e}"
                        );
                        let manager = Arc::clone(&lost_app.state::<Arc<CaptureManager>>());
                        let app = lost_app.clone();
                        let session = lost_session.clone();
                        let generation = lost_shared
                            .as_ref()
                            .map_or(0, |shared| shared.ended.load(Ordering::Relaxed));
                        let spawned = std::thread::Builder::new()
                            .name("longhand-speaker-lost".into())
                            .spawn(move || {
                                manager.speaker_lost(&app, &session, segment, generation)
                            });
                        if let Err(e) = spawned {
                            log::error!("could not report the speaker loss: {e}");
                        }
                    },
                ));
                let loss = Loss::of(&result.end);
                // Sent before anything takes the manager's lock: a stop in
                // progress holds it while it waits for this outcome.
                let _ = tx.send(result);
                if let Some(loss) = loss {
                    log::warn!(
                        "segment {segment} of {thread_session} ended: {}",
                        loss.message
                    );
                    let manager = Arc::clone(&thread_app.state::<Arc<CaptureManager>>());
                    let spawned = std::thread::Builder::new()
                        .name("longhand-restart".into())
                        .spawn(move || {
                            manager.segment_lost(&thread_app, &thread_session, segment, loss)
                        });
                    if let Err(e) = spawned {
                        log::error!("could not start the restart: {e}");
                    }
                }
            })
            .map_err(|e| CaptureError::Other(e.to_string()));
        let thread = match spawned {
            Ok(thread) => thread,
            Err(e) => {
                if let Some(live) = live {
                    live.end(LiveEnd::Discard);
                }
                return Err(e);
            }
        };
        if at_open == AppStreamAtOpen::OpenLater {
            // The caller holds the inner lock and records the segment as
            // active before it lets go, so the open finds it.
            self.open_speaker_later(app, note_id, segment, rate);
        }
        let mut active = ActiveSegment {
            note_id: note_id.to_string(),
            segment,
            stop,
            outcome,
            thread,
            live,
            input: prepared.input.name,
            fallback: prepared.fallback,
            opened_at_switch: at_switch,
            channels,
            rate,
            apps,
            speaker: link,
            watch: None,
        };
        if at_open == AppStreamAtOpen::Watch {
            // As above: the thread finds the segment when the caller lets
            // go of the inner lock.
            self.start_watch_of(app, &mut active, false);
        }
        Ok(active)
    }

    /// See [`close_segment_in`].
    fn close_segment(
        &self,
        inner: &mut Inner,
        active: ActiveSegment,
        at_switch: bool,
    ) -> Result<bool, CaptureError> {
        close_segment_in(&self.store, &self.working_root, inner, active, at_switch)
    }
}

/// Stop the segment, then keep it on the timeline and in the store, or drop
/// it and its audio when it ran under a second (R35). The live worker then
/// saves its last part, or deletes the parts of a dropped segment, on its
/// own thread: processing waits for it (KTD9). A segment that ends at an
/// input change (`at_switch`), or that one opened, is kept even when it is
/// short (KTD3). Returns true when the segment is kept.
///
/// The caller holds `inner` and no store guard.
fn close_segment_in(
    store: &pipeline::SharedStore,
    working_root: &Path,
    inner: &mut Inner,
    active: ActiveSegment,
    at_switch: bool,
) -> Result<bool, CaptureError> {
    let ActiveSegment {
        note_id,
        segment,
        stop,
        outcome,
        thread,
        live,
        opened_at_switch,
        channels,
        ..
    } = active;
    // A close that fails before it decides keeps the live parts: the
    // worker reads a dropped end as a kept segment.
    let end_live = |how: LiveEnd| {
        if let Some(live) = live {
            live.end(how);
        }
    };
    stop.cancel();
    let outcome = outcome.recv();
    let _ = thread.join();
    // From here no writer runs on the folder.
    let session_dir = working_root.join(&note_id);
    let dir = session_dir.join(RECOVERY_DIR);
    // The open segment's own index names its audio: never an earlier
    // segment's, whose chunks a discard would otherwise remove.
    let index = clock_of(inner, &note_id)
        .and_then(|clock| clock.timeline.open_segment())
        .map_or(segment, |open| open.index);
    let keep = at_switch || opened_at_switch;
    let closed = (|| {
        let end_ms = match outcome {
            Ok(SegmentOutcome { span: Ok(span), .. }) => span.end_ms,
            Ok(SegmentOutcome { span: Err(e), .. }) => {
                log::error!("closing the last chunk failed: {e}; recovering from disk");
                segment_end(&dir, segment)?
            }
            Err(_) => segment_end(&dir, segment)?,
        };
        let Some(clock) = clock_of(inner, &note_id) else {
            return Err(CaptureError::Other(
                "segment closed without its timeline".into(),
            ));
        };
        clock.timeline.set_open_channels(channels)?;
        let closed = close_timeline(
            &mut clock.timeline,
            end_ms,
            now(),
            segment_audio_file(index),
            keep,
        )?;
        let kept = matches!(closed, Closed::Kept(_));
        match closed {
            Closed::Kept(segment) => {
                end_live(LiveEnd::Keep);
                write_kept(&pipeline::lock(store), &note_id, &segment)?;
            }
            Closed::Discarded => {
                end_live(LiveEnd::Discard);
                recorder::remove_segment(&dir, index).map_err(recorder::RecorderError::from)?;
                log::info!("segment {index} of {note_id} was under a second and was dropped");
            }
        }
        Ok(kept)
    })();
    match closed {
        Ok(kept) => Ok(kept),
        Err(e) => rebuild_after_failed_close(store, &session_dir, inner, &note_id, index, keep, e),
    }
}

/// The clock of the note `id`, when `inner` holds it.
fn clock_of<'a>(inner: &'a mut Inner, id: &str) -> Option<&'a mut Clock> {
    inner.clock.as_mut().filter(|c| c.note_id == id)
}

/// The close of segment `index` of the note `id` failed with `error` after
/// its writer stopped. Its chunks are on disk: register them as segments
/// now, as launch recovery does (KTD2 of the capture recovery plan). A
/// segment that closed at or opened at an input change (`keep`) is
/// registered also when it is under a second.
///
/// When the rows are complete, the clock's timeline is made again from
/// them, and the result tells whether segment `index` is kept. When audio
/// stays with no row, `index` is retired, so that no later segment of the
/// note takes it, and `error` is returned. The caller holds no store guard.
fn rebuild_after_failed_close(
    store: &pipeline::SharedStore,
    session_dir: &Path,
    inner: &mut Inner,
    id: &str,
    index: u32,
    keep: bool,
    error: CaptureError,
) -> Result<bool, CaptureError> {
    log::error!("closing segment {index} of {id} failed: {error}; registering its chunks");
    let registered =
        pipeline::recover::register_chunks(store, id, session_dir, keep.then_some(index));
    if let Err(e) = &registered {
        log::error!("could not register the chunks of {id}: {e}; they stay");
    }
    let segments = match registered {
        Ok(()) => stored_with_stereo_mark(&pipeline::lock(store), id, index),
        Err(_) => None,
    };
    let mut complete = segments
        .as_ref()
        .is_some_and(|segments| !pipeline::recover::unregistered_audio(session_dir, segments));
    let kept = segments
        .as_ref()
        .is_some_and(|segments| segments.iter().any(|s| s.index == index));
    if let Some(clock) = clock_of(inner, id) {
        if let Some(segments) = segments {
            match Timeline::from_segments(segments) {
                Ok(timeline) => clock.timeline = timeline,
                Err(e) => {
                    log::error!("could not make the timeline of {id} from its rows: {e}");
                    complete = false;
                }
            }
        }
        if !complete {
            clock.timeline.retire(index);
        }
    }
    if complete { Ok(kept) } else { Err(error) }
}

/// The stored segments of `id` after a rebuild. When the row of `index` is
/// stereo, set the stereo mark again: the failed close can have written the
/// row but not the mark (KTD2). The mark does not change when it is set
/// already. `None` when the rows or the mark cannot be read or written.
fn stored_with_stereo_mark(
    store: &Store,
    id: &str,
    index: u32,
) -> Option<Vec<session_core::Segment>> {
    let segments = store.segments(id).ok()?;
    let stereo = segments.iter().any(|s| s.index == index && s.channels == 2);
    if stereo && let Err(e) = store.mark_stereo_from(id, index) {
        log::error!("could not set the stereo mark of {id} at segment {index}: {e}");
        return None;
    }
    Some(segments)
}

/// Write the row of the kept `segment` of `id`. The first stereo segment
/// that is kept sets the stereo mark (KTD2): every later segment of the
/// note is stereo.
fn write_kept(
    store: &Store,
    id: &str,
    segment: &session_core::Segment,
) -> Result<(), CaptureError> {
    #[cfg(test)]
    if faults::take(&faults::WRITE) {
        return Err(CaptureError::Other("test: the segment write failed".into()));
    }
    store.put_segment(id, segment)?;
    #[cfg(test)]
    if faults::take(&faults::STEREO) {
        return Err(CaptureError::Other("test: the stereo mark failed".into()));
    }
    if segment.channels == 2 && store.mark_stereo_from(id, segment.index)? {
        log::info!(
            "segment {} of {id} is the note's first stereo segment",
            segment.index
        );
    }
    Ok(())
}

/// Where `segment` ends on disk, from its chunks: see [`recovered_end`].
fn segment_end(dir: &Path, segment: u32) -> Result<u64, CaptureError> {
    #[cfg(test)]
    if faults::take(&faults::END) {
        return Err(CaptureError::Other(
            "test: the segment end was not read".into(),
        ));
    }
    recovered_end(dir, segment)
}

/// Faults that a test sets for the next close on its own thread. Each
/// fault occurs one time.
#[cfg(test)]
mod faults {
    use std::cell::Cell;
    use std::thread::LocalKey;

    thread_local! {
        /// The next [`super::write_kept`] fails.
        pub static WRITE: Cell<bool> = const { Cell::new(false) };
        /// The stereo mark of the next [`super::write_kept`] fails, after
        /// its row is written.
        pub static STEREO: Cell<bool> = const { Cell::new(false) };
        /// The next [`super::segment_end`] fails.
        pub static END: Cell<bool> = const { Cell::new(false) };
        /// The store write of the next [`super::record_loss`] fails.
        pub static LOST: Cell<bool> = const { Cell::new(false) };
    }

    pub fn set(fault: &'static LocalKey<Cell<bool>>) {
        fault.with(|f| f.set(true));
    }

    pub fn take(fault: &'static LocalKey<Cell<bool>>) -> bool {
        fault.with(|f| f.replace(false))
    }
}

/// The capture state changed, and no segment opened for a note.
/// Show, change or close the prompt on each surface (R5, R9).
fn publish_checks(app: &AppHandle, actions: Vec<GuardAction>) {
    if actions.is_empty() {
        return;
    }
    if let Some(guard) = guard::of(app) {
        guard.publish(app, actions);
    }
}

fn changed(app: &AppHandle, note_id: Option<&str>) {
    emit_changed(app, note_id, false);
}

/// A segment opened for the note `id`: a start or a resume.
fn opened(app: &AppHandle, id: &str) {
    emit_changed(app, Some(id), true);
}

fn emit_changed(app: &AppHandle, note_id: Option<&str>, opened: bool) {
    crate::tray::recording_changed(app, note_id);
    // A request only: some callers hold the capture lock here (KTD1).
    crate::widget::request(app, crate::widget::Request::Sync);
    // A recording start closes the update window at once (AE2).
    crate::managers::updates::recording_changed(app);
    let _ = RecordingChanged {
        note_id: note_id.map(str::to_string),
        opened,
    }
    .emit(app);
}

/// Where `segment` ends on disk, after closing any chunk a failed writer
/// left open. A segment that wrote nothing ends at 0, which the timeline
/// discards.
fn recovered_end(dir: &Path, segment: u32) -> Result<u64, CaptureError> {
    recorder::recover_partial_chunks(dir).map_err(recorder::RecorderError::from)?;
    let chunks = recorder::list_chunks(dir).map_err(recorder::RecorderError::from)?;
    Ok(chunks
        .iter()
        .filter(|c| c.segment == segment)
        .map(|c| c.end_ms)
        .max()
        .unwrap_or(0))
}

/// Attach an app stream that opened to the recording segment, or mark the
/// app stream as lost. A failed reopen of the capture watcher (`reopen`)
/// marks it as failed (R16).
fn attach_opened(inner: &mut Inner, opened: Result<CaptureStream, audio::Error>, reopen: bool) {
    let Some(link) = inner.active.as_ref().and_then(|a| a.speaker.as_ref()) else {
        return;
    };
    match opened {
        Ok(stream) => link.attach(stream, reopen),
        Err(e) => {
            log::warn!("app audio did not open: {e}; the right channel records silence");
            if reopen {
                link.shared.fail();
            } else {
                link.shared.lose();
            }
        }
    }
}

/// The loss report of the app stream of generation `generation` of
/// `segment` of `id` (KTD3). It marks the stream as lost only when the
/// report is about the stream attached now: a report of an older stream (a
/// new attach came after it) changes nothing. True when it marked the loss.
fn lose_if_current(inner: &Inner, id: &str, segment: u32, generation: u64) -> bool {
    let Some(link) = inner
        .active
        .as_ref()
        .filter(|a| a.note_id == id && a.segment == segment && a.records_apps())
        .and_then(|a| a.speaker.as_ref())
        .filter(|link| link.loss_is_current(generation))
    else {
        return false;
    };
    link.shared.lose();
    true
}

/// An app stream that the capture watcher opens again.
#[derive(Debug, Clone)]
struct AppReopen {
    segment: u32,
    rate: u32,
    /// 1: start a new watch stream. 2: attach a new app stream.
    channels: u16,
    apps: AppSet,
}

/// The app stream part of one watcher poll (KTD12 of the system audio
/// plan). It records the permission. Returns `None` when nothing changed,
/// and `Some(reopen)` when the page must know. `reopen` is an app stream to
/// open again.
fn poll_speaker(inner: &mut Inner, permission: Permission) -> Option<Option<AppReopen>> {
    let previous = inner.permission.replace(permission);
    let active = inner.active.as_ref()?;
    let shared = active.app_shared()?;
    let reopen = speaker_reopens(previous, permission, shared.lost()).then(|| AppReopen {
        segment: active.segment,
        rate: active.rate,
        channels: active.channels,
        apps: active.apps.clone(),
    });
    if previous != Some(permission) {
        log::info!("the system audio permission is now {permission:?}");
    }
    (reopen.is_some() || previous != Some(permission)).then_some(reopen)
}

/// Where a reopened segment starts on the session timeline: the time since
/// the session's monotonic origin, and never inside the last segment.
fn reopen_offset(elapsed_ms: u64, last_end_ms: u64) -> u64 {
    elapsed_ms.max(last_end_ms)
}

/// Where the session clock stands after a wake: the wall-clock time away
/// since the last segment ended, when the monotonic clock shows less. Only
/// ever forward, and never back into the last segment, so a wall-clock step
/// cannot overlap it.
fn position_after_wake(elapsed_ms: u64, last_end_ms: u64, away_ms: u64) -> u64 {
    elapsed_ms.max(last_end_ms + away_ms)
}

/// Mark the session as restarting and hand out its budget. A restart stops
/// the capture watcher; the reopened segment starts it again when it needs
/// one (KTD3).
fn begin_restart(inner: &mut Inner, id: &str) -> (CancellationToken, SourceRestarts) {
    inner.stop_capture_watch();
    let pending = Pending::new(id);
    let cancel = pending.cancel.clone();
    inner.recovering = Some(pending);
    let restarts = match inner.clock.as_mut().filter(|c| c.note_id == id) {
        Some(clock) => std::mem::take(&mut clock.restarts),
        None => SourceRestarts::new(),
    };
    (cancel, restarts)
}

/// Whether the inputs changed in a way worth one attempt: something changed
/// and there is a default input to open.
fn device_returned(before: &Inputs, now: &Inputs) -> bool {
    now.default.is_some() && now != before
}

/// The restart budget's clock: real time, with sleeps a stop can cut short.
struct Backoff<'a>(&'a CancellationToken);

impl supervisor::Clock for Backoff<'_> {
    fn now(&self) -> Instant {
        Instant::now()
    }

    fn sleep(&self, duration: Duration) -> bool {
        sleep_unless(self.0, duration)
    }
}

/// Sleep for `duration`, or until `cancel` fires. True when it slept out.
fn sleep_unless(cancel: &CancellationToken, duration: Duration) -> bool {
    let deadline = Instant::now() + duration;
    while !cancel.is_cancelled() {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return true;
        }
        std::thread::sleep(left.min(Duration::from_millis(50)));
    }
    false
}

/// Stop a segment whose session never came to exist, discarding its audio.
fn abandon(active: ActiveSegment) {
    active.stop.cancel();
    let _ = active.outcome.recv();
    let _ = active.thread.join();
    if let Some(live) = active.live {
        live.end(LiveEnd::Discard);
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;

    use super::*;

    fn at(secs: i64) -> DateTime<FixedOffset> {
        FixedOffset::east_opt(0)
            .unwrap()
            .timestamp_opt(secs, 0)
            .unwrap()
    }

    #[test]
    fn opening_recognition_uses_initial_snapshot_before_the_row_exists() {
        let store = Arc::new(Mutex::new(Store::open_in_memory().unwrap()));
        let spec = models::recognition::resolve(&Settings::default().recognition_config()).unwrap();
        let actual = opening_recognition(&store, "new", Some(&spec))
            .unwrap()
            .unwrap();
        assert_eq!(actual, spec);
        assert!(store.lock().unwrap().session("new").unwrap().is_none());
    }

    #[test]
    fn opening_recognition_reopens_with_the_persisted_snapshot() {
        let mut store = Store::open_in_memory().unwrap();
        let settings = Settings::default();
        let spec = models::recognition::resolve(&settings.recognition_config()).unwrap();
        store
            .start_session_with_recognition(
                "saved",
                at(0),
                None,
                &recording_model(&settings),
                &CaptureChoice::default(),
                Some(&serde_json::to_value(&spec).unwrap()),
                &[],
            )
            .unwrap();
        let store = Arc::new(Mutex::new(store));
        assert_eq!(
            opening_recognition(&store, "saved", None).unwrap(),
            Some(spec)
        );
        assert!(opening_recognition(&store, "absent", None).is_err());
    }

    #[test]
    fn a_resume_in_the_same_process_measures_the_monotonic_gap() {
        // Stopped at 5 min, resumed at 7 min by the process clock; the wall
        // clock jumped (an NTP step) and is ignored.
        assert_eq!(
            resume_offset(300_000, at(1_000), at(5_000), Some(420_000)),
            420_000
        );
    }

    #[test]
    fn a_resume_after_a_restart_falls_back_to_the_wall_clock_gap() {
        assert_eq!(resume_offset(300_000, at(1_000), at(1_120), None), 420_000);
    }

    #[test]
    fn a_resume_never_overlaps_the_previous_segment() {
        assert_eq!(resume_offset(300_000, at(1_000), at(900), None), 300_000);
        assert_eq!(
            resume_offset(300_000, at(1_000), at(1_000), Some(10)),
            300_000
        );
    }

    fn inputs(default: Option<&str>, all: &[&str]) -> Inputs {
        let input = |name: &str| audio_cpal::Input {
            id: format!("id-{name}"),
            name: name.to_string(),
        };
        Inputs {
            default: default.map(input),
            all: all.iter().map(|name| input(name)).collect(),
        }
    }

    #[test]
    fn a_microphone_plugged_back_in_is_worth_an_attempt() {
        let gone = inputs(None, &[]);
        let back = inputs(Some("USB mic"), &["USB mic"]);
        assert!(device_returned(&gone, &back));
    }

    #[test]
    fn a_new_device_with_the_default_unchanged_is_still_worth_an_attempt() {
        // The default kept its name but failed; a new device may be the fix.
        let before = inputs(Some("Built-in"), &["Built-in"]);
        let after = inputs(Some("Built-in"), &["Built-in", "USB mic"]);
        assert!(device_returned(&before, &after));
    }

    #[test]
    fn no_change_or_no_default_is_no_attempt() {
        let same = inputs(Some("Built-in"), &["Built-in"]);
        assert!(!device_returned(&same, &same.clone()));
        let before = inputs(None, &["USB mic"]);
        assert!(!device_returned(&before, &inputs(None, &[])));
    }

    #[test]
    fn a_disk_floor_is_never_restarted_but_other_losses_are() {
        let floor = SegmentEnd::Storage(recorder::RecorderError::LowDisk {
            available: 1,
            floor: 2,
        });
        let loss = Loss::of(&floor).unwrap();
        assert!(!loss.restartable);
        assert_eq!(loss.reason, InterruptReason::Disk);
        let device = Loss::of(&SegmentEnd::SourceLost(audio::Error::MicStreamEnded)).unwrap();
        assert!(device.restartable);
        assert_eq!(device.reason, InterruptReason::Device);
        assert!(Loss::of(&SegmentEnd::Stopped).is_none());
    }

    #[test]
    fn a_wake_after_ten_minutes_leaves_a_ten_minute_gap() {
        // Paused at 5 min; the monotonic clock stood still through the sleep.
        assert_eq!(position_after_wake(300_000, 300_000, 600_000), 900_000);
        // A clock that did advance (Windows) is not pushed back.
        assert_eq!(position_after_wake(910_000, 300_000, 600_000), 910_000);
        // A wall clock stepped backwards cannot overlap the last segment.
        assert_eq!(position_after_wake(300_000, 300_000, 0), 300_000);
    }

    #[test]
    fn a_stop_cuts_the_backoff_short() {
        let cancel = CancellationToken::new();
        cancel.cancel();
        let started = Instant::now();
        assert!(!sleep_unless(&cancel, Duration::from_secs(4)));
        assert!(started.elapsed() < Duration::from_secs(1));
        assert!(sleep_unless(
            &CancellationToken::new(),
            Duration::from_millis(1)
        ));
    }

    #[test]
    fn a_superseding_command_fires_the_open_token_and_the_next_open_gets_a_new_one() {
        let opens = OpenCancel::default();
        let blocked = opens.next();
        opens.fire();
        assert!(blocked.is_cancelled());
        assert!(
            !opens.next().is_cancelled(),
            "a cancel reaches no later open"
        );
    }

    #[test]
    fn an_open_while_a_stop_waits_for_the_lock_is_cancelled() {
        let opens = OpenCancel::default();
        let blocked = opens.next();
        opens.stop_begins();
        assert!(blocked.is_cancelled());
        // A background open that takes `inner` before the Stop.
        assert!(opens.next().is_cancelled());
        opens.stop_has_lock();
        assert!(!opens.next().is_cancelled(), "after the Stop, opens run");
    }

    #[test]
    fn a_stop_flag_stays_while_a_second_stop_waits() {
        let opens = OpenCancel::default();
        opens.stop_begins();
        opens.stop_begins();
        opens.stop_has_lock();
        assert!(opens.next().is_cancelled());
        opens.stop_has_lock();
        assert!(!opens.next().is_cancelled());
    }

    #[test]
    fn a_cancelled_open_raises_nothing_and_a_timed_out_open_is_an_open_error() {
        let cancelled = CaptureError::Audio(audio::Error::MicStartCancelled);
        assert!(open_cancelled(&cancelled));
        let timed_out = CaptureError::Audio(audio::Error::MicStreamInitializationFailed(
            "the microphone did not start within 5s".into(),
        ));
        assert!(!open_cancelled(&timed_out));
        assert!(!open_cancelled(&CaptureError::Other("superseded".into())));
    }

    #[test]
    fn a_cancelled_reopen_pauses_the_note_and_a_failed_reopen_interrupts_it() {
        use AfterFailedReopen::*;
        assert_eq!(
            after_failed_reopen(Reopen::Continue, true),
            Paused { tray: true }
        );
        assert_eq!(
            after_failed_reopen(Reopen::Resume, true),
            Paused { tray: false }
        );
        assert_eq!(after_failed_reopen(Reopen::Continue, false), Interrupted);
        assert_eq!(after_failed_reopen(Reopen::Resume, false), Interrupted);
        assert_eq!(after_failed_reopen(Reopen::Record, true), EndRecording);
        assert_eq!(after_failed_reopen(Reopen::Record, false), EndRecording);
    }

    #[test]
    fn segment_audio_files_number_from_one() {
        assert_eq!(segment_audio_file(0), "audio/segment-01.opus");
        assert_eq!(segment_audio_file(11), "audio/segment-12.opus");
    }

    const PARAKEET: &str = "parakeet-unified-en-0.6b-q80";
    const WHISPER: &str = "whisper-large-v3-turbo-q5km";

    fn selected(model: &str, live_transcript: bool) -> Settings {
        Settings {
            asr_model: model.into(),
            live_transcript,
            ..Settings::default()
        }
    }

    /// AE5: a note that records before every download of the chosen
    /// configuration is verified uses the whole configuration in use.
    #[test]
    fn a_note_records_with_the_configuration_in_use_while_the_chosen_one_downloads() {
        use models::recognition::{ProcessingMode, SpeakerSource};
        let mut settings = selected(PARAKEET, true);
        settings.recognition_language = Some("en".into());
        settings.chosen_recognition = crate::managers::settings::RecognitionChoice {
            asr_model: "parakeet-tdt-0.6b-v3-q80".into(),
            live_transcript: false,
            speaker_source: SpeakerSource::Nemotron,
            speaker_processing_mode: ProcessingMode::AfterStop,
            recognition_language: None,
            default_speaker_count: None,
        };
        let in_use_ready =
            |spec: &models::recognition::ExecutionSpec| spec.config.asr_model == PARAKEET;
        let spec = recording_spec(
            settings.recognition_config(),
            settings.chosen_config(),
            in_use_ready,
        )
        .unwrap();
        assert_eq!(spec.config, settings.recognition_config());
        assert_eq!(spec.config.speaker_source, SpeakerSource::Nemotron);
        assert_eq!(spec.config.language.as_deref(), Some("en"));
        assert!(spec.enabled_live_transcription);
    }

    /// R3, R6: a preferred language that the model in use does not list
    /// records with automatic language on that model, not with the
    /// fallback for a configuration that does not resolve.
    #[test]
    fn a_language_the_model_in_use_does_not_list_records_with_automatic_language() {
        let mut settings = selected(PARAKEET, true);
        settings.recognition_language = Some("de".into());
        settings.chosen_recognition = settings.in_use();
        let ready = |_: &models::recognition::ExecutionSpec| true;
        let spec = recording_spec(
            settings.recognition_config(),
            settings.chosen_config(),
            ready,
        )
        .unwrap();
        assert_eq!(spec.config.asr_model, PARAKEET);
        assert_eq!(spec.config.language, None);
        assert!(spec.enabled_live_transcription);
    }

    /// AE1, KTD16: with no model on disk, recording starts with the chosen
    /// configuration and live transcript off, and processing waits.
    #[test]
    fn with_no_model_on_disk_a_note_records_with_the_chosen_configuration_and_no_live_mode() {
        use models::recognition::{ProcessingMode, SpeakerSource};
        let nothing = |_: &models::recognition::ExecutionSpec| false;
        // A new install: the chosen configuration is the configuration in
        // use, with live transcript on.
        let settings = Settings::default();
        let spec = recording_spec(
            settings.recognition_config(),
            settings.chosen_config(),
            nothing,
        )
        .unwrap();
        assert_eq!(spec.config.asr_model, models::DEFAULT_ASR_MODEL);
        assert_eq!(spec.config.processing_mode, ProcessingMode::AfterStop);
        assert!(!spec.enabled_live_transcription);
        assert!(!spec.enabled_live_speaker_analysis);
        assert!(!spec.artifacts.is_empty());

        // Another computer chose a configuration with live speaker
        // analysis: the note uses the chosen models with nothing live.
        let mut settings = selected(WHISPER, false);
        settings.chosen_recognition = crate::managers::settings::RecognitionChoice {
            asr_model: "nemotron-speech-streaming-en-0.6b-q80".into(),
            live_transcript: true,
            speaker_source: SpeakerSource::Nemotron,
            speaker_processing_mode: ProcessingMode::DuringRecording,
            recognition_language: None,
            default_speaker_count: None,
        };
        let spec = recording_spec(
            settings.recognition_config(),
            settings.chosen_config(),
            nothing,
        )
        .unwrap();
        assert_eq!(
            spec.config.asr_model,
            "nemotron-speech-streaming-en-0.6b-q80"
        );
        assert_eq!(spec.config.speaker_source, SpeakerSource::Nemotron);
        assert!(!spec.enabled_live_transcription);
        assert!(!spec.enabled_live_speaker_analysis);

        // A chosen configuration that this version does not know gives the
        // configuration in use, with nothing live.
        let spec =
            recording_spec(selected(PARAKEET, true).recognition_config(), None, nothing).unwrap();
        assert_eq!(spec.config.asr_model, PARAKEET);
        assert!(!spec.enabled_live_transcription);
    }

    /// An imported note has no recording to follow, so it has nothing live.
    #[test]
    fn an_import_gets_the_configuration_in_use_with_nothing_live() {
        use models::recognition::ProcessingMode;
        let mut settings = selected(PARAKEET, true);
        settings.recognition_language = Some("en".into());
        let recognition = import_recognition(&settings, |_| Vec::new()).unwrap();
        assert_eq!(recognition.asr_model, PARAKEET);
        let spec: models::recognition::ExecutionSpec =
            serde_json::from_value(recognition.snapshot.unwrap()).unwrap();
        assert_eq!(spec.config.asr_model, PARAKEET);
        assert_eq!(spec.config.language.as_deref(), Some("en"));
        assert_eq!(spec.config.processing_mode, ProcessingMode::AfterStop);
        assert!(!spec.enabled_live_transcription);
        assert!(!spec.enabled_live_speaker_analysis);
    }

    #[test]
    fn a_streaming_model_with_the_switch_on_records_live_mode() {
        assert_eq!(
            recording_model(&selected(PARAKEET, true)),
            RecordingModel {
                asr_model: PARAKEET.into(),
                live_transcript: true,
            }
        );
    }

    #[test]
    fn the_switch_off_or_a_model_that_does_not_stream_records_no_live_mode() {
        assert!(!recording_model(&selected(PARAKEET, false)).live_transcript);
        let whisper = recording_model(&selected(WHISPER, true));
        assert_eq!(whisper.asr_model, WHISPER);
        assert!(!whisper.live_transcript);
    }

    #[test]
    fn a_model_that_is_not_in_the_catalog_records_no_live_mode() {
        assert!(!recording_model(&selected("no-such-model", true)).live_transcript);
    }

    #[test]
    fn a_resume_keeps_the_sessions_model_when_it_is_downloaded() {
        let settings = selected(WHISPER, true);
        assert_eq!(model_at_resume(Some(PARAKEET), &settings, |_| true), None);
    }

    #[test]
    fn a_resume_records_the_selected_model_when_the_sessions_model_is_gone() {
        let settings = selected(PARAKEET, true);
        assert_eq!(
            model_at_resume(Some(WHISPER), &settings, |id| id != WHISPER),
            Some(RecordingModel {
                asr_model: PARAKEET.into(),
                live_transcript: true,
            })
        );
    }

    fn usb() -> MicrophoneChoice {
        MicrophoneChoice {
            id: "id-USB mic".into(),
            label: "USB mic".into(),
        }
    }

    fn headset() -> MicrophoneChoice {
        MicrophoneChoice {
            id: "id-Headset".into(),
            label: "Headset".into(),
        }
    }

    fn cpal_choice(choice: &MicrophoneChoice) -> MicChoice {
        MicChoice::from(choice)
    }

    fn with_microphone(microphone: Option<MicrophoneChoice>) -> Settings {
        Settings {
            microphone,
            ..Settings::default()
        }
    }

    #[test]
    fn a_note_starts_with_the_capture_choice_from_settings() {
        let choice = capture_choice_at_start(None, &with_microphone(Some(usb())));
        assert_eq!(
            choice,
            CaptureChoice {
                microphone: Some(Microphone::from(&usb())),
            }
        );
        let default = capture_choice_at_start(None, &Settings::default());
        assert_eq!(default, CaptureChoice::default());
    }

    #[test]
    fn a_microphone_chosen_before_the_row_exists_is_in_the_row() {
        // KTD2: held in the capture manager and written with the row.
        let settings = with_microphone(Some(usb()));
        let held = capture_choice_at_start(Some(Some(headset())), &settings);
        assert_eq!(held.microphone, Some(Microphone::from(&headset())));
        // "System default" held on the recording page wins over Settings.
        let default = capture_choice_at_start(Some(None), &settings);
        assert_eq!(default.microphone, None);
        // Settings does not change.
        assert_eq!(settings.microphone, Some(usb()));
    }

    #[test]
    fn a_missing_chosen_microphone_opens_the_default_with_the_fallback_flag() {
        // AE4: the note starts at once on the default.
        let mut tried = Vec::new();
        let opened = with_fallback(Some(&cpal_choice(&usb())), |target| {
            tried.push(target.cloned());
            match target {
                Some(_) => Err(audio::Error::NoInputDevice),
                None => Ok("Built-in"),
            }
        });
        assert_eq!(opened, Ok(("Built-in", true)));
        assert_eq!(tried, [Some(cpal_choice(&usb())), None]);
    }

    #[test]
    fn a_present_chosen_microphone_opens_with_no_fallback_and_no_poll_wait() {
        // After a wake or a resume, the chosen microphone opens at once when
        // it is present (KTD3).
        let opened = with_fallback(Some(&cpal_choice(&usb())), |target| match target {
            Some(c) => Ok(c.label.clone()),
            None => Ok("Built-in".to_string()),
        });
        assert_eq!(opened, Ok(("USB mic".to_string(), false)));
    }

    #[test]
    fn a_failure_other_than_a_missing_input_does_not_fall_back() {
        let mut calls = 0;
        let opened: Result<((), bool), _> = with_fallback(Some(&cpal_choice(&usb())), |_| {
            calls += 1;
            Err(audio::Error::MicStreamInitializationFailed("busy".into()))
        });
        assert!(matches!(
            opened,
            Err(audio::Error::MicStreamInitializationFailed(_))
        ));
        assert_eq!(calls, 1);
    }

    #[test]
    fn no_input_at_all_is_no_input_device() {
        let opened: Result<((), bool), _> = with_fallback(Some(&cpal_choice(&usb())), |_| {
            Err(audio::Error::NoInputDevice)
        });
        assert_eq!(opened, Err(audio::Error::NoInputDevice));
        let mut calls = 0;
        let default: Result<((), bool), _> = with_fallback(None, |_| {
            calls += 1;
            Err(audio::Error::NoInputDevice)
        });
        assert_eq!(default, Err(audio::Error::NoInputDevice));
        assert_eq!(calls, 1, "System default has nothing to fall back to");
    }

    #[test]
    fn a_chosen_microphone_lost_mid_note_falls_back_at_once() {
        // AE5: no restart backoff.
        let now = inputs(Some("Built-in"), &["Built-in"]);
        assert_eq!(
            after_loss(Some(&cpal_choice(&usb())), false, &now),
            AfterLoss::FallBackNow
        );
    }

    #[test]
    fn a_stream_error_with_the_chosen_microphone_present_restarts_on_it() {
        let now = inputs(Some("Built-in"), &["Built-in", "USB mic"]);
        assert_eq!(
            after_loss(Some(&cpal_choice(&usb())), false, &now),
            AfterLoss::Restart
        );
    }

    #[test]
    fn a_lost_fallback_input_uses_the_restart_budget() {
        // A default that keeps failing must not reopen in a loop.
        let now = inputs(Some("Built-in"), &["Built-in"]);
        assert_eq!(
            after_loss(Some(&cpal_choice(&usb())), true, &now),
            AfterLoss::Restart
        );
    }

    #[test]
    fn a_loss_with_no_input_left_takes_todays_path() {
        // The restart budget runs out, and the note is Interrupted(device).
        let none = inputs(None, &[]);
        assert_eq!(
            after_loss(Some(&cpal_choice(&usb())), false, &none),
            AfterLoss::Restart
        );
        assert_eq!(after_loss(None, false, &none), AfterLoss::Restart);
        let default = inputs(Some("Built-in"), &["Built-in"]);
        assert_eq!(after_loss(None, false, &default), AfterLoss::Restart);
    }

    #[test]
    fn the_chosen_microphone_is_found_by_id_then_by_name() {
        let now = inputs(Some("Built-in"), &["Built-in", "USB mic"]);
        assert!(chosen_present(Some(&cpal_choice(&usb())), &now));
        let renamed_id = MicChoice {
            id: "other-uid".into(),
            label: "USB mic".into(),
        };
        assert!(chosen_present(Some(&renamed_id), &now));
        assert!(!chosen_present(Some(&cpal_choice(&headset())), &now));
        assert!(!chosen_present(None, &now));
    }

    #[test]
    fn the_move_back_needs_two_polls_in_a_row() {
        let mut move_back = MoveBack::default();
        assert!(!move_back.poll(true), "one poll is not enough");
        assert!(!move_back.poll(false));
        assert!(!move_back.poll(true));
        assert!(move_back.poll(true), "two polls in a row move back");
        // After a move, the count starts again.
        assert!(!move_back.poll(true));
    }

    fn active(id: &str, fallback: bool) -> ActiveSegment {
        let (_tx, outcome) = std_mpsc::channel();
        ActiveSegment {
            note_id: id.into(),
            segment: 0,
            stop: CancellationToken::new(),
            outcome,
            thread: std::thread::spawn(|| {}),
            live: None,
            input: "Built-in".into(),
            fallback,
            opened_at_switch: false,
            channels: 1,
            rate: 48_000,
            apps: AppSet::default(),
            speaker: None,
            watch: None,
        }
    }

    fn ids(apps: &[&str]) -> Vec<String> {
        apps.iter().map(|id| id.to_string()).collect()
    }

    /// A mono segment that records `apps`, with its watch stream.
    fn watching(id: &str, apps: &[&str]) -> ActiveSegment {
        ActiveSegment {
            apps: AppSet::new(ids(apps)),
            watch: Some(AppWatch {
                cancel: CancellationToken::new(),
                shared: Arc::default(),
            }),
            ..active(id, false)
        }
    }

    /// A stereo segment that records `apps`, and the receiving end of its
    /// speaker commands.
    fn stereo(
        id: &str,
        apps: &[&str],
    ) -> (
        ActiveSegment,
        tokio::sync::mpsc::UnboundedReceiver<SpeakerCommand>,
    ) {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let segment = ActiveSegment {
            channels: 2,
            apps: AppSet::new(ids(apps)),
            speaker: Some(SpeakerLink {
                commands: tx,
                shared: Arc::default(),
            }),
            ..active(id, false)
        };
        (segment, rx)
    }

    fn zoom() -> ListedApp {
        ListedApp {
            id: "us.zoom.xos".into(),
            name: "zoom.us".into(),
            path: "/Applications/zoom.us.app".into(),
        }
    }

    fn discord() -> ListedApp {
        ListedApp {
            id: "com.hnc.Discord".into(),
            name: "Discord".into(),
            path: "/Applications/Discord.app".into(),
        }
    }

    fn with_apps(apps: Vec<ListedApp>) -> Settings {
        Settings {
            apps,
            ..Settings::default()
        }
    }

    /// Start the note `id` in `store` with the app set that a new note
    /// takes from `settings` (R21).
    fn start_note(store: &mut Store, id: &str, settings: &Settings) {
        let model = recording_model(&Settings::default());
        store
            .start_session(id, at(0), None, &model, &CaptureChoice::default())
            .unwrap();
        store
            .set_note_apps(id, &apps_at_start(settings, true))
            .unwrap();
    }

    /// A frame of app audio: `len` samples at `level`.
    fn app_frame(level: f32, len: usize) -> Result<audio::CaptureFrame, audio::Error> {
        Ok(audio::CaptureFrame {
            raw_mic: Arc::from(Vec::new()),
            raw_speaker: Arc::from(vec![level; len]),
            aec_mic: None,
        })
    }

    /// An app stream that sends `frames` and then stays open with no
    /// frames, as the stream of an app that does not play.
    fn app_stream(frames: Vec<Result<audio::CaptureFrame, audio::Error>>) -> CaptureStream {
        use futures_util::StreamExt as _;
        CaptureStream::new(
            futures_util::stream::iter(frames).chain(futures_util::stream::pending()),
        )
    }

    /// The level of each frame that `stream` has ready now.
    fn levels(mut stream: CaptureStream) -> Vec<f32> {
        use futures_util::{FutureExt as _, StreamExt as _};
        let mut levels = Vec::new();
        while let Some(Some(Ok(frame))) = stream.next().now_or_never() {
            levels.push(frame.raw_speaker[0]);
        }
        levels
    }

    fn block_on<F: std::future::Future>(future: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(future)
    }

    #[test]
    fn a_note_with_an_empty_app_set_records_mono_and_opens_no_app_stream() {
        // AE6: the note is as today, and the page shows no message.
        let apps = apps_at_start(&Settings::default(), true);
        assert!(apps.is_empty());
        let channels = segment_channels(false, false);
        assert_eq!(channels, 1);
        assert_eq!(
            app_stream_at_open(channels, !apps.is_empty(), false),
            AppStreamAtOpen::Nothing
        );
        let inner = Inner {
            active: Some(active("s1", false)),
            permission: Some(Permission::Denied),
            ..Inner::default()
        };
        assert_eq!(inner.snapshot().app_audio, None);
        assert_eq!(watch_step(&inner, "s1"), WatchStep::End);
    }

    #[test]
    fn a_note_with_apps_opens_a_mono_segment_with_a_watch_stream() {
        let apps = apps_at_start(&with_apps(vec![zoom()]), true);
        assert_eq!(app_ids(&apps), ["us.zoom.xos"]);
        let channels = segment_channels(false, false);
        assert_eq!(channels, 1);
        assert_eq!(
            app_stream_at_open(channels, !apps.is_empty(), false),
            AppStreamAtOpen::Watch
        );
    }

    #[test]
    fn a_frame_below_the_level_changes_nothing_and_the_first_frame_above_it_is_heard() {
        // R12: an open stream of an idle app sends silence or a very low
        // level.
        let cancel = CancellationToken::new();
        let mut stream = app_stream(vec![
            app_frame(0.0, 960),
            app_frame(FIRST_SOUND_PEAK / 2.0, 960),
            app_frame(0.2, 960),
            app_frame(0.3, 960),
        ]);
        assert!(matches!(
            block_on(first_sound(&mut stream, &cancel)),
            FirstSound::Heard
        ));
        // The stream keeps the frames after the first sound for the stereo
        // segment.
        assert_eq!(levels(stream), [0.3]);
        // Frames at the level or below it, then the end of the stream: no
        // change to two channels.
        let mut quiet = CaptureStream::new(futures_util::stream::iter(vec![
            app_frame(0.0, 960),
            app_frame(FIRST_SOUND_PEAK, 960),
        ]));
        assert!(matches!(
            block_on(first_sound(&mut quiet, &cancel)),
            FirstSound::Ended(audio::Error::SpeakerStreamEnded)
        ));
        // An app that does not play sends no frames: the cancel at the close
        // of the segment ends the read.
        let mut idle = app_stream(Vec::new());
        cancel.cancel();
        assert!(matches!(
            block_on(first_sound(&mut idle, &cancel)),
            FirstSound::Cancelled
        ));
    }

    #[test]
    fn the_first_app_sound_opens_a_stereo_segment_with_the_watch_stream_attached() {
        // R12, KTD6.
        let channels = segment_channels(false, true);
        assert_eq!(channels, 2);
        let early = EarlySpeaker {
            rate: 48_000,
            apps: AppSet::new(ids(&["us.zoom.xos"])),
            stream: app_stream(vec![app_frame(0.4, 960)]),
        };
        let stream = early_speaker_at(Some(early), 48_000);
        assert_eq!(
            app_stream_at_open(channels, true, stream.is_some()),
            AppStreamAtOpen::AttachEarly
        );
        let (segment, mut commands) = stereo("s1", &["us.zoom.xos"]);
        segment
            .speaker
            .as_ref()
            .unwrap()
            .attach(stream.unwrap(), false);
        let Ok(SpeakerCommand::Attach(attached)) = commands.try_recv() else {
            panic!("no stream attached");
        };
        // The attached stream is the watch stream: it sends the frame after
        // the first sound.
        assert_eq!(levels(attached), [0.4]);
    }

    #[test]
    fn a_watch_stream_at_another_rate_is_dropped_and_the_segment_stays_stereo() {
        let early = |rate| {
            Some(EarlySpeaker {
                rate,
                apps: AppSet::default(),
                stream: app_stream(Vec::new()),
            })
        };
        assert!(early_speaker_at(early(48_000), 48_000).is_some());
        // The new microphone runs at another rate: the stereo segment opens
        // a new app stream at its rate.
        assert!(early_speaker_at(early(44_100), 48_000).is_none());
        assert_eq!(
            app_stream_at_open(2, true, false),
            AppStreamAtOpen::OpenLater
        );
        assert!(early_speaker_at(None, 48_000).is_none());
    }

    #[test]
    fn an_app_that_quits_and_starts_again_after_the_switch_makes_no_new_segment() {
        // R7: while the app does not run, the attached stream sends no
        // frames and does not end. Nothing opens again, and the page shows
        // no message.
        let (segment, _commands) = stereo("s1", &["us.zoom.xos"]);
        segment
            .speaker
            .as_ref()
            .unwrap()
            .attach(app_stream(vec![app_frame(0.4, 960)]), false);
        let inner = Inner {
            active: Some(segment),
            permission: Some(Permission::Allowed),
            ..Inner::default()
        };
        assert_eq!(watch_step(&inner, "s1"), WatchStep::End);
        assert_eq!(inner.snapshot().app_audio, Some(AppAudioState::Recording));
        // No change of the set splits a stereo segment.
        for (was_empty, empty) in [(false, false), (false, true), (true, false), (true, true)] {
            assert!(matches!(
                apps_change(Some(2), was_empty, empty),
                AppsChange::Nothing | AppsChange::Attach
            ));
        }
    }

    #[test]
    fn discord_checked_during_a_stereo_segment_reaches_the_stream_and_not_settings() {
        // AE3.
        let mut store = Store::open_in_memory().unwrap();
        let settings = with_apps(vec![zoom()]);
        start_note(&mut store, "s1", &settings);
        let (segment, _commands) = stereo("s1", &["us.zoom.xos"]);
        // The app stream reads this set.
        let stream_set = segment.apps.clone();
        let mut inner = Inner {
            active: Some(segment),
            ..Inner::default()
        };
        let both = [recorded(&zoom()), recorded(&discord())];
        let (change, added) = apply_note_apps(&mut inner, &store, "s1", &both).unwrap();
        assert_eq!(change, AppsChange::Nothing, "no new segment");
        assert!(added);
        assert_eq!(stream_set.get(), ["us.zoom.xos", "com.hnc.Discord"]);
        assert_eq!(store.note_apps("s1").unwrap(), both);
        // The next note takes the Settings list, which has no Discord.
        assert_eq!(apps_at_start(&settings, true), [recorded(&zoom())]);
    }

    #[test]
    fn unchecking_the_last_app_before_the_switch_closes_the_watch_stream() {
        let mut store = Store::open_in_memory().unwrap();
        start_note(&mut store, "s1", &with_apps(vec![zoom()]));
        let segment = watching("s1", &["us.zoom.xos"]);
        let cancel = segment.watch.as_ref().unwrap().cancel.clone();
        let mut inner = Inner {
            active: Some(segment),
            permission: Some(Permission::NotAsked),
            ..Inner::default()
        };
        let (change, added) = apply_note_apps(&mut inner, &store, "s1", &[]).unwrap();
        assert_eq!(change, AppsChange::StopWatch);
        assert!(!added);
        assert!(cancel.is_cancelled(), "the watch stream closes");
        let active = inner.active.as_ref().unwrap();
        assert!(active.watch.is_none());
        assert_eq!(active.channels, 1, "the note stays one channel");
        assert!(store.note_apps("s1").unwrap().is_empty());
        // No message for an empty set (R16).
        assert_eq!(inner.snapshot().app_audio, None);
        // Checked again: the watch stream opens again.
        let (change, added) =
            apply_note_apps(&mut inner, &store, "s1", &[recorded(&zoom())]).unwrap();
        assert_eq!(change, AppsChange::Watch);
        assert!(added);
    }

    #[test]
    fn a_change_while_nothing_records_changes_only_the_store() {
        // Interrupted, restart backoff or a pause: the next segment reads
        // the stored set.
        let mut store = Store::open_in_memory().unwrap();
        start_note(&mut store, "s1", &with_apps(vec![zoom()]));
        let mut inner = Inner {
            recovering: Some(Pending::new("s1")),
            ..Inner::default()
        };
        let (change, _) =
            apply_note_apps(&mut inner, &store, "s1", &[recorded(&discord())]).unwrap();
        assert_eq!(change, AppsChange::Nothing);
        assert_eq!(stored_apps(&store, "s1", true), [recorded(&discord())]);
    }

    #[test]
    fn a_resume_of_a_two_channel_note_opens_stereo_with_its_stored_set() {
        // R21: not the Settings list of now.
        let mut store = Store::open_in_memory().unwrap();
        start_note(&mut store, "s1", &with_apps(vec![zoom()]));
        store.mark_stereo_from("s1", 1).unwrap();
        let settings = with_apps(vec![discord()]);
        let apps = stored_apps(&store, "s1", true);
        assert_eq!(apps, [recorded(&zoom())]);
        assert_ne!(apps, apps_at_start(&settings, true));
        let channels = segment_channels(store.stereo_from("s1").unwrap().is_some(), false);
        assert_eq!(channels, 2);
        assert_eq!(
            app_stream_at_open(channels, !apps.is_empty(), false),
            AppStreamAtOpen::OpenLater
        );
    }

    #[test]
    fn a_settings_change_during_a_recording_leaves_the_note_set() {
        // R11.
        let mut store = Store::open_in_memory().unwrap();
        let mut settings = with_apps(vec![zoom()]);
        start_note(&mut store, "s1", &settings);
        settings.remove_app(&zoom().id);
        settings.add_app(discord()).unwrap();
        assert_eq!(stored_apps(&store, "s1", true), [recorded(&zoom())]);
    }

    #[test]
    fn no_app_set_is_recorded_where_app_audio_is_not_supported() {
        // R17: Windows before build 20348.
        assert!(apps_at_start(&with_apps(vec![zoom()]), false).is_empty());
        let mut store = Store::open_in_memory().unwrap();
        start_note(&mut store, "s1", &with_apps(vec![zoom()]));
        let apps = stored_apps(&store, "s1", false);
        assert!(apps.is_empty());
        assert_eq!(
            app_stream_at_open(1, !apps.is_empty(), false),
            AppStreamAtOpen::Nothing
        );
    }

    #[test]
    fn not_allowed_shows_at_once_and_failed_only_after_the_reopen_fails() {
        // R16.
        let segment = watching("s1", &["us.zoom.xos"]);
        let shared = Arc::clone(&segment.watch.as_ref().unwrap().shared);
        let mut inner = Inner {
            active: Some(segment),
            ..Inner::default()
        };
        // The permission check of the watch stream: a problem shows at once.
        inner.permission = Some(Permission::Denied);
        assert_eq!(inner.snapshot().app_audio, Some(AppAudioState::NotAllowed));
        inner.permission = Some(Permission::NotAsked);
        assert_eq!(inner.snapshot().app_audio, Some(AppAudioState::NotAllowed));
        inner.permission = Some(Permission::Allowed);
        shared.opened(false);
        assert_eq!(inner.snapshot().app_audio, Some(AppAudioState::Recording));
        // The stream ends: no message while the capture watcher opens it
        // again.
        shared.lose();
        assert_eq!(inner.snapshot().app_audio, Some(AppAudioState::Recording));
        assert_eq!(
            watch_step(&inner, "s1"),
            WatchStep::Watch {
                move_back: false,
                speaker: true
            }
        );
        let reopen = poll_speaker(&mut inner, Permission::Allowed)
            .flatten()
            .expect("a reopen");
        assert_eq!((reopen.segment, reopen.channels), (0, 1));
        // The reopen fails: now the page shows the failure.
        shared.fail();
        assert_eq!(inner.snapshot().app_audio, Some(AppAudioState::Failed));
        // A later reopen opens the stream: the failure clears at its first
        // frame.
        shared.opened(true);
        assert_eq!(inner.snapshot().app_audio, Some(AppAudioState::Failed));
        shared.frame();
        assert_eq!(inner.snapshot().app_audio, Some(AppAudioState::Recording));
        assert_eq!(watch_step(&inner, "s1"), WatchStep::End);
    }

    #[test]
    fn a_reopened_stream_that_ends_before_a_frame_failed() {
        // R16: the backends open with no tap or client and end the stream
        // when none starts. A reopen that ends that way is a failure.
        let shared = SpeakerShared::default();
        let state = |s: &SpeakerShared| (s.lost(), s.failed());
        shared.opened(false);
        shared.lose();
        assert_eq!(
            state(&shared),
            (true, false),
            "a first loss is not a failure"
        );
        shared.opened(true);
        shared.lose();
        assert_eq!(
            state(&shared),
            (true, true),
            "the reopen ended before a frame"
        );
        shared.opened(true);
        assert!(shared.failed(), "the failure stays until a frame");
        shared.frame();
        assert_eq!(state(&shared), (false, false));
        shared.lose();
        assert_eq!(
            state(&shared),
            (true, false),
            "a reopen that sent a frame and then ended is a new loss"
        );
    }

    #[test]
    fn a_stereo_app_stream_that_does_not_open_fails_only_at_the_reopen() {
        // R16: the first open goes to the capture watcher; its reopen shows
        // the failure.
        let (segment, _commands) = stereo("s1", &["us.zoom.xos"]);
        let mut inner = Inner {
            active: Some(segment),
            permission: Some(Permission::Allowed),
            ..Inner::default()
        };
        attach_opened(
            &mut inner,
            Err(audio::Error::SpeakerStreamSetupFailed),
            false,
        );
        assert_eq!(inner.snapshot().app_audio, Some(AppAudioState::Recording));
        assert!(matches!(
            watch_step(&inner, "s1"),
            WatchStep::Watch { speaker: true, .. }
        ));
        attach_opened(
            &mut inner,
            Err(audio::Error::SpeakerStreamSetupFailed),
            true,
        );
        assert_eq!(inner.snapshot().app_audio, Some(AppAudioState::Failed));
        // A reopen that opens clears the failure only at its first frame.
        attach_opened(&mut inner, Ok(app_stream(Vec::new())), true);
        assert_eq!(inner.snapshot().app_audio, Some(AppAudioState::Failed));
        let shared = &inner
            .active
            .as_ref()
            .unwrap()
            .speaker
            .as_ref()
            .unwrap()
            .shared;
        shared.frame();
        assert_eq!(inner.snapshot().app_audio, Some(AppAudioState::Recording));
    }

    /// Read the attached stream to its end, as the segment thread does, and
    /// return the generation that its loss report carries.
    fn end_attached(
        link: &SpeakerLink,
        commands: &mut tokio::sync::mpsc::UnboundedReceiver<SpeakerCommand>,
    ) -> u64 {
        use futures_util::StreamExt as _;
        let Ok(SpeakerCommand::Attach(stream)) = commands.try_recv() else {
            panic!("no stream attached");
        };
        block_on(stream.collect::<Vec<_>>());
        link.shared.ended.load(Ordering::Relaxed)
    }

    fn ending() -> CaptureStream {
        CaptureStream::new(futures_util::stream::empty())
    }

    #[test]
    fn a_loss_report_of_an_older_app_stream_does_not_mark_the_stream_now() {
        let (segment, mut commands) = stereo("s1", &["us.zoom.xos"]);
        segment.speaker.as_ref().unwrap().attach(ending(), false);
        let inner = Inner {
            active: Some(segment),
            permission: Some(Permission::Allowed),
            ..Inner::default()
        };
        let link = inner.active.as_ref().unwrap().speaker.as_ref().unwrap();
        let old = end_attached(link, &mut commands);
        // A note menu change attaches a new stream before the report of the
        // old one arrives.
        link.attach(ending(), false);
        assert!(!lose_if_current(&inner, "s1", 0, old));
        assert_eq!(inner.snapshot().app_audio, Some(AppAudioState::Recording));
        assert_eq!(watch_step(&inner, "s1"), WatchStep::End);
        // The report of the stream now marks it as lost.
        let link = inner.active.as_ref().unwrap().speaker.as_ref().unwrap();
        let new = end_attached(link, &mut commands);
        assert!(lose_if_current(&inner, "s1", 0, new));
        assert!(matches!(
            watch_step(&inner, "s1"),
            WatchStep::Watch { speaker: true, .. }
        ));
        // A report of another segment changes nothing.
        assert!(!lose_if_current(&inner, "s1", 1, new + 1));
        assert!(loss_is_current(3, 3) && !loss_is_current(2, 3));
    }

    #[test]
    fn a_pending_permission_that_becomes_allowed_reopens_the_app_stream() {
        // A tap made before the grant records silence.
        assert!(!speaker_reopens(None, Permission::NotAsked, false));
        assert!(!speaker_reopens(
            Some(Permission::NotAsked),
            Permission::NotAsked,
            false
        ));
        assert!(speaker_reopens(
            Some(Permission::NotAsked),
            Permission::Allowed,
            false
        ));
        assert!(speaker_reopens(
            Some(Permission::Denied),
            Permission::Allowed,
            false
        ));
        assert!(!speaker_reopens(
            Some(Permission::Allowed),
            Permission::Allowed,
            false
        ));
        // A lost app stream opens again at each poll.
        assert!(speaker_reopens(
            Some(Permission::Allowed),
            Permission::Allowed,
            true
        ));
    }

    #[test]
    fn the_watcher_polls_the_permission_until_it_is_allowed_and_then_reopens() {
        let mut inner = Inner::default();
        let (mut segment, _commands) = stereo("s1", &["us.zoom.xos"]);
        segment.segment = 3;
        segment
            .speaker
            .as_ref()
            .unwrap()
            .attach(app_stream(Vec::new()), false);
        inner.active = Some(segment);
        inner.permission = Some(Permission::NotAsked);
        assert_eq!(
            watch_step(&inner, "s1"),
            WatchStep::Watch {
                move_back: false,
                speaker: true
            }
        );
        // The prompt still waits: nothing changes.
        assert!(poll_speaker(&mut inner, Permission::NotAsked).is_none());
        // The user allows it: the app stream of segment 3 opens again.
        let reopen = poll_speaker(&mut inner, Permission::Allowed)
            .flatten()
            .expect("a reopen");
        assert_eq!(
            (reopen.segment, reopen.rate, reopen.channels),
            (3, 48_000, 2)
        );
        assert_eq!(reopen.apps.get(), ["us.zoom.xos"]);
        attach_opened(&mut inner, Ok(app_stream(Vec::new())), true);
        assert_eq!(watch_step(&inner, "s1"), WatchStep::End);
    }

    #[test]
    fn the_watcher_follows_a_lost_app_stream_and_not_an_empty_set() {
        let mut inner = Inner::default();
        let (segment, _commands) = stereo("s1", &["us.zoom.xos"]);
        segment.speaker.as_ref().unwrap().shared.lose();
        inner.active = Some(segment);
        inner.permission = Some(Permission::Allowed);
        assert_eq!(
            watch_step(&inner, "s1"),
            WatchStep::Watch {
                move_back: false,
                speaker: true
            }
        );
        let reopen = poll_speaker(&mut inner, Permission::Allowed).flatten();
        assert!(reopen.is_some_and(|r| r.segment == 0 && r.channels == 2));
        // An empty set: the right channel holds silence and nothing is
        // watched.
        let (empty, _commands) = stereo("s1", &[]);
        inner.active = Some(empty);
        inner.permission = Some(Permission::Denied);
        assert_eq!(watch_step(&inner, "s1"), WatchStep::End);
    }

    #[test]
    fn supersede_resets_the_app_audio_checks() {
        let mut inner = Inner {
            permission: Some(Permission::Denied),
            ..Inner::default()
        };
        inner.supersede();
        assert_eq!(inner.permission, None);
    }

    /// The app sound lost at the change to two channels (KTD6, U8 step 6),
    /// in ms. The watch stream hears the first sound, the app plays on for
    /// the `switch_ms` that the switch takes, and a stereo segment of the
    /// recorder attaches the watch stream. Each app frame has its own
    /// level, so the right channel shows which frames from the first sound
    /// on the stereo segment holds.
    async fn lost_at_the_switch(switch_ms: u32) -> u32 {
        const RATE: u32 = 48_000;
        const FRAME: usize = (RATE / FRAMES_PER_SECOND) as usize;
        let level = |n: u32| 0.1 + n as f32 * 0.001;
        let during = switch_ms / (1000 / FRAMES_PER_SECOND);
        let mut frames = vec![app_frame(0.0, FRAME), app_frame(0.0, FRAME)];
        frames.extend((0..=during).map(|n| app_frame(level(n), FRAME)));
        let mut stream = app_stream(frames);
        let cancel = CancellationToken::new();
        assert!(matches!(
            first_sound(&mut stream, &cancel).await,
            FirstSound::Heard
        ));
        let dir = tempfile::tempdir().unwrap();
        let writer = ChunkedWriter::create(SegmentArgs {
            dir: dir.path().to_path_buf(),
            segment: 1,
            capture_started_at: 0,
            offset_ms: 0,
            sample_rate: RATE,
            channels: 2,
            floor_bytes: 0,
        })
        .unwrap();
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let link = SpeakerLink {
            commands: tx,
            shared: Arc::default(),
        };
        link.attach(stream, false);
        // One second of microphone in the stereo segment.
        let mic = CaptureStream::new(futures_util::stream::iter((0..50).map(|_| {
            Ok(audio::CaptureFrame {
                raw_mic: Arc::from(vec![0.0; FRAME]),
                raw_speaker: Arc::from(Vec::new()),
                aec_mic: None,
            })
        })));
        let mut right: Vec<f32> = Vec::new();
        recorder::run_joined_segment(
            SegmentInput {
                mic,
                speaker: Some(rx),
            },
            writer,
            CancellationToken::new(),
            |_| {},
            |frame: Frame<'_>| right.extend_from_slice(frame.speaker.unwrap_or_default()),
            |_| {},
        )
        .await;
        let kept = (0..=during).filter(|&n| right.contains(&level(n))).count() as u32;
        (during + 1 - kept) * (1000 / FRAMES_PER_SECOND)
    }

    #[tokio::test]
    async fn the_app_sound_lost_at_the_switch_stays_within_half_a_second() {
        // R12, KTD6. The joiner keeps the last 60 ms of the app sound that
        // waited during the switch. The loss is the frame of the first
        // sound plus the switch time above 60 ms, so it stays within half a
        // second while the switch takes 540 ms or less.
        assert_eq!(lost_at_the_switch(0).await, 20);
        assert_eq!(lost_at_the_switch(100).await, 60);
        assert_eq!(lost_at_the_switch(540).await, 500);
    }

    #[test]
    fn a_first_app_sound_at_minute_20_gives_a_mono_then_a_stereo_segment_with_a_short_gap() {
        // KTD6: the mono segment closes at the switch, and the stereo one
        // opens where the clock stands a few milliseconds later.
        let mut timeline = Timeline::new();
        timeline.open(0, at(0)).unwrap();
        timeline
            .set_open_channels(segment_channels(false, false))
            .unwrap();
        let first = close_timeline(&mut timeline, 1_200_000, at(1_200), "a".into(), true);
        assert!(matches!(first, Ok(Closed::Kept(ref s)) if s.channels == 1));
        let offset = reopen_offset(1_200_004, 1_200_000);
        timeline.open(offset, at(1_200)).unwrap();
        timeline
            .set_open_channels(segment_channels(false, true))
            .unwrap();
        let second = close_timeline(&mut timeline, 2_400_000, at(2_400), "b".into(), false);
        assert!(matches!(second, Ok(Closed::Kept(ref s)) if s.channels == 2));
        let segments = timeline.segments().to_vec();
        assert!(Timeline::from_segments(segments).is_ok(), "no overlap");
        assert!(timeline.gaps().iter().all(|&(_, gap)| gap < 50));
        // A clock that reads less than the last end never overlaps it.
        assert_eq!(reopen_offset(1_199_990, 1_200_000), 1_200_000);
    }

    #[test]
    fn a_stop_within_a_second_of_the_first_app_sound_keeps_the_stereo_segment() {
        let mut timeline = Timeline::new();
        timeline.open(60_000, at(60)).unwrap();
        timeline.set_open_channels(2).unwrap();
        // The segment opened at a switch, so its close keeps it.
        let closed = close_timeline(&mut timeline, 60_700, at(60), "a".into(), true).unwrap();
        assert!(matches!(closed, Closed::Kept(ref s) if s.channels == 2 && s.duration_ms == 700));
    }

    #[test]
    fn a_change_reopens_only_while_the_note_records() {
        let mut inner = Inner::default();
        // Interrupted: nothing records.
        assert!(!change_reopens(&inner, "s1"));
        inner.active = Some(active("s1", false));
        assert!(change_reopens(&inner, "s1"));
        assert!(!change_reopens(&inner, "s2"), "another note records");
        // Restart backoff: the next segment reads the stored choice.
        inner.active = None;
        inner.recovering = Some(Pending::new("s1"));
        assert!(!change_reopens(&inner, "s1"));
    }

    #[test]
    fn stop_sleep_supersede_and_restart_cancel_the_capture_watch() {
        let mut inner = Inner::default();
        let watch = Pending::new("s1");
        let cancel = watch.cancel.clone();
        inner.capture_watch = Some(watch);
        // Stop and a new session supersede.
        inner.supersede();
        assert!(cancel.is_cancelled());
        assert!(inner.capture_watch.is_none());

        let watch = Pending::new("s1");
        let cancel = watch.cancel.clone();
        inner.capture_watch = Some(watch);
        inner.stop_capture_watch();
        assert!(cancel.is_cancelled(), "sleep stops the watch");

        let watch = Pending::new("s1");
        let cancel = watch.cancel.clone();
        inner.capture_watch = Some(watch);
        let _ = begin_restart(&mut inner, "s1");
        assert!(cancel.is_cancelled(), "a restart stops the watch");
    }

    #[test]
    fn the_capture_watch_waits_in_a_restart_and_ends_without_a_fallback() {
        let mut inner = Inner::default();
        assert_eq!(watch_step(&inner, "s1"), WatchStep::End);
        inner.active = Some(active("s1", false));
        assert_eq!(watch_step(&inner, "s1"), WatchStep::End);
        inner.active = Some(active("s1", true));
        assert_eq!(
            watch_step(&inner, "s1"),
            WatchStep::Watch {
                move_back: true,
                speaker: false
            }
        );
        assert_eq!(watch_step(&inner, "s2"), WatchStep::End);
        inner.recovering = Some(Pending::new("s1"));
        assert_eq!(watch_step(&inner, "s1"), WatchStep::Wait);
    }

    #[test]
    fn the_next_watch_stops_on_cancel_and_clears_the_watch_at_the_end() {
        let mut inner = Inner {
            active: Some(active("s1", true)),
            ..Default::default()
        };
        let watch = Pending::new("s1");
        let cancel = watch.cancel.clone();
        inner.capture_watch = Some(watch);
        assert_eq!(
            next_watch(&mut inner, "s1", &cancel),
            NextWatch::Watch {
                move_back: true,
                speaker: false
            }
        );
        inner.recovering = Some(Pending::new("s1"));
        assert_eq!(next_watch(&mut inner, "s1", &cancel), NextWatch::Wait);
        inner.recovering = None;
        // Nothing to watch: the watcher clears its own record.
        inner.active = Some(active("s1", false));
        assert_eq!(next_watch(&mut inner, "s1", &cancel), NextWatch::Stop);
        assert!(inner.capture_watch.is_none());
        // A cancelled watcher changes nothing.
        let watch = Pending::new("s1");
        let cancel = watch.cancel.clone();
        inner.capture_watch = Some(watch);
        cancel.cancel();
        assert_eq!(next_watch(&mut inner, "s1", &cancel), NextWatch::Stop);
        assert!(inner.capture_watch.is_some());
    }

    #[test]
    fn a_segment_at_a_switch_keeps_its_short_audio() {
        // A change followed by Stop within 1 s keeps the short segment.
        let mut timeline = Timeline::new();
        timeline.open(0, at(0)).unwrap();
        let closed = close_timeline(&mut timeline, 400, at(0), "a".into(), true).unwrap();
        assert!(matches!(closed, Closed::Kept(_)));
        // A short segment with no switch is dropped, as today (R35).
        timeline.open(5_000, at(5)).unwrap();
        let closed = close_timeline(&mut timeline, 5_400, at(5), "b".into(), false).unwrap();
        assert_eq!(closed, Closed::Discarded);
    }

    #[test]
    fn a_resume_takes_the_choice_that_the_store_holds() {
        // A user resume and a crash resume both read the store (KTD2).
        let mut store = Store::open_in_memory().unwrap();
        let stored = CaptureChoice {
            microphone: Some(Microphone::from(&usb())),
        };
        let model = recording_model(&Settings::default());
        store
            .start_session("s1", at(0), None, &model, &stored)
            .unwrap();
        assert_eq!(stored_capture(&store, "s1"), stored);
        // A note with no stored choice records from the system default.
        store.create_session("s2", at(0), None).unwrap();
        assert_eq!(stored_capture(&store, "s2"), CaptureChoice::default());
    }

    #[test]
    fn a_note_from_an_older_build_resumes_on_the_system_default() {
        let mut store = Store::open_in_memory().unwrap();
        store.create_session("s1", at(0), None).unwrap();
        assert_eq!(mic_of(&store.capture_choice("s1").unwrap()), None);
    }

    #[test]
    fn a_microphone_choice_converts_both_ways() {
        let stored = Microphone::from(&usb());
        assert_eq!(MicrophoneChoice::from(&stored), usb());
        assert_eq!(
            mic_of(&CaptureChoice {
                microphone: Some(stored),
            }),
            Some(MicChoice {
                id: "id-USB mic".into(),
                label: "USB mic".into(),
            })
        );
    }

    #[test]
    fn a_blank_microphone_choice_is_refused() {
        assert!(check_microphone(None).is_ok());
        assert!(check_microphone(Some(&usb())).is_ok());
        let blank = MicrophoneChoice {
            id: " ".into(),
            label: "USB mic".into(),
        };
        assert!(check_microphone(Some(&blank)).is_err());
    }

    #[test]
    fn a_resume_records_the_selected_model_when_the_session_has_none() {
        let settings = selected(WHISPER, true);
        assert_eq!(
            model_at_resume(None, &settings, |_| true),
            Some(RecordingModel {
                asr_model: WHISPER.into(),
                live_transcript: false,
            })
        );
    }

    /// The recognition that a note gets now, with every model on disk.
    fn recognition() -> NoteRecognition {
        note_recognition(&Settings::default(), None, None, |_| Vec::new()).unwrap()
    }

    /// A note that capture started at `at(0)`, with `notes`.
    fn recording_note(store: &mut Store, id: &str, notes: &str) {
        let r = recognition();
        store
            .start_session_with_recognition(
                id,
                at(0),
                r.speaker_count,
                &r.model,
                &CaptureChoice::default(),
                Some(&r.snapshot),
                &[],
            )
            .unwrap();
        store.set_notes(id, notes).unwrap();
    }

    fn one_segment(at_secs: i64) -> session_core::Segment {
        session_core::Segment {
            index: 0,
            offset_ms: 0,
            duration_ms: 60_000,
            wall_start: at(at_secs),
            wall_end: at(at_secs + 60),
            audio_file: "audio/segment-01.opus".into(),
            channels: 1,
            ends_in_pause: false,
            cut_before_ms: 0,
            cut_after_ms: 0,
        }
    }

    #[test]
    fn a_stop_that_kept_a_segment_queues_the_note() {
        let mut store = Store::open_in_memory().unwrap();
        recording_note(&mut store, "s", "");
        store.put_segment("s", &one_segment(1)).unwrap();
        let outcome = stop_note(&mut store, "s", at(70)).unwrap();
        assert_eq!(
            outcome,
            StopOutcome::Recorded {
                note_id: "s".into()
            }
        );
        assert_eq!(store.session("s").unwrap().unwrap().state.name(), "queued");
    }

    // Covers AE6 (R19).
    #[test]
    fn a_stop_with_no_segment_and_notes_text_keeps_a_note_with_no_audio() {
        let mut store = Store::open_in_memory().unwrap();
        recording_note(&mut store, "s", "Agenda\n");
        let outcome = stop_note(&mut store, "s", at(1)).unwrap();
        assert_eq!(
            outcome,
            StopOutcome::NotesOnly {
                note_id: "s".into()
            }
        );
        let record = store.session("s").unwrap().unwrap();
        assert_eq!(record.state, SessionState::Saved);
        assert!(store.segments("s").unwrap().is_empty());
        assert_eq!(store.notes("s").unwrap(), "Agenda\n");
    }

    // Covers R19: the note started with the recording and has no text. It
    // is a note with no audio, and the check of empty notes (U6) owns its
    // removal.
    #[test]
    fn a_stop_with_no_segment_and_no_text_returns_an_empty_note() {
        let mut store = Store::open_in_memory().unwrap();
        recording_note(&mut store, "s", " \n");
        let outcome = stop_note(&mut store, "s", at(1)).unwrap();
        assert_eq!(
            outcome,
            StopOutcome::EmptyNote {
                note_id: "s".into()
            }
        );
        assert_eq!(
            store.session("s").unwrap().unwrap().state,
            SessionState::Saved
        );
    }

    // Covers AE14 (R19): a note that existed before the recording stays,
    // also with no notes text.
    #[test]
    fn a_stop_with_no_segment_keeps_a_note_that_existed_before_the_recording() {
        let mut store = Store::open_in_memory().unwrap();
        store
            .create_notes_only("n", at(0), Some("/notes/n"))
            .unwrap();
        store
            .set_title("n", "Planning", session_core::TitleSource::User)
            .unwrap();
        record_in_store(
            &mut store,
            "n",
            &Claims::default(),
            &recognition(),
            &CaptureChoice::default(),
            &[],
        )
        .unwrap();
        assert_eq!(
            store.session("n").unwrap().unwrap().state,
            SessionState::Capturing
        );

        let outcome = stop_note(&mut store, "n", at(90_000)).unwrap();
        assert_eq!(
            outcome,
            StopOutcome::NotesOnly {
                note_id: "n".into()
            }
        );
        let record = store.session("n").unwrap().unwrap();
        assert_eq!(record.state, SessionState::Saved);
        assert_eq!(record.home_path.as_deref(), Some("/notes/n"));
        assert_eq!(record.title.map(|t| t.text).as_deref(), Some("Planning"));
    }

    // Covers R11, R16, R17 (KTD2) and R21 of the app audio plan: Record takes
    // the note to Capturing with the recognition and the copy of the app
    // list that a new note gets, and the note keeps the time it opened.
    #[test]
    fn record_into_a_notes_only_note_captures_with_the_recognition_of_a_new_note() {
        let mut store = Store::open_in_memory().unwrap();
        store
            .create_notes_only("n", at(0), Some("/notes/n"))
            .unwrap();
        let r = recognition();
        let capture = CaptureChoice {
            microphone: Some(Microphone::from(&usb())),
        };
        let apps = apps_at_start(&with_apps(vec![zoom()]), true);
        record_in_store(&mut store, "n", &Claims::default(), &r, &capture, &apps).unwrap();

        let record = store.session("n").unwrap().unwrap();
        assert_eq!(record.state, SessionState::Capturing);
        assert_eq!(
            record.asr_model.as_deref(),
            Some(r.model.asr_model.as_str())
        );
        assert_eq!(
            store.recognition_snapshot("n").unwrap(),
            Some(r.snapshot.clone())
        );
        assert_eq!(store.capture_choice("n").unwrap(), capture);
        assert_eq!(store.note_apps("n").unwrap(), [recorded(&zoom())]);
        store.put_segment("n", &one_segment(3_600)).unwrap();
        let record = store.session("n").unwrap().unwrap();
        assert_eq!(record.start(&store.segments("n").unwrap()), at(0));
    }

    // Covers C5: a delete removes the folders without the store lock, so a
    // Record that started then would lose its audio.
    #[test]
    fn record_is_refused_while_a_delete_of_the_note_runs() {
        let mut store = Store::open_in_memory().unwrap();
        store
            .create_notes_only("n", at(0), Some("/notes/n"))
            .unwrap();
        let claims = Claims::default();
        let delete = claims.delete("n").unwrap();
        let e = record_in_store(
            &mut store,
            "n",
            &claims,
            &recognition(),
            &CaptureChoice::default(),
            &[],
        )
        .unwrap_err();
        assert_eq!(e.to_string(), NOTE_DELETING);
        assert_eq!(
            store.session("n").unwrap().unwrap().state,
            SessionState::Saved
        );
        drop(delete);
        record_in_store(
            &mut store,
            "n",
            &claims,
            &recognition(),
            &CaptureChoice::default(),
            &[],
        )
        .unwrap();
        assert_eq!(
            store.session("n").unwrap().unwrap().state,
            SessionState::Capturing
        );
    }

    #[test]
    fn resume_is_refused_while_a_delete_of_the_note_runs() {
        let mut store = Store::open_in_memory().unwrap();
        recording_note(&mut store, "s", "");
        store.put_segment("s", &one_segment(1)).unwrap();
        stop_note(&mut store, "s", at(70)).unwrap();
        store.dequeue("run", at(71)).unwrap();
        store.apply("s", &Event::Saved).unwrap();
        let claims = Claims::default();
        let delete = claims.delete("s").unwrap();
        let e = resume_in_store(&mut store, "s", &claims, true, true).unwrap_err();
        assert_eq!(e.to_string(), NOTE_DELETING);
        assert_eq!(
            store.session("s").unwrap().unwrap().state,
            SessionState::Saved
        );
        drop(delete);
        let state = resume_in_store(&mut store, "s", &claims, true, true).unwrap();
        assert_eq!(state, SessionState::Capturing);
    }

    // The delete holds its claim while it removes the folders. A Record in
    // that time is refused, and the delete completes.
    #[test]
    fn a_record_during_the_removal_of_the_folders_is_refused_and_the_delete_completes() {
        let dir = tempfile::tempdir().unwrap();
        let working = dir.path().join("n");
        std::fs::create_dir_all(&working).unwrap();
        let store = Mutex::new(Store::open_in_memory().unwrap());
        store
            .lock()
            .unwrap()
            .create_notes_only("n", at(0), None)
            .unwrap();
        let claims = Claims::default();
        session_core::jobs::delete_session(&store, "n", &working, &claims, |path: &Path| {
            let refused = record_in_store(
                &mut store.lock().unwrap(),
                "n",
                &claims,
                &recognition(),
                &CaptureChoice::default(),
                &[],
            );
            assert_eq!(refused.unwrap_err().to_string(), NOTE_DELETING);
            std::fs::remove_dir_all(path).map_err(|e| e.to_string())
        })
        .unwrap();
        assert!(store.lock().unwrap().session("n").unwrap().is_none());
    }

    #[test]
    fn record_is_refused_for_a_note_with_audio() {
        let mut store = Store::open_in_memory().unwrap();
        recording_note(&mut store, "s", "");
        store.put_segment("s", &one_segment(1)).unwrap();
        stop_note(&mut store, "s", at(70)).unwrap();
        let e = record_in_store(
            &mut store,
            "s",
            &Claims::default(),
            &recognition(),
            &CaptureChoice::default(),
            &[],
        )
        .unwrap_err();
        assert!(e.to_string().contains("Resume"), "{e}");
        assert_eq!(store.session("s").unwrap().unwrap().state.name(), "queued");
    }

    // Covers R1, KTD2: a note that opens with no recording is a saved row
    // with no segments, its home folder is written in the background, and
    // no capture runs.
    #[test]
    fn a_note_that_opens_with_no_recording_gets_a_saved_row_and_a_home_folder() {
        let dest = tempfile::tempdir().unwrap();
        let store: pipeline::SharedStore = Arc::new(Mutex::new(Store::open_in_memory().unwrap()));
        let target = dest.path().to_path_buf();
        let homes = pipeline::early_home::EarlyHomes::new(
            Arc::clone(&store),
            "run-1",
            Box::new(move || Some(target.clone())),
            Box::new(|_| {}),
        );

        open_notes_only(&store, Some(&homes), "n", at(0), None).unwrap();
        homes.wait("n");

        let s = store.lock().unwrap();
        let record = s.session("n").unwrap().unwrap();
        assert_eq!(record.state, SessionState::Saved);
        assert_eq!(record.started_at, Some(at(0)));
        assert!(s.segments("n").unwrap().is_empty());
        assert!(s.sessions_in("capturing").unwrap().is_empty());
        let home = PathBuf::from(record.home_path.unwrap());
        assert!(home.join("session.md").is_file());
        assert!(home.join("notes.md").is_file());
    }

    // Covers F1, R4 (U7 of the note types plan): a note that opens with a
    // type has the type in its row, and its home folder is in the type
    // folder from the first write.
    #[test]
    fn a_note_that_opens_with_a_type_gets_its_home_folder_in_the_type_folder() {
        let dest = tempfile::tempdir().unwrap();
        let store: pipeline::SharedStore = Arc::new(Mutex::new(Store::open_in_memory().unwrap()));
        let target = dest.path().to_path_buf();
        let homes = pipeline::early_home::EarlyHomes::new(
            Arc::clone(&store),
            "run-1",
            Box::new(move || Some(target.clone())),
            Box::new(|_| {}),
        );

        open_notes_only(&store, Some(&homes), "n", at(0), Some("Pathfinder")).unwrap();
        homes.wait("n");

        let record = store.lock().unwrap().session("n").unwrap().unwrap();
        assert_eq!(record.note_type.as_deref(), Some("Pathfinder"));
        let home = PathBuf::from(record.home_path.unwrap());
        assert_eq!(
            home.parent(),
            Some(dest.path().join("Pathfinder").as_path())
        );
        assert!(home.join("session.md").is_file());
    }

    // U7 of the note types plan: a recording start puts the type in the
    // row in the lock that begins the early write.
    #[test]
    fn a_recording_start_puts_the_type_in_the_row_with_the_early_write() {
        let mut store = Store::open_in_memory().unwrap();
        store.create_session("s", at(0), None).unwrap();

        begin_home(&store, "s", Some("Pathfinder")).unwrap();

        let record = store.session("s").unwrap().unwrap();
        assert_eq!(record.note_type.as_deref(), Some("Pathfinder"));
        assert_eq!(
            pipeline::early_home::state(&store, "s").unwrap(),
            Some(pipeline::early_home::EarlyState::Begun)
        );
    }

    #[test]
    fn a_new_start_lists_the_open_notes_with_no_segment() {
        let mut store = Store::open_in_memory().unwrap();
        store.create_session("empty", at(0), None).unwrap();
        store.create_session("kept", at(0), None).unwrap();
        store.put_segment("kept", &one_segment(1)).unwrap();
        assert_eq!(
            open_with_no_segments(&store, &[]),
            vec!["empty".to_string()]
        );
    }

    /// A note that records segment 0 of `id`, with its clock.
    fn recording_inner(id: &str) -> Inner {
        Inner {
            active: Some(active(id, false)),
            clock: Some(Clock::new(id, Timeline::new(), Instant::now())),
            ..Inner::default()
        }
    }

    /// A note `id` that is paused: no segment records, and the clock stays.
    fn paused_inner(id: &str) -> Inner {
        Inner {
            clock: Some(Clock::new(id, Timeline::new(), Instant::now())),
            paused: Some(id.into()),
            ..Inner::default()
        }
    }

    /// A note's meter after 20 minutes of recording with no speech.
    fn metered_inner() -> Inner {
        let inner = paused_inner("s");
        inner.guard.add(20 * 60_000, false);
        inner
    }

    // Covers R4, AE7 (KTD6 of the forgotten-recording plan).
    #[test]
    fn continue_starts_the_silence_check_again_and_keeps_the_recording_time() {
        let mut inner = metered_inner();
        meter_at_reopen(&mut inner, Reopen::Continue);
        assert_eq!(inner.guard.silence_ms(), 0);
        assert_eq!(inner.guard.run_ms(), 20 * 60_000);
    }

    // Covers R3 (KTD6 of the forgotten-recording plan).
    #[test]
    fn resume_and_record_start_both_counters_at_zero() {
        for reopen in [Reopen::Resume, Reopen::Record] {
            let mut inner = metered_inner();
            // The thread of a closed segment can still hold the old meter.
            let old = Arc::clone(&inner.guard);
            meter_at_reopen(&mut inner, reopen);
            assert_eq!(inner.guard.silence_ms(), 0, "{reopen:?}");
            assert_eq!(inner.guard.run_ms(), 0, "{reopen:?}");
            old.add(1_000, false);
            assert_eq!(inner.guard.run_ms(), 0, "{reopen:?}");
        }
        let mut inner = metered_inner();
        meter_at_start(&mut inner);
        assert_eq!(inner.guard.run_ms(), 0);
        assert_eq!(inner.guard.silence_ms(), 0);
    }

    // Covers R1, R2 (KTD1 of the forgotten-recording plan): the detector of
    // capture finds no speech in noise, at the device rate.
    #[test]
    fn the_capture_detector_finds_no_speech_in_noise() {
        let mut detector = earshot_detector(44_100);
        let mut state: u32 = 7;
        let noise: Vec<f32> = (0..44_100 * 5)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                (state as f32 / u32::MAX as f32 * 2.0 - 1.0) * 0.017
            })
            .collect();
        let (mut frames, mut voiced) = (0, 0);
        for part in noise.chunks(882) {
            detector.push(part, &mut |v| {
                frames += 1;
                voiced += u32::from(v);
            });
        }
        // 5 s at 16 kHz is 312 frames of 256 samples, less the resampler
        // block that is not full.
        assert!(frames >= 300, "{frames}");
        assert_eq!(voiced, 0);
    }

    // Covers R1, R5 (KTD2).
    #[test]
    fn only_a_recording_note_pauses() {
        assert_eq!(
            pause_step(&recording_inner("s")),
            PauseStep::Close("s".into())
        );
        assert_eq!(pause_step(&paused_inner("s")), PauseStep::Nothing);
        // Interrupted: the clock stays, and nothing records.
        let interrupted = Inner {
            clock: Some(Clock::new("s", Timeline::new(), Instant::now())),
            ..Inner::default()
        };
        assert_eq!(pause_step(&interrupted), PauseStep::Nothing);
        // Stopped, or no note.
        assert_eq!(pause_step(&Inner::default()), PauseStep::Nothing);
        // A restart reopens a lost microphone.
        let mut restarting = recording_inner("s");
        restarting.active = None;
        restarting.recovering = Some(Pending::new("s"));
        assert_eq!(pause_step(&restarting), PauseStep::Nothing);
    }

    // Covers R1, KTD8.
    #[test]
    fn only_a_paused_note_continues() {
        assert_eq!(
            continue_step(&paused_inner("s")),
            ContinueStep::Open("s".into())
        );
        assert_eq!(continue_step(&recording_inner("s")), ContinueStep::Nothing);
        assert_eq!(continue_step(&Inner::default()), ContinueStep::Nothing);
    }

    // Covers R11 (KTD3).
    #[test]
    fn a_paused_note_is_an_open_note() {
        assert!(recording_inner("s").note_open());
        assert!(paused_inner("s").note_open());
        let restarting = Inner {
            recovering: Some(Pending::new("s")),
            ..Inner::default()
        };
        assert!(restarting.note_open());
        assert!(!Inner::default().note_open());
    }

    // Covers R11 (KTD3): Resume or Record of another note is refused while
    // a note is paused, as while a note records.
    #[test]
    fn a_capture_of_another_note_is_refused_while_a_note_is_paused() {
        let recording = may_capture(&recording_inner("s")).unwrap_err();
        let paused = may_capture(&paused_inner("s")).unwrap_err();
        assert!(matches!(recording, CaptureError::AlreadyCapturing));
        assert!(matches!(paused, CaptureError::AlreadyCapturing));
        assert!(may_capture(&Inner::default()).is_ok());
    }

    // Covers R4: Stop of a paused note ends that note, and the note is
    // no longer paused.
    #[test]
    fn a_stop_with_no_segment_open_ends_the_paused_note() {
        let mut inner = paused_inner("s");
        assert_eq!(stopped_without_segment(&mut inner, None), Some("s".into()));
        assert!(inner.paused.is_none());
        let mut restarting = Inner::default();
        assert_eq!(
            stopped_without_segment(&mut restarting, Some("r".into())),
            Some("r".into())
        );
        assert_eq!(stopped_without_segment(&mut Inner::default(), None), None);
    }

    // Covers R4, AE2 (KTD4): a Stop of a paused note applies UserStop from
    // Capturing. The pause flag stays until a later Resume.
    #[test]
    fn a_stop_of_a_paused_note_queues_it_and_keeps_the_pause_flag() {
        let mut store = Store::open_in_memory().unwrap();
        recording_note(&mut store, "s", "");
        store.put_segment("s", &one_segment(1)).unwrap();
        assert!(store.mark_pause("s").unwrap());
        let outcome = stop_note(&mut store, "s", at(900)).unwrap();
        assert_eq!(
            outcome,
            StopOutcome::Recorded {
                note_id: "s".into()
            }
        );
        assert_eq!(store.session("s").unwrap().unwrap().state.name(), "queued");
        assert!(store.segments("s").unwrap()[0].ends_in_pause);
    }

    // Covers R2 (KTD9).
    #[test]
    fn a_background_reopen_is_refused_while_a_note_is_paused() {
        assert!(!may_reopen(&paused_inner("s")));
        assert!(may_reopen(&recording_inner("s")));
        assert!(may_reopen(&Inner::default()));
    }

    // Covers AE1, R7: a note that recorded 50 min and paused 15 min
    // continues 15 min after the end of its last segment.
    #[test]
    fn a_continue_after_a_pause_of_15_minutes_leaves_a_15_minute_gap() {
        let last_end = 50 * 60_000;
        let elapsed = 65 * 60_000;
        assert_eq!(
            resume_offset(last_end, at(3_000), at(3_900), Some(elapsed)),
            elapsed
        );
    }

    // Covers R8 (KTD1): a paused note records for every reader of the
    // status, and it is paused.
    #[test]
    fn the_status_of_a_paused_note_is_recording_and_paused() {
        let paused = paused_inner("s").snapshot();
        assert!(paused.recording);
        assert!(paused.paused);
        assert!(!paused.reconnecting);
        assert!(paused.input.is_none());
        let recording = recording_inner("s").snapshot();
        assert!(recording.recording);
        assert!(!recording.paused);
    }

    // Covers R8: the recorded time is the sum of the kept segments.
    #[test]
    fn the_recorded_time_is_the_sum_of_the_kept_segments() {
        let first = one_segment(1);
        let second = session_core::Segment {
            index: 1,
            offset_ms: 900_000,
            duration_ms: 30_000,
            ..one_segment(901)
        };
        assert_eq!(recorded_ms(&[first, second]), 90_000);
        assert_eq!(recorded_ms(&[]), 0);
    }

    // U3 of the capture recovery plan: a failed close or store write never
    // strands audio or a Capturing note.

    fn shared(store: Store) -> pipeline::SharedStore {
        Arc::new(Mutex::new(store))
    }

    /// Write `ms` of audio as the closed chunks of segment `index` in
    /// `session_dir`, from `offset_ms` on the note's timeline.
    fn write_chunks(session_dir: &Path, index: u32, offset_ms: u64, ms: u64) {
        let rate = 16_000;
        let mut writer = recorder::ChunkedWriter::with_probe(
            recorder::SegmentArgs {
                dir: session_dir.join(RECOVERY_DIR),
                segment: index,
                capture_started_at: 1_800_000_000_000,
                offset_ms,
                sample_rate: rate,
                channels: 1,
                floor_bytes: 0,
            },
            Box::new(|_| Some(u64::MAX)),
        )
        .unwrap();
        let samples = vec![0.1_f32; (u64::from(rate) * ms / 1000) as usize];
        for block in samples.chunks(rate as usize / 50) {
            writer.write(block).unwrap();
        }
        writer.finish().unwrap();
    }

    /// The segment indexes that have chunk files in `session_dir`.
    fn chunk_segments(session_dir: &Path) -> Vec<u32> {
        let mut segments: Vec<u32> = recorder::list_chunks(&session_dir.join(RECOVERY_DIR))
            .unwrap()
            .iter()
            .map(|c| c.segment)
            .collect();
        segments.dedup();
        segments
    }

    /// Set the mode of every file in the `audio-recovery/` folder of
    /// `session_dir`: 0o000 makes a chunk unreadable.
    #[cfg(unix)]
    fn chunk_mode(session_dir: &Path, mode: u32) {
        use std::os::unix::fs::PermissionsExt;
        for entry in std::fs::read_dir(session_dir.join(RECOVERY_DIR)).unwrap() {
            let path = entry.unwrap().path();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
        }
    }

    /// Make every chunk of `session_dir` unreadable. Returns false, with
    /// the chunks readable again, when the process ignores permissions
    /// (root): the caller cannot test then.
    #[cfg(unix)]
    fn lock_chunks(session_dir: &Path) -> bool {
        chunk_mode(session_dir, 0o000);
        let readable = std::fs::read_dir(session_dir.join(RECOVERY_DIR))
            .unwrap()
            .any(|entry| std::fs::read(entry.unwrap().path()).is_ok());
        if readable {
            chunk_mode(session_dir, 0o644);
        }
        !readable
    }

    /// A note `id` that records segment `index` with the clock `timeline`,
    /// whose open segment is `index`.
    fn recording_segment(id: &str, timeline: Timeline, index: u32) -> Inner {
        Inner {
            active: Some(ActiveSegment {
                segment: index,
                ..active(id, false)
            }),
            clock: Some(Clock::new(id, timeline, Instant::now())),
            ..Inner::default()
        }
    }

    /// A timeline whose segment 0 is open from 0.
    fn open_timeline() -> Timeline {
        let mut timeline = Timeline::new();
        timeline.open(0, at(0)).unwrap();
        timeline
    }

    fn state_of(store: &pipeline::SharedStore, id: &str) -> SessionState {
        store.lock().unwrap().session(id).unwrap().unwrap().state
    }

    fn segment_rows(store: &pipeline::SharedStore, id: &str) -> Vec<u32> {
        store
            .lock()
            .unwrap()
            .segments(id)
            .unwrap()
            .iter()
            .map(|s| s.index)
            .collect()
    }

    // Covers C8.
    #[test]
    fn a_failed_segment_write_at_stop_is_rebuilt_from_its_chunks() {
        let root = tempfile::tempdir().unwrap();
        let mut store = Store::open_in_memory().unwrap();
        recording_note(&mut store, "s", "");
        let store = shared(store);
        let dir = root.path().join("s");
        write_chunks(&dir, 0, 0, 3_000);
        let mut inner = recording_segment("s", open_timeline(), 0);
        faults::set(&faults::WRITE);

        let id = stop_target(&store, root.path(), &mut inner, None).unwrap();
        let outcome = settle_stop(&store, &dir, &id, at(70)).unwrap();

        assert_eq!(
            outcome,
            StopOutcome::Recorded {
                note_id: "s".into()
            }
        );
        assert_eq!(segment_rows(&store, "s"), vec![0]);
        assert_eq!(chunk_segments(&dir), vec![0]);
    }

    // Covers C58.
    #[cfg(unix)]
    #[test]
    fn a_close_error_at_stop_interrupts_the_note_and_a_second_stop_settles_it() {
        let root = tempfile::tempdir().unwrap();
        let mut store = Store::open_in_memory().unwrap();
        recording_note(&mut store, "s", "");
        let store = shared(store);
        let dir = root.path().join("s");
        write_chunks(&dir, 0, 0, 3_000);
        // The write fails, and the rebuild cannot read the chunk.
        if !lock_chunks(&dir) {
            return;
        }
        let mut inner = recording_segment("s", open_timeline(), 0);
        faults::set(&faults::WRITE);

        let id = stop_target(&store, root.path(), &mut inner, None).unwrap();
        assert_eq!(id, "s");
        assert!(settle_stop(&store, &dir, &id, at(70)).is_err());
        assert!(matches!(
            state_of(&store, "s"),
            SessionState::Interrupted {
                reason: InterruptReason::Disk,
                ..
            }
        ));
        assert_eq!(chunk_segments(&dir), vec![0]);

        // The next Stop finds the note, although nothing in `Inner` holds
        // it, and settles it.
        chunk_mode(&dir, 0o644);
        let mut empty = Inner::default();
        let id = stop_target(&store, root.path(), &mut empty, None).unwrap();
        assert_eq!(id, "s");
        let outcome = settle_stop(&store, &dir, &id, at(80)).unwrap();
        assert_eq!(
            outcome,
            StopOutcome::Recorded {
                note_id: "s".into()
            }
        );
        assert_eq!(segment_rows(&store, "s"), vec![0]);
    }

    fn silence_reason() -> AutoStop {
        AutoStop {
            silence_check_minutes: Some(30),
            time_limit_hours: None,
        }
    }

    // Covers R17, R8, AE8 (KTD7, KTD9 of the forgotten-recording plan): a
    // countdown that ended in the sleep stops the note from
    // Interrupted(sleep), with its reason, and nothing opens the microphone.
    #[test]
    fn an_automatic_stop_after_sleep_queues_the_note_with_its_reason() {
        let root = tempfile::tempdir().unwrap();
        let mut store = Store::open_in_memory().unwrap();
        recording_note(&mut store, "s", "");
        let store = shared(store);
        let dir = root.path().join("s");
        write_chunks(&dir, 0, 0, 3_000);
        // The sleep closed the segment, so `Inner` holds no segment.
        store
            .lock()
            .unwrap()
            .apply(
                "s",
                &Event::CaptureLost {
                    reason: InterruptReason::Sleep,
                    at: at(30),
                },
            )
            .unwrap();
        let mut inner = Inner::default();

        assert!(begin_stop(&store, &inner, "s", Some(&silence_reason())).unwrap());
        let id = stop_target(&store, root.path(), &mut inner, None).unwrap();
        assert_eq!(id, "s");
        let outcome = settle_stop(&store, &dir, &id, at(70)).unwrap();

        assert_eq!(
            outcome,
            StopOutcome::Recorded {
                note_id: "s".into()
            }
        );
        assert!(matches!(state_of(&store, "s"), SessionState::Queued { .. }));
        assert_eq!(
            store.lock().unwrap().auto_stop("s").unwrap(),
            Some(silence_reason())
        );
        assert!(inner.active.is_none());
    }

    // Covers KTD7: the automatic stop of a note that is no longer open
    // stops nothing and writes no reason, also when a new note records.
    #[test]
    fn an_automatic_stop_of_a_note_that_is_not_open_does_nothing() {
        let mut store = Store::open_in_memory().unwrap();
        recording_note(&mut store, "s", "");
        store.put_segment("s", &one_segment(1)).unwrap();
        stop_note(&mut store, "s", at(20)).unwrap();
        recording_note(&mut store, "b", "");
        let store = shared(store);
        let inner = recording_segment("b", open_timeline(), 0);

        assert!(!begin_stop(&store, &inner, "s", Some(&silence_reason())).unwrap());
        assert_eq!(store.lock().unwrap().auto_stop("s").unwrap(), None);
        assert_eq!(store.lock().unwrap().auto_stop("b").unwrap(), None);
        // The note that records stops when its own stop is due.
        assert!(begin_stop(&store, &inner, "b", Some(&silence_reason())).unwrap());
    }

    // Covers R7 (KTD7): the Stop answer of a prompt of the note "s" stops
    // nothing when "s" stopped and the note "b" records. The Stop answer
    // of the note that records is a user Stop: it writes no reason.
    #[test]
    fn the_stop_answer_of_a_prompt_stops_only_the_note_of_the_prompt() {
        let mut store = Store::open_in_memory().unwrap();
        recording_note(&mut store, "s", "");
        store.put_segment("s", &one_segment(1)).unwrap();
        stop_note(&mut store, "s", at(20)).unwrap();
        recording_note(&mut store, "b", "");
        store.set_auto_stop("b", Some(&silence_reason())).unwrap();
        let store = shared(store);
        let inner = recording_segment("b", open_timeline(), 0);

        assert!(!begin_stop(&store, &inner, "s", None).unwrap());
        assert!(begin_stop(&store, &inner, "b", None).unwrap());
        assert_eq!(store.lock().unwrap().auto_stop("b").unwrap(), None);
    }

    // Covers KTD14: a new recording stores the snapshot and removes the
    // stop reason of an earlier recording; a Resume of an interrupted note
    // keeps its snapshot.
    #[test]
    fn a_new_recording_stores_its_snapshot_and_removes_the_old_stop_reason() {
        let mut store = Store::open_in_memory().unwrap();
        recording_note(&mut store, "s", "");
        let defaults = Settings::default().recording_guards();
        begin_recording(&store, "s", Some(&defaults)).unwrap();
        assert_eq!(stored_guards(&store, "s"), Some(defaults));

        store.set_auto_stop("s", Some(&silence_reason())).unwrap();
        let mut changed = defaults;
        changed.silence_check_minutes = None;
        begin_recording(&store, "s", None).unwrap();
        assert_eq!(stored_guards(&store, "s"), Some(defaults));
        assert_eq!(store.auto_stop("s").unwrap(), None);

        begin_recording(&store, "s", Some(&changed)).unwrap();
        assert_eq!(stored_guards(&store, "s"), Some(changed));
    }

    // Covers KTD14: a note with no snapshot gets no checks.
    #[test]
    fn a_note_with_no_snapshot_has_no_checks() {
        let mut store = Store::open_in_memory().unwrap();
        recording_note(&mut store, "s", "");
        assert_eq!(stored_guards(&store, "s"), None);
        store.set_recording_guards("s", Some("not json")).unwrap();
        assert_eq!(stored_guards(&store, "s"), None);
    }

    // Covers C8: a Start in the same run does not delete the chunks.
    #[cfg(unix)]
    #[test]
    fn a_start_keeps_a_note_whose_chunks_could_not_be_registered() {
        let root = tempfile::tempdir().unwrap();
        let mut store = Store::open_in_memory().unwrap();
        recording_note(&mut store, "s", "");
        let store = shared(store);
        let dir = root.path().join("s");
        // The close of segment 0 failed: its chunks have no row, and they
        // cannot be read now.
        write_chunks(&dir, 0, 0, 3_000);
        if !lock_chunks(&dir) {
            return;
        }

        let held = hold_unregistered(&store, root.path());
        assert_eq!(held.ids, vec!["s".to_string()]);
        assert!(open_with_no_segments(&store.lock().unwrap(), &held.ids).is_empty());
        let r = recognition();
        let stopped = store
            .lock()
            .unwrap()
            .start_session_with_recognition(
                "new",
                at(100),
                r.speaker_count,
                &r.model,
                &CaptureChoice::default(),
                Some(&r.snapshot),
                &held.ids,
            )
            .unwrap();

        assert!(stopped.is_empty());
        assert!(matches!(
            state_of(&store, "s"),
            SessionState::Interrupted {
                reason: InterruptReason::Disk,
                ..
            }
        ));
        chunk_mode(&dir, 0o644);
        assert_eq!(chunk_segments(&dir), vec![0]);
    }

    // Covers C9.
    #[test]
    fn a_pause_with_a_failed_segment_write_keeps_the_audio_for_the_stop() {
        let root = tempfile::tempdir().unwrap();
        let mut store = Store::open_in_memory().unwrap();
        recording_note(&mut store, "s", "");
        let store = shared(store);
        let dir = root.path().join("s");
        write_chunks(&dir, 0, 0, 3_000);
        let mut inner = recording_segment("s", open_timeline(), 0);
        let closing = inner.active.take().unwrap();
        faults::set(&faults::WRITE);

        let kept = close_segment_in(&store, root.path(), &mut inner, closing, false).unwrap();
        assert!(kept);
        inner.paused = Some("s".into());
        let id = stop_target(&store, root.path(), &mut inner, None).unwrap();
        let outcome = settle_stop(&store, &dir, &id, at(70)).unwrap();

        assert_eq!(
            outcome,
            StopOutcome::Recorded {
                note_id: "s".into()
            }
        );
        assert_eq!(segment_rows(&store, "s"), vec![0]);
    }

    // Covers C9 (3c): the rebuild registers the segment.
    #[test]
    fn a_failed_segment_end_rebuilds_the_timeline_and_the_next_segment_takes_a_new_index() {
        let root = tempfile::tempdir().unwrap();
        let mut store = Store::open_in_memory().unwrap();
        recording_note(&mut store, "s", "");
        let store = shared(store);
        let dir = root.path().join("s");
        write_chunks(&dir, 0, 0, 3_000);
        let mut inner = recording_segment("s", open_timeline(), 0);
        let closing = inner.active.take().unwrap();
        faults::set(&faults::END);

        let kept = close_segment_in(&store, root.path(), &mut inner, closing, false).unwrap();

        assert!(kept);
        let clock = inner.clock.as_mut().unwrap();
        assert!(clock.timeline.open_segment().is_none());
        assert_eq!(clock.timeline.open(10_000, at(10)).unwrap(), 1);
        // A Continue shorter than a second is dropped with its own chunks
        // only.
        write_chunks(&dir, 1, 10_000, 400);
        let short = ActiveSegment {
            segment: 1,
            ..active("s", false)
        };
        let kept = close_segment_in(&store, root.path(), &mut inner, short, false).unwrap();
        assert!(!kept);
        assert_eq!(chunk_segments(&dir), vec![0]);
        assert_eq!(segment_rows(&store, "s"), vec![0]);
    }

    // Covers C9 (3c): the rebuild also fails.
    #[cfg(unix)]
    #[test]
    fn a_failed_segment_end_that_cannot_be_rebuilt_retires_its_index() {
        let root = tempfile::tempdir().unwrap();
        let mut store = Store::open_in_memory().unwrap();
        recording_note(&mut store, "s", "");
        let store = shared(store);
        let dir = root.path().join("s");
        write_chunks(&dir, 0, 0, 3_000);
        if !lock_chunks(&dir) {
            return;
        }
        let mut inner = recording_segment("s", open_timeline(), 0);
        let closing = inner.active.take().unwrap();
        faults::set(&faults::END);

        assert!(close_segment_in(&store, root.path(), &mut inner, closing, false).is_err());

        let clock = inner.clock.as_mut().unwrap();
        assert!(clock.timeline.open_segment().is_none());
        assert_eq!(clock.timeline.open(10_000, at(10)).unwrap(), 1);
        write_chunks(&dir, 1, 10_000, 400);
        let short = ActiveSegment {
            segment: 1,
            ..active("s", false)
        };
        let kept = close_segment_in(&store, root.path(), &mut inner, short, false).unwrap();
        assert!(!kept);
        chunk_mode(&dir, 0o644);
        assert_eq!(chunk_segments(&dir), vec![0]);
    }

    #[test]
    fn a_stop_registers_a_closed_chunk_that_has_no_row() {
        let root = tempfile::tempdir().unwrap();
        let mut store = Store::open_in_memory().unwrap();
        recording_note(&mut store, "s", "");
        let dir = root.path().join("s");
        write_chunks(&dir, 0, 0, 3_000);
        store
            .put_segment(
                "s",
                &session_core::Segment {
                    duration_ms: 3_000,
                    wall_end: at(3),
                    ..one_segment(0)
                },
            )
            .unwrap();
        write_chunks(&dir, 1, 10_000, 3_000);
        let store = shared(store);

        let outcome = settle_stop(&store, &dir, "s", at(70)).unwrap();

        assert_eq!(
            outcome,
            StopOutcome::Recorded {
                note_id: "s".into()
            }
        );
        assert!(matches!(state_of(&store, "s"), SessionState::Queued { .. }));
        assert_eq!(segment_rows(&store, "s"), vec![0, 1]);
    }

    #[test]
    fn a_short_segment_that_closed_at_an_input_switch_is_rebuilt_when_its_write_fails() {
        let root = tempfile::tempdir().unwrap();
        let mut store = Store::open_in_memory().unwrap();
        recording_note(&mut store, "s", "");
        let store = shared(store);
        let dir = root.path().join("s");
        write_chunks(&dir, 0, 0, 400);
        let mut inner = recording_segment("s", open_timeline(), 0);
        let closing = inner.active.take().unwrap();
        faults::set(&faults::WRITE);

        let kept = close_segment_in(&store, root.path(), &mut inner, closing, true).unwrap();

        assert!(kept);
        assert_eq!(segment_rows(&store, "s"), vec![0]);
        assert_eq!(chunk_segments(&dir), vec![0]);
    }

    #[test]
    fn a_failed_stereo_mark_is_set_again_by_the_rebuild() {
        let root = tempfile::tempdir().unwrap();
        let mut store = Store::open_in_memory().unwrap();
        recording_note(&mut store, "s", "");
        let store = shared(store);
        let dir = root.path().join("s");
        write_chunks(&dir, 0, 0, 3_000);
        let mut inner = recording_segment("s", open_timeline(), 0);
        let closing = ActiveSegment {
            channels: 2,
            ..inner.active.take().unwrap()
        };
        faults::set(&faults::STEREO);

        let kept = close_segment_in(&store, root.path(), &mut inner, closing, false).unwrap();

        assert!(kept);
        assert_eq!(segment_rows(&store, "s"), vec![0]);
        assert_eq!(store.lock().unwrap().stereo_from("s").unwrap(), Some(0));
    }

    #[test]
    fn a_start_leaves_an_interrupted_note_with_an_unrepairable_part() {
        let root = tempfile::tempdir().unwrap();
        let mut store = Store::open_in_memory().unwrap();
        recording_note(&mut store, "s", "");
        store
            .apply(
                "s",
                &Event::CaptureLost {
                    reason: InterruptReason::Crash,
                    at: at(5),
                },
            )
            .unwrap();
        let store = shared(store);
        let chunks = root.path().join("s").join(RECOVERY_DIR);
        std::fs::create_dir_all(&chunks).unwrap();
        let part = chunks.join("0-1800000000000-0-0.part");
        std::fs::write(&part, [b'x'; 100]).unwrap();

        let held = hold_unregistered(&store, root.path());
        assert_eq!(held.ids, vec!["s".to_string()]);
        assert!(open_with_no_segments(&store.lock().unwrap(), &held.ids).is_empty());
        let r = recognition();
        store
            .lock()
            .unwrap()
            .start_session_with_recognition(
                "new",
                at(100),
                r.speaker_count,
                &r.model,
                &CaptureChoice::default(),
                Some(&r.snapshot),
                &held.ids,
            )
            .unwrap();
        assert!(matches!(
            state_of(&store, "s"),
            SessionState::Interrupted { .. }
        ));

        // The next launch tries it again, and it stays.
        pipeline::recover::recover_crashed(&store, root.path()).unwrap();
        assert!(matches!(
            state_of(&store, "s"),
            SessionState::Interrupted { .. }
        ));
        assert!(part.is_file());
    }

    // Covers C57.
    #[test]
    fn a_failed_store_insert_at_start_stops_the_ended_note() {
        let root = tempfile::tempdir().unwrap();
        let mut store = Store::open_in_memory().unwrap();
        recording_note(&mut store, "a", "");
        let a_dir = root.path().join("a");
        write_chunks(&a_dir, 0, 0, 3_000);
        store
            .put_segment(
                "a",
                &session_core::Segment {
                    duration_ms: 3_000,
                    wall_end: at(3),
                    ..one_segment(0)
                },
            )
            .unwrap();
        let store = shared(store);
        let b_dir = root.path().join("b");
        write_chunks(&b_dir, 0, 0, 3_000);

        let stopped = abandon_start(&store, root.path(), "b", Some("a"));

        let (id, outcome) = stopped.unwrap();
        assert_eq!(id, "a");
        assert_eq!(
            outcome.unwrap(),
            StopOutcome::Recorded {
                note_id: "a".into()
            }
        );
        assert!(matches!(state_of(&store, "a"), SessionState::Queued { .. }));
        assert!(!b_dir.exists());
    }

    #[test]
    fn a_stop_settles_a_capturing_note_that_nothing_records() {
        let root = tempfile::tempdir().unwrap();
        let mut store = Store::open_in_memory().unwrap();
        recording_note(&mut store, "s", "");
        store.put_segment("s", &one_segment(1)).unwrap();
        let store = shared(store);
        let mut inner = Inner::default();

        let id = stop_target(&store, root.path(), &mut inner, None).unwrap();
        let outcome = settle_stop(&store, &root.path().join("s"), &id, at(70)).unwrap();

        assert_eq!(
            outcome,
            StopOutcome::Recorded {
                note_id: "s".into()
            }
        );
    }

    /// The note `id` that capture started at `at(0)`, Interrupted (device).
    fn interrupted_note(store: &mut Store, id: &str) {
        recording_note(store, id, "");
        store
            .apply(
                id,
                &Event::CaptureLost {
                    reason: InterruptReason::Device,
                    at: at(5),
                },
            )
            .unwrap();
    }

    // Covers C122.
    #[test]
    fn a_stop_that_cancels_a_record_returns_its_note_and_leaves_an_interrupted_note() {
        let root = tempfile::tempdir().unwrap();
        let mut store = Store::open_in_memory().unwrap();
        interrupted_note(&mut store, "a");
        let r = recognition();
        store
            .start_session_with_recognition(
                "b",
                at(10),
                r.speaker_count,
                &r.model,
                &CaptureChoice::default(),
                Some(&r.snapshot),
                &["a".to_string()],
            )
            .unwrap();
        let store = shared(store);
        let opens = OpenCancel::default();
        let mut inner = Inner::default();

        // The Stop cancels the open of b and waits for `inner`. The opener
        // ends the recording of b, as `reopen_failed` does.
        opens.stop_begins();
        let ended = settle_stop(&store, &root.path().join("b"), "b", at(20));
        let b = ended.as_ref().unwrap().clone();
        leave_for_stop(&mut inner, &opens, left_for_stop(Some(&ended)));
        opens.stop_has_lock();

        let step = stop_step(&store, root.path(), &mut inner, None).unwrap();

        assert_eq!(step, StopStep::Done(b));
        assert!(matches!(
            state_of(&store, "a"),
            SessionState::Interrupted { .. }
        ));
    }

    #[test]
    fn a_stop_that_cancels_a_start_with_no_earlier_note_names_no_note() {
        let root = tempfile::tempdir().unwrap();
        let store = shared(Store::open_in_memory().unwrap());
        let opens = OpenCancel::default();
        let mut inner = Inner::default();

        opens.stop_begins();
        leave_for_stop(&mut inner, &opens, left_for_stop(None));
        opens.stop_has_lock();

        let step = stop_step(&store, root.path(), &mut inner, None).unwrap();

        assert_eq!(step, StopStep::Done(StopOutcome::Cancelled));
    }

    #[test]
    fn a_stop_that_cancels_a_start_returns_the_note_that_the_start_ended() {
        let root = tempfile::tempdir().unwrap();
        let mut store = Store::open_in_memory().unwrap();
        recording_note(&mut store, "a", "");
        store.put_segment("a", &one_segment(1)).unwrap();
        let store = shared(store);
        let opens = OpenCancel::default();
        let mut inner = Inner::default();

        opens.stop_begins();
        let stopped = abandon_start(&store, root.path(), "new", Some("a")).map(|(_, r)| r);
        leave_for_stop(&mut inner, &opens, left_for_stop(stopped.as_ref()));
        opens.stop_has_lock();

        let step = stop_step(&store, root.path(), &mut inner, None).unwrap();

        assert_eq!(
            step,
            StopStep::Done(StopOutcome::Recorded {
                note_id: "a".into()
            })
        );
    }

    #[test]
    fn an_open_that_a_start_cancelled_leaves_nothing_for_a_later_stop() {
        let root = tempfile::tempdir().unwrap();
        let mut store = Store::open_in_memory().unwrap();
        interrupted_note(&mut store, "a");
        let store = shared(store);
        let opens = OpenCancel::default();
        let mut inner = Inner::default();

        // A new start fires the token; no Stop waits.
        opens.fire();
        leave_for_stop(&mut inner, &opens, left_for_stop(None));

        let step = stop_step(&store, root.path(), &mut inner, None).unwrap();

        assert_eq!(step, StopStep::Settle("a".into()));
    }

    fn low_disk_error() -> CaptureError {
        CaptureError::Recorder(recorder::RecorderError::LowDisk {
            available: 1,
            floor: 2,
        })
    }

    // Covers C59.
    #[test]
    fn an_open_that_fails_on_the_disk_floor_interrupts_for_the_disk() {
        let disk = open_loss(&low_disk_error());
        assert_eq!(disk.reason, InterruptReason::Disk);
        assert!(!disk.restartable);
        assert!(!interrupt_steps(&disk, true).watch_device);

        let device = open_loss(&CaptureError::Audio(audio::Error::MicOpenFailed));
        assert_eq!(device.reason, InterruptReason::Device);
        assert!(!device.restartable);
        assert!(interrupt_steps(&device, true).watch_device);
        assert_eq!(
            alerts::headline(disk.reason),
            "Recording stopped: the disk is nearly full"
        );
        assert_eq!(
            alerts::headline(device.reason),
            "The microphone stopped and could not be reopened"
        );
    }

    // Covers C59: the restart after a wake or a lost device.
    #[test]
    fn a_restart_whose_last_open_failed_on_the_disk_floor_interrupts_for_the_disk() {
        let device = || Loss {
            reason: InterruptReason::Device,
            message: "the microphone did not come back after sleep".into(),
            restartable: true,
        };
        assert!(low_disk(&low_disk_error()));
        let disk = exhausted_loss(device(), true);
        assert_eq!(disk.reason, InterruptReason::Disk);
        assert!(!disk.restartable);
        assert!(!interrupt_steps(&disk, true).watch_device);

        let other = CaptureError::Audio(audio::Error::MicOpenFailed);
        assert!(!low_disk(&other));
        assert_eq!(
            exhausted_loss(device(), false).reason,
            InterruptReason::Device
        );
    }

    // Covers C60.
    #[test]
    fn a_failed_interrupt_write_still_raises_the_alert_and_a_stop_settles_the_note() {
        let root = tempfile::tempdir().unwrap();
        let mut store = Store::open_in_memory().unwrap();
        recording_note(&mut store, "s", "");
        store.put_segment("s", &one_segment(1)).unwrap();
        let store = shared(store);
        let loss = Loss {
            reason: InterruptReason::Disk,
            message: "the disk is full".into(),
            restartable: false,
        };
        faults::set(&faults::LOST);

        let steps = record_loss(&mut store.lock().unwrap(), "s", &loss);

        assert!(steps.alert);
        assert!(!steps.watch_device);
        assert_eq!(state_of(&store, "s"), SessionState::Capturing);
        let id = stop_target(&store, root.path(), &mut Inner::default(), None).unwrap();
        assert_eq!(id, "s");
        let outcome = settle_stop(&store, &root.path().join("s"), &id, at(70)).unwrap();
        assert_eq!(
            outcome,
            StopOutcome::Recorded {
                note_id: "s".into()
            }
        );
    }

    #[test]
    fn a_written_interrupt_raises_the_alert() {
        let mut store = Store::open_in_memory().unwrap();
        recording_note(&mut store, "s", "");
        let loss = Loss {
            reason: InterruptReason::Device,
            message: "microphone: gone".into(),
            restartable: false,
        };

        let steps = record_loss(&mut store, "s", &loss);

        assert!(steps.alert);
        assert!(steps.watch_device);
        assert!(matches!(
            store.session("s").unwrap().unwrap().state,
            SessionState::Interrupted {
                reason: InterruptReason::Device,
                ..
            }
        ));
    }

    // Covers R8: a Stop that leaves the audio with no row raises the alert
    // one time.
    #[cfg(unix)]
    #[test]
    fn a_stop_that_interrupts_the_note_for_its_audio_raises_the_alert_once() {
        let root = tempfile::tempdir().unwrap();
        let mut store = Store::open_in_memory().unwrap();
        recording_note(&mut store, "s", "");
        let store = shared(store);
        let dir = root.path().join("s");
        write_chunks(&dir, 0, 0, 3_000);
        if !lock_chunks(&dir) {
            return;
        }

        // The alert tells the user, and the page shows no second message.
        let (alert, first) = stop_result("s", settle_stop(&store, &dir, "s", at(70)));
        assert!(alert);
        assert_eq!(
            first.unwrap(),
            StopOutcome::Interrupted {
                note_id: "s".into()
            }
        );
        // The note is already Interrupted: no second alert. The page shows
        // the error, because nothing else tells the user.
        let (alert, second) = stop_result("s", settle_stop(&store, &dir, "s", at(80)));
        assert!(!alert);
        assert!(matches!(
            second,
            Err(CaptureError::Unregistered { interrupted: false })
        ));
        chunk_mode(&dir, 0o644);
    }

    // Covers #5: the text of the error goes to the page, so it has no note
    // id and no raw cause.
    #[test]
    fn the_unregistered_error_text_is_plain() {
        let text = CaptureError::Unregistered { interrupted: false }.to_string();
        assert_eq!(
            text,
            "Some recorded audio could not be added to the note. It is kept."
        );
        assert!(!UNREGISTERED_DETAIL.contains("chunk"));
    }

    // Covers #3: a Resume registers the audio with no row first, so the
    // next segment does not take the index of that audio.
    #[test]
    fn a_resume_registers_the_chunks_that_have_no_row() {
        let root = tempfile::tempdir().unwrap();
        let mut store = Store::open_in_memory().unwrap();
        interrupted_note(&mut store, "s");
        let store = shared(store);
        let dir = root.path().join("s");
        write_chunks(&dir, 0, 0, 3_000);

        register_before_resume(&store, &dir, "s").unwrap();

        assert_eq!(segment_rows(&store, "s"), vec![0]);
    }

    // Covers #3: audio that stays with no row refuses the Resume, and the
    // note and its audio do not change.
    #[cfg(unix)]
    #[test]
    fn a_resume_is_refused_while_audio_has_no_row() {
        let root = tempfile::tempdir().unwrap();
        let mut store = Store::open_in_memory().unwrap();
        interrupted_note(&mut store, "s");
        let store = shared(store);
        let dir = root.path().join("s");
        write_chunks(&dir, 0, 0, 3_000);
        if !lock_chunks(&dir) {
            return;
        }

        let refused = register_before_resume(&store, &dir, "s");
        chunk_mode(&dir, 0o644);

        assert!(matches!(
            refused,
            Err(CaptureError::Unregistered { interrupted: false })
        ));
        assert!(segment_rows(&store, "s").is_empty());
        assert_eq!(chunk_segments(&dir), vec![0]);
        assert!(matches!(
            state_of(&store, "s"),
            SessionState::Interrupted { .. }
        ));
    }

    // Covers #7: only the note's own open state counts for the alert.
    #[test]
    fn inner_holds_only_the_note_that_it_records_or_pauses() {
        let inner = recording_segment("s", open_timeline(), 0);
        assert!(inner.holds("s"));
        assert!(!inner.holds("t"));
        let paused = Inner {
            paused: Some("p".into()),
            ..Inner::default()
        };
        assert!(paused.holds("p"));
        assert!(!Inner::default().holds("s"));
    }

    // Covers R8: a Start that leaves the audio of a note with no row
    // raises the alert one time.
    #[cfg(unix)]
    #[test]
    fn a_start_that_interrupts_a_note_for_its_audio_raises_the_alert_once() {
        let root = tempfile::tempdir().unwrap();
        let mut store = Store::open_in_memory().unwrap();
        recording_note(&mut store, "s", "");
        let store = shared(store);
        let dir = root.path().join("s");
        write_chunks(&dir, 0, 0, 3_000);
        if !lock_chunks(&dir) {
            return;
        }

        let first = hold_unregistered(&store, root.path());
        assert_eq!(first.ids, vec!["s".to_string()]);
        assert_eq!(first.interrupted.len(), 1);
        assert_eq!(first.interrupted[0], "s");
        let second = hold_unregistered(&store, root.path());
        assert_eq!(second.ids, vec!["s".to_string()]);
        assert!(second.interrupted.is_empty());
        chunk_mode(&dir, 0o644);
    }
}
