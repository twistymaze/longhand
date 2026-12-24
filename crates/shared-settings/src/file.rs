//! The shared settings file `.longhand/settings.json` (KTD2, KTD3).
//!
//! The file is one JSON object. Each known field parses on its own, so a
//! value that this build does not know stays in the file and shows as
//! unknown, not as a default (R17). A save reads the file again, sets only
//! the fields of that save, and writes the result atomically (R15). A read
//! never writes. A file that exists but does not parse is not available:
//! a sync service can deliver a file in parts, and Longhand never writes
//! over such a file.

use std::collections::BTreeMap;
use std::io;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};

use models::recognition::{ProcessingMode, SpeakerCount, SpeakerSource};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::inside::{OUTSIDE_FILE, check_write_folder, inside_file};
use crate::note_types::{Definition, valid_definitions};

/// The hidden folder in the storage folder that holds Longhand's own
/// files. It is the same folder as `library::scan::LONGHAND_FOLDER`.
pub const LONGHAND_FOLDER: &str = ".longhand";

/// The name of the shared settings file. Longhand reads only this exact
/// name, so a sync conflict copy such as `settings 2.json` has no effect.
pub const SETTINGS_FILE: &str = "settings.json";

/// The schema version that this build writes. A save never writes a lower
/// version than the version in the file (R17).
pub const SCHEMA_VERSION: u64 = 1;

pub const DEFAULT_LIVE_SUMMARY_REFRESH_MINUTES: u32 = 5;
pub const DEFAULT_LIVE_SUMMARY_OVERLAP_MINUTES: u32 = 15;

pub const KEY_SCHEMA_VERSION: &str = "schema_version";
pub const KEY_ACTIVE_SUMMARY_PROMPT: &str = "active_summary_prompt";
pub const KEY_DEFAULT_SPEAKER_COUNT: &str = "default_speaker_count";
pub const KEY_ASR_MODEL: &str = "asr_model";
pub const KEY_LIVE_TRANSCRIPT: &str = "live_transcript";
pub const KEY_SPEAKER_SOURCE: &str = "speaker_source";
pub const KEY_SPEAKER_PROCESSING_MODE: &str = "speaker_processing_mode";
pub const KEY_RECOGNITION_LANGUAGE: &str = "recognition_language";
pub const KEY_CHECK_UPDATES_AUTOMATICALLY: &str = "check_updates_automatically";
pub const KEY_AUDIO_REMOVAL: &str = "audio_removal";
pub const KEY_TRANSCRIPT_REMOVAL: &str = "transcript_removal";
pub const KEY_NOTE_TYPES: &str = "note_types";
pub const KEY_DEFAULT_NOTE_TYPE: &str = "default_note_type";
pub const KEY_NOTE_TYPE_PROMPTS: &str = "note_type_prompts";
pub const KEY_SHOW_RECORDING_WIDGET: &str = "show_recording_widget";
pub const KEY_NOTE_TYPE_DEFINITIONS: &str = "note_type_definitions";
pub const KEY_DEFAULT_LIVE_PROMPT_ID: &str = "default_live_prompt_id";
pub const KEY_LIVE_SUMMARY: &str = "live_summary";
pub const KEY_LIVE_SUMMARY_REFRESH_MINUTES: &str = "live_summary_refresh_minutes";
pub const KEY_LIVE_SUMMARY_OVERLAP_MINUTES: &str = "live_summary_overlap_minutes";
pub const KEY_NEW_NOTE_RECORDS: &str = "new_note_records";
pub const KEY_SILENCE_CHECK_MINUTES: &str = "silence_check_minutes";
pub const KEY_RECORDING_TIME_LIMIT_HOURS: &str = "recording_time_limit_hours";
pub const KEY_LONG_SILENCE_CUT_MINUTES: &str = "long_silence_cut_minutes";
pub const KEY_STOP_COUNTDOWN_MINUTES: &str = "stop_countdown_minutes";

/// The silence check of a new storage folder: on, after 30 minutes with no
/// speech (R2, R10).
pub const DEFAULT_SILENCE_CHECK_MINUTES: u32 = 30;
/// The minutes that the silence check can hold (R10).
pub const SILENCE_CHECK_MINUTES_RANGE: RangeInclusive<u32> = 5..=240;
/// The time limit of a new storage folder: on, after 6 hours of recording
/// time (R3, R10).
pub const DEFAULT_RECORDING_TIME_LIMIT_HOURS: u32 = 6;
/// The hours that the time limit can hold (R10).
pub const RECORDING_TIME_LIMIT_HOURS_RANGE: RangeInclusive<u32> = 1..=24;
/// The long-silence cut of a new storage folder: on, for stretches of 10
/// minutes or more (R12, R10).
pub const DEFAULT_LONG_SILENCE_CUT_MINUTES: u32 = 10;
/// The minutes that the long-silence cut can hold (R10).
pub const LONG_SILENCE_CUT_MINUTES_RANGE: RangeInclusive<u32> = 5..=240;
/// The countdown of the "Keep recording?" prompt of a new storage folder
/// (R5, R10).
pub const DEFAULT_STOP_COUNTDOWN_MINUTES: u32 = 2;
/// The minutes that the countdown can hold. The countdown has no off state
/// (R10).
pub const STOP_COUNTDOWN_MINUTES_RANGE: RangeInclusive<u32> = 1..=10;

