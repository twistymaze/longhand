//! The live outline of a note that records: topics, bullets and detail that
//! the summary model updates while people talk.
//!
//! The model never replaces the outline. Each reply lists only the items
//! that it adds or changes, and [`Outline::merge`] applies them by id (KTD2
//! of the live outline plan). An item that the reply does not name cannot
//! change, and topics keep the order in which the discussion reached them.
//!
//! A request holds all topics and bullets, but only the detail of the
//! bullets that changed last (KTD3), so its size does not follow the length
//! of the recording.
//!
//! The outline is saved as [`OUTLINE_FILE`] in the home folder. The file is
//! Markdown that a person can read, and [`Outline::parse`] reads it back.

use std::path::Path;

use library::scan::{READ_TIMEOUT, Read, read_timed};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::json;
use session_save::home_write;
use summarize::client::{Completion, Label, RequestKind};
use summarize::prompts::{self, Prompt, UserText};
use summarize::tokens::{self, ReplyKind};
use summarize::{Client, Provider, SummarizeError, context};

use crate::SummaryEndpoint;
use crate::summarize::{client_endpoint, context_size, with_routing};

pub const OUTLINE_FILE: &str = "outline.md";

/// The number of bullets whose detail goes with a request: the bullets that
/// changed last, the current one included.
const RECENT: usize = 6;

/// A topic with this many bullets is marked as full in a request. Without the
/// mark, models put a whole meeting into its first topic.
const FULL_TOPIC: usize = 5;

/// The most characters of speech in one request. About 15 minutes of talk:
/// a longer backlog runs in steps (KTD5).
const STEP_CHARS: usize = 12_000;

/// The least characters of speech that a step can hold. With less room than
/// this, the context of the model is too small for the outline.
const MIN_STEP_CHARS: usize = 400;

