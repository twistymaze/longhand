//! Reuse completed output only for an unchanged saved prefix of a resumed note.
use super::{RouteResult, TaskGraph, failed};
use crate::{SharedStore, StageError, checkpoint, lock};
use models::recognition::ExecutionSpec;
use session_core::folder::audio_removed;
use session_core::note_folder::NoteFiles;
use session_core::{Segment, SessionState, Stage, recognition::*};
use std::collections::BTreeMap;
use std::path::Path;

pub(super) const KEY: &str = "recognition-saved-prefix-v1";

pub(super) struct Prefix {
    pub count: usize,
    pub result: RouteResult,
    proof: Proof,
    reference: ArtifactReference,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Proof {
    manifest: String,
    segments: usize,
}

/// Once an attempt uses a parent artifact, a changed parent is an error, not a
/// reason to publish already computed output with a different parent.
pub(super) fn read(
    store: &SharedStore,
    id: &str,
    dir: &Path,
    segments: &[Segment],
    spec: &ExecutionSpec,
) -> Result<Option<Prefix>, StageError> {
    if lock(store)
        .session(id)?
        .is_some_and(|record| record.state == SessionState::Saved)
    {
        return Ok(None);
    }
    let mut previous: Option<Proof> = checkpoint::get(store, id, Stage::Transcribe, KEY)?;
    // A new appended segment starts a new Resume attempt. Do not carry a
    // completed attempt's parent-edit guard into its ordinary fallback path.
    if previous
        .as_ref()
        .is_some_and(|proof| proof.segments < segments.len())
    {
        lock(store).delete_checkpoint(id, Stage::Transcribe, KEY)?;
        previous = None;
    }
    let candidate = candidate(store, id, dir, segments, spec);
    // Audio that was removed from the home folder with no copy in the
    // working location is not a change of the saved note: no prefix is
    // reused, and no error occurs (KTD8 of the audio removal plan).
    if !matches!(candidate, Ok(Some(_))) && old_audio_gone(store, id, dir)? {
        return Ok(None);
    }
    // Save can commit the replacement manifest before the process records Done.
    // Accept only our exact joined artifact as that completed publication.
    if let Ok(Some(prefix)) = &candidate
        && prefix.count == segments.len()
    {
        let joined: Option<ArtifactReference> =
            checkpoint::get(store, id, Stage::Join, "recognition-artifact-reference-v1")?;
        if previous.is_none() || joined.as_ref() == Some(&prefix.reference) {
            return Ok(None);
        }
    }
    match (previous, candidate) {
        (Some(previous), Ok(Some(prefix))) if previous.manifest == prefix.proof.manifest => {
            Ok(Some(prefix))
        }
        (Some(_), _) => Err(failed(
            "The saved recording, transcript, or recognition settings changed during Resume processing. Saved work is preserved.",
        )),
        (None, Ok(value)) => Ok(value),
        // Old notes without a usable artifact retain the ordinary recognition path.
        (None, Err(_)) => Ok(None),
    }
}

/// Whether each saved segment's audio has the digest that the saved note
/// records. Processing reads the copy in the working location when there
/// is one (KTD8 of the audio removal plan), so the check reads it too. A
/// segment with no copy whose home file has a removal marker or is missing
/// does not match: no prefix is reused, and no error occurs.
/// True when the saved segments are the same audio as the note's first
/// segments. The pause flag does not count: a resume clears it on the last
/// saved segment, and the audio does not change (KTD4 of the pause plan).
/// The cut fields do not count: they only make the silence lines (KTD21 of
/// the forgotten-recording plan).
fn same_segments(saved: &[Segment], note: &[Segment]) -> bool {
    saved.len() == note.len()
        && saved.iter().zip(note).all(|(a, b)| {
            Segment {
                ends_in_pause: b.ends_in_pause,
                cut_before_ms: b.cut_before_ms,
                cut_after_ms: b.cut_after_ms,
                ..a.clone()
            } == *b
        })
}

/// The [`NoteRecord::run_fingerprint`] of the records of the note in
/// `home` (KTD4): an edit of a `.md` file, a title proposal or a type move
/// does not change the saved prefix.
///
/// [`NoteRecord::run_fingerprint`]: session_core::note_record::NoteRecord::run_fingerprint
fn session_manifest(home: &Path) -> std::io::Result<String> {
    Ok(NoteFiles::read(home)?.record.run_fingerprint())
}

fn same_audio(
    dir: &Path,
    home: &Path,
    old: &[Segment],
    audio: &BTreeMap<String, String>,
) -> Result<bool, StageError> {
    for segment in old {
        // A name that can point outside the folder counts as a missing file.
        let (Some(local), Some(home_file)) = (
            crate::audio_path(dir, &segment.audio_file),
            crate::audio_path(home, &segment.audio_file),
        ) else {
            return Ok(false);
        };
        let source = if local.is_file() {
            local
        } else if audio_removed(home, &segment.audio_file) || !home_file.is_file() {
            return Ok(false);
        } else {
            home_file
        };
        if audio.get(&segment.audio_file) != Some(&file_digest(&source)?) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Whether a saved segment of the note has no audio that processing can
/// read: no copy in the working location, and a removal marker or no file
/// in the home folder (R16 of the audio removal plan).
fn old_audio_gone(store: &SharedStore, id: &str, dir: &Path) -> Result<bool, StageError> {
    let Some(home) = lock(store).session(id)?.and_then(|record| record.home_path) else {
        return Ok(false);
    };
    let home = Path::new(&home);
    let Ok(doc) = NoteFiles::read(home).map(|files| files.doc) else {
        return Ok(false);
    };
    Ok(doc.timeline_segments().iter().any(|segment| {
        // A name that can point outside the folder counts as a missing file.
        let (Some(local), Some(home_file)) = (
            crate::audio_path(dir, &segment.audio_file),
            crate::audio_path(home, &segment.audio_file),
        ) else {
            return true;
        };
        !local.is_file() && (audio_removed(home, &segment.audio_file) || !home_file.is_file())
    }))
}

pub(super) fn retain(store: &SharedStore, id: &str, prefix: &Prefix) -> Result<(), StageError> {
    checkpoint::put(store, id, Stage::Transcribe, KEY, &prefix.proof)
}

fn candidate(
    store: &SharedStore,
    id: &str,
    dir: &Path,
    segments: &[Segment],
    spec: &ExecutionSpec,
) -> Result<Option<Prefix>, StageError> {
    let record = lock(store)
        .session(id)?
        .ok_or_else(|| failed("session is absent"))?;
    if lock(store).result_state(id, "pending-snapshot")?.is_some() {
        return Ok(None);
    }
    let Some(home) = record.home_path.as_deref().map(Path::new) else {
        return Ok(None);
    };
    let route = TaskGraph::resolve(spec)?.route;
    // An explicit speaker count constrains Pyannote's whole-session clustering.
    // Keep that path intact instead of forcing the count onto only the new audio.
    if route == super::Route::SeparatePyannote && record.speaker_count.is_some() {
        return Ok(None);
    }
    let files = NoteFiles::read(home)?;
    let manifest = files.record.run_fingerprint();
    let doc = files.doc;
    let old = doc.timeline_segments();
    if old.is_empty()
        || old.len() > segments.len()
        || !same_segments(&old, &segments[..old.len()])
        || segments
            .windows(2)
            .any(|pair| pair[0].end_ms() > pair[1].offset_ms || pair[0].index >= pair[1].index)
        || doc.note_id != id
        || doc.recognition_snapshot.as_ref() != Some(&serde_json::to_value(spec)?)
        || doc.speaker_count != record.speaker_count
    {
        return Ok(None);
    }
    let (Some(reference), Some(audio)) = (&doc.recognition_artifact, &doc.recognition_audio) else {
        return Ok(None);
    };
    if audio.len() != old.len() || !same_audio(dir, home, &old, audio)? {
        return Ok(None);
    }
    // With no transcript, the saved text cannot be checked against it.
    let Some(transcript) = crate::summarize::transcript_bytes(home)? else {
        return Ok(None);
    };
    let mut result = RouteResult {
        route,
        coverage: vec![],
        rows: vec![],
        speakers: vec![],
        coverage_limitations: vec![],
    };
    let header = read_artifact(&home.join(&reference.filename), reference, |block| {
        result.rows.extend(block.rows);
        result.speakers.extend(block.speakers);
        Ok(())
    })
    .map_err(|e| failed(e.to_string()))?;
    // The store's Transcribe generation is not a check: another computer,
    // or a store that a save cleared, has no generation or another one
    // (KTD14 of the transcript removal plan).
    let expected = super::durable::configured_fingerprints(
        store,
        id,
        header.fingerprints.audio.clone(),
        spec,
    )?;
    let expected_coverage = super::stages::ranges(dir, &old)?;
    let same_coverage = expected_coverage
        .iter()
        .all(|range| super::covers(&header.coverage, *range))
        && header
            .coverage
            .iter()
            .all(|range| super::covers(&expected_coverage, *range));
    if header.snapshot != serde_json::to_value(spec)?
        || header.fingerprints != expected
        || digest(&transcript) != header.transcript
        || !same_coverage
    {
        return Ok(None);
    }
    result.coverage = header.coverage;
    result.coverage_limitations = header.limitations;
    super::validate_result(&result, &result.coverage)?;
    if manifest != session_manifest(home)? {
        return Ok(None);
    }
    // Check the source again after reading output; publication repeats this proof.
    if !same_audio(dir, home, &old, audio)? {
        return Ok(None);
    }
    let run = super::stages::generation(store, id)?;
    rescope(&mut result, &header.generation, &run);
    Ok(Some(Prefix {
        count: old.len(),
        result,
        reference: reference.clone(),
        proof: Proof {
            manifest,
            segments: segments.len(),
        },
    }))
}

/// The lowest epoch that [`rescope`] gives. The store gives epochs from 1
/// up, and does not get to this value. JavaScript keeps each integer below
/// 2^53 exact, and the live view sends epochs to it.
const MOVED_EPOCH: u64 = 1 << 52;

/// Put the saved rows and turns into the run's generation `run` when the
/// file has another generation `file` (KTD14 of the transcript removal
/// plan). The store keeps output under the generation of its scope, and
/// the Diarize stage accepts only turns of the run's generation. Each old
/// scope gets one new epoch from a digest of the old scope. Thus two old
/// scopes stay apart, and no old scope gets an epoch that the store gives
/// to new output. Text, timing and speaker groups do not change.
fn rescope(result: &mut RouteResult, file: &str, run: &str) {
    if file == run {
        return;
    }
    let moved = |scope: &mut SpeakerScope| {
        let text = digest(format!("{}\n{}", scope.generation, scope.epoch).as_bytes());
        // 13 hexadecimal digits are 52 bits.
        let low = u64::from_str_radix(&text[..13], 16).expect("a digest is hexadecimal");
        *scope = SpeakerScope {
            generation: run.into(),
            epoch: MOVED_EPOCH | low,
        };
    };
    for row in &mut result.rows {
        moved(&mut row.id.scope);
        if let Some(speaker) = &mut row.speaker {
            moved(&mut speaker.scope);
        }
    }
    for turn in &mut result.speakers {
        moved(&mut turn.speaker.scope);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use models::recognition::{RecognitionConfig, SpeakerSource};
    use std::sync::{Arc, Mutex};

    struct Case {
        temp: tempfile::TempDir,
        store: SharedStore,
        spec: ExecutionSpec,
        segments: Vec<Segment>,
    }
    impl Case {
        fn new() -> Self {
            Self::with_segments(2)
        }
        fn with_segments(count: u32) -> Self {
            let temp = tempfile::tempdir().unwrap();
            let store = Arc::new(Mutex::new(session_core::Store::open_in_memory().unwrap()));
            let at = chrono::DateTime::parse_from_rfc3339("2026-09-28T00:00:00Z").unwrap();
            lock(&store).create_session("s", at, None).unwrap();
            lock(&store)
                .set_home_path("s", temp.path().to_str().unwrap())
                .unwrap();
            let spec = models::recognition::resolve(&RecognitionConfig {
                asr_model: "whisper-large-v3-turbo-q5km".into(),
                speaker_source: SpeakerSource::Nemotron,
                ..Default::default()
            })
            .unwrap();
            let segments = (0..count)
                .map(|index| Segment {
                    index,
                    offset_ms: u64::from(index) * 2000,
                    duration_ms: 1000,
                    wall_start: at,
                    wall_end: at + chrono::Duration::seconds(1),
                    audio_file: format!("audio/{index}.opus"),
                    channels: 1,
                    ends_in_pause: false,
                    cut_before_ms: 0,
                    cut_after_ms: 0,
                })
                .collect::<Vec<_>>();
            for segment in &segments {
                lock(&store).put_segment("s", segment).unwrap();
                std::fs::create_dir_all(temp.path().join("audio")).unwrap();
                std::fs::write(
                    temp.path().join(&segment.audio_file),
                    [segment.index as u8; 8],
                )
                .unwrap();
                let path = temp.path().join(crate::proc_file(&segment.audio_file));
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                let mut wav = hound::WavWriter::create(
                    path,
                    hound::WavSpec {
                        channels: 1,
                        sample_rate: 16000,
                        bits_per_sample: 32,
                        sample_format: hound::SampleFormat::Float,
                    },
                )
                .unwrap();
                for _ in 0..16000 {
                    wav.write_sample(0.0_f32).unwrap();
                }
                wav.finalize().unwrap();
            }
            // The store has no Transcribe generation, as on a computer that
            // did not record the note (KTD14).
            let case = Self {
                temp,
                store,
                spec,
                segments,
            };
            case.publish(1);
            case
        }
        fn publish(&self, count: usize) {
            let coverage =
                super::super::stages::ranges(self.temp.path(), &self.segments[..count]).unwrap();
            self.publish_ranges(count, coverage);
        }
        fn publish_ranges(&self, count: usize, coverage: Vec<SampleRange>) {
            let speakers = lock(&self.store)
                .session("s")
                .unwrap()
                .unwrap()
                .speaker_count;
            let mut doc =
                session_core::folder::SessionDoc::new("s", speakers, &self.segments[..count])
                    .unwrap();
            doc.recognition_snapshot = Some(serde_json::to_value(&self.spec).unwrap());
            let text = b"Saved transcript";
            std::fs::write(self.temp.path().join("transcript.md"), text).unwrap();
            let header = ArtifactHeader {
                version: ARTIFACT_VERSION,
                generation: "g".into(),
                snapshot: serde_json::to_value(&self.spec).unwrap(),
                fingerprints: super::super::durable::configured_fingerprints(
                    &self.store,
                    "s",
                    "verified source".into(),
                    &self.spec,
                )
                .unwrap(),
                transcript: digest(text),
                limitations: vec![],
                coverage: coverage.clone(),
            };
            let blocks = coverage.iter().enumerate().map(|(index, range)| {
                let scope = SpeakerScope {
                    generation: "g".into(),
                    epoch: index as u64 + 10,
                };
                let speaker = SpeakerKey {
                    scope: scope.clone(),
                    input_start_sample: range.start,
                    local_id: 1,
                };
                OutputBlock {
                    key: format!("saved/{index}"),
                    scope: scope.clone(),
                    revision: 1,
                    coverage: Coverage {
                        received: Some(*range),
                        computed: Some(*range),
                        provisional: None,
                        committed: Some(*range),
                    },
                    rows: vec![RecognitionSegment {
                        id: RecognitionId {
                            scope,
                            input_start_sample: range.start,
                            ordinal: 0,
                        },
                        range: *range,
                        timing: TimingPrecision::NativeSegment,
                        text: "saved".into(),
                        speaker: Some(speaker.clone()),
                        revision: 1,
                        text_finality: Finality::Final,
                        speaker_finality: Finality::Final,
                    }],
                    speakers: vec![SpeakerTurn {
                        range: *range,
                        timing: TimingPrecision::NativeSegment,
                        speaker,
                        finality: Finality::Final,
                    }],
                }
            });
            doc.recognition_artifact = Some(
                write_artifact(&self.temp.path().join(ARTIFACT_FILE), &header, blocks).unwrap(),
            );
            doc.recognition_audio = Some(
                self.segments[..count]
                    .iter()
                    .map(|segment| {
                        (
                            segment.audio_file.clone(),
                            file_digest(&self.temp.path().join(&segment.audio_file)).unwrap(),
                        )
                    })
                    .collect(),
            );
            session_save::note_files::write_doc(self.temp.path(), &doc).unwrap();
        }
        fn read(&self) -> Result<Option<Prefix>, StageError> {
            read(
                &self.store,
                "s",
                self.temp.path(),
                &self.segments,
                &self.spec,
            )
        }
    }

    #[test]
    fn upgrade_save_publishes_the_replacement_for_resume() {
        let case = Case::new();
        let mut record = lock(&case.store).session("s").unwrap().unwrap();
        let mut old = serde_json::to_value(&case.spec).unwrap();
        old["config"]["speaker_source"] = "sortformer".into();
        record.recognition_snapshot = Some(old);
        let doc = crate::save::session_doc(&record, &case.segments[..1], case.temp.path()).unwrap();
        assert_eq!(
            doc.recognition_snapshot,
            Some(serde_json::to_value(&case.spec).unwrap()),
            "publish the replacement snapshot"
        );
        session_save::note_files::write_doc(case.temp.path(), &doc).unwrap();
        assert!(case.read().unwrap().is_some());
    }

    #[test]
    fn saved_prefix_reads_the_old_audio_copy_after_the_home_file_goes() {
        // KTD8 of the audio removal plan: the working location holds the
        // copy of the old audio and its processing file.
        let case = Case::new();
        let work = tempfile::tempdir().unwrap();
        let old = &case.segments[0].audio_file;
        for name in [old.clone(), crate::proc_file(old)] {
            let target = work.path().join(&name);
            std::fs::create_dir_all(target.parent().unwrap()).unwrap();
            std::fs::copy(case.temp.path().join(&name), target).unwrap();
        }
        let read = || read(&case.store, "s", work.path(), &case.segments, &case.spec);
        assert!(read().unwrap().is_some());

        // Another computer removes the old audio from the home folder.
        let home = case.temp.path();
        std::fs::write(
            home.join(session_core::folder::removal_marker(old)),
            session_core::folder::REMOVAL_MARKER_TEXT,
        )
        .unwrap();
        std::fs::remove_file(home.join(old)).unwrap();
        let prefix = read().unwrap().expect("the copy gives the prefix");
        retain(&case.store, "s", &prefix).unwrap();
        assert!(read().unwrap().is_some());

        // With no copy, no prefix is reused and no error occurs, also after
        // an attempt used the prefix.
        std::fs::remove_file(work.path().join(old)).unwrap();
        assert!(read().unwrap().is_none());
    }

    #[test]
    fn saved_prefix_rejects_changed_inputs_before_reuse() {
        for change in [
            "archive",
            "transcript",
            "geometry",
            "model",
            "runtime",
            "preprocessing",
            "artifact",
            "artifact-missing",
            "speaker-count",
        ] {
            let mut case = Case::new();
            assert!(case.read().unwrap().is_some());
            match change {
                "archive" => {
                    std::fs::write(case.temp.path().join("audio/0.opus"), b"changed").unwrap()
                }
                "transcript" => {
                    std::fs::write(case.temp.path().join("transcript.md"), b"edited").unwrap()
                }
                "geometry" => case.segments[0].offset_ms += 1,
                "model" => case.spec.artifacts[0].sha256.push('x'),
                "runtime" => case.spec.runtimes[0].revision.push('x'),
                "preprocessing" => case.spec.preprocessing_revision.push('x'),
                "artifact" => {
                    std::fs::write(case.temp.path().join(ARTIFACT_FILE), b"incomplete").unwrap()
                }
                "artifact-missing" => {
                    std::fs::remove_file(case.temp.path().join(ARTIFACT_FILE)).unwrap()
                }
                "speaker-count" => lock(&case.store)
                    .set_speaker_count("s", Some(session_core::SpeakerCount::Exact(3)))
                    .unwrap(),
                _ => unreachable!(),
            }
            assert!(case.read().unwrap().is_none(), "accepted changed {change}");
        }
    }

    #[test]
    fn saved_prefix_rechecks_parent_after_reuse_and_allows_retry() {
        let parents = [
            session_core::note_record::NOTE_RECORD_FILE,
            crate::join::TRANSCRIPT_FILE,
            "audio/0.opus",
            ARTIFACT_FILE,
        ];
        for filename in parents {
            let case = Case::new();
            // A Windows sharing violation gives the same error as an edit.
            // Shared readers allow the edit and prevent exclusive opens
            // through both checks.
            #[cfg(windows)]
            let _readers = {
                let processing = crate::proc_file(&case.segments[0].audio_file);
                parents
                    .into_iter()
                    .chain([session_core::note_folder::SESSION_FILE, &processing])
                    .map(|name| std::fs::File::open(case.temp.path().join(name)).unwrap())
                    .collect::<Vec<_>>()
            };
            let prefix = case.read().unwrap().unwrap();
            retain(&case.store, "s", &prefix).unwrap();
            #[cfg(windows)]
            {
                use std::os::windows::fs::OpenOptionsExt;
                let exclusive = std::fs::File::options()
                    .read(true)
                    .share_mode(0)
                    .open(case.temp.path().join(filename));
                assert_eq!(
                    exclusive.unwrap_err().raw_os_error(),
                    Some(32),
                    "{filename}"
                );
            }
            assert!(
                case.read().unwrap().is_some(),
                "unchanged retry before editing {filename}"
            );
            std::fs::write(
                case.temp.path().join(filename),
                b"changed during processing",
            )
            .unwrap();
            assert!(
                matches!(case.read(), Err(StageError::Failed(message)) if message.contains("changed during Resume")),
                "expected a parent change error for {filename}"
            );
        }
    }

    #[test]
    fn same_segments_ignores_the_cut_fields_and_not_the_audio() {
        // KTD21: the cut fields only make the silence lines.
        let at = chrono::DateTime::parse_from_rfc3339("2026-09-22T10:00:00-05:00").unwrap();
        let saved = Segment {
            index: 0,
            offset_ms: 0,
            duration_ms: 60_000,
            wall_start: at,
            wall_end: at + chrono::Duration::minutes(1),
            audio_file: "audio/segment-01.opus".into(),
            channels: 1,
            ends_in_pause: false,
            cut_before_ms: 0,
            cut_after_ms: 0,
        };
        let cut = Segment {
            cut_before_ms: 120_000,
            cut_after_ms: 600_000,
            ..saved.clone()
        };
        assert!(same_segments(
            std::slice::from_ref(&saved),
            std::slice::from_ref(&cut)
        ));
        let shorter = Segment {
            duration_ms: 30_000,
            ..cut.clone()
        };
        assert!(!same_segments(
            std::slice::from_ref(&saved),
            std::slice::from_ref(&shorter)
        ));
    }

    #[test]
    fn saved_prefix_accepts_a_note_saved_while_paused() {
        // A Stop while paused saves the last segment with its pause flag.
        // The resume clears the flag in the store only (KTD4 of the pause
        // plan), and the audio is the same.
        let case = Case::new();
        let mut doc = NoteFiles::read(case.temp.path()).unwrap().doc;
        for segment in &mut doc.segments {
            segment.ends_in_pause = true;
        }
        session_save::note_files::write_doc(case.temp.path(), &doc).unwrap();
        assert!(case.read().unwrap().is_some());
    }

    #[test]
    fn saved_prefix_accepts_an_edit_of_session_md_during_processing() {
        // R3: an agent's edit of `session.md` is not a change of the saved
        // prefix.
        let case = Case::new();
        let prefix = case.read().unwrap().unwrap();
        retain(&case.store, "s", &prefix).unwrap();
        std::fs::write(
            case.temp.path().join("session.md"),
            "---\ntitle: 'An agent title'\nsource: agent\n---\n\nAgent text.\n",
        )
        .unwrap();
        assert!(case.read().unwrap().is_some());
    }

    #[test]
    fn saved_prefix_accepts_a_tag_or_type_edit_during_processing() {
        // KTD2 of the note types and tags plan: the user fields are not
        // part of the saved prefix.
        let case = Case::new();
        let prefix = case.read().unwrap().unwrap();
        retain(&case.store, "s", &prefix).unwrap();
        let mut doc = NoteFiles::read(case.temp.path()).unwrap().doc;
        doc.tags = vec!["Topic::Security".into()];
        doc.pending_type = Some(session_core::folder::PendingType {
            to: Some("One on One".into()),
            from: None,
            by: "computer-b".into(),
            at: doc.started,
        });
        session_save::note_files::write_doc(case.temp.path(), &doc).unwrap();
        assert!(case.read().unwrap().is_some());
    }

    #[test]
    fn saved_prefix_accepts_next_completed_parent_on_repeated_resume() {
        let mut case = Case::new();
        // The store has the file's generation, so the scopes do not move.
        checkpoint::put(&case.store, "s", Stage::Transcribe, GENERATION_KEY, &"g").unwrap();
        let prefix = case.read().unwrap().unwrap();
        retain(&case.store, "s", &prefix).unwrap();
        case.publish(2);
        let mut next = case.segments[1].clone();
        next.index = 2;
        next.offset_ms = 4000;
        next.audio_file = "audio/2.opus".into();
        case.segments.push(next);
        let prefix = case.read().unwrap().unwrap();
        assert_eq!(prefix.count, 2);
        assert_eq!(prefix.result.rows.len(), 2);
        assert_eq!(prefix.result.speakers[0].speaker.scope.epoch, 10);
    }
    #[test]
    fn saved_prefix_moves_its_scopes_into_the_run_generation() {
        // KTD14: the store keeps output under the generation of its scope.
        // A store with no generation, or another one, gets the saved rows
        // in the run's generation, with the speaker groups kept.
        let case = Case::with_segments(3);
        case.publish(2);
        let prefix = case.read().unwrap().unwrap();
        let run: String = checkpoint::get(&case.store, "s", Stage::Transcribe, GENERATION_KEY)
            .unwrap()
            .expect("the read makes the run's generation");
        assert_ne!(run, "g");
        let rows = &prefix.result.rows;
        let turns = &prefix.result.speakers;
        assert_eq!(rows.len(), 2);
        assert_eq!(turns.len(), 2);
        for (row, turn) in rows.iter().zip(turns) {
            assert_eq!(row.text, "saved");
            assert_eq!(row.id.scope.generation, run);
            assert_eq!(row.speaker.as_ref(), Some(&turn.speaker));
            assert_eq!(turn.speaker.scope, row.id.scope);
            let epoch = row.id.scope.epoch;
            assert!((1 << 52..1 << 53).contains(&epoch), "epoch {epoch}");
        }
        assert_ne!(rows[0].id.scope, rows[1].id.scope);
        // A second read gives the same scopes.
        assert_eq!(case.read().unwrap().unwrap().result.rows, *rows);
    }

    #[test]
    fn saved_prefix_reads_the_note_files_when_session_md_names_old_copies() {
        let case = Case::new();
        // An older build named result copies that are not in the folder.
        let path = case.temp.path().join("session.md");
        let text = std::fs::read_to_string(&path).unwrap().replacen(
            "---\n",
            "---\nresult_generation:\n  id: committed-1\n  files:\n    transcript.md: a\n    summary.md: b\n",
            1,
        );
        std::fs::write(&path, text).unwrap();
        assert!(case.read().unwrap().is_some());
        // A missing transcript makes the saved text unusable.
        std::fs::remove_file(case.temp.path().join("transcript.md")).unwrap();
        assert!(case.read().unwrap().is_none());
    }

    #[test]
    fn saved_prefix_accepts_only_its_committed_publication_on_save_retry() {
        let case = Case::new();
        let prefix = case.read().unwrap().unwrap();
        retain(&case.store, "s", &prefix).unwrap();
        case.publish(2);
        assert!(
            case.read().is_err(),
            "an unrelated full parent is not our publication"
        );
        let doc = NoteFiles::read(case.temp.path()).unwrap().doc;
        checkpoint::put(
            &case.store,
            "s",
            Stage::Join,
            "recognition-artifact-reference-v1",
            &doc.recognition_artifact.unwrap(),
        )
        .unwrap();
        assert!(
            case.read().unwrap().is_none(),
            "committed Save retry must not reuse its own new result as an old prefix"
        );
    }

    #[test]
    fn saved_prefix_parent_edit_fails_publishing_attempt() {
        let case = Case::new();
        for segment in &case.segments {
            checkpoint::put(&case.store, "s", Stage::Assemble, &format!("audio-provenance-{:08}", segment.index), &serde_json::json!({
                "archive": file_digest(&case.temp.path().join(&segment.audio_file)).unwrap(),
                "processing": file_digest(&case.temp.path().join(crate::proc_file(&segment.audio_file))).unwrap(),
                "echo": digest(b"null"),
            })).unwrap();
        }
        let mut attempt = super::super::durable::Attempt::default();
        attempt
            .prepare(
                &case.store,
                "s",
                case.temp.path(),
                &case.segments,
                &case.spec,
                false,
            )
            .unwrap();
        std::fs::write(
            case.temp.path().join("transcript.md"),
            b"external edit after recognition",
        )
        .unwrap();
        let error = attempt
            .prepare(
                &case.store,
                "s",
                case.temp.path(),
                &case.segments,
                &case.spec,
                true,
            )
            .unwrap_err();
        assert!(error.to_string().contains("changed during Resume"));
    }
    #[test]
    fn review_split_epoch_coverage_reuses_three_segment_prefix() {
        let case = Case::with_segments(4);
        let spans = vec![
            SampleRange {
                start: 0,
                end: 4000,
            },
            SampleRange {
                start: 4000,
                end: 8000,
            },
            SampleRange {
                start: 8000,
                end: 12000,
            },
            SampleRange {
                start: 12000,
                end: 16000,
            },
            SampleRange {
                start: 32000,
                end: 36000,
            },
            SampleRange {
                start: 36000,
                end: 40000,
            },
            SampleRange {
                start: 40000,
                end: 44000,
            },
            SampleRange {
                start: 44000,
                end: 48000,
            },
            SampleRange {
                start: 64000,
                end: 68000,
            },
            SampleRange {
                start: 68000,
                end: 72000,
            },
            SampleRange {
                start: 72000,
                end: 80000,
            },
        ];
        case.publish_ranges(3, spans.clone());
        let prefix = case
            .read()
            .unwrap()
            .expect("equivalent eleven-epoch coverage must reuse three saved recording segments");
        assert_eq!(prefix.count, 3);
        assert_eq!(prefix.result.coverage, spans);
    }

    #[test]
    fn review_split_epoch_coverage_rejects_gaps_and_extra_audio() {
        for spans in [
            vec![
                SampleRange {
                    start: 0,
                    end: 7999,
                },
                SampleRange {
                    start: 8000,
                    end: 16000,
                },
            ],
            vec![
                SampleRange {
                    start: 0,
                    end: 8000,
                },
                SampleRange {
                    start: 8000,
                    end: 16001,
                },
            ],
        ] {
            let case = Case::new();
            case.publish_ranges(1, spans);
            assert!(case.read().unwrap().is_none());
        }
    }

    #[test]
    fn review_finished_resume_proof_does_not_block_later_edit_fallback() {
        for edit in ["transcript", "speaker-count"] {
            let mut case = Case::new();
            retain(&case.store, "s", &case.read().unwrap().unwrap()).unwrap();
            case.publish(2);
            let mut appended = case.segments[1].clone();
            appended.index = 2;
            appended.offset_ms = 4000;
            appended.audio_file = "audio/2.opus".into();
            case.segments.push(appended);
            if edit == "transcript" {
                std::fs::write(
                    case.temp.path().join("transcript.md"),
                    b"corrected between completed Resumes",
                )
                .unwrap();
            } else {
                lock(&case.store)
                    .set_speaker_count("s", Some(session_core::SpeakerCount::Exact(3)))
                    .unwrap();
            }
            assert!(
                case.read()
                    .expect(
                        "a proof from the previous completed Resume must permit ordinary fallback"
                    )
                    .is_none()
            );
            assert!(
                checkpoint::get::<Proof>(&case.store, "s", Stage::Transcribe, KEY)
                    .unwrap()
                    .is_none(),
                "expired proof must not reappear on retry"
            );
            assert!(case.read().unwrap().is_none());
        }
    }

    #[test]
    fn review_pyannote_global_speaker_count_declines_tail_only_clustering() {
        for count in [
            models::recognition::SpeakerCount::Exact { count: 3 },
            models::recognition::SpeakerCount::Range { min: 2, max: 4 },
        ] {
            let mut case = Case::new();
            case.spec = models::recognition::resolve(&RecognitionConfig {
                asr_model: "parakeet-tdt-0.6b-v3-q80".into(),
                speaker_source: SpeakerSource::Pyannote,
                speaker_count: Some(count),
                ..Default::default()
            })
            .unwrap();
            let effective = match count {
                models::recognition::SpeakerCount::Exact { count } => {
                    session_core::SpeakerCount::Exact(count)
                }
                models::recognition::SpeakerCount::Range { min, max } => {
                    session_core::SpeakerCount::Range { min, max }
                }
            };
            lock(&case.store)
                .set_speaker_count("s", Some(effective))
                .unwrap();
            case.publish(1);
            assert!(
                case.read().unwrap().is_none(),
                "a whole-meeting count must keep whole-meeting clustering"
            );
        }
    }
}