/// The delay of a new storage folder: the audio of a saved note goes 30
/// days after the note last recorded (R2).
pub const DEFAULT_AUDIO_REMOVAL_DAYS: u32 = 30;
/// The shortest delay that the setting holds.
pub const AUDIO_REMOVAL_MIN_DAYS: u32 = 1;
/// The longest delay that the setting holds: about ten years.
pub const AUDIO_REMOVAL_MAX_DAYS: u32 = 3650;
/// The shortest transcript delay. It is the same as for audio (KTD8).
pub const TRANSCRIPT_REMOVAL_MIN_DAYS: u32 = AUDIO_REMOVAL_MIN_DAYS;
/// The longest transcript delay. It is the same as for audio (KTD8).
pub const TRANSCRIPT_REMOVAL_MAX_DAYS: u32 = AUDIO_REMOVAL_MAX_DAYS;

/// The hidden Longhand folder of the storage folder `root`.
pub fn longhand_folder(root: &Path) -> PathBuf {
    root.join(LONGHAND_FOLDER)
}

/// The path of the shared settings file of `root`.
pub fn settings_path(root: &Path) -> PathBuf {
    longhand_folder(root).join(SETTINGS_FILE)
}

/// One shared setting as the file holds it.
#[derive(Debug, Clone, PartialEq)]
pub enum Field<T> {
    /// The file has no value for this setting.
    Absent,
    Known(T),
    /// A value that this build does not know, such as a newer speaker
    /// source or a model that is not in the catalog. The app shows it and
    /// keeps it; it never replaces it with a default (R17).
    Unknown(Value),
}

impl<T> Field<T> {
    /// The value, when this build knows it.
    pub fn known(&self) -> Option<&T> {
        match self {
            Field::Known(value) => Some(value),
            Field::Absent | Field::Unknown(_) => None,
        }
    }
}

/// When Longhand removes the audio of a saved note (R1).
///
/// The file holds the string `"off"`, or the delay as a JSON integer of
/// whole days from [`AUDIO_REMOVAL_MIN_DAYS`] to [`AUDIO_REMOVAL_MAX_DAYS`]:
/// `"audio_removal": 30`. The two forms have different JSON types, so off
/// and a number of days cannot be confused. Every other value parses as
/// [`Field::Unknown`]: a number outside the range, a fraction, `null`, a
/// boolean, a number in a string, or another word. An unknown value is
/// not a delay, so no audio goes for it (KTD3). A newer build that changes
/// the meaning of the delay must use a new key, because an older build
/// reads each integer here as whole days after the last recording.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RemovalJson", into = "RemovalJson")]
pub enum AudioRemoval {
    Off,
    /// The audio goes this many whole days after the note last recorded.
    AfterDays(u32),
}

impl AudioRemoval {
    /// The delay in whole days, or `None` when the setting is off.
    pub fn days(self) -> Option<u32> {
        match self {
            AudioRemoval::Off => None,
            AudioRemoval::AfterDays(days) => Some(days),
        }
    }

    /// Whether this build can hold the value. A number of days outside
    /// the range is not valid.
    pub fn valid(self) -> bool {
        match self {
            AudioRemoval::Off => true,
            AudioRemoval::AfterDays(days) => {
                (AUDIO_REMOVAL_MIN_DAYS..=AUDIO_REMOVAL_MAX_DAYS).contains(&days)
            }
        }
    }
}

impl Default for AudioRemoval {
    fn default() -> Self {
        AudioRemoval::AfterDays(DEFAULT_AUDIO_REMOVAL_DAYS)
    }
}

/// When Longhand removes the transcript of a saved note (R1, KTD8).
///
/// The file form is the same as for [`AudioRemoval`]: the string `"off"`,
/// or the delay as a JSON integer of whole days from
/// [`TRANSCRIPT_REMOVAL_MIN_DAYS`] to [`TRANSCRIPT_REMOVAL_MAX_DAYS`]. Every
/// other value parses as [`Field::Unknown`], and no transcript goes for
/// it. Unlike audio, the default is off (R2). The delay that the removal
/// uses is never shorter than the audio delay (R4): see
/// [`crate::view::effective_transcript_removal`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RemovalJson", into = "RemovalJson")]
pub enum TranscriptRemoval {
    #[default]
    Off,
    /// The transcript goes this many whole days after the note last
    /// recorded.
    AfterDays(u32),
}

impl TranscriptRemoval {
    /// The delay in whole days, or `None` when the setting is off.
    pub fn days(self) -> Option<u32> {
        match self {
            TranscriptRemoval::Off => None,
            TranscriptRemoval::AfterDays(days) => Some(days),
        }
    }

    /// Whether this build can hold the value. A number of days outside
    /// the range is not valid.
    pub fn valid(self) -> bool {
        match self {
            TranscriptRemoval::Off => true,
            TranscriptRemoval::AfterDays(days) => {
                (TRANSCRIPT_REMOVAL_MIN_DAYS..=TRANSCRIPT_REMOVAL_MAX_DAYS).contains(&days)
            }
        }
    }
}

/// The JSON form of [`AudioRemoval`], [`TranscriptRemoval`] and
/// [`CheckTime`]: an integer, or a word. For a [`CheckTime`], the integer
/// is minutes or hours, not days.
#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum RemovalJson {
    Days(u32),
    Word(String),
}

const REMOVAL_OFF: &str = "off";

impl RemovalJson {
    /// The delay in whole days, or `None` for off.
    fn days(self) -> Result<Option<u32>, String> {
        match self {
            RemovalJson::Days(days) => Ok(Some(days)),
            RemovalJson::Word(word) if word == REMOVAL_OFF => Ok(None),
            RemovalJson::Word(word) => Err(format!("unknown removal value {word:?}")),
        }
    }

    fn from_days(days: Option<u32>) -> Self {
        match days {
            None => RemovalJson::Word(REMOVAL_OFF.to_string()),
            Some(days) => RemovalJson::Days(days),
        }
    }
}

impl TryFrom<RemovalJson> for AudioRemoval {
    type Error = String;

