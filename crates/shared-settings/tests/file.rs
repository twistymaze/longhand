//! The shared settings file (U1): a read never writes, and a save patches
//! only its own fields, so versions and computers do not reset each
//! other's values (R15, R17, KTD2, KTD3).

use std::fs;
use std::path::Path;

use models::recognition::{ProcessingMode, SpeakerCount, SpeakerSource};
use serde_json::{Value, json};
use shared_settings::file::{
    AUDIO_REMOVAL_MAX_DAYS, AudioRemoval, CheckTime, DEFAULT_AUDIO_REMOVAL_DAYS, Field, FileRead,
    KEY_TRANSCRIPT_REMOVAL, SCHEMA_VERSION, SETTINGS_FILE, SaveError, SharedValue,
    TranscriptRemoval, Unavailable, read_settings, save_settings,
};
use shared_settings::view::{RemovalDelay, effective_transcript_removal, load};

fn folder() -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    fs::create_dir_all(root.path().join(".longhand")).unwrap();
    root
}

fn write_raw(root: &Path, value: &Value) {
    fs::write(
        root.join(".longhand").join(SETTINGS_FILE),
        serde_json::to_vec_pretty(value).unwrap(),
    )
    .unwrap();
}

fn on_disk(root: &Path) -> Value {
    serde_json::from_slice(&fs::read(root.join(".longhand").join(SETTINGS_FILE)).unwrap()).unwrap()
}

fn parsed(root: &Path) -> shared_settings::file::SettingsFile {
    match read_settings(root) {
        FileRead::Parsed(file) => file,
        other => panic!("expected a parsed file, got {other:?}"),
    }
}

fn full() -> Value {
    json!({
        "schema_version": 1,
        "active_summary_prompt": "prompt-a",
        "default_speaker_count": {"kind": "exact", "count": 3},
        "asr_model": models::DEFAULT_ASR_MODEL,
        "live_transcript": true,
        "speaker_source": "sortformer",
        "speaker_processing_mode": "during_recording",
        "recognition_language": "de",
        "check_updates_automatically": false,
        "audio_removal": 90
    })
}

#[test]
fn the_longhand_folder_matches_the_library_scan() {
    assert_eq!(
        shared_settings::file::LONGHAND_FOLDER,
        library::scan::LONGHAND_FOLDER
    );
}

#[test]
fn a_full_file_parses_every_field_as_known() {
    let root = folder();
    write_raw(root.path(), &full());
    let fields = parsed(root.path()).fields;
    assert_eq!(
        fields.active_summary_prompt,
        Field::Known("prompt-a".into())
    );
    assert_eq!(
        fields.default_speaker_count,
        Field::Known(Some(SpeakerCount::Exact { count: 3 }))
    );
    assert_eq!(
        fields.asr_model,
        Field::Known(models::DEFAULT_ASR_MODEL.to_string())
    );
    assert_eq!(fields.live_transcript, Field::Known(true));
    assert_eq!(fields.speaker_source, Field::Known(SpeakerSource::Nemotron));
    assert_eq!(
        fields.speaker_processing_mode,
        Field::Known(ProcessingMode::DuringRecording)
    );
    assert_eq!(fields.recognition_language, Field::Known(Some("de".into())));
    assert_eq!(fields.check_updates_automatically, Field::Known(false));
    assert_eq!(
        fields.audio_removal,
        Field::Known(AudioRemoval::AfterDays(90))
    );
    assert_eq!(fields.schema_version, Some(1));
    assert!(!fields.newer_schema());
}

#[test]
fn legacy_sortformer_and_explicit_sources_parse_as_known_values() {
    for (source, expected) in [
        ("sortformer", SpeakerSource::Nemotron),
        ("nemotron", SpeakerSource::Nemotron),
        ("pyannote", SpeakerSource::Pyannote),
        ("off", SpeakerSource::Off),
    ] {
        let root = folder();
        write_raw(root.path(), &json!({"speaker_source": source}));
        assert_eq!(
            parsed(root.path()).fields.speaker_source,
            Field::Known(expected),
            "{source}"
        );
    }
}

#[test]
fn a_missing_field_is_absent_and_null_is_a_known_empty_value() {
    let root = folder();
    write_raw(
        root.path(),
        &json!({"default_speaker_count": null, "recognition_language": null}),
    );
    let fields = parsed(root.path()).fields;
    assert_eq!(fields.default_speaker_count, Field::Known(None));
    assert_eq!(fields.recognition_language, Field::Known(None));
    assert_eq!(fields.live_transcript, Field::Absent);
    assert_eq!(fields.asr_model, Field::Absent);
    assert_eq!(fields.schema_version, None);
}

#[test]
fn a_patch_of_live_transcript_keeps_every_other_field() {
    // AE12: B has A's active prompt, and B turns off live transcript.
    let root = folder();
    write_raw(root.path(), &full());
    save_settings(root.path(), &[SharedValue::LiveTranscript(false)]).unwrap();
    let mut expected = full();
    expected["live_transcript"] = json!(false);
    assert_eq!(on_disk(root.path()), expected);
}

#[test]
fn a_newer_version_and_an_unknown_field_survive_a_patch() {
    // AE11: the file comes from a newer build.
    let root = folder();
    let mut newer = full();
    newer["schema_version"] = json!(9);
    newer["future_field"] = json!({"nested": [1, 2, 3]});
    write_raw(root.path(), &newer);
    assert!(parsed(root.path()).fields.newer_schema());
    save_settings(root.path(), &[SharedValue::CheckUpdatesAutomatically(true)]).unwrap();
    let after = on_disk(root.path());
    assert_eq!(after["schema_version"], json!(9));
    assert_eq!(after["future_field"], json!({"nested": [1, 2, 3]}));
    assert_eq!(after["check_updates_automatically"], json!(true));
}

#[test]
fn a_patch_raises_an_older_version_to_this_build() {
    let root = folder();
    let mut older = full();
    older["schema_version"] = json!(0);
    write_raw(root.path(), &older);
    save_settings(root.path(), &[SharedValue::LiveTranscript(true)]).unwrap();
    assert_eq!(
        on_disk(root.path())["schema_version"],
        json!(SCHEMA_VERSION)
    );
}

#[test]
fn a_model_that_is_not_in_the_catalog_is_unknown_and_survives_a_patch() {
    let root = folder();
    let mut value = full();
    value["asr_model"] = json!("model-from-the-future");
    write_raw(root.path(), &value);
    assert_eq!(
        parsed(root.path()).fields.asr_model,
        Field::Unknown(json!("model-from-the-future"))
    );
    save_settings(root.path(), &[SharedValue::RecognitionLanguage(None)]).unwrap();
    let after = on_disk(root.path());
    assert_eq!(after["asr_model"], json!("model-from-the-future"));
    assert_eq!(after["recognition_language"], Value::Null);
}

