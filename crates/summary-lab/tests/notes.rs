//! The `notes` command: the checks before any work, and a real run when
//! the models are on disk.

use std::fs;
use std::path::PathBuf;

use summary_lab::notes::{self, ASR_FILE, EMBEDDING_FILE, Made, SEGMENTATION_FILE, Spec};

const SPEECH: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../vad/tests/fixtures/ami-sdm-speech.wav"
);

fn models(files: &[&str]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for file in files {
        let path = dir.path().join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, b"x").unwrap();
    }
    dir
}

fn spec(storage: PathBuf, models: PathBuf) -> Spec {
    Spec {
        audio: vec![PathBuf::from(SPEECH)],
        storage,
        models,
        model_id: notes::DEFAULT_MODEL_ID.into(),
    }
}

#[tokio::test]
async fn a_storage_folder_in_a_repository_is_refused_and_nothing_is_written() {
    let models = models(&[ASR_FILE, SEGMENTATION_FILE, EMBEDDING_FILE]);
    let repository = tempfile::tempdir().unwrap();
    fs::create_dir(repository.path().join(".git")).unwrap();
    let storage = repository.path().join("lab").join("notes");
    let error = notes::make(&spec(storage.clone(), models.path().into()), &mut |_| {})
        .await
        .unwrap_err();
    assert!(error.contains("Git repository"), "{error}");
    assert!(!repository.path().join("lab").exists());

    // The repository of this crate, as a path from the current folder.
    let error = notes::check(&spec("target/notes".into(), models.path().into())).unwrap_err();
    assert!(error.contains("Git repository"), "{error}");
}

#[tokio::test]
async fn making_notes_leaves_an_existing_work_folder_alone() {
    let models = models(&[ASR_FILE, SEGMENTATION_FILE, EMBEDDING_FILE]);
    let parent = tempfile::tempdir().unwrap();
    let work = parent
        .path()
        .join(format!(".summary-lab-notes-{}", std::process::id()));
    fs::create_dir(&work).unwrap();
    let marker = work.join("keep");
    fs::write(&marker, b"existing work").unwrap();
    let mut input = spec(parent.path().join("notes"), models.path().into());
    let bad_audio = parent.path().join("invalid.wav");
    fs::write(&bad_audio, b"not audio").unwrap();
    input.audio = vec![bad_audio];
    assert!(notes::make(&input, &mut |_| {}).await.is_err());
    assert!(marker.is_file());
}

#[tokio::test]
async fn a_missing_model_file_is_named_and_no_note_is_written() {
    let models = models(&[ASR_FILE, SEGMENTATION_FILE]);
    let parent = tempfile::tempdir().unwrap();
    let storage = parent.path().join("notes");
    let error = notes::make(&spec(storage, models.path().into()), &mut |_| {})
        .await
        .unwrap_err();
    assert!(error.contains(EMBEDDING_FILE), "{error}");
    assert_eq!(fs::read_dir(parent.path()).unwrap().count(), 0);
}

#[cfg(unix)]
#[test]
fn audio_aliases_have_the_title_of_the_imported_file() {
    let models = models(&[ASR_FILE, SEGMENTATION_FILE, EMBEDDING_FILE]);
    let parent = tempfile::tempdir().unwrap();
    let mut spec = spec(parent.path().join("notes"), models.path().into());
    let alias = parent.path().join("alias.wav");
    std::os::unix::fs::symlink(SPEECH, &alias).unwrap();
    spec.audio.push(alias);
    assert!(notes::check(&spec).unwrap_err().contains("two audio files"));
}

#[test]
fn a_missing_audio_file_and_a_title_used_twice_are_refused() {
    let models = models(&[ASR_FILE, SEGMENTATION_FILE, EMBEDDING_FILE]);
    let parent = tempfile::tempdir().unwrap();
    let mut spec = spec(parent.path().join("notes"), models.path().into());
    let copy = parent.path().join("ami-sdm-speech.wav");
    fs::copy(SPEECH, &copy).unwrap();
    spec.audio.push(copy);
    assert!(notes::check(&spec).unwrap_err().contains("title"));
    spec.audio = vec![parent.path().join("none.wav")];
    assert!(notes::check(&spec).unwrap_err().contains("none.wav"));
    let opus = parent.path().join("segment.opus");
    fs::write(&opus, b"x").unwrap();
    spec.audio = vec![opus];
    assert!(notes::check(&spec).unwrap_err().contains("convert"));
    spec.audio.clear();
    assert!(notes::check(&spec).is_err());
}

/// `LONGHAND_LAB_MODELS=<models folder> cargo test -p summary-lab --release
/// --test notes -- --ignored`
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the recognition models on disk"]
async fn an_audio_file_becomes_a_note_once_and_the_lab_selects_it() {
    let models = PathBuf::from(std::env::var("LONGHAND_LAB_MODELS").expect("LONGHAND_LAB_MODELS"));
    let parent = tempfile::tempdir().unwrap();
    let storage = parent.path().join("notes");
    let spec = spec(storage.clone(), models);

    let made = notes::make(&spec, &mut |_| {}).await.unwrap();
    let [Made::New(facts)] = made.as_slice() else {
        panic!("{made:?}");
    };
    assert!(facts.audio_seconds > 1.0 && facts.transcript_lines > 0);
    // Only the storage folder stays: the working files are gone.
    assert_eq!(fs::read_dir(parent.path()).unwrap().count(), 1);

    let (selected, skipped) = summary_lab::snapshot::select(&storage, &Default::default()).unwrap();
    assert!(skipped.is_empty(), "{skipped:?}");
    assert!(selected.is_empty());
    let filter = summary_lab::run_config::NotesFilter {
        ids: vec![facts.note_id.clone()],
        list: None,
    };
    let (selected, skipped) = summary_lab::snapshot::select(&storage, &filter).unwrap();
    assert_eq!((selected.len(), skipped.len()), (1, 0), "{skipped:?}");

    // The title is a proposed title, so the app's pipeline sends a title
    // request for the note.
    let storage_notes = note_tools::storage::Storage::open(&storage).unwrap().notes;
    assert_eq!(
        storage_notes[0].doc.title_and_source().map(|t| t.source),
        Some(session_core::TitleSource::Proposed)
    );

    let again = notes::make(&spec, &mut |_| {}).await.unwrap();
    assert_eq!(
        again,
        vec![Made::Present {
            title: facts.title.clone(),
            note_id: facts.note_id.clone()
        }]
    );
}