    fn try_from(json: RemovalJson) -> Result<Self, Self::Error> {
        Ok(json
            .days()?
            .map_or(AudioRemoval::Off, AudioRemoval::AfterDays))
    }
}

impl From<AudioRemoval> for RemovalJson {
    fn from(removal: AudioRemoval) -> Self {
        RemovalJson::from_days(removal.days())
    }
}

impl TryFrom<RemovalJson> for TranscriptRemoval {
    type Error = String;

    fn try_from(json: RemovalJson) -> Result<Self, Self::Error> {
        Ok(json
            .days()?
            .map_or(TranscriptRemoval::Off, TranscriptRemoval::AfterDays))
    }
}

impl From<TranscriptRemoval> for RemovalJson {
    fn from(removal: TranscriptRemoval) -> Self {
        RemovalJson::from_days(removal.days())
    }
}

/// The time of a recording check or of the long-silence cut (R10, KTD13):
/// the silence check, the time limit and the cut.
///
/// The file form is the same as for [`AudioRemoval`]: the string `"off"`,
/// or a JSON integer. The key gives the unit, minutes or hours, and the
/// range: see [`SILENCE_CHECK_MINUTES_RANGE`],
/// [`RECORDING_TIME_LIMIT_HOURS_RANGE`] and
/// [`LONG_SILENCE_CUT_MINUTES_RANGE`]. Every other value parses as
/// [`Field::Unknown`], and the app uses the default for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RemovalJson", into = "RemovalJson")]
pub enum CheckTime {
    Off,
    /// The check or the cut uses this many whole minutes or hours.
    After(u32),
}

impl CheckTime {
    /// The time, or `None` when the setting is off.
    pub fn time(self) -> Option<u32> {
        match self {
            CheckTime::Off => None,
            CheckTime::After(time) => Some(time),
        }
    }

    /// Whether the value is off or a time in `range`.
    pub fn valid_in(self, range: &RangeInclusive<u32>) -> bool {
        self.time().is_none_or(|time| range.contains(&time))
    }
}

impl TryFrom<RemovalJson> for CheckTime {
    type Error = String;

    fn try_from(json: RemovalJson) -> Result<Self, Self::Error> {
        Ok(json.days()?.map_or(CheckTime::Off, CheckTime::After))
    }
}

impl From<CheckTime> for RemovalJson {
    fn from(time: CheckTime) -> Self {
        RemovalJson::from_days(time.time())
    }
}

/// The typed view of the shared settings file (R12, R18). The custom
/// prompts are files of their own (see [`crate::prompts`]).
#[derive(Debug, Clone, PartialEq)]
pub struct SharedFields {
    /// The version in the file. `None` when the file has no version.
    pub schema_version: Option<u64>,
    /// The id of the prompt that the next summary uses.
    pub active_summary_prompt: Field<String>,
    /// `Known(None)` is "no count".
    pub default_speaker_count: Field<Option<SpeakerCount>>,
    /// The chosen transcription model: a catalog id of a transcription
    /// model.
    pub asr_model: Field<String>,
    pub live_transcript: Field<bool>,
    pub speaker_source: Field<SpeakerSource>,
    pub speaker_processing_mode: Field<ProcessingMode>,
    /// `Known(None)` is "detect the language".
    pub recognition_language: Field<Option<String>>,
    pub check_updates_automatically: Field<bool>,
    /// When the audio of a saved note goes. An absent field is the
    /// default, 30 days (KTD3).
    pub audio_removal: Field<AudioRemoval>,
    /// When the transcript of a saved note goes. An absent field is off
    /// (R2, KTD8).
    pub transcript_removal: Field<TranscriptRemoval>,
    /// The note types, in the order that Settings shows them (R2, KTD9).
    /// The list is one value: the last change wins. A name that fails the
    /// type name check stays in the file, but no type comes from it (see
    /// [`crate::note_types`]).
    pub note_types: Field<Vec<String>>,
    /// The type of a new note from the New Note button and the shortcut
    /// (R7, R23). `Known(None)` and an absent field are General.
    pub default_note_type: Field<Option<String>>,
    /// The summary prompt choice of each note type: the type name, with
    /// "General" for General, and the id of its prompt (R1, R2, KTD1). A
    /// type with no key, and an absent field, use the default prompt. The
    /// map is one value: the last change wins. Find the choice of a type
    /// with [`crate::note_types::prompt_choice`].
    pub note_type_prompts: Field<BTreeMap<String, String>>,
    /// Whether a new note shows the recording widget. An absent field is
    /// on.
    pub show_recording_widget: Field<bool>,
    pub note_type_definitions: Field<Vec<Definition>>,
    pub default_live_prompt_id: Field<Option<String>>,
    pub live_summary: Field<bool>,
    pub live_summary_refresh_minutes: Field<u32>,
    pub live_summary_overlap_minutes: Field<u32>,
    /// Whether New Note and the recording shortcut start a note that
    /// records. An absent field is on.
    pub new_note_records: Field<bool>,
    /// The silence check: the minutes with no speech before the "Still
    /// recording?" prompt (R2). An absent field is the default, 30 minutes.
    pub silence_check_minutes: Field<CheckTime>,
    /// The time limit: the hours of recording time before the prompt (R3).
    /// An absent field is the default, 6 hours.
    pub recording_time_limit_hours: Field<CheckTime>,
    /// The long-silence cut: the shortest stretch of silence that a Stop
    /// removes (R12). An absent field is the default, 10 minutes.
    pub long_silence_cut_minutes: Field<CheckTime>,
    /// The countdown of the prompt in minutes (R5). An absent field is the
    /// default, 2 minutes.
    pub stop_countdown_minutes: Field<u32>,
}