#[test]
fn a_catalog_id_that_is_not_a_transcription_model_is_unknown() {
    let root = folder();
    let not_asr = models::CATALOG
        .iter()
        .find(|m| m.kind != models::ModelKind::Asr)
        .expect("the catalog has a model that is not a transcription model");
    write_raw(root.path(), &json!({"asr_model": not_asr.id}));
    assert_eq!(
        parsed(root.path()).fields.asr_model,
        Field::Unknown(json!(not_asr.id))
    );
}

#[test]
fn a_newer_speaker_source_is_unknown_not_the_default() {
    let root = folder();
    write_raw(
        root.path(),
        &json!({"speaker_source": "hologram", "speaker_processing_mode": "telepathy"}),
    );
    let fields = parsed(root.path()).fields;
    assert_eq!(fields.speaker_source, Field::Unknown(json!("hologram")));
    assert_eq!(
        fields.speaker_processing_mode,
        Field::Unknown(json!("telepathy"))
    );
}

#[test]
fn a_value_of_the_wrong_type_is_unknown_and_other_fields_still_parse() {
    let root = folder();
    write_raw(
        root.path(),
        &json!({
            "live_transcript": "yes",
            "default_speaker_count": {"kind": "exact", "count": 0},
            "active_summary_prompt": 7,
            "check_updates_automatically": true
        }),
    );
    let fields = parsed(root.path()).fields;
    assert_eq!(fields.live_transcript, Field::Unknown(json!("yes")));
    assert_eq!(
        fields.default_speaker_count,
        Field::Unknown(json!({"kind": "exact", "count": 0}))
    );
    assert_eq!(fields.active_summary_prompt, Field::Unknown(json!(7)));
    assert_eq!(fields.check_updates_automatically, Field::Known(true));
}

#[test]
fn a_read_writes_nothing() {
    let root = folder();
    write_raw(root.path(), &full());
    let path = root.path().join(".longhand").join(SETTINGS_FILE);
    let bytes = fs::read(&path).unwrap();
    let modified = fs::metadata(&path).unwrap().modified().unwrap();
    for _ in 0..3 {
        parsed(root.path());
    }
    assert_eq!(fs::read(&path).unwrap(), bytes);
    assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), modified);
    let names: Vec<_> = fs::read_dir(root.path().join(".longhand"))
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names, vec![SETTINGS_FILE]);
}

#[test]
fn a_truncated_file_is_not_available_and_a_patch_refuses_to_write() {
    let root = folder();
    let text = serde_json::to_string_pretty(&full()).unwrap();
    let half = &text[..text.len() / 2];
    let path = root.path().join(".longhand").join(SETTINGS_FILE);
    fs::write(&path, half).unwrap();
    assert!(matches!(
        read_settings(root.path()),
        FileRead::NotAvailable(Unavailable::DoesNotParse(_))
    ));
    let saved = save_settings(root.path(), &[SharedValue::LiveTranscript(false)]);
    assert!(matches!(
        saved,
        Err(SaveError::NotAvailable(Unavailable::DoesNotParse(_)))
    ));
    assert_eq!(fs::read_to_string(&path).unwrap(), half);
}

#[test]
fn a_file_that_is_not_an_object_is_not_available() {
    let root = folder();
    write_raw(root.path(), &json!([1, 2]));
    assert!(matches!(
        read_settings(root.path()),
        FileRead::NotAvailable(Unavailable::DoesNotParse(_))
    ));
}

