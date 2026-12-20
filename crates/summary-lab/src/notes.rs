//! Notes from audio files, for runs of the lab on audio that is not
//! private (the plan's U4). Each file goes through the import and the
//! recognition of the app: decode, speaker turns, transcript and
//! verification. No summary endpoint is set, so the note has no summary
//! and no request leaves the computer.
//!
//! The notes stay in the storage folder. That folder must be outside a
//! Git repository: a transcript of test audio must not get into a commit.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use asr::{Engine, Recognizer};
use diarize::{DiarizeError, OnnxAnalyzer, SpeakerAnalyzer};
use note_tools::storage::Storage;
use pipeline::import::{ImportEnvironment, Imports, JOURNAL_FILE, Origin, Recognition, Request};
use pipeline::runner::Outcome;
use pipeline::{EngineProvider, Environment, Runner, checkpoint};
use session_core::Stage;

/// The recognition model file in the models folder.
pub const ASR_FILE: &str = "asr.gguf";
/// The speaker model files in the models folder.
pub const SEGMENTATION_FILE: &str = "weights/segmentation.onnx";
pub const EMBEDDING_FILE: &str = "weights/embedding.onnx";
/// The catalog name of the recognition model that the notes record.
pub const DEFAULT_MODEL_ID: &str = "parakeet-unified-en-0.6b-q80";

/// The name of this command in the in-use marker of a note folder.
const RUN_ID: &str = "summary-lab-notes";

/// What the command needs.
#[derive(Debug, Clone)]
pub struct Spec {
    pub audio: Vec<PathBuf>,
    pub storage: PathBuf,
    pub models: PathBuf,
    pub model_id: String,
}

/// The result for one audio file.
#[derive(Debug, Clone, PartialEq)]
pub enum Made {
    /// The storage folder already has a note with this title.
    Present {
        title: String,
        note_id: String,
    },
    New(NoteFacts),
}

/// Counts of a new note. They hold no transcript text.
#[derive(Debug, Clone, PartialEq)]
pub struct NoteFacts {
    pub title: String,
    pub note_id: String,
    pub audio_seconds: f64,
    pub transcript_lines: usize,
    /// The speakers that the transcript lines name.
    pub speakers: usize,
    /// The part of the voiced audio that has transcript text, 0 to 1.
    pub coverage: Option<f64>,
    pub seconds: f64,
}

/// The title of the note of an audio file: the name of its folder and its
/// file name with no extension. Test audio files in different folders can
/// have the same file name.
pub fn title_of(audio: &Path) -> String {
    let stem = audio
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    match audio
        .parent()
        .and_then(Path::file_name)
        .map(|s| s.to_string_lossy().into_owned())
    {
        Some(folder) if !folder.is_empty() => format!("{folder} {stem}"),
        _ => stem,
    }
}

/// The Git repository that holds `folder`, if one does.
fn repository_of(folder: &Path) -> Option<PathBuf> {
    // A folder that does not exist yet is in the repository of its
    // nearest folder that exists.
    let absolute = std::path::absolute(folder).ok()?;
    let mut existing = absolute.as_path();
    while !existing.exists() {
        existing = existing.parent()?;
    }
    let real = existing.canonicalize().ok()?;
    real.ancestors()
        .find(|a| a.join(".git").exists())
        .map(Path::to_path_buf)
}

/// Check the arguments. Nothing is written and no audio is read.
pub fn check(spec: &Spec) -> Result<(), String> {
    if spec.audio.is_empty() {
        return Err("notes needs one or more --audio files".into());
    }
    if let Some(repository) = repository_of(&spec.storage) {
        return Err(format!(
            "the storage folder {} is in the Git repository {}: use a folder outside a repository",
            spec.storage.display(),
            repository.display()
        ));
    }
    for file in [ASR_FILE, SEGMENTATION_FILE, EMBEDDING_FILE] {
        let path = spec.models.join(file);
        if !path.is_file() {
            return Err(format!("the model file {} is missing", path.display()));
        }
    }
    let mut titles = BTreeSet::new();
    for audio in &spec.audio {
        if !audio.is_file() {
            return Err(format!("the audio file {} is missing", audio.display()));
        }
        if !audio_import::is_accepted(audio) {
            return Err(format!(
                "the audio file {} is not one that Longhand imports ({}): convert it first",
                audio.display(),
                audio_import::ACCEPTED_EXTENSIONS.join(", ")
            ));
        }
        if !titles.insert(title_of(audio)) {
            return Err(format!(
                "two audio files give the title {:?}",
                title_of(audio)
            ));
        }
    }
    Ok(())
}

