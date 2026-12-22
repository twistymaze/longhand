//! The live outline of a note that records: topics, bullets and detail that
//! the summary model updates while people talk.
//!
//! Each update gets the whole outline, the speech of the last minutes as
//! context, and the new speech. Its reply lists only the items that it adds
//! or changes, and [`Outline::merge`] applies them by id (KTD2 of the live
//! outline plan). An item that the reply does not name cannot change, and
//! topics keep the order in which the discussion reached them. A tidy-up
//! ([`Updater::tidy`]) now and then gives the whole outline back with better
//! topics, because one update cannot see how large a subject becomes.
//!
//! The outline is saved as [`OUTLINE_FILE`] in the home folder. The file is
//! Markdown that a person can read, and [`Outline::parse`] reads it back.

use std::path::Path;

use library::scan::{Read, read_outline_source};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::json;
use session_save::home_write;
use summarize::client::{Completion, Label, Message, RequestKind};
use summarize::prompts::{self, Prompt, UserText};
use summarize::tokens::{self, ReplyKind};
use summarize::{Client, Provider, SummarizeError, context};

use crate::SummaryEndpoint;
use crate::summarize::{client_endpoint, context_size, with_routing};

pub const OUTLINE_FILE: &str = "outline.md";

/// About 15 minutes of talk: a longer backlog runs in steps (KTD5).
const STEP_BYTES: usize = 12_000;

/// The most earlier speech that goes with an update as context: about 15
/// minutes of talk.
pub const CONTEXT_BYTES: usize = 12_000;

/// With less room than this for a step, the context of the model is too
/// small for the outline.
const MIN_STEP_BYTES: usize = 400;

/// The tokens that a request keeps free for the reply.
const REPLY_ROOM: u32 = 4_096;

/// The tries of one update. A model sometimes writes a reply that does not
/// parse, and a new try usually does.
const TRIES: usize = 2;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Outline {
    pub topics: Vec<Topic>,
    /// The bullet that the newest speech is about (R6).
    pub current: Option<u32>,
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
}

impl Bullet {
    pub fn paragraphs(&self) -> impl Iterator<Item = &str> {
        self.detail.split("\n\n").filter(|p| !p.is_empty())
    }
}

/// Why a reply was not applied. The outline does not change.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ReplyError {
    #[error("the reply is not an outline update: {0}")]
    Shape(String),
    #[error("the reply gives an outline with no topics")]
    Empty,
    #[error("the tidy-up left out most of the outline")]
    TooShort,
}

#[derive(Deserialize)]
struct Reply {
    topics: Vec<Change>,
}

/// The id of an item that exists. Models also number the items that they add,
/// some with a word or a fraction, so an id that is not in the outline is a
/// new item when it has text.
fn known_id<'de, D: Deserializer<'de>>(id: D) -> Result<Option<u32>, D::Error> {
    let id = serde_json::Value::deserialize(id)?;
    Ok(id.as_u64().and_then(|id| u32::try_from(id).ok()))
}

/// One item of a reply: a topic, or a bullet that the model wrote in the
/// place of a topic.
#[derive(Deserialize)]
struct Change {
    #[serde(default, deserialize_with = "known_id")]
    id: Option<u32>,
    title: Option<String>,
    text: Option<String>,
    detail: Option<String>,
    current: Option<bool>,
    #[serde(default)]
    bullets: Vec<Change>,
}

impl Change {
    /// An id that the outline did not have before the reply is made up. It
    /// must not match an item that the same reply added.
    fn forget_ids_after(&mut self, last: u32) {
        self.id = self.id.filter(|id| *id <= last);
        for bullet in &mut self.bullets {
            bullet.forget_ids_after(last);
        }
    }
}

/// `text` on one line, with single spaces. `None` when it has no text.
fn one_line(text: Option<&str>) -> Option<String> {
    let line = text?.split_whitespace().collect::<Vec<_>>().join(" ");
    (!line.is_empty()).then_some(line)
}