#[test]
fn a_conflict_copy_of_the_settings_file_has_no_effect() {
    let root = folder();
    write_raw(root.path(), &full());
    let mut other = full();
    other["live_transcript"] = json!(false);
    other["active_summary_prompt"] = json!("prompt-b");
    fs::write(
        root.path().join(".longhand").join("settings 2.json"),
        serde_json::to_vec(&other).unwrap(),
    )
    .unwrap();
    let fields = parsed(root.path()).fields;
    assert_eq!(fields.live_transcript, Field::Known(true));
    assert_eq!(
        fields.active_summary_prompt,
        Field::Known("prompt-a".into())
    );
    save_settings(root.path(), &[SharedValue::CheckUpdatesAutomatically(true)]).unwrap();
    let copy: Value = serde_json::from_slice(
        &fs::read(root.path().join(".longhand").join("settings 2.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(copy, other);
}

#[test]
fn a_folder_with_no_settings_file_reads_as_missing_and_a_patch_refuses() {
    let root = tempfile::tempdir().unwrap();
    assert!(matches!(read_settings(root.path()), FileRead::Missing));
    fs::create_dir_all(root.path().join(".longhand")).unwrap();
    assert!(matches!(read_settings(root.path()), FileRead::Missing));
    assert!(matches!(
        save_settings(root.path(), &[SharedValue::LiveTranscript(false)]),
        Err(SaveError::Missing)
    ));
    assert!(!root.path().join(".longhand").join(SETTINGS_FILE).exists());
}

#[test]
fn a_folder_that_does_not_exist_is_not_available() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("gone");
    assert!(matches!(
        read_settings(&root),
        FileRead::NotAvailable(Unavailable::FolderMissing)
    ));
    assert!(matches!(
        save_settings(&root, &[SharedValue::LiveTranscript(false)]),
        Err(SaveError::NotAvailable(Unavailable::FolderMissing))
    ));
    assert!(!root.exists());
}

#[test]
fn every_value_of_a_patch_is_written_under_its_own_key() {
    let root = folder();
    write_raw(root.path(), &json!({"schema_version": 1}));
    save_settings(
        root.path(),
        &[
            SharedValue::ActiveSummaryPrompt("p".into()),
            SharedValue::DefaultSpeakerCount(Some(SpeakerCount::Range { min: 2, max: 4 })),
            SharedValue::AsrModel(models::DEFAULT_ASR_MODEL.into()),
            SharedValue::LiveTranscript(false),
            SharedValue::SpeakerSource(SpeakerSource::Off),
            SharedValue::SpeakerProcessingMode(ProcessingMode::AfterStop),
            SharedValue::RecognitionLanguage(Some("fr".into())),
            SharedValue::CheckUpdatesAutomatically(false),
            SharedValue::AudioRemoval(AudioRemoval::Off),
        ],
    )
    .unwrap();
    assert_eq!(
        on_disk(root.path()),
        json!({
            "schema_version": SCHEMA_VERSION,
            "active_summary_prompt": "p",
            "default_speaker_count": {"kind": "range", "min": 2, "max": 4},
            "asr_model": models::DEFAULT_ASR_MODEL,
            "live_transcript": false,
            "speaker_source": "off",
            "speaker_processing_mode": "after_stop",
            "recognition_language": "fr",
            "check_updates_automatically": false,
            "audio_removal": "off"
        })
    );
}

#[test]
fn the_defaults_parse_as_known_values() {
    let fields =
        shared_settings::file::SharedFields::from_raw(&shared_settings::file::default_settings());
    assert_eq!(
        fields.active_summary_prompt,
        Field::Known("topic-summary".into())
    );
    assert_eq!(fields.default_speaker_count, Field::Known(None));
    assert_eq!(
        fields.asr_model,
        Field::Known(models::DEFAULT_ASR_MODEL.to_string())
    );
    assert_eq!(fields.live_transcript, Field::Known(true));
    assert_eq!(
        fields.speaker_source,
        Field::Known(SpeakerSource::default())
    );
    assert_eq!(
        fields.speaker_processing_mode,
        Field::Known(ProcessingMode::default())
    );
    assert_eq!(fields.recognition_language, Field::Known(None));
    assert_eq!(fields.check_updates_automatically, Field::Known(true));
    assert_eq!(
        fields.audio_removal,
        Field::Known(AudioRemoval::AfterDays(DEFAULT_AUDIO_REMOVAL_DAYS))
    );
    assert_eq!(DEFAULT_AUDIO_REMOVAL_DAYS, 30);
    assert_eq!(fields.schema_version, Some(SCHEMA_VERSION));
}

// The audio removal setting (U1 of the plan for removing old audio: R1,
// R2, AE10, KTD3).

/// The number of days after which the shared view of `root` removes audio.
/// `None` is "no automatic removal". This reads the folder and writes
/// nothing.
fn delay_days(root: &Path) -> Option<u32> {
    load(root, None).view.audio_removal_days()
}

#[test]
fn a_number_of_days_and_off_parse_as_known_and_give_the_delay() {
    let root = folder();
    write_raw(root.path(), &json!({"audio_removal": 45}));
    assert_eq!(
        parsed(root.path()).fields.audio_removal,
        Field::Known(AudioRemoval::AfterDays(45))
    );
    assert_eq!(delay_days(root.path()), Some(45));

    write_raw(root.path(), &json!({"audio_removal": "off"}));
    assert_eq!(
        parsed(root.path()).fields.audio_removal,
        Field::Known(AudioRemoval::Off)
    );
    assert_eq!(delay_days(root.path()), None);
}

#[test]
fn the_first_and_the_last_day_of_the_range_parse() {
    let root = folder();
    for days in [1, AUDIO_REMOVAL_MAX_DAYS] {
        write_raw(root.path(), &json!({"audio_removal": days}));
        assert_eq!(
            parsed(root.path()).fields.audio_removal,
            Field::Known(AudioRemoval::AfterDays(days))
        );
        assert_eq!(delay_days(root.path()), Some(days));
    }
    assert_eq!(AUDIO_REMOVAL_MAX_DAYS, 3650);
}

#[test]
fn a_value_outside_the_range_or_of_another_form_is_unknown_and_gives_no_delay() {
    let root = folder();
    for value in [
        json!(0),
        json!(-1),
        json!(3651),
        json!(1.5),
        json!("30"),
        json!("never"),
        json!("Off"),
        json!(null),
        json!(true),
        json!({"days": 30}),
    ] {
        write_raw(root.path(), &json!({"audio_removal": value}));
        assert_eq!(
            parsed(root.path()).fields.audio_removal,
            Field::Unknown(value.clone()),
            "{value}"
        );
        assert_eq!(delay_days(root.path()), None, "{value}");
    }
}

#[test]
fn an_unknown_audio_removal_value_shows_in_the_unknown_values() {
    let root = folder();
    write_raw(root.path(), &json!({"audio_removal": 0}));
    let fields = parsed(root.path()).fields;
    assert_eq!(
        fields.unknown_values(),
        vec![(shared_settings::file::KEY_AUDIO_REMOVAL, &json!(0))]
    );
}

#[test]
fn a_readable_file_with_no_audio_removal_key_gives_the_default_delay() {
    // KTD3: an absent key in a readable file means the default.
    let root = folder();
    write_raw(root.path(), &json!({"schema_version": 1}));
    assert_eq!(parsed(root.path()).fields.audio_removal, Field::Absent);
    assert_eq!(delay_days(root.path()), Some(DEFAULT_AUDIO_REMOVAL_DAYS));
}

#[test]
fn a_file_from_a_newer_build_still_gives_its_delay() {
    let root = folder();
    write_raw(
        root.path(),
        &json!({"schema_version": 9, "audio_removal": 12, "future_field": 1}),
    );
    assert_eq!(delay_days(root.path()), Some(12));
}

#[test]
fn a_settings_file_that_does_not_parse_gives_no_delay_and_the_read_writes_nothing() {
    // AE10: a half-synced file.
    let root = folder();
    let mut value = full();
    value["audio_removal"] = json!(5);
    let text = serde_json::to_string_pretty(&value).unwrap();
    let half = &text[..text.len() / 2];
    let path = root.path().join(".longhand").join(SETTINGS_FILE);
    fs::write(&path, half).unwrap();
    let modified = fs::metadata(&path).unwrap().modified().unwrap();
    for _ in 0..3 {
        assert_eq!(delay_days(root.path()), None);
    }
    assert_eq!(fs::read_to_string(&path).unwrap(), half);
    assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), modified);
    let names: Vec<_> = fs::read_dir(root.path().join(".longhand"))
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names, vec![SETTINGS_FILE]);
}

#[test]
fn a_cache_with_a_delay_gives_no_delay_while_the_file_does_not_parse() {
    // R2: the cache is only for display. No audio goes while the shared
    // settings cannot be read.
    let root = folder();
    write_raw(root.path(), &json!({"audio_removal": 7}));
    let cache = load(root.path(), None)
        .cache
        .expect("a first load gives a cache");
    fs::write(
        root.path().join(".longhand").join(SETTINGS_FILE),
        "{\"audio",
    )
    .unwrap();
    let view = load(root.path(), Some(&cache)).view;
    assert_eq!(
        view.fields.audio_removal,
        Field::Known(AudioRemoval::AfterDays(7))
    );
    assert_eq!(view.audio_removal_days(), None);
}