impl SharedFields {
    /// Parse each known field of `raw` on its own.
    pub fn from_raw(raw: &Map<String, Value>) -> Self {
        let mut fields = Self {
            schema_version: raw.get(KEY_SCHEMA_VERSION).and_then(Value::as_u64),
            active_summary_prompt: parse(raw, KEY_ACTIVE_SUMMARY_PROMPT, |_: &String| true),
            default_speaker_count: parse(
                raw,
                KEY_DEFAULT_SPEAKER_COUNT,
                |count: &Option<SpeakerCount>| count.as_ref().is_none_or(valid_speaker_count),
            ),
            asr_model: parse(raw, KEY_ASR_MODEL, |id: &String| is_catalog_asr_model(id)),
            live_transcript: parse(raw, KEY_LIVE_TRANSCRIPT, |_| true),
            speaker_source: parse(raw, KEY_SPEAKER_SOURCE, |_| true),
            speaker_processing_mode: parse(raw, KEY_SPEAKER_PROCESSING_MODE, |_| true),
            recognition_language: parse(raw, KEY_RECOGNITION_LANGUAGE, |_| true),
            check_updates_automatically: parse(raw, KEY_CHECK_UPDATES_AUTOMATICALLY, |_| true),
            audio_removal: parse(raw, KEY_AUDIO_REMOVAL, |removal: &AudioRemoval| {
                removal.valid()
            }),
            transcript_removal: parse(
                raw,
                KEY_TRANSCRIPT_REMOVAL,
                |removal: &TranscriptRemoval| removal.valid(),
            ),
            note_types: parse(raw, KEY_NOTE_TYPES, |_| true),
            default_note_type: parse(raw, KEY_DEFAULT_NOTE_TYPE, |_| true),
            note_type_prompts: parse(raw, KEY_NOTE_TYPE_PROMPTS, |_| true),
            show_recording_widget: parse(raw, KEY_SHOW_RECORDING_WIDGET, |_| true),
            note_type_definitions: parse(
                raw,
                KEY_NOTE_TYPE_DEFINITIONS,
                |defs: &Vec<Definition>| valid_definitions(defs),
            ),
            default_live_prompt_id: parse(
                raw,
                KEY_DEFAULT_LIVE_PROMPT_ID,
                |id: &Option<String>| id.as_ref().is_none_or(|id| !id.is_empty()),
            ),
            live_summary: parse(raw, KEY_LIVE_SUMMARY, |_| true),
            live_summary_refresh_minutes: parse(
                raw,
                KEY_LIVE_SUMMARY_REFRESH_MINUTES,
                |minutes: &u32| *minutes > 0,
            ),
            live_summary_overlap_minutes: parse(raw, KEY_LIVE_SUMMARY_OVERLAP_MINUTES, |_| true),
            new_note_records: parse(raw, KEY_NEW_NOTE_RECORDS, |_| true),
            silence_check_minutes: parse(raw, KEY_SILENCE_CHECK_MINUTES, |time: &CheckTime| {
                time.valid_in(&SILENCE_CHECK_MINUTES_RANGE)
            }),
            recording_time_limit_hours: parse(
                raw,
                KEY_RECORDING_TIME_LIMIT_HOURS,
                |time: &CheckTime| time.valid_in(&RECORDING_TIME_LIMIT_HOURS_RANGE),
            ),
            long_silence_cut_minutes: parse(
                raw,
                KEY_LONG_SILENCE_CUT_MINUTES,
                |time: &CheckTime| time.valid_in(&LONG_SILENCE_CUT_MINUTES_RANGE),
            ),
            stop_countdown_minutes: parse(raw, KEY_STOP_COUNTDOWN_MINUTES, |minutes: &u32| {
                STOP_COUNTDOWN_MINUTES_RANGE.contains(minutes)
            }),
        };
        if let Some(defs) = fields.note_type_definitions.known() {
            if fields.note_types == Field::Absent {
                fields.note_types = Field::Known(
                    defs.iter()
                        .filter(|d| d.name != session_save::naming::GENERAL)
                        .map(|d| d.name.clone())
                        .collect(),
                );
            }
            if fields.note_type_prompts == Field::Absent {
                fields.note_type_prompts = Field::Known(
                    defs.iter()
                        .filter_map(|d| Some((d.name.clone(), d.prompt_id.clone()?)))
                        .collect(),
                );
            }
            // A legacy rename or delete also removes the old live
            // selection from prompt resolution and the next cache.
            fields.note_type_definitions = Field::Known(fields.definitions());
        }
        fields
    }

    pub fn can_edit_types(&self) -> bool {
        !matches!(self.note_type_definitions, Field::Unknown(_))
            && !matches!(self.note_types, Field::Unknown(_))
            && !matches!(self.note_type_prompts, Field::Unknown(_))
    }

    /// The type prompt choices (KTD1). A map of a form that this build does
    /// not know gives no choices.
    pub fn type_prompt_map(&self) -> BTreeMap<String, String> {
        self.note_type_prompts.known().cloned().unwrap_or_default()
    }

    /// The file comes from a newer build, so it can hold settings that
    /// this build does not show.
    pub fn newer_schema(&self) -> bool {
        self.schema_version.is_some_and(|v| v > SCHEMA_VERSION)
    }

