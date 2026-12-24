//! The accepted boundary refers to source rows, including equal-time rows.
use crate::managers::live::{LiveRecognitionPhase, LiveTranscript};
use session_core::note_folder::{READ_TIMEOUT, Read, read_timed_with};
use std::path::PathBuf;
use summarize::chunk::Turn;
use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone, Debug, PartialEq)]
enum Key {
    Saved(usize),
    Part(u32, u32),
    Native(String, usize),
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Row {
    key: Key,
    start: u64,
    pub end: u64,
    text: String,
}

/// Only the last part can grow without invalidating an accepted prefix.
pub(super) fn extends(now: &[Row], prior: &[Row]) -> bool {
    let Some((last, earlier)) = prior.split_last() else {
        return true;
    };
    now.starts_with(earlier)
        && now.get(earlier.len()).is_some_and(|row| {
            row == last
                || (row.key == last.key
                    && matches!(row.key, Key::Part(..))
                    && row.text.strip_prefix(&last.text).is_some_and(|tail| {
                        // Attached punctuation can change the preceding sentence.
                        tail.is_empty()
                            || tail.starts_with(char::is_whitespace)
                            || row
                                .text
                                .unicode_word_indices()
                                .any(|(start, _)| start == last.text.len())
                    }))
        })
}

fn append(out: &mut Vec<Turn>, position_ms: u64, text: &str) {
    if !text.trim().is_empty() {
        out.push(Turn {
            position_ms,
            speaker: None,
            text: text.trim().into(),
        });
    }
}

/// Keep the whole row that spans the cutoff. Never trim unseen speech.
pub(super) fn split(now: &[Row], prior: &[Row], minutes: u64) -> (Vec<Turn>, Vec<Turn>) {
    let mut earlier = Vec::new();
    let mut new = Vec::new();
    if let Some(last) = prior.last() {
        let boundary = prior.iter().map(|row| row.end).max().unwrap_or(last.end);
        let cutoff = boundary.saturating_sub(minutes * 60_000);
        for row in prior.iter().filter(|row| minutes > 0 && row.end >= cutoff) {
            append(&mut earlier, row.start, &row.text);
        }
        let tail = now
            .get(prior.len() - 1)
            .and_then(|r| r.text.strip_prefix(&last.text))
            .unwrap_or_default();
        append(&mut new, last.end, tail);
    }
    for row in now.iter().skip(prior.len()) {
        append(&mut new, row.start, &row.text);
    }
    (earlier, new)
}

pub(super) fn published(rows: &[Row]) -> &[Row] {
    let count = rows
        .iter()
        .take_while(|row| matches!(row.key, Key::Saved(_)))
        .count();
    &rows[..count]
}

/// Older recordings may have only their published transcript left.
pub(super) fn saved(home: PathBuf, before: u64) -> Result<Vec<Row>, String> {
    let read = read_timed_with(READ_TIMEOUT, move || {
        let path = home.join(pipeline::join::TRANSCRIPT_FILE);
        if !std::fs::symlink_metadata(&path)?.is_file() {
            return Err(std::io::Error::other("expected a regular transcript"));
        }
        let checked = shared_settings::inside::inside_file(&home, &path)?;
        shared_settings::inside::read_checked(&home, &checked)
    });
    let bytes = match read {
        Read::Missing => return Ok(vec![]),
        Read::Bytes(bytes) => bytes,
        Read::Failed(why) => return Err(why),
    };
    let mut rows = Vec::new();
    for (index, line) in pipeline::summarize::lines_of(&String::from_utf8_lossy(&bytes))
        .into_iter()
        .enumerate()
    {
        if let summarize::chunk::Line::Turn(turn) = line
            && turn.position_ms < before
        {
            rows.push(Row {
                key: Key::Saved(index),
                start: turn.position_ms,
                end: turn.position_ms,
                text: turn.text,
            });
        }
    }
    Ok(rows)
}

pub(super) fn snapshot(live: LiveTranscript, prior: &[Row], offset: u64) -> Vec<Row> {
    let mut rows: Vec<Row> = live
        .parts
        .into_iter()
        .map(|p| Row {
            key: Key::Part(p.segment, p.part),
            start: p.offset_ms + p.start_ms,
            end: p.offset_ms + p.end_ms,
            text: p.text,
        })
        .collect();
    if let Some(part) = live.current {
        let key = Key::Part(part.segment, part.part);
        if !rows.iter().any(|row| row.key == key) {
            // Withhold only a word that continues into tentative text.
            let combined = format!("{}{}", part.committed, part.tentative);
            let boundary = combined
                .split_word_bound_indices()
                .map(|(start, word)| start + word.len())
                .take_while(|&end| end <= part.committed.len())
                .last()
                .unwrap_or(0);
            let text = part.committed[..boundary].trim_end();
            rows.push(Row {
                key,
                start: part.offset_ms + part.words.first().map_or(0, |w| w.start_ms),
                end: part.offset_ms + part.commit_ms,
                text: text.into(),
            });
        }
    }
    rows.retain(|row| !row.text.trim().is_empty());
    // The native route publishes durable patches separately from speaker updates.
    let mut native = Vec::new();
    for event in live.recognition {
        if event.phase != LiveRecognitionPhase::Patch {
            continue;
        }
        for (index, row) in event.rows.into_iter().enumerate() {
            if row.text_final
                && let Some(text) = row.text
                && !text.trim().is_empty()
            {
                native.push(Row {
                    key: Key::Native(event.key.clone(), index),
                    start: row.start_sample / 16,
                    end: row.end_sample / 16,
                    text,
                });
            }
        }
    }
    if !native.is_empty() {
        rows = native;
    }
    if !prior.is_empty() {
        rows.retain(|row| row.end > offset);
        rows.extend_from_slice(prior);
    }
    rows.sort_by_key(|row| (row.start, row.end));
    rows
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::managers::live::{LiveCurrent, LivePartText};

    #[test]
    fn saved_part_replaces_the_open_copy_and_tentative_text_is_ignored() {
        let mut live = LiveTranscript {
            recognition: vec![],
            parts: vec![],
            current: Some(LiveCurrent {
                segment: 1,
                part: 2,
                offset_ms: 10_000,
                commit_ms: 500,
                committed: "Launch Fri".into(),
                tentative: "day".into(),
                words: vec![],
            }),
            state: None,
        };
        let first = snapshot(live.clone(), &[], 0);
        assert_eq!(first[0].text, "Launch");
        assert_eq!(first[0].end, 10_500);
        let current = live.current.as_mut().unwrap();
        current.committed = "明天发布".into();
        current.tentative = "新版本".into();
        assert_eq!(snapshot(live.clone(), &[], 0)[0].text, "明天发布");
        live.parts.push(LivePartText {
            segment: 1,
            part: 2,
            offset_ms: 10_000,
            start_ms: 0,
            end_ms: 900,
            text: "Launch Monday".into(),
            words: vec![],
        });
        let closed = snapshot(live, &[], 0);
        assert_eq!(closed.len(), 1);
        assert!(extends(&closed, &first));
        let (context, new) = split(&closed, &first, 0);
        assert!(context.is_empty());
        assert_eq!(new[0].text, "Monday");
    }

    #[test]
    fn resume_prefers_published_turns_and_native_committed_speech_once() {
        use crate::managers::live::{LiveRecognitionEvent, LiveRecognitionRow};
        let folder = tempfile::tempdir().unwrap();
        let home = folder.path().canonicalize().unwrap();
        let offset = 10_000;
        let old = saved(home.clone(), offset).unwrap();
        assert!(old.is_empty());
        std::fs::write(home.join(pipeline::join::TRANSCRIPT_FILE), "Published.\n").unwrap();
        let prior = saved(home, offset).unwrap();
        let patch = |start: u64, text: &str, final_text: bool| LiveRecognitionEvent {
            note_id: "note".into(),
            generation: "recording".into(),
            epoch: 0,
            revision: 1,
            phase: LiveRecognitionPhase::Patch,
            key: start.to_string(),
            rows: vec![LiveRecognitionRow {
                start_sample: start * 16,
                end_sample: (start + 500) * 16,
                text: Some(text.into()),
                text_final: final_text,
                speaker: None,
                speaker_final: false,
            }],
        };
        let live = LiveTranscript {
            recognition: vec![
                patch(0, "Retained.", true),
                patch(offset, "New.", true),
                patch(offset + 500, "Tentative.", false),
            ],
            parts: vec![LivePartText {
                segment: 1,
                part: 0,
                offset_ms: offset,
                start_ms: 0,
                end_ms: 500,
                text: "Duplicate.".into(),
                words: vec![],
            }],
            current: None,
            state: None,
        };
        let published = snapshot(live.clone(), &prior, offset);
        let retained = snapshot(live, &old, offset);
        let texts = |rows: &[Row]| rows.iter().map(|row| row.text.clone()).collect::<Vec<_>>();
        assert_eq!(texts(&published), ["Published.", "New."]);
        assert_eq!(texts(&retained), ["Retained.", "New."]);
        assert_eq!(published.last().unwrap().end, 10_500);
    }

    fn part(n: u32, end: u64, text: &str) -> Row {
        Row {
            key: Key::Part(0, n),
            start: end - 500,
            end,
            text: text.into(),
        }
    }
    #[test]
    fn split_keeps_straddling_rows_and_all_pending_speech() {
        let old = vec![
            part(0, 1000, "old"),
            part(1, 100_100, "overlap"),
            part(2, 1_000_000, "yes"),
        ];
        let mut now = old.clone();
        now[2].text.push_str(" indeed");
        now[2].end += 1000;
        now.push(part(3, 3_000_000, "new"));
        let (context, new) = split(&now, &old, 15);
        assert_eq!(
            context.iter().map(|t| t.text.as_str()).collect::<Vec<_>>(),
            ["overlap", "yes"]
        );
        assert_eq!(
            new.iter().map(|t| t.text.as_str()).collect::<Vec<_>>(),
            ["indeed", "new"]
        );
        assert!(extends(&now, &old));
        now[1].text = "correction".into();
        assert!(!extends(&now, &old));
    }
    #[test]
    fn attached_question_mark_revises_the_covered_sentence() {
        let prior = [part(0, 500, "We ship today")];
        let now = [part(0, 900, "We ship today?")];
        assert!(!extends(&now, &prior));
    }

    #[test]
    fn unspaced_words_added_during_a_request_are_new_speech() {
        let prior = [part(0, 500, "明天发布")];
        let now = [part(0, 900, "明天发布新版本")];
        assert!(extends(&now, &prior));
        assert_eq!(split(&now, &prior, 0).1[0].text, "新版本");
    }

    #[test]
    fn distinct_sources_at_one_time_are_not_interchangeable() {
        let old = vec![part(0, 500, "first")];
        let now = vec![old[0].clone(), part(1, 500, "second")];
        assert!(extends(&now, &old));
        assert!(!extends(&now[1..], &old));
        assert_eq!(split(&now, &old, 15).1[0].text, "second");
    }
}