#[test]
fn a_folder_with_no_settings_file_or_no_folder_gives_no_delay() {
    let root = tempfile::tempdir().unwrap();
    assert_eq!(delay_days(root.path()), None);
    assert!(!root.path().join(".longhand").exists());
    let gone = root.path().join("gone");
    assert_eq!(delay_days(&gone), None);
    assert!(!gone.exists());
}

#[test]
fn a_conflict_copy_with_another_delay_has_no_effect() {
    let root = folder();
    write_raw(root.path(), &json!({"audio_removal": 90}));
    fs::write(
        root.path().join(".longhand").join("settings 2.json"),
        serde_json::to_vec(&json!({"audio_removal": 1})).unwrap(),
    )
    .unwrap();
    assert_eq!(delay_days(root.path()), Some(90));
}

#[test]
fn a_save_of_another_field_keeps_the_audio_removal_value() {
    let root = folder();
    for value in [json!("off"), json!(12), json!(0)] {
        write_raw(
            root.path(),
            &json!({"schema_version": 1, "audio_removal": value}),
        );
        save_settings(root.path(), &[SharedValue::LiveTranscript(false)]).unwrap();
        assert_eq!(on_disk(root.path())["audio_removal"], value);
    }
}

#[test]
fn a_save_of_audio_removal_keeps_every_other_field_and_unknown_fields() {
    let root = folder();
    let mut value = full();
    value["future_field"] = json!({"nested": true});
    value["asr_model"] = json!("model-from-the-future");
    write_raw(root.path(), &value);
    save_settings(
        root.path(),
        &[SharedValue::AudioRemoval(AudioRemoval::AfterDays(3650))],
    )
    .unwrap();
    let mut expected = value;
    expected["audio_removal"] = json!(3650);
    assert_eq!(on_disk(root.path()), expected);
    save_settings(root.path(), &[SharedValue::AudioRemoval(AudioRemoval::Off)]).unwrap();
    expected["audio_removal"] = json!("off");
    assert_eq!(on_disk(root.path()), expected);
}

// The transcript removal setting (U1 of the plan for removing old
// transcripts: R1, R2, R4, AE9, KTD7, KTD8).

/// The transcript removal value of the shared view of `root`, before R4
/// applies. This reads the folder and writes nothing.
fn transcript_removal(root: &Path) -> RemovalDelay {
    load(root, None).view.transcript_removal()
}

#[test]
fn a_file_with_no_transcript_removal_key_reads_as_off() {
    // AE9: a storage folder from before this feature keeps every
    // transcript.
    let root = folder();
    write_raw(
        root.path(),
        &json!({"schema_version": 1, "audio_removal": 30}),
    );
    assert_eq!(parsed(root.path()).fields.transcript_removal, Field::Absent);
    assert_eq!(transcript_removal(root.path()), RemovalDelay::Off);
    assert_eq!(load(root.path(), None).view.transcript_removal_days(), None);
}

#[test]
fn off_and_the_first_and_the_last_day_of_the_range_parse_as_known() {
    let root = folder();
    write_raw(root.path(), &json!({"transcript_removal": "off"}));
    assert_eq!(
        parsed(root.path()).fields.transcript_removal,
        Field::Known(TranscriptRemoval::Off)
    );
    assert_eq!(transcript_removal(root.path()), RemovalDelay::Off);
    for days in [1, 3650] {
        write_raw(root.path(), &json!({"transcript_removal": days}));
        assert_eq!(
            parsed(root.path()).fields.transcript_removal,
            Field::Known(TranscriptRemoval::AfterDays(days))
        );
        assert_eq!(
            transcript_removal(root.path()),
            RemovalDelay::AfterDays(days)
        );
    }
}

#[test]
fn a_transcript_removal_value_outside_the_range_or_of_another_form_is_unknown() {
    let root = folder();
    for value in [json!(0), json!(3651), json!("soon")] {
        write_raw(
            root.path(),
            &json!({"audio_removal": 30, "transcript_removal": value}),
        );
        let fields = parsed(root.path()).fields;
        assert_eq!(
            fields.transcript_removal,
            Field::Unknown(value.clone()),
            "{value}"
        );
        assert_eq!(
            fields.unknown_values(),
            vec![(KEY_TRANSCRIPT_REMOVAL, &value)],
            "{value}"
        );
        assert_eq!(transcript_removal(root.path()), RemovalDelay::Unknown);
        assert_eq!(
            load(root.path(), None).view.transcript_removal_days(),
            None,
            "{value}"
        );
    }
}

#[test]
fn a_save_of_another_field_keeps_the_transcript_removal_value() {
    let root = folder();
    for value in [json!("off"), json!(60), json!(0), json!("soon")] {
        write_raw(
            root.path(),
            &json!({"schema_version": 1, "transcript_removal": value}),
        );
        save_settings(
            root.path(),
            &[SharedValue::AudioRemoval(AudioRemoval::AfterDays(90))],
        )
        .unwrap();
        assert_eq!(on_disk(root.path())["transcript_removal"], value);
    }
}

#[test]
fn a_save_writes_the_transcript_removal_value_in_the_audio_form() {
    let root = folder();
    write_raw(root.path(), &json!({"schema_version": 1}));
    save_settings(
        root.path(),
        &[SharedValue::TranscriptRemoval(
            TranscriptRemoval::AfterDays(90),
        )],
    )
    .unwrap();
    assert_eq!(on_disk(root.path())["transcript_removal"], json!(90));
    save_settings(
        root.path(),
        &[SharedValue::TranscriptRemoval(TranscriptRemoval::Off)],
    )
    .unwrap();
    assert_eq!(on_disk(root.path())["transcript_removal"], json!("off"));
}

#[test]
fn the_defaults_write_transcript_removal_off() {
    // R2, KTD8.
    let defaults = shared_settings::file::default_settings();
    assert_eq!(defaults["transcript_removal"], json!("off"));
    assert_eq!(
        shared_settings::file::SharedFields::from_raw(&defaults).transcript_removal,
        Field::Known(TranscriptRemoval::Off)
    );
}