/// The tokens that a request keeps free for the reply.
const REPLY_ROOM: u32 = 4_096;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Outline {
    pub topics: Vec<Topic>,
    /// The bullet that the newest speech is about (R6).
    pub current: Option<u32>,
    /// The bullets that changed last, the newest last.
    recent: Vec<u32>,
    last_id: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Topic {
    pub id: u32,
    pub title: String,
    pub bullets: Vec<Bullet>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bullet {
    pub id: u32,
    pub text: String,
    /// Paragraphs with an empty line between them. Empty for no detail.
    pub detail: String,
    /// The bullets that were combined into this one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub combined: Vec<u32>,
}

/// Why a reply was not applied. The outline does not change.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ReplyError {
    #[error("the reply is not an outline update: {0}")]
    Shape(String),
    #[error("the reply changes a {0} that the outline does not have")]
    UnknownItem(&'static str),
}

#[derive(Deserialize)]
struct Reply {
    topics: Vec<TopicChange>,
}

/// The id of an item that exists. Models also number the items that they add,
/// some with a word or a fraction, so an id that is not in the outline is a
/// new item when it has text.
fn known_id<'de, D: Deserializer<'de>>(id: D) -> Result<Option<u32>, D::Error> {
    let id = serde_json::Value::deserialize(id)?;
    Ok(id.as_u64().and_then(|id| u32::try_from(id).ok()))
}

#[derive(Deserialize)]
struct TopicChange {
    #[serde(default, deserialize_with = "known_id")]
    id: Option<u32>,
    title: Option<String>,
    #[serde(default)]
    bullets: Vec<BulletChange>,
}

#[derive(Deserialize)]
struct BulletChange {
    #[serde(default, deserialize_with = "known_id")]
    id: Option<u32>,
    text: Option<String>,
    detail: Option<String>,
    current: Option<bool>,
    /// Bullets of the same topic that say the same thing.
    #[serde(default)]
    combine: Vec<u32>,
}

/// `text` on one line, with single spaces.
fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `text` as paragraphs of one line each.
fn paragraphs(text: &str) -> String {
    text.lines()
        .map(one_line)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

impl Outline {
    pub fn is_empty(&self) -> bool {
        self.topics.is_empty()
    }

    fn new_id(&mut self) -> u32 {
        self.last_id += 1;
        self.last_id
    }

    /// The outline as the model reads it. A bullet with detail that is not
    /// recent says only that it has some.
    fn for_request(&self) -> String {
        let topics: Vec<_> = self
            .topics
            .iter()
            .map(|topic| {
                let bullets: Vec<_> = topic
                    .bullets
                    .iter()
                    .map(|bullet| {
                        let mut item = json!({"id": bullet.id, "text": bullet.text});
                        if self.recent.contains(&bullet.id) {
                            item["detail"] = json!(bullet.detail);
                        } else if !bullet.detail.is_empty() {
                            item["detail_hidden"] = json!(true);
                        }
                        item
                    })
                    .collect();
                let mut item = json!({"id": topic.id, "title": topic.title, "bullets": bullets});
                if topic.bullets.len() >= FULL_TOPIC {
                    item["full"] = json!(true);
                }
                item
            })
            .collect();
        json!({ "topics": topics }).to_string()
    }

    /// The outline after the changes in `reply`. The reply can have text or
    /// a code fence around its JSON object.
    pub fn merge(&self, reply: &str) -> Result<Self, ReplyError> {
        let start = reply
            .find('{')
            .ok_or_else(|| ReplyError::Shape("it has no JSON object".into()))?;
        let reply: Reply = serde_json::Deserializer::from_str(&reply[start..])
            .into_iter()
            .next()
            .ok_or_else(|| ReplyError::Shape("it has no JSON object".into()))?
            .map_err(|e| ReplyError::Shape(e.to_string()))?;
        let mut next = self.clone();
        for change in reply.topics {
            next.apply_topic(change, &self.recent)?;
        }
        let excess = next.recent.len().saturating_sub(RECENT);
        next.recent.drain(..excess);
        Ok(next)
    }

    /// `shown` are the bullets whose detail the model saw.
    fn apply_topic(&mut self, change: TopicChange, shown: &[u32]) -> Result<(), ReplyError> {
        let title = change
            .title
            .as_deref()
            .map(one_line)
            .filter(|t| !t.is_empty());
        // A new topic with the title of a topic that exists is that topic.
        let same_title = |t: &Topic| {
            title
                .as_ref()
                .is_some_and(|new| new.to_lowercase() == t.title.to_lowercase())
        };
        let known = self
            .topics
            .iter()
            .position(|t| change.id == Some(t.id))
            .or_else(|| self.topics.iter().position(same_title));
        let at = match known {
            Some(at) => {
                if let Some(title) = title {
                    self.topics[at].title = title;
                }
                at
            }
            None => {
                let title = title.ok_or(ReplyError::UnknownItem("topic"))?;
                let id = self.new_id();
                self.topics.push(Topic {
                    id,
                    title,
                    bullets: Vec::new(),
                });
                self.topics.len() - 1
            }
        };
        for bullet in change.bullets {
            self.apply_bullet(at, bullet, shown)?;
        }
        Ok(())
    }

    fn apply_bullet(
        &mut self,
        topic: usize,
        change: BulletChange,
        shown: &[u32],
    ) -> Result<(), ReplyError> {
        let text = change
            .text
            .as_deref()
            .map(one_line)
            .filter(|t| !t.is_empty());
        let detail = change.detail.as_deref().map(paragraphs);
        let removed = self.remove_combined(topic, &change);
        let known = self.topics[topic]
            .bullets
            .iter_mut()
            .find(|b| change.id == Some(b.id));
        let id = match known {
            Some(bullet) => {
                let id = bullet.id;
                if let Some(text) = text {
                    bullet.text = text;
                }
                match &detail {
                    Some(detail) if detail.is_empty() => {}
                    Some(detail) if shown.contains(&id) || bullet.detail.is_empty() => {
                        bullet.detail.clone_from(detail);
                    }
                    Some(detail) => {
                        bullet.detail.push_str("\n\n");
                        bullet.detail.push_str(detail);
                    }
                    None => {}
                }
                id
            }
            None => {
                let text = text.ok_or(ReplyError::UnknownItem("bullet"))?;
                let id = self.new_id();
                self.topics[topic].bullets.push(Bullet {
                    id,
                    text,
                    detail: detail.clone().unwrap_or_default(),
                    combined: Vec::new(),
                });
                id
            }
        };
        let was_current = removed.iter().any(|b| self.current == Some(b.id));
        if let Some(bullet) = self.topics[topic].bullets.iter_mut().find(|b| b.id == id) {
            for old in removed {
                // A new detail replaces what the model saw. A detail that it
                // did not see stays.
                let replaced =
                    shown.contains(&old.id) && detail.as_ref().is_some_and(|d| !d.is_empty());
                if !replaced && !old.detail.is_empty() {
                    if !bullet.detail.is_empty() {
                        bullet.detail.push_str("\n\n");
                    }
                    bullet.detail.push_str(&old.detail);
                }
                bullet.combined.push(old.id);
                bullet.combined.extend(old.combined);
            }
        }
        self.recent
            .retain(|r| *r != id && !change.combine.contains(r));
        self.recent.push(id);
        if change.current == Some(true) || was_current {
            self.current = Some(id);
        }
        Ok(())
    }

    /// Take out the bullets that `change` combines into its bullet.
    fn remove_combined(&mut self, topic: usize, change: &BulletChange) -> Vec<Bullet> {
        let bullets = &mut self.topics[topic].bullets;
        let mut removed = Vec::new();
        for id in change.combine.iter().filter(|id| change.id != Some(**id)) {
            if let Some(at) = bullets.iter().position(|b| b.id == *id) {
                removed.push(bullets.remove(at));
            }
        }
        removed
    }

    /// The outline as Markdown (KTD7): a heading for each topic, a list item
    /// for each bullet, and the detail as indented paragraphs.
    pub fn render(&self) -> String {
        let mut out = String::new();
        for topic in &self.topics {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&format!("## {}\n\n", escape(&topic.title)));
            for bullet in &topic.bullets {
                out.push_str(&format!("- {}\n", escape(&bullet.text)));
                for paragraph in bullet.detail.split("\n\n").filter(|p| !p.is_empty()) {
                    out.push_str(&format!("\n  {}\n", escape(paragraph)));
                }
            }
        }
        out
    }

    /// Read [`Self::render`] back. The ids are new, and no bullet is
    /// current. A line in another form continues the item before it, so a
    /// file that a person changed keeps its text.
    pub fn parse(text: &str) -> Self {
        let mut outline = Self::default();
        let mut after_gap = false;
        for line in text.lines() {
            if line.trim().is_empty() {
                after_gap = true;
                continue;
            }
            let gap = std::mem::take(&mut after_gap);
            if let Some(title) = line.strip_prefix("## ") {
                let (id, title) = (outline.new_id(), unescape(title.trim()));
                outline.topics.push(Topic {
                    id,
                    title,
                    bullets: Vec::new(),
                });
                continue;
            }
            let bullet = line.strip_prefix("- ");
            let text = unescape(bullet.unwrap_or(line).trim());
            let id = outline.last_id + 1;
            let Some(topic) = outline.topics.last_mut() else {
                continue;
            };
            match topic.bullets.last_mut() {
                Some(last) if bullet.is_none() => {
                    let (field, space) = match (gap, last.detail.is_empty()) {
                        (true, true) => (&mut last.detail, ""),
                        (true, false) => (&mut last.detail, "\n\n"),
                        (false, true) => (&mut last.text, " "),
                        (false, false) => (&mut last.detail, " "),
                    };
                    field.push_str(space);
                    field.push_str(&text);
                }
                _ => {
                    topic.bullets.push(Bullet {
                        id,
                        text,
                        detail: String::new(),
                        combined: Vec::new(),
                    });
                    outline.last_id = id;
                }
            }
        }
        outline
    }
}

/// `text`, one line, with a backslash before each character that Markdown
/// would read as markup.
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    // A number with a dot at the start of a line starts a list.
    let digits = text.bytes().take_while(u8::is_ascii_digit).count();
    for (i, c) in text.char_indices() {
        let markup = matches!(c, '\\' | '*' | '_' | '`' | '[' | ']' | '<')
            || (i == 0 && matches!(c, '#' | '-' | '+' | '>' | '|' | '~'))
            || (digits > 0 && i == digits && matches!(c, '.' | ')'));
        if markup {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match chars.peek() {
            Some(next) if c == '\\' && next.is_ascii_punctuation() => {
                out.push(*next);
                chars.next();
            }
            _ => out.push(c),
        }
    }
    out
}

/// The outline of the note in the folder `home`, or `None` when the note
/// has none.
pub fn read(home: &Path) -> Result<Option<Outline>, String> {
    match read_timed(home.join(OUTLINE_FILE), READ_TIMEOUT) {
        Read::Bytes(bytes) => {
            let outline = Outline::parse(&String::from_utf8_lossy(&bytes));
            Ok((!outline.is_empty()).then_some(outline))
        }
        Read::Missing => Ok(None),
        Read::Failed(why) => Err(why.to_string()),
    }
}

/// Write `outline` into the folder `home`. An empty outline writes nothing.
pub fn write(home: &Path, outline: &Outline) -> std::io::Result<()> {
    if outline.is_empty() {
        return Ok(());
    }
    home_write::write_atomic(home, OUTLINE_FILE, outline.render().as_bytes())
}

/// Why an update did not change the outline.
#[derive(Debug, thiserror::Error)]
pub enum UpdateError {
    #[error(transparent)]
    Request(#[from] SummarizeError),
    #[error(transparent)]
    Reply(#[from] ReplyError),
    #[error("the model's context is too small for the outline")]
    TooSmall,
}

/// What an update sends besides the outline and the speech.
#[derive(Clone, Copy)]
pub struct Request<'a> {
    pub note_id: &'a str,
    pub prompt: &'a Prompt,
    pub user: UserText<'a>,
}

/// One successful update.
#[derive(Debug)]
pub struct Updated {
    pub outline: Outline,
    /// The bytes of the speech that the update used. The rest waits for the
    /// next step (KTD5).
    pub used: usize,
    pub completion: Completion,
}

/// Sends outline updates to one endpoint (R17).
pub struct Updater {
    client: Client,
    limit: u32,
    output_max: Option<u32>,
    reply_kind: ReplyKind,
    ollama: bool,
}

impl Updater {
    /// Make the client and find the context limit of the model, in the same
    /// order as a summary. A request is sent once: the next update tries
    /// again.
    pub async fn connect(
        endpoint: &SummaryEndpoint,
        note_id: &str,
    ) -> Result<Self, SummarizeError> {
        let client = with_routing(
            Client::new(client_endpoint(endpoint))?.with_thinking(endpoint.thinking),
            endpoint,
        );
        if client.crosses_network_unencrypted() {
            log::warn!(
                "the outline of {note_id} goes over plain HTTP to {}: the transcript crosses the network unencrypted",
                client.host()
            );
        }
        let found = if endpoint.context_limit.is_some() {
            None
        } else if let Some(budget) = context::catalog_budget(endpoint.provider, &endpoint.model) {
            Some(budget)
        } else {
            context::probe(&client, &Label::note(note_id, RequestKind::Probe)).await?
        };
        let budget = context::resolve(endpoint.context_limit, found);
        Ok(Self {
            limit: budget.limit,
            output_max: [budget.output_max, client.output_max()]
                .into_iter()
                .flatten()
                .min(),
            reply_kind: ReplyKind::of(endpoint.provider, budget.source),
            ollama: endpoint.provider == Provider::Ollama,
            client,
        })
    }

    /// Update `outline` with the first step of `speech`.
    pub async fn update(
        &self,
        outline: &Outline,
        speech: &str,
        request: Request<'_>,
    ) -> Result<Updated, UpdateError> {
        let known = outline.for_request();
        let messages = |speech: &str| {
            prompts::outline_update(&known, speech, &request.prompt.text, request.user)
        };
        let fixed = tokens::with_margin(prompts::cost(&messages("")));
        let reply = REPLY_ROOM.min(self.limit / 4) as usize;
        let room = (self.limit as usize).saturating_sub(fixed + reply);
        let bytes = (room as f64 * tokens::BYTES_PER_TOKEN / (1.0 + tokens::MARGIN)) as usize;
        if bytes < MIN_STEP_CHARS {
            return Err(UpdateError::TooSmall);
        }
        let used = step_end(speech, bytes.min(STEP_CHARS));
        let messages = messages(&speech[..used]);
        let cost = tokens::with_margin(prompts::cost(&messages));
        let allowance =
            tokens::reply_allowance(self.limit, cost, self.output_max, self.reply_kind).first;
        // One context size for all updates, so Ollama does not load the
        // model again.
        let num_ctx = self
            .ollama
            .then(|| context_size(self.limit as usize, self.limit));
        let label = Label::note(request.note_id, RequestKind::Outline);
        let completion = self
            .client
            .complete(&label, &messages, allowance, num_ctx)
            .await?;
        Ok(Updated {
            outline: outline.merge(&completion.text)?,
            used,
            completion,
        })
    }
}

/// The end of the first step of `speech`: all of it, or at most `max`
/// bytes, cut after a line or a word when possible.
fn step_end(speech: &str, max: usize) -> usize {
    if speech.len() <= max {
        return speech.len();
    }
    let mut end = max;
    while !speech.is_char_boundary(end) {
        end -= 1;
    }
    let step = &speech[..end];
    step.rfind('\n')
        .filter(|at| *at > end / 2)
        .or_else(|| step.rfind(' '))
        .map_or(end, |at| at + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn outline(replies: &[&str]) -> Outline {
        replies
            .iter()
            .fold(Outline::default(), |o, reply| o.merge(reply).unwrap())
    }

    const HIRING: &str = r#"{"topics": [{"title": "Hiring", "bullets": [
        {"text": "Two engineers by March.", "detail": "The budget covers one."}]}]}"#;
    const RELEASE: &str = r#"{"topics": [{"title": "Release", "bullets": [
        {"text": "It moves to May.", "detail": "Testing is late.", "current": true}]}]}"#;

    #[test]
    fn a_return_to_an_earlier_topic_changes_it_in_its_place() {
        let before = outline(&[HIRING, RELEASE]);
        assert_eq!(before.current, Some(4));
        let after = before
            .merge(
                r#"{"topics": [{"id": 1, "bullets": [
                    {"id": 2, "text": "Three engineers by March.", "current": true},
                    {"text": "Dana asks finance."}]}]}"#,
            )
            .unwrap();
        let titles: Vec<_> = after.topics.iter().map(|t| t.title.as_str()).collect();
        assert_eq!(titles, ["Hiring", "Release"]);
        assert_eq!(after.topics[0].bullets[0].text, "Three engineers by March.");
        assert_eq!(after.topics[0].bullets[0].detail, "The budget covers one.");
        assert_eq!(after.topics[0].bullets[1].text, "Dana asks finance.");
        assert_eq!(after.topics[1], before.topics[1]);
        assert_eq!(after.current, Some(2));
    }

    #[test]
    fn detail_that_the_model_did_not_see_gets_an_addition() {
        let mut outline = outline(&[HIRING]);
        let change =
            r#"{"topics": [{"id": 1, "bullets": [{"id": 2, "detail": "Finance agrees."}]}]}"#;
        assert_eq!(
            outline.merge(change).unwrap().topics[0].bullets[0].detail,
            "Finance agrees."
        );
        for _ in 0..RECENT {
            outline = outline.merge(RELEASE).unwrap();
        }
        let request = outline.for_request();
        assert!(!request.contains("The budget covers one."));
        assert!(request.contains("detail_hidden"));
        assert_eq!(
            outline.merge(change).unwrap().topics[0].bullets[0].detail,
            "The budget covers one.\n\nFinance agrees."
        );
    }

    #[test]
    fn a_new_item_can_have_an_id_that_the_model_made_up() {
        let after = outline(&[HIRING])
            .merge(
                r#"{"topics": [
                    {"id": 1, "bullets": [{"id": 2.5, "text": "Dana asks finance."}]},
                    {"id": "new", "title": "Release", "bullets": [
                        {"id": 12, "text": "It moves to May.", "current": true}]}]} Done."#,
            )
            .unwrap();
        assert_eq!(after.topics[0].bullets[1].text, "Dana asks finance.");
        assert_eq!(after.topics[1].title, "Release");
        assert_eq!(after.current, Some(after.topics[1].bullets[0].id));
        assert_eq!(after.current, Some(5));
    }

    #[test]
    fn a_topic_with_a_title_that_exists_is_not_made_again() {
        let after = outline(&[HIRING, RELEASE])
            .merge(
                r#"{"topics": [{"title": "hiring", "bullets": [{"text": "Dana asks finance."}]}]}"#,
            )
            .unwrap();
        assert_eq!(after.topics.len(), 2);
        assert_eq!(after.topics[0].bullets[1].text, "Dana asks finance.");
    }

    #[test]
    fn a_request_marks_a_topic_that_has_many_bullets() {
        let mut outline = outline(&[HIRING]);
        assert!(!outline.for_request().contains("full"));
        for i in 1..FULL_TOPIC {
            let more =
                format!(r#"{{"topics": [{{"id": 1, "bullets": [{{"text": "Point {i}."}}]}}]}}"#);
            outline = outline.merge(&more).unwrap();
        }
        assert!(outline.for_request().contains(r#""full":true"#));
    }

    #[test]
    fn bullets_of_a_topic_combine_and_keep_the_detail_that_the_model_did_not_see() {
        let before = outline(&[
            HIRING,
            r#"{"topics": [{"id": 1, "bullets": [
                {"text": "Two hires.", "detail": "Dana said so.", "current": true}]}]}"#,
        ]);
        let after = before
            .merge(r#"{"topics": [{"id": 1, "bullets": [{"id": 2, "text": "Two hires by March.", "combine": [3]}]}]}"#)
            .unwrap();
        let bullets = &after.topics[0].bullets;
        assert_eq!(bullets.len(), 1);
        assert_eq!(bullets[0].text, "Two hires by March.");
        assert_eq!(bullets[0].detail, "The budget covers one.\n\nDana said so.");
        assert_eq!(bullets[0].combined, [3]);
        assert_eq!(after.current, Some(2));

        // A new detail stands for both details that the model saw.
        let after = before
            .merge(r#"{"topics": [{"id": 1, "bullets": [{"id": 2, "detail": "Both.", "combine": [3]}]}]}"#)
            .unwrap();
        assert_eq!(after.topics[0].bullets[0].detail, "Both.");

        // A bullet of another topic is not in reach.
        let two = outline(&[HIRING, RELEASE]);
        let after = two
            .merge(r#"{"topics": [{"id": 1, "bullets": [{"id": 2, "combine": [4]}]}]}"#)
            .unwrap();
        assert_eq!(after.topics, two.topics);
    }

    #[test]
    fn a_reply_that_does_not_fit_the_outline_is_refused() {
        let outline = outline(&[HIRING]);
        assert!(matches!(
            outline.merge("I can't do that."),
            Err(ReplyError::Shape(_))
        ));
        assert!(matches!(
            outline.merge(r#"{"items": []}"#),
            Err(ReplyError::Shape(_))
        ));
        assert_eq!(
            outline.merge(r#"{"topics": [{"id": 9, "bullets": []}]}"#),
            Err(ReplyError::UnknownItem("topic"))
        );
        assert_eq!(
            outline.merge(r#"{"topics": [{"id": 1, "bullets": [{"id": 9, "detail": "x"}]}]}"#),
            Err(ReplyError::UnknownItem("bullet"))
        );
        assert_eq!(
            outline.merge("```json\n{\"topics\": []}\n```").unwrap(),
            outline
        );
    }

    #[test]
    fn markdown_reads_back_with_its_markup_characters() {
        let outline = outline(&[
            r##"{"topics": [{"title": "# 1 *plan*", "bullets": [
                {"text": "- a_b [x](y) <b> C:\\dir", "detail": "1. First.\n\n## Second."},
                {"text": "No detail"}]}]}"##,
            RELEASE,
        ]);
        let read = Outline::parse(&outline.render());
        assert_eq!(read.topics, outline.topics);
        assert_eq!(read.render(), outline.render());
    }

    #[test]
    fn a_wrapped_line_stays_with_its_bullet() {
        let outline = Outline::parse("## Plan\n\n- One\n  two\n\n  Detail\n  more\n- Three\n");
        let bullets = &outline.topics[0].bullets;
        assert_eq!(bullets[0].text, "One two");
        assert_eq!(bullets[0].detail, "Detail more");
        assert_eq!(bullets[1].text, "Three");
    }

    #[test]
    fn a_long_backlog_stops_at_a_word() {
        assert_eq!(step_end("one two three", 100), 13);
        assert_eq!(&"one two three"[..step_end("one two three", 9)], "one two ");
        assert_eq!(step_end("ééé", 3), 2);
    }

    #[test]
    fn the_file_is_written_and_read_in_the_home_folder() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(read(dir.path()).unwrap(), None);
        write(dir.path(), &Outline::default()).unwrap();
        assert!(!dir.path().join(OUTLINE_FILE).exists());
        let outline = outline(&[HIRING, RELEASE]);
        write(dir.path(), &outline).unwrap();
        assert_eq!(read(dir.path()).unwrap().unwrap().topics, outline.topics);
    }
}