    /// The key and the value of each field that has a value that this
    /// build does not know, in the order of the fields.
    pub fn unknown_values(&self) -> Vec<(&'static str, &Value)> {
        fn unknown<T>(field: &Field<T>) -> Option<&Value> {
            match field {
                Field::Unknown(value) => Some(value),
                Field::Absent | Field::Known(_) => None,
            }
        }
        [
            (
                KEY_ACTIVE_SUMMARY_PROMPT,
                unknown(&self.active_summary_prompt),
            ),
            (
                KEY_DEFAULT_SPEAKER_COUNT,
                unknown(&self.default_speaker_count),
            ),
            (KEY_ASR_MODEL, unknown(&self.asr_model)),
            (KEY_LIVE_TRANSCRIPT, unknown(&self.live_transcript)),
            (KEY_SPEAKER_SOURCE, unknown(&self.speaker_source)),
            (
                KEY_SPEAKER_PROCESSING_MODE,
                unknown(&self.speaker_processing_mode),
            ),
            (
                KEY_RECOGNITION_LANGUAGE,
                unknown(&self.recognition_language),
            ),
            (
                KEY_CHECK_UPDATES_AUTOMATICALLY,
                unknown(&self.check_updates_automatically),
            ),
            (KEY_AUDIO_REMOVAL, unknown(&self.audio_removal)),
            (KEY_TRANSCRIPT_REMOVAL, unknown(&self.transcript_removal)),
            (KEY_NOTE_TYPES, unknown(&self.note_types)),
            (KEY_DEFAULT_NOTE_TYPE, unknown(&self.default_note_type)),
            (KEY_NOTE_TYPE_PROMPTS, unknown(&self.note_type_prompts)),
            (
                KEY_SHOW_RECORDING_WIDGET,
                unknown(&self.show_recording_widget),
            ),
            (
                KEY_NOTE_TYPE_DEFINITIONS,
                unknown(&self.note_type_definitions),
            ),
            (
                KEY_DEFAULT_LIVE_PROMPT_ID,
                unknown(&self.default_live_prompt_id),
            ),
            (KEY_LIVE_SUMMARY, unknown(&self.live_summary)),
            (
                KEY_LIVE_SUMMARY_REFRESH_MINUTES,
                unknown(&self.live_summary_refresh_minutes),
            ),
            (
                KEY_LIVE_SUMMARY_OVERLAP_MINUTES,
                unknown(&self.live_summary_overlap_minutes),
            ),
            (KEY_NEW_NOTE_RECORDS, unknown(&self.new_note_records)),
            (
                KEY_SILENCE_CHECK_MINUTES,
                unknown(&self.silence_check_minutes),
            ),
            (
                KEY_RECORDING_TIME_LIMIT_HOURS,
                unknown(&self.recording_time_limit_hours),
            ),
            (
                KEY_LONG_SILENCE_CUT_MINUTES,
                unknown(&self.long_silence_cut_minutes),
            ),
            (
                KEY_STOP_COUNTDOWN_MINUTES,
                unknown(&self.stop_countdown_minutes),
            ),
        ]
        .into_iter()
        .filter_map(|(key, value)| Some((key, value?)))
        .collect()
    }
}

fn parse<T: DeserializeOwned>(
    raw: &Map<String, Value>,
    key: &str,
    valid: impl Fn(&T) -> bool,
) -> Field<T> {
    let Some(value) = raw.get(key) else {
        return Field::Absent;
    };
    match serde_json::from_value::<T>(value.clone()) {
        Ok(parsed) if valid(&parsed) => Field::Known(parsed),
        _ => Field::Unknown(value.clone()),
    }
}

fn valid_speaker_count(count: &SpeakerCount) -> bool {
    match *count {
        SpeakerCount::Exact { count } => count >= 1,
        SpeakerCount::Range { min, max } => min >= 1 && min <= max,
    }
}

/// Whether `id` is a transcription model in this build's catalog.
pub fn is_catalog_asr_model(id: &str) -> bool {
    models::CATALOG
        .iter()
        .any(|m| m.id == id && m.kind == models::ModelKind::Asr)
}

/// One setting that a save sets.
#[derive(Debug, Clone, PartialEq)]
pub enum SharedValue {
    ActiveSummaryPrompt(String),
    DefaultSpeakerCount(Option<SpeakerCount>),
    AsrModel(String),
    LiveTranscript(bool),
    SpeakerSource(SpeakerSource),
    SpeakerProcessingMode(ProcessingMode),
    RecognitionLanguage(Option<String>),
    CheckUpdatesAutomatically(bool),
    AudioRemoval(AudioRemoval),
    TranscriptRemoval(TranscriptRemoval),
    NoteTypes(Vec<String>),
    DefaultNoteType(Option<String>),
    NoteTypePrompts(BTreeMap<String, String>),
    ShowRecordingWidget(bool),
    NoteTypeDefinitions(Vec<Definition>),
    DefaultLivePromptId(Option<String>),
    LiveSummary(bool),
    LiveSummaryRefreshMinutes(u32),
    LiveSummaryOverlapMinutes(u32),
    NewNoteRecords(bool),
    SilenceCheckMinutes(CheckTime),
    RecordingTimeLimitHours(CheckTime),
    LongSilenceCutMinutes(CheckTime),
    StopCountdownMinutes(u32),
}