#[test]
fn the_effective_transcript_delay_is_never_shorter_than_the_audio_delay() {
    // R4, KTD7.
    use RemovalDelay::{AfterDays, Off, Unknown};
    for (audio, transcript, effective) in [
        (AfterDays(30), AfterDays(60), AfterDays(60)),
        (AfterDays(30), AfterDays(20), AfterDays(30)),
        (AfterDays(30), Off, Off),
        (Off, AfterDays(60), Off),
        (Off, Off, Off),
        (Unknown, AfterDays(60), Unknown),
        (AfterDays(30), Unknown, Unknown),
        (Unknown, Off, Unknown),
        (Off, Unknown, Unknown),
    ] {
        assert_eq!(
            effective_transcript_removal(audio, transcript),
            effective,
            "audio {audio:?}, transcript {transcript:?}"
        );
    }
    assert_eq!(AfterDays(60).days(), Some(60));
    assert_eq!(Off.days(), None);
    assert_eq!(Unknown.days(), None);
}

#[test]
fn the_view_gives_the_effective_transcript_delay() {
    let root = folder();
    for (file, days) in [
        (
            json!({"audio_removal": 30, "transcript_removal": 60}),
            Some(60),
        ),
        (
            json!({"audio_removal": 30, "transcript_removal": 20}),
            Some(30),
        ),
        (
            json!({"transcript_removal": 20}),
            Some(DEFAULT_AUDIO_REMOVAL_DAYS),
        ),
        (
            json!({"audio_removal": "off", "transcript_removal": 60}),
            None,
        ),
        (json!({"audio_removal": 0, "transcript_removal": 60}), None),
    ] {
        write_raw(root.path(), &file);
        assert_eq!(
            load(root.path(), None).view.transcript_removal_days(),
            days,
            "{file}"
        );
    }
}

#[test]
fn a_view_that_is_not_available_gives_no_transcript_delay() {
    // R2: while the shared settings cannot be read, no transcript goes,
    // also when the cache holds a delay.
    let root = folder();
    write_raw(
        root.path(),
        &json!({"audio_removal": 30, "transcript_removal": 60}),
    );
    let cache = load(root.path(), None)
        .cache
        .expect("a first load gives a cache");
    fs::write(
        root.path().join(".longhand").join(SETTINGS_FILE),
        "{\"transcript",
    )
    .unwrap();
    let view = load(root.path(), Some(&cache)).view;
    assert_eq!(
        view.fields.transcript_removal,
        Field::Known(TranscriptRemoval::AfterDays(60))
    );
    assert_eq!(view.transcript_removal(), RemovalDelay::Unknown);
    assert_eq!(view.audio_removal(), RemovalDelay::Unknown);
    assert_eq!(view.transcript_removal_days(), None);

    let gone = root.path().join("gone");
    assert_eq!(
        load(&gone, Some(&cache)).view.transcript_removal_days(),
        None
    );
}

// ------------------------------------------------------------ note types

#[test]
fn the_note_types_and_the_default_type_parse_and_null_is_no_type() {
    // R2, R7, KTD9.
    let root = folder();
    write_raw(
        root.path(),
        &json!({"note_types": ["Pathfinder", "One on One"], "default_note_type": "Pathfinder"}),
    );
    let fields = parsed(root.path()).fields;
    assert_eq!(
        fields.note_types,
        Field::Known(vec!["Pathfinder".to_string(), "One on One".to_string()])
    );
    assert_eq!(
        fields.default_note_type,
        Field::Known(Some("Pathfinder".to_string()))
    );

    write_raw(root.path(), &json!({"default_note_type": null}));
    let fields = parsed(root.path()).fields;
    assert_eq!(fields.note_types, Field::Absent);
    assert_eq!(fields.default_note_type, Field::Known(None));
}

#[test]
fn a_note_type_list_of_the_wrong_form_is_unknown() {
    let root = folder();
    write_raw(
        root.path(),
        &json!({"note_types": "Pathfinder", "default_note_type": 3}),
    );
    let fields = parsed(root.path()).fields;
    assert_eq!(fields.note_types, Field::Unknown(json!("Pathfinder")));
    assert_eq!(fields.default_note_type, Field::Unknown(json!(3)));
    let keys: Vec<_> = fields
        .unknown_values()
        .into_iter()
        .map(|(k, _)| k)
        .collect();
    assert_eq!(keys, ["note_types", "default_note_type"]);
}

#[test]
fn a_save_of_another_field_keeps_the_note_types_and_the_default_type() {
    // The prevention rule of the shared settings rules: a save of another
    // field keeps each new field.
    let root = folder();
    write_raw(
        root.path(),
        &json!({
            "schema_version": 1,
            "note_types": ["Pathfinder", "One on One"],
            "default_note_type": "One on One"
        }),
    );
    save_settings(root.path(), &[SharedValue::LiveTranscript(false)]).unwrap();
    let raw = on_disk(root.path());
    assert_eq!(raw["note_types"], json!(["Pathfinder", "One on One"]));
    assert_eq!(raw["default_note_type"], json!("One on One"));
    assert_eq!(raw["live_transcript"], json!(false));
}

#[test]
fn a_save_of_the_note_types_keeps_every_other_field() {
    let root = folder();
    let mut before = full();
    before["from_a_newer_build"] = json!({"x": 1});
    write_raw(root.path(), &before);
    save_settings(
        root.path(),
        &[
            SharedValue::NoteTypes(vec!["Pathfinder".into()]),
            SharedValue::DefaultNoteType(None),
        ],
    )
    .unwrap();
    let mut expected = before;
    expected["note_types"] = json!(["Pathfinder"]);
    expected["default_note_type"] = Value::Null;
    assert_eq!(on_disk(root.path()), expected);
}

/// Each name and its bytes in the `.longhand` folder of `root`.
fn longhand_files(root: &Path) -> Vec<(std::ffi::OsString, Vec<u8>)> {
    let mut files: Vec<_> = fs::read_dir(root.join(".longhand"))
        .unwrap()
        .map(|e| {
            let e = e.unwrap();
            (e.file_name(), fs::read(e.path()).unwrap())
        })
        .collect();
    files.sort();
    files
}

/// The effective type names of a read of `root` by a computer with no
/// cache.
fn effective_names(root: &Path) -> Vec<String> {
    let loaded = load(root, None);
    let shared = loaded
        .view
        .fields
        .note_types
        .known()
        .cloned()
        .unwrap_or_default();
    shared_settings::note_types::effective_types(&shared, &[])
        .into_iter()
        .map(|t| t.name)
        .collect()
}

