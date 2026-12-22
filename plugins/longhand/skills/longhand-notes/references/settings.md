# Shared settings and the Background

The shared settings are the settings that every computer with the same storage folder uses. They are in `.longhand/settings.json`, one JSON object. Each computer reads a change in the file within a few seconds.

## Rules

- Change only the values that the user asked for. Keep every key, also a key that this file does not name.
- Do not change `schema_version`.
- Write valid JSON. Longhand does not use a file that does not parse, and after about one minute it shows a notice for it.
- Keep the format of the file: two spaces of indent and the keys in their order.

## The keys

| Key | Value | Meaning |
|---|---|---|
| `schema_version` | A number | The version of the file. Do not change it. |
| `active_summary_prompt` | A prompt id | The default prompt. `topic-summary`, `play-by-play`, or the `id` of a file in `.longhand/prompts/`. |
| `note_types` | A list of type names | The note types, in the order that Settings shows them. See `types.md`. |
| `default_note_type` | A type name, or `null` | The type of a new note. `null` is General. |
| `note_type_prompts` | An object: type name to prompt id | The prompt of each note type. "General" is the key for General. A type with no key uses the default prompt. |
| `active_outline_prompt` | An outline prompt id | The default outline prompt. `topic-outline`, or the `id` of a file in `.longhand/outline-prompts/`. |
| `note_type_outline_prompts` | An object: type name to outline prompt id | The outline prompt of each note type. "General" is the key for General. A type with no key uses the default outline prompt. |
| `note_type_outlines` | An object: type name to `true` or `false` | Whether the live outline is on when a note of the type starts. "General" is the key for General. A type with no key uses `live_outline`. The outline sends the live transcript to the AI provider about once a minute: tell the user before you turn it on. |
| `live_outline` | `true` or `false` | Whether the live outline is on when a note starts, for each type with no key in `note_type_outlines`. Off when the key is not in the file. Tell the user about the transcript that goes to the AI provider before you turn it on. |
| `show_recording_widget` | `true` or `false` | A new note shows the recording widget. |
| `new_note_records` | `true` or `false` | New Note and the recording shortcut start a note that records. With `false`, they start a note with no audio. |
| `silence_check_minutes` | `"off"`, or whole minutes from 5 to 240 | When a recording has no speech for that many minutes, Longhand asks "Keep recording?" and stops the note when nobody answers. |
| `recording_time_limit_hours` | `"off"`, or whole hours from 1 to 24 | When a recording runs for that many hours, Longhand asks "Keep recording?" and stops the note when nobody answers. |
| `stop_countdown_minutes` | Whole minutes from 1 to 10 | How long the "Keep recording?" question waits for an answer before Longhand stops the note. |
| `long_silence_cut_minutes` | `"off"`, or whole minutes from 5 to 240 | At each Stop, Longhand permanently deletes each stretch of silence at least that long from the audio. |
| `check_updates_automatically` | `true` or `false` | Longhand checks for updates automatically. |
| `audio_removal` | `"off"`, or whole days from 1 to 3650 | Longhand removes the audio of a saved note that many days after the note last recorded. |
| `transcript_removal` | `"off"`, or whole days from 1 to 3650 | Longhand removes the transcript of a saved note that many days after the note last recorded. The summary, the notes, the title and the tags stay. Off when the key is not in the file. |
| `live_transcript` | `true` or `false` | The transcript shows during the recording, when the model supports it. With a model that cannot, Longhand transcribes after Stop and keeps the value. |
| `speaker_source` | `"off"`, `"pyannote"` or `"nemotron"` | The speaker recognition model. |
| `speaker_processing_mode` | `"during_recording"` or `"after_stop"` | When speaker recognition runs. With a speaker source that cannot run during the recording, Longhand uses `"after_stop"` and keeps the value. |
| `default_speaker_count` | `null`, `{"kind": "exact", "count": N}` or `{"kind": "range", "min": N, "max": M}` | The number of speakers for a new note. `null` finds the number. N is 1 or more, and N is not more than M. |
| `recognition_language` | A language code, or `null` | The language of the transcript. `null` finds the language. With a model that does not support the language, Longhand finds the language and keeps the value. |
| `asr_model` | A model id | The transcription model. Change it in Longhand Settings: this skill cannot check the list of models. |

`transcript_removal` and `audio_removal` work together. Longhand uses the longer of the two delays for the transcript, and removes no transcript when `audio_removal` is `"off"`. Longhand Settings keeps the transcript delay at least as long as the audio delay. When you change one of the two, keep this order: set `transcript_removal` to `"off"` when you set `audio_removal` to `"off"`, and do not make `transcript_removal` shorter than `audio_removal`. Removal deletes the transcript permanently. Before you turn it on or make it shorter, tell the user that Longhand then deletes the transcripts of old notes on each computer.

A change to `silence_check_minutes`, `recording_time_limit_hours`, `stop_countdown_minutes` or `long_silence_cut_minutes` applies to the next recording, not to a recording that runs now.

A change to a recognition setting (`asr_model`, `live_transcript`, `speaker_source`, `speaker_processing_mode`, `default_speaker_count`, `recognition_language`) can make each computer download models.

## Settings that are not in the file

Some settings belong to one computer, and are not shared: the shortcuts, the interface zoom, the Computer audio default, Hide from Dock, the alert sound, the summary endpoint and its key, the microphone and the storage folder. Tell the user to change them in Longhand Settings on that computer.

## The Background

`.longhand/background.md` is the Background: plain text that each summary uses. It tells the summary model what it must know: the user's name, the user's work, names and terms that often occur, and words that the transcript often gets wrong.

- The file has no frontmatter. Write plain text.
- At most 4,000 characters.
- To clear the Background, make the file empty. Do not delete it.
- The Background counts as evidence for names, but the fixed rules of each summary are more important than the Background.
