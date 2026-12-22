//! Post-stop processing (KD1, R14, R20, R20c): a durable FIFO of sessions,
//! executed one stage of one session at a time, each stage writing a
//! checkpoint at every unit of progress so a quit, a crash or a failure
//! resumes where it stopped.
//!
//! Nothing here depends on Tauri; `src-tauri/src/managers/processing.rs`
//! wires the runner into the app.

pub mod assemble;
pub mod checkpoint;
pub mod convert;
pub mod cut;
pub mod diarize;
pub mod early_home;
pub mod echo;
pub mod empty_note;
pub mod folder_rename;
pub mod follow;
pub mod import;
pub mod in_use;
pub mod join;
pub mod live;
pub mod move_notes;
pub mod old_audio;
mod opus_ms;
pub mod outline;
pub mod progress;
pub mod recognition;
pub mod recover;
pub mod remove_audio;
pub mod remove_copies;
pub mod remove_transcript;
pub mod reprocess;
pub mod resample;
pub mod runner;
pub mod save;
pub mod summarize;
pub mod summary_queue;
pub mod tags;
pub mod transcribe;
pub mod type_move;
pub mod verify;

use std::sync::{Arc, Mutex, MutexGuard};

use session_core::Store;

pub use runner::{EndpointProblem, EngineProvider, Environment, Outcome, Runner, RunnerEvent};
pub use save::Saved;
pub use summarize::SummaryEndpoint;

/// The one job store connection, shared with capture so every lifecycle
/// transition is serialized through it.
pub type SharedStore = Arc<Mutex<Store>>;

/// Lock the store. A poisoned lock still gives the store.
pub fn lock(store: &SharedStore) -> MutexGuard<'_, Store> {
    store.lock().unwrap_or_else(|e| e.into_inner())
}

/// Where a session's folders sit inside its working directory.
pub const RECOVERY_DIR: &str = "audio-recovery";
pub const PROC_DIR: &str = "proc";

#[derive(Debug, thiserror::Error)]
pub enum StageError {
    /// The session was taken back (resumed) or the app is shutting down.
    /// Completed checkpoints stand.
    #[error("cancelled")]
    Cancelled,
    /// Something the stage needs is not on disk yet (model weights). The
    /// session goes back to its place in the queue rather than failing.
    #[error("waiting for {0}")]
    Waiting(String),
    /// The secret store holding a credential is locked (R20b): the session
    /// waits for the user to unlock it, which is not a failure.
    #[error("blocked: {0}")]
    Blocked(String),
    /// The destination cannot take the session (R22b): it waits, whole in
    /// the working location, until the user fixes or changes it.
    #[error("{0}")]
    NoDestination(String),
    #[error("{0}")]
    Failed(String),
}

impl From<std::io::Error> for StageError {
    fn from(e: std::io::Error) -> Self {
        StageError::Failed(e.to_string())
    }
}

impl From<session_core::StoreError> for StageError {
    fn from(e: session_core::StoreError) -> Self {
        StageError::Failed(e.to_string())
    }
}

impl From<library::refresh::RefreshError> for StageError {
    fn from(e: library::refresh::RefreshError) -> Self {
        StageError::Failed(e.to_string())
    }
}

impl From<serde_json::Error> for StageError {
    fn from(e: serde_json::Error) -> Self {
        StageError::Failed(e.to_string())
    }
}

impl From<hound::Error> for StageError {
    fn from(e: hound::Error) -> Self {
        StageError::Failed(e.to_string())
    }
}

/// Consulted by a stage at every checkpoint boundary.
pub trait Control: Send + Sync {
    /// Return once the stage may continue, or `Cancelled`. Blocks while
    /// inference is suspended (KTD20: capture is active).
    fn proceed(&self) -> Result<(), StageError>;

    /// Whether work should stop now, without waiting out a suspension: for
    /// a stage polling while a network call is in flight.
    fn is_cancelled(&self) -> bool {
        false
    }
}

/// A control that never suspends or cancels, for tools and tests.
pub struct Unattended;

impl Control for Unattended {
    fn proceed(&self) -> Result<(), StageError> {
        Ok(())
    }
}

/// Flush a written file to disk. The handle is opened for writing because
/// Windows refuses `FlushFileBuffers` on a read-only one ("Access is denied").
pub(crate) fn sync_file(path: &std::path::Path) -> std::io::Result<()> {
    std::fs::OpenOptions::new()
        .write(true)
        .open(path)?
        .sync_all()
}

/// The processing audio's path for a segment, next to its archive name.
pub fn proc_file(audio_file: &str) -> String {
    let stem = std::path::Path::new(audio_file)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| audio_file.to_string());
    format!("{PROC_DIR}/{stem}.wav")
}

/// The path of the segment audio file `audio_file` in the folder `dir`, or
/// `None` when the name can point outside `dir`. A synced note record can
/// give any name, so each read or write of a segment audio file in a folder
/// gets its path here. The name must be a relative path with `/` between
/// its parts. A part must not be empty, `.` or `..`, must not end in `.` or
/// a space, and must not have a `\` or a `:`. This refuses an absolute
/// path and a drive or network prefix too. A caller treats `None` as a
/// missing file.
pub(crate) fn audio_path(dir: &std::path::Path, audio_file: &str) -> Option<std::path::PathBuf> {
    let inside = audio_file
        .split('/')
        .all(|part| !part.is_empty() && !part.ends_with(['.', ' ']) && !part.contains(['\\', ':']));
    inside.then(|| dir.join(audio_file))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::audio_path;

    #[test]
    fn an_audio_name_inside_the_folder_gives_its_path() {
        let dir = Path::new("note");
        for name in [
            "audio/segment-01.opus",
            "audio/3.opus",
            "a.wav",
            "unused.opus",
            "audio/.hidden.opus",
        ] {
            assert_eq!(audio_path(dir, name), Some(dir.join(name)), "{name}");
        }
    }

    #[test]
    fn an_audio_name_that_can_point_outside_the_folder_gives_no_path() {
        let dir = Path::new("note");
        for name in [
            "",
            "/etc/passwd",
            "../outside.opus",
            "audio/../../outside.opus",
            "..",
            ".",
            "./audio/1.opus",
            "audio//1.opus",
            "audio/",
            "audio/1.opus.",
            "audio/1.opus ",
            "... /outside.opus",
            "audio\\..\\..\\outside.opus",
            "C:\\outside.opus",
            "C:outside.opus",
            "\\\\server\\share\\outside.opus",
        ] {
            assert_eq!(audio_path(dir, name), None, "{name}");
        }
    }
}