#[test]
fn a_read_of_the_note_types_writes_nothing_for_a_file_that_does_not_parse() {
    let root = folder();
    let path = root.path().join(".longhand").join(SETTINGS_FILE);
    fs::write(&path, r#"{"note_types": ["Pathfinder""#).unwrap();
    let before = longhand_files(root.path());
    assert!(effective_names(root.path()).is_empty());
    assert_eq!(longhand_files(root.path()), before);
}

#[test]
fn a_read_of_the_note_types_writes_nothing_for_a_newer_schema_version() {
    let root = folder();
    write_raw(
        root.path(),
        &json!({"schema_version": SCHEMA_VERSION + 1, "note_types": ["Pathfinder"]}),
    );
    let before = longhand_files(root.path());
    assert_eq!(effective_names(root.path()), ["Pathfinder"]);
    assert_eq!(longhand_files(root.path()), before);
}

#[test]
fn a_conflict_copy_with_other_note_types_has_no_effect_and_the_read_writes_nothing() {
    let root = folder();
    write_raw(root.path(), &json!({"note_types": ["Pathfinder"]}));
    fs::write(
        root.path().join(".longhand").join("settings 2.json"),
        r#"{"note_types": ["Customer Calls"], "default_note_type": "Customer Calls"}"#,
    )
    .unwrap();
    let before = longhand_files(root.path());
    assert_eq!(effective_names(root.path()), ["Pathfinder"]);
    assert_eq!(longhand_files(root.path()), before);
}

#[test]
fn the_type_prompts_parse_as_a_map_and_a_save_of_another_field_keeps_them() {
    // R2, KTD1, and the prevention rule of the shared settings rules.
    let root = folder();
    write_raw(
        root.path(),
        &json!({
            "schema_version": 1,
            "note_types": ["Pathfinder"],
            "note_type_prompts": {"General": "standup-id", "Pathfinder": "recap-id"}
        }),
    );
    let expected: std::collections::BTreeMap<String, String> = [
        ("General".to_string(), "standup-id".to_string()),
        ("Pathfinder".to_string(), "recap-id".to_string()),
    ]
    .into();
    assert_eq!(
        parsed(root.path()).fields.note_type_prompts,
        Field::Known(expected)
    );
    save_settings(root.path(), &[SharedValue::LiveTranscript(false)]).unwrap();
    assert_eq!(
        on_disk(root.path())["note_type_prompts"],
        json!({"General": "standup-id", "Pathfinder": "recap-id"})
    );
}

#[test]
fn a_save_of_the_type_prompts_writes_the_map_and_keeps_every_other_field() {
    let root = folder();
    let mut before = full();
    before["from_a_newer_build"] = json!({"x": 1});
    write_raw(root.path(), &before);
    save_settings(
        root.path(),
        &[SharedValue::NoteTypePrompts(
            [("Pathfinder".to_string(), "recap-id".to_string())].into(),
        )],
    )
    .unwrap();
    let mut expected = before;
    expected["note_type_prompts"] = json!({"Pathfinder": "recap-id"});
    assert_eq!(on_disk(root.path()), expected);
}

#[test]
fn a_type_prompts_value_that_is_not_an_object_of_strings_is_unknown_and_stays() {
    // KTD1: the value stays in the file and gives no choices.
    let root = folder();
    write_raw(
        root.path(),
        &json!({"schema_version": 1, "note_type_prompts": {"Pathfinder": 3}}),
    );
    let fields = parsed(root.path()).fields;
    assert_eq!(
        fields.note_type_prompts,
        Field::Unknown(json!({"Pathfinder": 3}))
    );
    assert!(fields.note_type_prompts.known().is_none());
    let keys: Vec<_> = fields
        .unknown_values()
        .into_iter()
        .map(|(k, _)| k)
        .collect();
    assert_eq!(keys, ["note_type_prompts"]);
    save_settings(root.path(), &[SharedValue::LiveTranscript(false)]).unwrap();
    assert_eq!(
        on_disk(root.path())["note_type_prompts"],
        json!({"Pathfinder": 3})
    );
}

#[test]
fn an_absent_type_prompts_field_is_absent() {
    // R1: no map is "Default" for every type.
    let root = folder();
    write_raw(root.path(), &full());
    assert_eq!(parsed(root.path()).fields.note_type_prompts, Field::Absent);
}

// Show recording widget and New Note records are shared settings (U7 of
// the safe agent edits plan: R14, R15).

#[test]
fn a_save_of_another_field_keeps_the_widget_and_new_note_fields() {
    let root = folder();
    let mut before = full();
    before["show_recording_widget"] = json!(false);
    before["new_note_records"] = json!(false);
    write_raw(root.path(), &before);
    save_settings(root.path(), &[SharedValue::LiveTranscript(false)]).unwrap();
    let after = on_disk(root.path());
    assert_eq!(after["show_recording_widget"], json!(false));
    assert_eq!(after["new_note_records"], json!(false));
}

#[test]
fn the_widget_and_new_note_fields_parse_and_save_under_their_own_keys() {
    let root = folder();
    write_raw(
        root.path(),
        &json!({"schema_version": 1, "show_recording_widget": false, "new_note_records": "yes"}),
    );
    let fields = parsed(root.path()).fields;
    assert_eq!(fields.show_recording_widget, Field::Known(false));
    assert_eq!(fields.new_note_records, Field::Unknown(json!("yes")));
    save_settings(
        root.path(),
        &[
            SharedValue::ShowRecordingWidget(true),
            SharedValue::NewNoteRecords(false),
        ],
    )
    .unwrap();
    let after = on_disk(root.path());
    assert_eq!(after["show_recording_widget"], json!(true));
    assert_eq!(after["new_note_records"], json!(false));
}

#[test]
fn a_file_without_the_widget_and_new_note_keys_has_them_absent() {
    let root = folder();
    write_raw(root.path(), &full());
    let fields = parsed(root.path()).fields;
    assert_eq!(fields.show_recording_widget, Field::Absent);
    assert_eq!(fields.new_note_records, Field::Absent);
    let defaults =
        shared_settings::file::SharedFields::from_raw(&shared_settings::file::default_settings());
    assert_eq!(defaults.show_recording_widget, Field::Known(true));
    assert_eq!(defaults.new_note_records, Field::Known(true));
}

#[test]
fn a_settings_file_over_the_size_limit_is_not_read_and_a_patch_refuses() {
    let root = folder();
    write_raw(
        root.path(),
        &json!({"schema_version": 1, "pad": "x".repeat(1 << 20)}),
    );
    let path = root.path().join(".longhand").join(SETTINGS_FILE);
    let before = fs::read(&path).unwrap();
    assert!(matches!(
        read_settings(root.path()),
        FileRead::NotAvailable(Unavailable::DoesNotParse(_))
    ));
    assert!(save_settings(root.path(), &[SharedValue::LiveTranscript(false)]).is_err());
    assert_eq!(fs::read(&path).unwrap(), before);
}

#[test]
fn a_settings_file_just_under_the_size_limit_reads() {
    let root = folder();
    let pad = (1 << 20) - 100;
    write_raw(
        root.path(),
        &json!({"schema_version": 1, "pad": "x".repeat(pad)}),
    );
    assert!(matches!(read_settings(root.path()), FileRead::Parsed(_)));
}

/// A folder outside the storage folder with a settings file that holds a
/// value that must not go into the storage folder.
#[cfg(unix)]
fn outside_settings() -> (tempfile::TempDir, std::path::PathBuf, Vec<u8>) {
    let outside = tempfile::tempdir().unwrap();
    let path = outside.path().join(SETTINGS_FILE);
    let bytes = serde_json::to_vec_pretty(&json!({
        "schema_version": 1,
        "live_transcript": true,
        "outside_value": "outside text"
    }))
    .unwrap();
    fs::write(&path, &bytes).unwrap();
    (outside, path, bytes)
}

#[cfg(unix)]
fn is_link(path: &Path) -> bool {
    fs::symlink_metadata(path).unwrap().file_type().is_symlink()
}

#[cfg(unix)]
#[test]
fn a_settings_file_that_links_outside_the_folder_is_not_read_and_a_save_writes_nothing() {
    let root = folder();
    let (_outside, target, bytes) = outside_settings();
    let link = root.path().join(".longhand").join(SETTINGS_FILE);
    std::os::unix::fs::symlink(&target, &link).unwrap();
    match read_settings(root.path()) {
        FileRead::NotAvailable(Unavailable::DoesNotParse(error)) => assert_eq!(error.line, None),
        other => panic!("expected a file that is not available, got {other:?}"),
    }
    assert!(matches!(
        save_settings(root.path(), &[SharedValue::LiveTranscript(false)]),
        Err(SaveError::NotAvailable(Unavailable::DoesNotParse(_)))
    ));
    assert!(is_link(&link));
    assert_eq!(fs::read(&target).unwrap(), bytes);
    // The settings come from the defaults and are read-only. The text of
    // the file outside goes into no view and no cache.
    let loaded = load(root.path(), None);
    assert!(!loaded.view.writable());
    assert_eq!(loaded.view.parse_error().map(|e| e.line), Some(None));
    assert!(loaded.view.files_writable);
    assert!(!loaded.view.raw.contains_key("outside_value"));
    assert!(loaded.cache.is_none());
}

#[cfg(unix)]
#[test]
fn a_settings_file_that_links_to_a_file_in_the_folder_reads() {
    let root = folder();
    let target = root.path().join("settings copy.json");
    fs::write(
        &target,
        br#"{"schema_version": 1, "live_transcript": false}"#,
    )
    .unwrap();
    std::os::unix::fs::symlink(&target, root.path().join(".longhand").join(SETTINGS_FILE)).unwrap();
    assert_eq!(
        parsed(root.path()).fields.live_transcript,
        Field::Known(false)
    );
}

#[cfg(unix)]
#[test]
fn a_longhand_folder_that_links_outside_is_not_available_and_a_save_writes_nothing() {
    let root = tempfile::tempdir().unwrap();
    let (outside, target, bytes) = outside_settings();
    std::os::unix::fs::symlink(outside.path(), root.path().join(".longhand")).unwrap();
    assert!(matches!(
        read_settings(root.path()),
        FileRead::NotAvailable(Unavailable::Unreadable(_))
    ));
    assert!(save_settings(root.path(), &[SharedValue::LiveTranscript(false)]).is_err());
    assert_eq!(fs::read(&target).unwrap(), bytes);
    let names: Vec<_> = fs::read_dir(outside.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names, [SETTINGS_FILE]);
}

#[cfg(unix)]
#[test]
fn a_join_does_not_fill_a_longhand_folder_that_links_outside() {
    use shared_settings::join::{JoinKind, join};
    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(outside.path(), root.path().join(".longhand")).unwrap();
    assert!(join(root.path(), None, JoinKind::ChangeOfFolder).is_err());
    assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 0);
}