/// `text` as paragraphs of one line each.
fn paragraphs(text: &str) -> String {
    text.lines()
        .filter_map(|line| one_line(Some(line)))
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// The first JSON object in `reply`. Text or a code fence around it does not
/// matter.
fn reply_of(reply: &str) -> Result<Reply, ReplyError> {
    let start = reply
        .find('{')
        .ok_or_else(|| ReplyError::Shape("it has no JSON object".into()))?;
    serde_json::Deserializer::from_str(&reply[start..])
        .into_iter()
        .next()
        .ok_or_else(|| ReplyError::Shape("it has no JSON object".into()))?
        .map_err(|e: serde_json::Error| {
            // The text of the error can quote the reply, and this goes to
            // the log.
            ReplyError::Shape(format!(
                "{:?} error at line {} column {}",
                e.classify(),
                e.line(),
                e.column()
            ))
        })
}

impl Outline {
    pub fn is_empty(&self) -> bool {
        self.topics.is_empty()
    }

    fn words(&self) -> usize {
        let text = self.topics.iter().flat_map(|t| &t.bullets);
        text.map(|b| b.text.split_whitespace().count() + b.detail.split_whitespace().count())
            .sum()
    }

    fn new_id(&mut self) -> u32 {
        self.last_id += 1;
        self.last_id
    }

    /// The outline as the model reads it.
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
                        if !bullet.detail.is_empty() {
                            item["detail"] = json!(bullet.detail);
                        }
                        if self.current == Some(bullet.id) {
                            item["current"] = json!(true);
                        }
                        item
                    })
                    .collect();
                json!({"id": topic.id, "title": topic.title, "bullets": bullets})
            })
            .collect();
        json!({ "topics": topics }).to_string()
    }

    /// The topic and the index of the bullet `id`.
    fn bullet_at(&self, id: u32) -> Option<(usize, usize)> {
        self.topics.iter().enumerate().find_map(|(t, topic)| {
            let b = topic.bullets.iter().position(|b| b.id == id)?;
            Some((t, b))
        })
    }

    /// The outline after the changes in `reply`. A model makes small
    /// mistakes in the shape: a bullet in the place of a topic, a bullet
    /// under another topic, an id that it made up. The merge takes the
    /// meaning that it can. Retry when no proposed edit fits the outline.
    pub fn merge(&self, reply: &str) -> Result<Self, ReplyError> {
        let mut next = self.clone();
        let changes = reply_of(reply)?.topics;
        let mut accepted = changes.is_empty();
        for mut change in changes {
            change.forget_ids_after(self.last_id);
            accepted |= next.apply_topic(change);
        }
        if !accepted {
            return Err(ReplyError::Shape("no change fits the outline".into()));
        }
        Ok(next)
    }

    fn apply_topic(&mut self, mut change: Change) -> bool {
        let mut accepted = false;
        let title = one_line(change.title.as_deref());
        let known = change
            .id
            .and_then(|id| self.topics.iter().position(|t| t.id == id));
        if known.is_none() && title.is_none() {
            let topic = change
                .id
                .and_then(|id| self.bullet_at(id))
                .map(|(t, _)| t)
                .or_else(|| {
                    self.current
                        .and_then(|id| self.bullet_at(id))
                        .map(|(t, _)| t)
                })
                .or_else(|| self.topics.len().checked_sub(1));
            if let Some(topic) = topic {
                if change.text.is_some() || change.detail.is_some() || change.current.is_some() {
                    accepted |= self.apply_bullet(
                        topic,
                        Change {
                            bullets: Vec::new(),
                            ..change
                        },
                    );
                } else {
                    for bullet in change.bullets {
                        accepted |= self.apply_bullet(topic, bullet);
                    }
                }
            }
            return accepted;
        }
        let known = known.or_else(|| {
            let title = title.as_ref()?.to_lowercase();
            self.topics
                .iter()
                .position(|t| t.title.to_lowercase() == title)
        });
        let at = match known {
            Some(at) => {
                if let Some(title) = title {
                    self.topics[at].title = title;
                    accepted = true;
                }
                at
            }
            None => {
                // A model can number the bullets of its new topic from 1.
                for bullet in change.bullets.iter_mut().filter(|b| b.text.is_some()) {
                    bullet.id = None;
                }
                let id = self.new_id();
                self.topics.push(Topic {
                    id,
                    title: title.unwrap_or_default(),
                    bullets: Vec::new(),
                });
                self.topics.len() - 1
            }
        };
        for bullet in change.bullets {
            accepted |= self.apply_bullet(at, bullet);
        }
        if self.topics[at].bullets.is_empty() && known.is_none() {
            self.topics.remove(at);
        }
        accepted
    }

    fn apply_bullet(&mut self, topic: usize, change: Change) -> bool {
        let text = one_line(change.text.as_deref());
        let detail = change.detail.as_deref().map(paragraphs);
        let same_text = || {
            let bullets = &self.topics[topic].bullets;
            let b = bullets
                .iter()
                .position(|b| Some(&b.text) == text.as_ref())?;
            Some((topic, b))
        };
        let known = change.id.and_then(|id| self.bullet_at(id));
        let id = match known.or_else(same_text) {
            Some((t, b)) => {
                let bullet = &mut self.topics[t].bullets[b];
                if let Some(text) = text {
                    bullet.text = text;
                }
                if let Some(detail) = detail {
                    bullet.detail = detail;
                }
                bullet.id
            }
            None => {
                let Some(text) = text else {
                    return false;
                };
                let id = self.new_id();
                self.topics[topic].bullets.push(Bullet {
                    id,
                    text,
                    detail: detail.unwrap_or_default(),
                });
                id
            }
        };
        if change.current == Some(true) {
            self.current = Some(id);
        }
        true
    }

    /// The whole outline in `reply`, from a tidy-up. A bullet with the same
    /// text keeps its id, and each other item gets a new one. The current
    /// bullet is the one with the mark, else the bullet with the text of the
    /// current bullet before.
    pub fn replace(&self, reply: &str) -> Result<Self, ReplyError> {
        let before = self
            .current
            .and_then(|id| self.bullet_at(id))
            .map(|(t, b)| self.topics[t].bullets[b].text.clone());
        let mut old: Vec<_> = self.topics.iter().flat_map(|t| &t.bullets).collect();
        let mut next = Self {
            last_id: self.last_id,
            ..Self::default()
        };
        let mut marked = None;
        for change in reply_of(reply)?.topics {
            let Some(title) = one_line(change.title.as_deref()) else {
                continue;
            };
            let id = next.new_id();
            let mut topic = Topic {
                id,
                title,
                bullets: Vec::new(),
            };
            for bullet in change.bullets {
                let Some(text) = one_line(bullet.text.as_deref()) else {
                    continue;
                };
                if topic.bullets.iter().any(|b| b.text == text) {
                    continue;
                }
                let id = match old.iter().position(|b| b.text == text) {
                    Some(at) => old.swap_remove(at).id,
                    None => next.new_id(),
                };
                if bullet.current == Some(true) {
                    marked = Some(id);
                }
                if before.as_ref() == Some(&text) {
                    next.current = Some(id);
                }
                let detail = bullet.detail.as_deref().map(paragraphs).unwrap_or_default();
                topic.bullets.push(Bullet { id, text, detail });
            }
            if !topic.bullets.is_empty() {
                next.topics.push(topic);
            }
        }
        if next.topics.is_empty() {
            return Err(ReplyError::Empty);
        }
        // A tidy-up keeps the facts. On real recordings, it kept a third of
        // the words or more. A model that gives only part of the outline
        // would delete the rest, and no update can bring it back.
        if next.words() * 4 < self.words() {
            return Err(ReplyError::TooShort);
        }
        next.current = marked.or(next.current);
        Ok(next)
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
                for paragraph in bullet.paragraphs() {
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

/// The `outline.md` file of a note: the outline, and the facts that a
/// Resume on any computer needs (KTD7 of the live outline plan).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OutlineFile {
    pub outline: Outline,
    /// The note time, in milliseconds, up to which the outline has the speech.
    pub covers_ms: u64,
    /// The outline was on at the last Stop.
    pub on: bool,
    /// The user used the outline control on the note, so the switch of the
    /// note type does not apply any more.
    pub user_set: bool,
    /// The last update after Stop did not succeed: the end of the recording
    /// is not in the outline.
    pub end_missing: bool,
    /// Text before the first topic, which a person wrote. It stays.
    pub preamble: String,
}

impl OutlineFile {
    pub fn render(&self) -> String {
        let mut out = format!(
            "---\ncovers_ms: {}\non: {}\nuser_set: {}\nend_missing: {}\n---\n\n",
            self.covers_ms, self.on, self.user_set, self.end_missing
        );
        if !self.preamble.trim().is_empty() {
            out.push_str(self.preamble.trim_end());
            out.push_str("\n\n");
        }
        out.push_str(&self.outline.render());
        out
    }

    /// Read [`Self::render`] back. A file with no front matter, or with
    /// values that do not parse, has the defaults for them.
    pub fn parse(text: &str) -> Self {
        let mut file = Self::default();
        let mut body = text.strip_prefix('\u{feff}').unwrap_or(text);
        if let Some(rest) = body
            .strip_prefix("---\n")
            .or_else(|| body.strip_prefix("---\r\n"))
            && let Some(end) = rest.find("\n---")
        {
            for line in rest[..end].lines() {
                let Some((key, value)) = line.split_once(':') else {
                    continue;
                };
                let value = value.trim();
                match key.trim() {
                    "covers_ms" => file.covers_ms = value.parse().unwrap_or(0),
                    "on" => file.on = value == "true",
                    "user_set" => file.user_set = value == "true",
                    "end_missing" => file.end_missing = value == "true",
                    _ => {}
                }
            }
            body = rest[end + 4..].trim_start_matches(['\r', '\n']);
        }
        let first = body
            .lines()
            .position(|line| line.starts_with("## "))
            .unwrap_or(body.lines().count());
        file.preamble = body
            .lines()
            .take(first)
            .collect::<Vec<_>>()
            .join("\n")
            .trim()
            .to_string();
        file.outline = Outline::parse(&body.lines().skip(first).collect::<Vec<_>>().join("\n"));
        file
    }
}

/// The `outline.md` of the note in the folder `home`, or `None` when the note
/// has none.
pub fn read(home: &Path) -> Result<Option<OutlineFile>, String> {
    Ok(read_with_fingerprint(home)?.map(|(file, _)| file))
}

/// [`read`], with the fingerprint of the bytes that it read.
pub fn read_with_fingerprint(home: &Path) -> Result<Option<(OutlineFile, String)>, String> {
    match read_outline_source(home, OUTLINE_FILE) {
        Read::Bytes(bytes) => Ok(Some((
            OutlineFile::parse(&String::from_utf8_lossy(&bytes)),
            session_core::folder::fingerprint(&bytes),
        ))),
        Read::Missing => Ok(None),
        Read::Failed(why) => Err(why.to_string()),
    }
}

/// The fingerprint of the `outline.md` in `home`, or `None` when it has
/// none. A write compares it with the fingerprint of its own last write, so
/// that it does not replace a file that another computer wrote.
pub fn fingerprint(home: &Path) -> Result<Option<String>, String> {
    match read_outline_source(home, OUTLINE_FILE) {
        Read::Bytes(bytes) => Ok(Some(session_core::folder::fingerprint(&bytes))),
        Read::Missing => Ok(None),
        Read::Failed(why) => Err(why.to_string()),
    }
}

/// Write `file` into the folder `home`, and return the fingerprint of what
/// it wrote.
pub fn write(home: &Path, file: &OutlineFile, expected: Option<&str>) -> std::io::Result<String> {
    let text = file.render();
    home_write::write_checked(home, OUTLINE_FILE, text.as_bytes(), || {
        if fingerprint(home).map_err(std::io::Error::other)?.as_deref() != expected {
            return Err(std::io::Error::other(
                "the outline changed during the write",
            ));
        }
        Ok(())
    })?;
    Ok(session_core::folder::fingerprint(text.as_bytes()))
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
    /// How long the note has recorded, so the model knows the scale of a
    /// topic.
    pub minutes: u32,
}

/// One successful update or tidy-up.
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

    /// The bytes of text that fit beside `fixed` messages.
    fn room(&self, fixed: &[Message]) -> usize {
        let fixed = tokens::with_margin(prompts::cost(fixed));
        let reply = REPLY_ROOM.min(self.limit / 4) as usize;
        let room = (self.limit as usize).saturating_sub(fixed + reply);
        (room as f64 * tokens::BYTES_PER_TOKEN / (1.0 + tokens::MARGIN)) as usize
    }

    /// Send `messages` and apply the reply with `apply`. A reply that does
    /// not parse gets one new try.
    async fn send(
        &self,
        note_id: &str,
        messages: &[Message],
        apply: impl Fn(&str) -> Result<Outline, ReplyError>,
    ) -> Result<(Outline, Completion), UpdateError> {
        let cost = tokens::with_margin(prompts::cost(messages));
        let allowance =
            tokens::reply_allowance(self.limit, cost, self.output_max, self.reply_kind).first;
        // One context size for all updates, so Ollama does not load the
        // model again.
        let num_ctx = self
            .ollama
            .then(|| context_size(self.limit as usize, self.limit));
        let label = Label::note(note_id, RequestKind::Outline);
        let mut tries = 0;
        loop {
            tries += 1;
            let completion = self
                .client
                .complete(&label, messages, allowance, num_ctx)
                .await?;
            match apply(&completion.text) {
                Ok(outline) => return Ok((outline, completion)),
                Err(e) if tries < TRIES => {
                    log::info!("the outline reply of {note_id} was not used ({e}); trying again");
                }
                Err(e) => return Err(e.into()),
            }
        }
    }

    /// Update `outline` with the first step of `speech`. `earlier` is the
    /// speech before it, as context.
    pub async fn update(
        &self,
        outline: &Outline,
        earlier: &str,
        speech: &str,
        request: Request<'_>,
    ) -> Result<Updated, UpdateError> {
        let known = outline.for_request();
        let messages = |earlier: &str, speech: &str| {
            prompts::outline_update(
                &known,
                earlier,
                speech,
                request.minutes,
                &request.prompt.text,
                request.user,
            )
        };
        let room = self.room(&messages("", ""));
        if room < MIN_STEP_BYTES {
            return Err(UpdateError::TooSmall);
        }
        let used = step_end(speech, room.min(STEP_BYTES));
        let earlier = tail(earlier, (room - used).min(CONTEXT_BYTES));
        let messages = messages(earlier, &speech[..used]);
        let (outline, completion) = self
            .send(request.note_id, &messages, |reply| outline.merge(reply))
            .await?;
        Ok(Updated {
            outline,
            used,
            completion,
        })
    }

    /// The whole outline again, with topics of the right size.
    pub async fn tidy(
        &self,
        outline: &Outline,
        request: Request<'_>,
    ) -> Result<Updated, UpdateError> {
        let messages = prompts::outline_tidy(
            &outline.for_request(),
            request.minutes,
            &request.prompt.text,
            request.user,
        );
        if self.room(&messages) == 0 {
            return Err(UpdateError::TooSmall);
        }
        let (outline, completion) = self
            .send(request.note_id, &messages, |reply| outline.replace(reply))
            .await?;
        Ok(Updated {
            outline,
            used: 0,
            completion,
        })
    }
}