impl SharedValue {
    /// The key of this setting in the file.
    pub fn key(&self) -> &'static str {
        match self {
            SharedValue::ActiveSummaryPrompt(_) => KEY_ACTIVE_SUMMARY_PROMPT,
            SharedValue::DefaultSpeakerCount(_) => KEY_DEFAULT_SPEAKER_COUNT,
            SharedValue::AsrModel(_) => KEY_ASR_MODEL,
            SharedValue::LiveTranscript(_) => KEY_LIVE_TRANSCRIPT,
            SharedValue::SpeakerSource(_) => KEY_SPEAKER_SOURCE,
            SharedValue::SpeakerProcessingMode(_) => KEY_SPEAKER_PROCESSING_MODE,
            SharedValue::RecognitionLanguage(_) => KEY_RECOGNITION_LANGUAGE,
            SharedValue::CheckUpdatesAutomatically(_) => KEY_CHECK_UPDATES_AUTOMATICALLY,
            SharedValue::AudioRemoval(_) => KEY_AUDIO_REMOVAL,
            SharedValue::TranscriptRemoval(_) => KEY_TRANSCRIPT_REMOVAL,
            SharedValue::NoteTypes(_) => KEY_NOTE_TYPES,
            SharedValue::DefaultNoteType(_) => KEY_DEFAULT_NOTE_TYPE,
            SharedValue::NoteTypePrompts(_) => KEY_NOTE_TYPE_PROMPTS,
            SharedValue::ShowRecordingWidget(_) => KEY_SHOW_RECORDING_WIDGET,
            SharedValue::NoteTypeDefinitions(_) => KEY_NOTE_TYPE_DEFINITIONS,
            SharedValue::DefaultLivePromptId(_) => KEY_DEFAULT_LIVE_PROMPT_ID,
            SharedValue::LiveSummary(_) => KEY_LIVE_SUMMARY,
            SharedValue::LiveSummaryRefreshMinutes(_) => KEY_LIVE_SUMMARY_REFRESH_MINUTES,
            SharedValue::LiveSummaryOverlapMinutes(_) => KEY_LIVE_SUMMARY_OVERLAP_MINUTES,
            SharedValue::NewNoteRecords(_) => KEY_NEW_NOTE_RECORDS,
            SharedValue::SilenceCheckMinutes(_) => KEY_SILENCE_CHECK_MINUTES,
            SharedValue::RecordingTimeLimitHours(_) => KEY_RECORDING_TIME_LIMIT_HOURS,
            SharedValue::LongSilenceCutMinutes(_) => KEY_LONG_SILENCE_CUT_MINUTES,
            SharedValue::StopCountdownMinutes(_) => KEY_STOP_COUNTDOWN_MINUTES,
        }
    }

    /// The value of this setting as the file holds it.
    pub fn value(&self) -> Value {
        let value = match self {
            SharedValue::ActiveSummaryPrompt(id) => serde_json::to_value(id),
            SharedValue::DefaultSpeakerCount(count) => serde_json::to_value(count),
            SharedValue::AsrModel(id) => serde_json::to_value(id),
            SharedValue::LiveTranscript(on) => serde_json::to_value(on),
            SharedValue::SpeakerSource(source) => serde_json::to_value(source),
            SharedValue::SpeakerProcessingMode(mode) => serde_json::to_value(mode),
            SharedValue::RecognitionLanguage(language) => serde_json::to_value(language),
            SharedValue::CheckUpdatesAutomatically(on) => serde_json::to_value(on),
            SharedValue::AudioRemoval(removal) => serde_json::to_value(removal),
            SharedValue::TranscriptRemoval(removal) => serde_json::to_value(removal),
            SharedValue::NoteTypes(names) => serde_json::to_value(names),
            SharedValue::DefaultNoteType(name) => serde_json::to_value(name),
            SharedValue::NoteTypePrompts(map) => serde_json::to_value(map),
            SharedValue::ShowRecordingWidget(on) => serde_json::to_value(on),
            SharedValue::NoteTypeDefinitions(value) => serde_json::to_value(value),
            SharedValue::DefaultLivePromptId(value) => serde_json::to_value(value),
            SharedValue::LiveSummary(value) => serde_json::to_value(value),
            SharedValue::LiveSummaryRefreshMinutes(value) => serde_json::to_value(value),
            SharedValue::LiveSummaryOverlapMinutes(value) => serde_json::to_value(value),
            SharedValue::NewNoteRecords(on) => serde_json::to_value(on),
            SharedValue::SilenceCheckMinutes(time)
            | SharedValue::RecordingTimeLimitHours(time)
            | SharedValue::LongSilenceCutMinutes(time) => serde_json::to_value(time),
            SharedValue::StopCountdownMinutes(minutes) => serde_json::to_value(minutes),
        };
        value.expect("a shared setting serializes")
    }
}

/// A shared settings file that parsed: the whole object as it is on disk,
/// and the typed view of it.
#[derive(Debug, Clone, PartialEq)]
pub struct SettingsFile {
    pub raw: Map<String, Value>,
    pub fields: SharedFields,
}

impl SettingsFile {
    pub fn from_raw(raw: Map<String, Value>) -> Self {
        let fields = SharedFields::from_raw(&raw);
        Self { raw, fields }
    }
}

/// Why the shared settings are not available (R16, KTD3).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Unavailable {
    /// The storage folder does not exist, for example because its disk is
    /// not connected.
    #[error("the storage folder does not exist")]
    FolderMissing,
    #[error("the shared settings cannot be read: {0}")]
    Unreadable(String),
    /// The file exists but is not one complete JSON object, for example
    /// because a sync delivered only a part of it. A link to a file
    /// outside the storage folder is also in this case.
    #[error("the shared settings file does not parse: {0}")]
    DoesNotParse(ParseError),
}

/// Why the shared settings file does not parse.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct ParseError {
    pub message: String,
    /// The line of the file where the parse stopped, from 1. `None` when
    /// the file is JSON, but not an object, or when the read did not parse
    /// the file.
    pub line: Option<usize>,
}

/// The result of a read of the shared settings file.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant, reason = "one value for each read")]
pub enum FileRead {
    Parsed(SettingsFile),
    /// The storage folder exists and has no settings file.
    Missing,
    NotAvailable(Unavailable),
}