#[cfg(unix)]
#[test]
fn a_settings_link_outside_the_folder_leaves_the_background_and_the_prompts_writable() {
    use shared_settings::background::{background_path, save_background};
    use shared_settings::prompts::{create_prompt, delete_prompt, prompts_folder};
    let root = folder();
    let (_outside, target, bytes) = outside_settings();
    let link = root.path().join(".longhand").join(SETTINGS_FILE);
    std::os::unix::fs::symlink(&target, &link).unwrap();
    save_background(root.path(), "New text.").unwrap();
    assert_eq!(
        fs::read_to_string(background_path(root.path())).unwrap(),
        "New text."
    );
    let kept = create_prompt(root.path(), "Recap", "Recap text.").unwrap();
    let gone = create_prompt(root.path(), "Standup", "Standup text.").unwrap();
    assert!(prompts_folder(root.path()).join(&kept.file_name).is_file());
    // A delete changes no setting, because it cannot read the settings.
    assert!(delete_prompt(root.path(), &gone.id).unwrap().is_none());
    assert!(!prompts_folder(root.path()).join(&gone.file_name).exists());
    // No change wrote the settings file.
    assert!(is_link(&link));
    assert_eq!(fs::read(&target).unwrap(), bytes);
    let view = load(root.path(), None).view;
    assert_eq!(view.background, "New text.");
    assert!(view.background_writable());
    assert!(view.prompts.iter().any(|p| p.id == kept.id));
    assert!(view.prompts.iter().all(|p| p.id != gone.id));
}

// The recording checks, the long-silence cut and the stop countdown (U1 of
// the forgotten-recording plan: R10, R11, KTD13).

/// The three settings that are off or a whole number of minutes or hours,
/// each with its key, its lowest value and its highest value.
const CHECK_KEYS: [(&str, u32, u32); 3] = [
    ("silence_check_minutes", 5, 240),
    ("recording_time_limit_hours", 1, 24),
    ("long_silence_cut_minutes", 5, 240),
];

/// The parsed field of the check setting `key` in `fields`.
fn check_field(fields: &shared_settings::file::SharedFields, key: &str) -> Field<CheckTime> {
    match key {
        "silence_check_minutes" => fields.silence_check_minutes.clone(),
        "recording_time_limit_hours" => fields.recording_time_limit_hours.clone(),
        "long_silence_cut_minutes" => fields.long_silence_cut_minutes.clone(),
        other => panic!("no check setting {other}"),
    }
}