/// The notes of the storage folder as (title, note id).
fn present(storage: &Path) -> Result<Vec<(String, String)>, String> {
    if !storage.exists() {
        return Ok(Vec::new());
    }
    let storage = Storage::open(storage).map_err(|e| e.to_string())?;
    Ok(storage
        .notes
        .iter()
        .filter_map(|n| n.doc.title.clone().map(|t| (t, n.id.clone())))
        .collect())
}

struct Models {
    folder: PathBuf,
    model_id: String,
    destination: Arc<Mutex<Option<PathBuf>>>,
}

impl EngineProvider for Models {
    fn summary_endpoint(&self) -> Result<pipeline::SummaryEndpoint, pipeline::EndpointProblem> {
        Err(pipeline::EndpointProblem::Unconfigured(
            "the lab makes notes with no summary".into(),
        ))
    }
    fn summary_prompt(&self, _: Option<&str>) -> summarize::Prompt {
        summarize::prompts::built_in(summarize::prompts::TOPIC_SUMMARY_ID)
            .expect("the built-in prompt exists")
    }
    fn background(&self) -> String {
        String::new()
    }
    fn destination(&self) -> Option<PathBuf> {
        self.destination
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
    fn ready(&self, _: &str) -> bool {
        true
    }
    fn load(&self, model_id: &str) -> Result<Box<dyn Recognizer>, String> {
        Engine::load(model_id, &self.folder.join(ASR_FILE))
            .map(|e| Box::new(e) as Box<dyn Recognizer>)
            .map_err(|e| e.to_string())
    }
    fn default_model(&self) -> String {
        self.model_id.clone()
    }
    fn analyzer(&self) -> Result<Box<dyn SpeakerAnalyzer>, DiarizeError> {
        Ok(Box::new(OnnxAnalyzer::load(
            &self.folder.join(SEGMENTATION_FILE),
            &self.folder.join(EMBEDDING_FILE),
        )?))
    }
}

/// Make a note in the storage folder from each audio file that has none.
/// `said` gets one line for each file when its result is known.
pub async fn make(spec: &Spec, said: &mut dyn FnMut(&Made)) -> Result<Vec<Made>, String> {
    check(spec)?;
    let have = present(&spec.storage)?;
    std::fs::create_dir_all(&spec.storage).map_err(|e| e.to_string())?;
    let storage = spec.storage.canonicalize().map_err(|e| e.to_string())?;
    // The working files are next to the storage folder, on its volume,
    // and go when the command ends.
    let work = storage
        .parent()
        .unwrap_or(&storage)
        .join(format!(".summary-lab-notes-{}", std::process::id()));
    std::fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    let result = make_in(spec, &storage, &work, &have, said).await;
    let _ = std::fs::remove_dir_all(&work);
    result
}

async fn make_in(
    spec: &Spec,
    storage: &Path,
    work: &Path,
    have: &[(String, String)],
    said: &mut dyn FnMut(&Made),
) -> Result<Vec<Made>, String> {
    let store: pipeline::SharedStore = Arc::new(Mutex::new(
        session_core::Store::open_in_memory().map_err(|e| e.to_string())?,
    ));
    let destination = Arc::new(Mutex::new(Some(storage.to_path_buf())));
    let runner = Runner::new(Environment {
        store: Arc::clone(&store),
        working_root: work.to_path_buf(),
        engines: Box::new(Models {
            folder: spec.models.clone(),
            model_id: spec.model_id.clone(),
            destination: Arc::clone(&destination),
        }),
        suspended: Box::new(|| false),
        events: Box::new(|_| {}),
    });
    let computer = pipeline::lock(&store)
        .computer_id()
        .map_err(|e| e.to_string())?;
    let folder = storage.to_path_buf();
    // The import writes the note folder in the storage folder before
    // recognition, as in the app.
    let early = storage.to_path_buf();
    let homes = pipeline::early_home::EarlyHomes::new(
        Arc::clone(&store),
        RUN_ID,
        Box::new(move || Some(early.clone())),
        Box::new(|_| {}),
    );
    let imports = Imports::open(ImportEnvironment {
        store: Arc::clone(&store),
        working_root: work.to_path_buf(),
        journal: work.join(JOURNAL_FILE),
        computer_id: import_record::ComputerId::parse(&computer)
            .ok_or("the store has no computer id")?,
        longhand_version: env!("CARGO_PKG_VERSION").into(),
        storage_folder: Box::new(move || Some(folder.clone())),
        suspended: Box::new(|| false),
        free_space: Arc::new(|_: &Path| None),
        remove: Box::new(|path| std::fs::remove_dir_all(path).map_err(|e| e.to_string())),
        claims: runner.claims().clone(),
        early_homes: Some(Arc::clone(&homes)),
        events: Box::new(|_| {}),
        poll: Duration::from_millis(250),
    })
    .map_err(|e| e.to_string())?;

    let mut made = Vec::new();
    for audio in &spec.audio {
        let title = title_of(audio);
        if let Some((_, note_id)) = have.iter().find(|(t, _)| *t == title) {
            let item = Made::Present {
                title,
                note_id: note_id.clone(),
            };
            said(&item);
            made.push(item);
            continue;
        }
        let started = std::time::Instant::now();
        let request = Request {
            source: audio.canonicalize().map_err(|e| e.to_string())?,
            origin: Origin::Manual,
            note_type: None,
            tags: Vec::new(),
            title: Some(title.clone()),
            notes: String::new(),
        };
        let recognition = Recognition {
            asr_model: spec.model_id.clone(),
            snapshot: None,
            speaker_count: None,
        };
        let worker = Arc::clone(&imports);
        let waits = Arc::clone(&homes);
        let note_id = tokio::task::spawn_blocking(move || {
            let id = worker.import(request, recognition);
            worker.run_pending();
            if let Ok(id) = &id {
                waits.wait(id);
            }
            id
        })
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| format!("{}: {e:?}", audio.display()))?;

        let outcome = runner.run_next().await.map(|(_, outcome)| outcome);
        if outcome != Some(Outcome::Finished) {
            return Err(format!(
                "{}: the note was not made: {outcome:?}",
                audio.display()
            ));
        }
        let home = pipeline::lock(&store)
            .session(&note_id)
            .map_err(|e| e.to_string())?
            .and_then(|record| record.home_path)
            .map(PathBuf::from)
            .ok_or("the note has no folder")?;
        let coverage: Option<pipeline::verify::Coverage> =
            checkpoint::get(&store, &note_id, Stage::Verify, &checkpoint::segment_key(0))
                .map_err(|e| format!("{e:?}"))?;
        // The app's in-use keeper removes the marker of the early write.
        // The command has no keeper, and a marker makes the note busy.
        pipeline::in_use::remove_marker(&home, RUN_ID).map_err(|e| e.to_string())?;
        let audio_ms: u64 = pipeline::lock(&store)
            .segments(&note_id)
            .map_err(|e| e.to_string())?
            .iter()
            .map(|segment| segment.duration_ms)
            .sum();
        let turns: Vec<summarize::chunk::Turn> =
            std::fs::read_to_string(home.join(pipeline::join::TRANSCRIPT_FILE))
                .map(|text| pipeline::summarize::lines_of(&text))
                .unwrap_or_default()
                .into_iter()
                .filter_map(|line| match line {
                    summarize::chunk::Line::Turn(turn) => Some(turn),
                    summarize::chunk::Line::Pause { .. } => None,
                })
                .collect();
        let speakers: BTreeSet<u32> = turns.iter().filter_map(|t| t.speaker).collect();
        let item = Made::New(NoteFacts {
            title,
            note_id,
            audio_seconds: audio_ms as f64 / 1000.0,
            transcript_lines: turns.len(),
            speakers: speakers.len(),
            coverage: coverage.map(|c| c.ratio()),
            seconds: started.elapsed().as_secs_f64(),
        });
        said(&item);
        made.push(item);
    }
    Ok(made)
}

/// One line for the terminal. It holds no transcript text.
pub fn line(made: &Made) -> String {
    match made {
        Made::Present { title, note_id } => format!("present  {note_id}  {title}"),
        Made::New(n) => format!(
            "new      {}  {}: {:.0} s of audio, {} transcript lines, {} speakers, {} of voiced audio transcribed, made in {:.0} s",
            n.note_id,
            n.title,
            n.audio_seconds,
            n.transcript_lines,
            n.speakers,
            n.coverage
                .map_or("an unknown part".to_string(), |c| format!(
                    "{:.1}%",
                    c * 100.0
                )),
            n.seconds
        ),
    }
}