#[derive(Debug, thiserror::Error)]
pub enum SaveError {
    /// The shared settings are read-only. The save wrote nothing.
    #[error("{0}")]
    NotAvailable(Unavailable),
    /// The folder has no settings file. The join fills it first (KTD8).
    #[error("the storage folder has no shared settings file")]
    Missing,
    #[error("the shared settings file cannot be written: {0}")]
    Io(#[from] io::Error),
}

/// Read the shared settings file of the storage folder `root`. This never
/// writes.
pub fn read_settings(root: &Path) -> FileRead {
    if let Err(cause) = check_root(root) {
        return FileRead::NotAvailable(cause);
    }
    let path = settings_path(root);
    // `symlink_metadata` tells only whether the entry exists. A link to a
    // file that does not exist exists.
    match std::fs::symlink_metadata(&path) {
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => return FileRead::Missing,
        Err(e) => return FileRead::NotAvailable(Unavailable::Unreadable(e.to_string())),
    }
    // A save and the join must not write into a `.longhand` folder outside
    // the storage folder.
    if let Err(e) = check_write_folder(root, &longhand_folder(root)) {
        log_refused_link(&path, &e);
        return FileRead::NotAvailable(Unavailable::Unreadable(e.to_string()));
    }
    let path = match inside_file(root, &path) {
        Ok(path) => path,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return FileRead::Missing,
        // The read does not open a file outside the storage folder, and no
        // save writes its text into the folder. The read gives the state of
        // a file that does not parse (R22): the settings come from the
        // cache, and the prompts and the Background can change.
        Err(e) if e.to_string() == OUTSIDE_FILE => {
            log_refused_link(&path, &e);
            return FileRead::NotAvailable(Unavailable::DoesNotParse(ParseError {
                message: OUTSIDE_FILE.into(),
                line: None,
            }));
        }
        Err(e) => return FileRead::NotAvailable(Unavailable::Unreadable(e.to_string())),
    };
    let bytes = match read_limited(&path, MAX_SETTINGS_BYTES) {
        Ok(Some(bytes)) => bytes,
        Ok(None) => {
            return FileRead::NotAvailable(Unavailable::DoesNotParse(ParseError {
                message: "the file is too large".into(),
                line: None,
            }));
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => return FileRead::Missing,
        Err(e) => return FileRead::NotAvailable(Unavailable::Unreadable(e.to_string())),
    };
    match serde_json::from_slice::<Value>(&bytes) {
        Ok(Value::Object(raw)) => FileRead::Parsed(SettingsFile::from_raw(raw)),
        Ok(_) => FileRead::NotAvailable(Unavailable::DoesNotParse(ParseError {
            message: "the file is not a JSON object".into(),
            line: None,
        })),
        Err(e) => FileRead::NotAvailable(Unavailable::DoesNotParse(ParseError {
            message: e.to_string(),
            line: Some(e.line()).filter(|&line| line > 0),
        })),
    }
}

/// Log why the read refused the settings file at `path`, so that the user
/// can find the link and remove it.
fn log_refused_link(path: &Path, cause: &io::Error) {
    log::warn!(
        "shared settings: cannot read the settings file {}: {cause}",
        path.display()
    );
}

/// The most bytes that the settings file can hold. A synced file can be
/// of any size, and the read must not use all the memory.
const MAX_SETTINGS_BYTES: u64 = 1 << 20;

/// The bytes of the file at `path`, or `None` when it holds more than
/// `limit` bytes. The read stops after `limit + 1` bytes.
fn read_limited(path: &Path, limit: u64) -> io::Result<Option<Vec<u8>>> {
    let bytes = read_prefix(path, limit + 1)?;
    Ok((bytes.len() as u64 <= limit).then_some(bytes))
}

/// The first `count` bytes of the file at `path`, or all of a shorter file.
pub(crate) fn read_prefix(path: &Path, count: u64) -> io::Result<Vec<u8>> {
    use std::io::Read;
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(count)
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// Refuse a storage folder `root` that is not a folder that exists and
/// can be read.
pub(crate) fn check_root(root: &Path) -> Result<(), Unavailable> {
    match std::fs::metadata(root) {
        Ok(meta) if meta.is_dir() => Ok(()),
        Ok(_) => Err(Unavailable::FolderMissing),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Err(Unavailable::FolderMissing),
        Err(e) => Err(Unavailable::Unreadable(e.to_string())),
    }
}

/// Apply `patch` to `raw`: set each value of the patch, keep every other
/// key, and set the schema version to the larger of the file's version
/// and [`SCHEMA_VERSION`] (R17).
pub fn apply_patch(raw: &Map<String, Value>, patch: &[SharedValue]) -> Map<String, Value> {
    let mut out = raw.clone();
    for value in patch {
        out.insert(value.key().to_string(), value.value());
    }
    let version = raw
        .get(KEY_SCHEMA_VERSION)
        .and_then(Value::as_u64)
        .map_or(SCHEMA_VERSION, |v| v.max(SCHEMA_VERSION));
    out.insert(KEY_SCHEMA_VERSION.to_string(), Value::from(version));
    out
}

/// Save the settings of `patch` into the shared settings file of `root`
/// (R15). The save reads the file from disk again, so a value that another
/// computer wrote since the last read stays. Returns the file as written.
pub fn save_settings(root: &Path, patch: &[SharedValue]) -> Result<SettingsFile, SaveError> {
    let current = current_settings(root)?;
    save_patch(root, current, patch)
}

/// Build a dependent patch from the same file that will receive it.
/// Do slow work (prompt scans and journal writes) before this call.
pub fn update_settings<T, E: From<SaveError>>(
    root: &Path,
    update: impl FnOnce(&SharedFields) -> Result<(Vec<SharedValue>, T), E>,
) -> Result<T, E> {
    let current = current_settings(root)?;
    let (patch, result) = update(&current.fields)?;
    if !patch.is_empty() {
        save_patch(root, current, &patch)?;
    }
    Ok(result)
}

fn current_settings(root: &Path) -> Result<SettingsFile, SaveError> {
    match read_settings(root) {
        FileRead::Parsed(file) => Ok(file),
        FileRead::Missing => Err(SaveError::Missing),
        FileRead::NotAvailable(cause) => Err(SaveError::NotAvailable(cause)),
    }
}

fn save_patch(
    root: &Path,
    current: SettingsFile,
    patch: &[SharedValue],
) -> Result<SettingsFile, SaveError> {
    if patch
        .iter()
        .any(|value| matches!(value, SharedValue::NoteTypeDefinitions(_)))
        && !current.fields.can_edit_types()
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "This version cannot edit these note types.",
        )
        .into());
    }
    let raw = apply_patch(&current.raw, patch);
    write_settings(root, &raw)?;
    Ok(SettingsFile::from_raw(raw))
}