#[test]
fn a_file_with_no_recording_check_keys_has_them_absent() {
    let root = folder();
    write_raw(root.path(), &full());
    let fields = parsed(root.path()).fields;
    for (key, _, _) in CHECK_KEYS {
        assert_eq!(check_field(&fields, key), Field::Absent, "{key}");
    }
    assert_eq!(fields.stop_countdown_minutes, Field::Absent);
}

#[test]
fn off_and_each_end_of_the_range_read_as_known() {
    let root = folder();
    for (key, low, high) in CHECK_KEYS {
        write_raw(root.path(), &json!({ key: "off" }));
        let fields = parsed(root.path()).fields;
        assert_eq!(check_field(&fields, key), Field::Known(CheckTime::Off));
        for end in [low, high] {
            write_raw(root.path(), &json!({ key: end }));
            let fields = parsed(root.path()).fields;
            assert_eq!(
                check_field(&fields, key),
                Field::Known(CheckTime::After(end)),
                "{key} {end}"
            );
        }
    }
    for end in [1, 10] {
        write_raw(root.path(), &json!({"stop_countdown_minutes": end}));
        assert_eq!(
            parsed(root.path()).fields.stop_countdown_minutes,
            Field::Known(end)
        );
    }
}

#[test]
fn a_recording_check_value_outside_the_range_or_of_another_form_is_unknown() {
    let root = folder();
    for (key, low, high) in CHECK_KEYS {
        for value in [
            json!(low - 1),
            json!(high + 1),
            json!(-5),
            json!(30.5),
            json!("30"),
            json!("never"),
            json!(true),
            json!(null),
            json!({"minutes": 30}),
        ] {
            write_raw(root.path(), &json!({ key: value }));
            let fields = parsed(root.path()).fields;
            assert_eq!(
                check_field(&fields, key),
                Field::Unknown(value.clone()),
                "{key} {value}"
            );
            assert!(
                fields
                    .unknown_values()
                    .iter()
                    .any(|(k, v)| *k == key && **v == value),
                "{key} {value} is not in the unknown values"
            );
        }
    }
    for value in [
        json!(0),
        json!(11),
        json!("off"),
        json!(2.5),
        json!("2"),
        json!(false),
    ] {
        write_raw(root.path(), &json!({"stop_countdown_minutes": value}));
        assert_eq!(
            parsed(root.path()).fields.stop_countdown_minutes,
            Field::Unknown(value.clone()),
            "{value}"
        );
    }
}

#[test]
fn a_save_of_one_recording_check_keeps_the_other_fields_and_unknown_fields() {
    let root = folder();
    let mut value = full();
    value["future_field"] = json!({"nested": true});
    value["silence_check_minutes"] = json!(45);
    value["recording_time_limit_hours"] = json!("off");
    value["long_silence_cut_minutes"] = json!("soon");
    value["stop_countdown_minutes"] = json!(3);
    write_raw(root.path(), &value);
    save_settings(
        root.path(),
        &[SharedValue::RecordingTimeLimitHours(CheckTime::After(8))],
    )
    .unwrap();
    let mut expected = value;
    expected["recording_time_limit_hours"] = json!(8);
    assert_eq!(on_disk(root.path()), expected);
    save_settings(
        root.path(),
        &[
            SharedValue::SilenceCheckMinutes(CheckTime::Off),
            SharedValue::LongSilenceCutMinutes(CheckTime::After(240)),
            SharedValue::StopCountdownMinutes(10),
        ],
    )
    .unwrap();
    expected["silence_check_minutes"] = json!("off");
    expected["long_silence_cut_minutes"] = json!(240);
    expected["stop_countdown_minutes"] = json!(10);
    assert_eq!(on_disk(root.path()), expected);
}

#[test]
fn the_defaults_write_the_recording_checks_on_with_their_times() {
    let defaults = shared_settings::file::default_settings();
    assert_eq!(defaults["silence_check_minutes"], json!(30));
    assert_eq!(defaults["recording_time_limit_hours"], json!(6));
    assert_eq!(defaults["long_silence_cut_minutes"], json!(10));
    assert_eq!(defaults["stop_countdown_minutes"], json!(2));
}

#[test]
fn a_migration_cannot_make_the_settings_too_large_to_read() {
    let root = folder();
    let raw =
        json!({"schema_version": 1, "note_types": ["Work"], "pad": "x".repeat((1 << 20) - 125)});
    write_raw(root.path(), &raw);
    let fields = parsed(root.path()).fields;
    let patch = shared_settings::note_types::definition_patch(fields.definitions());
    assert!(save_settings(root.path(), &patch).is_err());
    assert_eq!(on_disk(root.path()), raw);
}

#[test]
fn definitions_alone_supply_the_compatible_fields_and_live_prompts() {
    let root = folder();
    let raw = json!({"note_type_definitions": [
        {"name":"General", "live_summary":true},
        {"name":"Work", "prompt_id":"topic-summary", "live_prompt_id":"play-by-play"}
    ]});
    write_raw(root.path(), &raw);
    let fields = parsed(root.path()).fields;
    assert_eq!(fields.note_types, Field::Known(vec!["Work".into()]));
    assert_eq!(fields.type_prompt_map()["Work"], "topic-summary");
    assert_eq!(
        fields.type_prompt_ids().collect::<Vec<_>>(),
        ["topic-summary", "play-by-play"]
    );
    assert_eq!(on_disk(root.path()), raw);
}

#[test]
fn live_prompt_references_keep_explicit_final_separate_from_inheritance() {
    let root = folder();
    let raw = json!({"default_live_prompt_id":"brief", "note_type_definitions":[
        {"name":"General", "live_prompt_id":""},
        {"name":"Work", "live_prompt_id":"brief", "extra":true},
        {"name":"Home"}
    ]});
    write_raw(root.path(), &raw);
    save_settings(root.path(), &[SharedValue::LiveSummary(true)]).unwrap();
    let fields = parsed(root.path()).fields;
    assert_eq!(
        fields.type_prompt_ids().collect::<Vec<_>>(),
        ["brief", "brief"]
    );
    shared_settings::prompts::clear_prompt_choices(root.path(), &["brief"]).unwrap();
    let saved = on_disk(root.path());
    assert_eq!(saved.get("default_live_prompt_id"), Some(&json!(null)));
    assert_eq!(saved["note_type_definitions"][0]["live_prompt_id"], "");
    assert_eq!(
        saved["note_type_definitions"][2],
        json!({"name":"Work","extra":true})
    );
    assert_eq!(saved["note_type_definitions"][1], json!({"name":"Home"}));
}