/// The last `max` bytes of `text` at most, from the start of a line or a
/// word when possible.
pub fn tail(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut start = text.len() - max;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    let rest = &text[start..];
    let cut = rest
        .find('\n')
        .filter(|at| *at < max / 2)
        .or_else(|| rest.find(' '))
        .map_or(0, |at| at + 1);
    &rest[cut..]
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
    fn a_tidy_up_that_leaves_out_most_of_the_outline_is_refused() {
        let reply = |n: usize| {
            let bullets: Vec<_> = (0..n)
                .map(|i| {
                    format!(r#"{{"text": "Point {i} of the plan.", "detail": "Why it matters."}}"#)
                })
                .collect();
            format!(
                r#"{{"topics": [{{"title": "Plan", "bullets": [{}]}}]}}"#,
                bullets.join(",")
            )
        };
        let before = Outline::default().merge(&reply(8)).unwrap();
        assert!(matches!(
            before.replace(&reply(1)),
            Err(ReplyError::TooShort)
        ));
        assert_eq!(
            before.replace(&reply(3)).unwrap().topics[0].bullets.len(),
            3
        );
    }

    #[test]
    fn made_up_ids_never_overwrite_a_bullet() {
        let texts = |o: &Outline| -> Vec<String> {
            o.topics
                .iter()
                .flat_map(|t| &t.bullets)
                .map(|b| b.text.clone())
                .collect()
        };
        let first = Outline::default()
            .merge(r#"{"topics": [{"id": 1, "title": "Office", "bullets": [{"id": 2, "text": "Lease ends in June."}, {"id": 3, "text": "Two rooms are free."}]}]}"#)
            .unwrap();
        assert_eq!(
            texts(&first),
            ["Lease ends in June.", "Two rooms are free."]
        );
        for ids in [[4, 5, 6], [1, 2, 3]] {
            let [t, a, b] = ids;
            let reply = format!(
                r#"{{"topics": [{{"title": "Hiring", "id": {}, "bullets": [{{"id": {a}, "text": "Two engineers."}}, {{"id": {b}, "text": "Start in March."}}]}}]}}"#,
                if t == 1 {
                    "null".to_string()
                } else {
                    t.to_string()
                }
            );
            assert_eq!(
                texts(&first.merge(&reply).unwrap()),
                [
                    "Lease ends in June.",
                    "Two rooms are free.",
                    "Two engineers.",
                    "Start in March."
                ]
            );
        }
    }

    #[test]
    fn a_reply_error_does_not_quote_the_reply() {
        let error = Outline::default()
            .merge(r#"{"topics": [{"title": "Office", "bullets": ["Secret lease"]}]}"#)
            .unwrap_err();
        assert!(!error.to_string().contains("Secret"));
    }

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
    fn a_correction_can_clear_the_old_detail() {
        let before = outline(&[HIRING]);
        let after = before.merge(r#"{"topics":[{"id":1,"bullets":[{"id":2,"text":"Hiring stopped.","detail":""}]}]}"#).unwrap();
        assert!(!before.topics[0].bullets[0].detail.is_empty());
        assert!(after.topics[0].bullets[0].detail.is_empty());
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
        // The same holds for a bullet with the text of a bullet in the topic.
        let again = after
            .merge(r#"{"topics": [{"id": 1, "bullets": [{"text": "Dana asks finance.", "detail": "By Friday."}]}]}"#)
            .unwrap();
        assert_eq!(again.topics[0].bullets.len(), 2);
        assert_eq!(again.topics[0].bullets[1].detail, "By Friday.");
    }

    #[test]
    fn an_unplaceable_reply_does_not_consume_speech() {
        let before = outline(&[HIRING]);
        assert!(
            before
                .merge(r#"{"topics":[{"id":1,"bullets":[{"id":77,"detail":"New fact."}]}]}"#)
                .is_err()
        );
        assert_eq!(before.merge(r#"{"topics":[]}"#).unwrap(), before);
    }

    #[test]
    fn a_reply_with_small_mistakes_in_its_shape_is_used() {
        let before = outline(&[HIRING, RELEASE]);
        // A bullet in the place of a topic, a bullet under another topic,
        // and a change of a bullet that does not exist.
        let after = before
            .merge(
                r#"{"topics": [
                    {"id": 2, "text": "Three engineers by March.", "current": true},
                    {"id": 3, "bullets": [{"id": 4, "detail": "Testing is very late."}]},
                    {"id": 1, "bullets": [{"id": 77, "detail": "No text."}]}]}"#,
            )
            .unwrap();
        assert_eq!(after.topics[0].bullets[0].text, "Three engineers by March.");
        assert_eq!(after.topics[0].bullets.len(), 1);
        assert_eq!(after.topics[1].bullets[0].detail, "Testing is very late.");
        assert_eq!(after.current, Some(2));
        // A new bullet with no topic goes to the topic of the current bullet.
        let after = after
            .merge(r#"{"topics": [{"text": "Dana asks finance."}]}"#)
            .unwrap();
        assert_eq!(after.topics[0].bullets[1].text, "Dana asks finance.");
        assert!(matches!(
            before.merge("I can't do that."),
            Err(ReplyError::Shape(_))
        ));
        assert_eq!(
            before.merge("```json\n{\"topics\": []}\n```").unwrap(),
            before
        );
    }

    #[test]
    fn a_tidy_up_replaces_the_outline_and_keeps_the_current_bullet() {
        let before = outline(&[HIRING, RELEASE]);
        let after = before
            .replace(
                r#"{"topics": [{"title": "Plans", "bullets": [
                    {"text": "Two engineers by March.", "detail": "The budget covers one."},
                    {"text": "It moves to May."}]}, {"title": "Empty", "bullets": []}]}"#,
            )
            .unwrap();
        assert_eq!(after.topics.len(), 1);
        assert_eq!(after.topics[0].bullets.len(), 2);
        assert_eq!(after.current, Some(after.topics[0].bullets[1].id));
        // The same text keeps its id, and the new topic has an id of its own.
        assert_eq!(
            after.topics[0].bullets[0].id,
            before.topics[0].bullets[0].id
        );
        assert!(after.topics[0].id > before.last_id);
        assert_eq!(before.replace(r#"{"topics": []}"#), Err(ReplyError::Empty));
    }

    #[test]
    fn the_context_is_the_end_of_the_earlier_speech() {
        assert_eq!(tail("one two three", 100), "one two three");
        assert_eq!(tail("one two three", 9), "three");
        assert_eq!(tail("first line\nsecond line", 15), "second line");
        assert_eq!(tail("ééé", 3), "é");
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
    #[cfg(unix)]
    fn linked_outline_files_are_not_provider_input() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("note");
        std::fs::create_dir(&home).unwrap();
        let other = dir.path().join("other.md");
        std::os::unix::fs::symlink(&other, home.join(OUTLINE_FILE)).unwrap();
        assert!(read(&home).is_err());
        std::fs::write(other, "## Other\n- Unrelated").unwrap();
        assert!(read_with_fingerprint(&home).is_err());
        assert!(fingerprint(&home).is_err());
    }

    #[test]
    fn the_file_is_written_and_read_in_the_home_folder() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(read(dir.path()).unwrap(), None);
        assert_eq!(fingerprint(dir.path()).unwrap(), None);
        let file = OutlineFile {
            outline: outline(&[HIRING, RELEASE]),
            covers_ms: 2_712_000,
            on: true,
            user_set: true,
            end_missing: true,
            preamble: String::new(),
        };
        let written = write(dir.path(), &file, None).unwrap();
        assert!(write(dir.path(), &OutlineFile::default(), None).is_err());
        assert_eq!(fingerprint(dir.path()).unwrap(), Some(written));
        let read = read(dir.path()).unwrap().unwrap();
        assert_eq!(read.outline.topics, file.outline.topics);
        assert_eq!(
            (read.covers_ms, read.on, read.user_set, read.end_missing),
            (2_712_000, true, true, true)
        );
    }

    #[test]
    fn a_file_that_a_person_changed_keeps_its_text() {
        let file = OutlineFile::parse("My own line.\n\n## Plan\n\n- One\n");
        assert_eq!(file.preamble, "My own line.");
        assert_eq!((file.covers_ms, file.on), (0, false));
        assert_eq!(file.outline.topics[0].bullets[0].text, "One");
        assert!(file.render().contains("My own line.\n\n## Plan"));
    }
}