/// Write `raw` as the shared settings file of `root`, and make the hidden
/// Longhand folder when it does not exist.
pub(crate) fn write_settings(root: &Path, raw: &Map<String, Value>) -> io::Result<()> {
    let folder = longhand_folder(root);
    check_write_folder(root, &folder)?;
    std::fs::create_dir_all(&folder)?;
    let bytes = settings_bytes(raw);
    if bytes.len() as u64 > MAX_SETTINGS_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "The shared settings would exceed the 1 MiB read limit.",
        ));
    }
    session_save::home_write::write_atomic(&folder, SETTINGS_FILE, &bytes)
}

/// Write `raw` as the shared settings file of `root` only when the folder
/// has no settings file. A settings file that a sync delivers in the
/// meantime stays (KTD8). Returns false when the folder has a settings
/// file.
pub(crate) fn write_new_settings(root: &Path, raw: &Map<String, Value>) -> io::Result<bool> {
    let folder = longhand_folder(root);
    check_write_folder(root, &folder)?;
    std::fs::create_dir_all(&folder)?;
    write_new(&folder, SETTINGS_FILE, &settings_bytes(raw))
}

/// The bytes of the settings file that holds `raw`. The keys are in sorted
/// order at each level, so the same settings always give the same bytes. A
/// dependency can enable the `preserve_order` feature of `serde_json`, which
/// keeps the order of insertion in a map.
fn settings_bytes(raw: &Map<String, Value>) -> Vec<u8> {
    let sorted = session_core::json::sorted(Value::Object(raw.clone()));
    let mut bytes = serde_json::to_vec_pretty(&sorted).expect("a JSON object serializes");
    bytes.push(b'\n');
    bytes
}

/// Write `contents` as `dir/name` only when nothing is at that name. The
/// file is complete before it gets its name, as with `write_atomic`. The
/// temporary name starts with `.`, so no scan reads it. Returns false, and
/// writes nothing, when the name is taken.
///
/// The staged name does not hold `name`, because `write_atomic` adds its
/// own temporary name to it, and a long `name` would then go past the
/// 255-byte limit of a file name.
pub(crate) fn write_new(dir: &Path, name: &str, contents: &[u8]) -> io::Result<bool> {
    let staged = format!(".{}.new", uuid::Uuid::new_v4().simple());
    session_save::home_write::write_atomic(dir, &staged, contents)?;
    let placed = session_save::rename::rename_noreplace(&dir.join(&staged), &dir.join(name));
    if let Err(e) = placed {
        let _ = std::fs::remove_file(dir.join(&staged));
        return if session_save::rename::is_name_taken(&e) {
            Ok(false)
        } else {
            Err(e)
        };
    }
    session_save::fsync::sync_dir(dir)?;
    Ok(true)
}

/// The shared settings of a new install. They match the defaults of the
/// app's settings.
pub fn default_settings() -> Map<String, Value> {
    let defaults = [
        SharedValue::ActiveSummaryPrompt(summarize::prompts::TOPIC_SUMMARY_ID.to_string()),
        SharedValue::DefaultSpeakerCount(None),
        SharedValue::AsrModel(models::DEFAULT_ASR_MODEL.to_string()),
        SharedValue::LiveTranscript(true),
        SharedValue::SpeakerSource(SpeakerSource::default()),
        SharedValue::SpeakerProcessingMode(ProcessingMode::default()),
        SharedValue::RecognitionLanguage(None),
        SharedValue::CheckUpdatesAutomatically(true),
        SharedValue::AudioRemoval(AudioRemoval::default()),
        SharedValue::TranscriptRemoval(TranscriptRemoval::default()),
        SharedValue::ShowRecordingWidget(true),
        SharedValue::DefaultLivePromptId(None),
        SharedValue::LiveSummary(false),
        SharedValue::LiveSummaryRefreshMinutes(DEFAULT_LIVE_SUMMARY_REFRESH_MINUTES),
        SharedValue::LiveSummaryOverlapMinutes(DEFAULT_LIVE_SUMMARY_OVERLAP_MINUTES),
        SharedValue::NewNoteRecords(true),
        SharedValue::SilenceCheckMinutes(CheckTime::After(DEFAULT_SILENCE_CHECK_MINUTES)),
        SharedValue::RecordingTimeLimitHours(CheckTime::After(DEFAULT_RECORDING_TIME_LIMIT_HOURS)),
        SharedValue::LongSilenceCutMinutes(CheckTime::After(DEFAULT_LONG_SILENCE_CUT_MINUTES)),
        SharedValue::StopCountdownMinutes(DEFAULT_STOP_COUNTDOWN_MINUTES),
    ];
    apply_patch(&Map::new(), &defaults)
}
