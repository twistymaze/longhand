//! Summary requests to the one configured endpoint (R30, R30a). Rig sends
//! each summary request through [`Transport`] (KTD1, KTD2). This module
//! builds the request, sends it, and maps the reply and each error to a
//! [`Completion`] or a [`SummarizeError`] (KTD4).
//!
//! The client follows no redirects: a 3xx is a typed failure naming where
//! it pointed, so nothing the app does by itself sends the transcript or
//! the credential to a host the user did not enter. Every request runs
//! under connect, response, idle and total deadlines with a size cap. The
//! summary queue sends one request at a time, so an endpoint that accepts a
//! connection and never answers would otherwise stop the summary queue.
//! The audio stages of other notes do not wait for the summary queue.
//!
//! Each request writes one log line when it starts and one when it ends
//! (R13). The lines give the [`Label`] of the caller, the host, the model,
//! the duration and the HTTP status or the kind of error. They never give
//! the URL path, the credential, the prompt or the reply. A
//! [`SummarizeError`] made from a Rig result holds only text that Longhand
//! writes, never the text of a Rig or reqwest error.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use reqwest::Url;
use rig_core::ProviderError;
use rig_core::completion::{
    CompletionRequest, CompletionResponse, Effort, FinishReason, Message as RigMessage, Reasoning,
    ToolDefinition, Usage,
};
use rig_core::driver::Model;
use rig_core::http_client::HttpClientExt;
use rig_core::model::ModelList as RigModelList;
use rig_core::providers::anthropic::Anthropic;
use rig_core::providers::anthropic::wire::{AnthropicConfig, Messages};
use rig_core::providers::gemini::completion::GenerateContent;
use rig_core::providers::gemini::{Gemini, GeminiConfig};
use rig_core::providers::ollama::{Chat as OllamaChat, Ollama, OllamaConfig};
use rig_core::providers::openai::wire::{Auth, Chat, LLAMACPP, OPENAI, OPENROUTER};
use rig_core::providers::openai::{OpenAI, OpenAIConfig};
use rig_core::providers::openrouter::extension::{
    DataCollection, OpenRouterExt, OpenRouterOptions, ProviderPreferences,
};
use serde::Serialize;
use serde_json::{Map, Value, json};
use tokio::time::timeout;

use crate::context::catalog_output_max;
use crate::provider::{Provider, Route, ThinkingLevel};
use crate::transport::{LiveGuard, Recording, Transport, TransportError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    /// The provider, which selects the request route (KTD2).
    pub provider: Provider,
    /// The address of the provider. For an OpenAI-compatible provider, it
    /// is the base of the API, usually ending in `/v1`. An empty address
    /// selects [`Provider::default_address`].
    pub base_url: String,
    pub model: String,
    /// The credential stored for this endpoint's provider and host, if
    /// any. A local server may need none.
    pub credential: Option<String>,
}

impl Endpoint {
    /// The address that requests go to: `base_url`, or the default
    /// address of the provider when `base_url` is empty. `None` when both
    /// are empty.
    pub fn address(&self) -> Option<&str> {
        let typed = self.base_url.trim();
        if typed.is_empty() {
            self.provider.default_address()
        } else {
            Some(typed)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub connect: Duration,
    /// Until the response headers. A non-streamed completion sends them
    /// only once the reply is written, so this is the generation deadline.
    pub response: Duration,
    /// Between body chunks.
    pub idle: Duration,
    pub total: Duration,
    pub max_bytes: usize,
}

impl Limits {
    pub fn completion() -> Self {
        Self {
            connect: Duration::from_secs(10),
            // A slow model can take more than 10 minutes to write a summary
            // (R7). `total` adds time to read the reply.
            response: Duration::from_secs(30 * 60),
            idle: Duration::from_secs(60),
            total: Duration::from_secs(32 * 60),
            max_bytes: 8 << 20,
        }
    }

    pub fn probe() -> Self {
        Self {
            connect: Duration::from_secs(5),
            response: Duration::from_secs(10),
            idle: Duration::from_secs(10),
            total: Duration::from_secs(15),
            max_bytes: 4 << 20,
        }
    }
}

/// The kind of a request to the endpoint. The request log names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestKind {
    /// A request for the model's context limit.
    Probe,
    /// The title turn after a summary.
    Title,
    /// A provisional summary during recording.
    LiveSummary,
    /// The request for the list of models in Settings.
    Models,
    /// The one-token chat request that checks a server with no model list
    /// in Settings (KTD9).
    Check,
    /// One model call of a summary agent, with tool definitions.
    AgentTurn,
    /// The timeline of one transcript part.
    Timeline,
    /// A writer that writes the summary or the notes of a group of
    /// timeline parts, or the merge step that joins those notes.
    Writer,
    /// An auditor that checks a summary against one transcript part.
    Audit,
    /// The reviser that corrects a summary with the findings of the
    /// auditors.
    Revise,
    /// A judge of the summary lab that scores a summary.
    Judge,
}

impl RequestKind {
    fn name(self) -> &'static str {
        match self {
            Self::Probe => "probe",
            Self::Title => "title",
            Self::LiveSummary => "live summary",
            Self::Models => "models",
            Self::Check => "check",
            Self::AgentTurn => "agent turn",
            Self::Timeline => "timeline",
            Self::Writer => "writer",
            Self::Audit => "audit",
            Self::Revise => "revise",
            Self::Judge => "judge",
        }
    }
}

/// What the request log says about a request: the note, the kind of
/// request and the time that the request waited in the queue before it
/// was sent. The caller supplies the label.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Label {
    /// The note id. `None` for a request that is not for a note.
    pub note: Option<String>,
    pub kind: RequestKind,
    /// The time from when the caller put the job in the queue until the
    /// job started.
    pub queued: Duration,
}

impl Label {
    /// A request for the note `id` that did not wait in a queue.
    pub fn note(id: &str, kind: RequestKind) -> Self {
        Self {
            note: Some(id.to_string()),
            kind,
            queued: Duration::ZERO,
        }
    }

    /// A request that is not for a note.
    pub fn without_note(kind: RequestKind) -> Self {
        Self {
            note: None,
            kind,
            queued: Duration::ZERO,
        }
    }

    /// The same label, with `queued` as the time in the queue.
    pub fn queued(mut self, queued: Duration) -> Self {
        self.queued = queued;
        self
    }
}

/// The log text at the start of a request. It has no URL path, no
/// credential, no prompt and no reply text.
fn start_line(label: &Label, host: &str, model: &str) -> String {
    format!("request start: {}", describe(label, host, model))
}

/// The log text at the end of a request. `result` is the HTTP status or
/// the kind of error, from [`result_text`].
fn end_line(label: &Label, host: &str, model: &str, elapsed: Duration, result: &str) -> String {
    format!(
        "request end: {}, {} ms, {result}",
        describe(label, host, model),
        elapsed.as_millis()
    )
}

/// Logs a `cancelled` end line when it is dropped while it is armed. The
/// caller can drop a request before it ends (R13: each start line has an
/// end line). [`Client::send`] disarms it after it logs the usual end line.
struct EndGuard<'a> {
    label: &'a Label,
    host: &'a str,
    model: &'a str,
    started: Instant,
    armed: bool,
}

impl<'a> EndGuard<'a> {
    fn new(label: &'a Label, host: &'a str, model: &'a str) -> Self {
        Self {
            label,
            host,
            model,
            started: Instant::now(),
            armed: true,
        }
    }

    fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }

    fn disarm(&mut self) {
        self.armed = false;
    }

    /// The end line for a dropped request, or `None` after [`Self::disarm`].
    fn cancelled_text(&self) -> Option<String> {
        self.armed.then(|| {
            end_line(
                self.label,
                self.host,
                self.model,
                self.elapsed(),
                "cancelled",
            )
        })
    }
}

impl Drop for EndGuard<'_> {
    fn drop(&mut self) {
        if let Some(text) = self.cancelled_text() {
            log::info!("{text}");
        }
    }
}

fn describe(label: &Label, host: &str, model: &str) -> String {
    format!(
        "note {}, {}, host {host}, model {model}, {} ms in the queue",
        label.note.as_deref().unwrap_or("none"),
        label.kind.name(),
        label.queued.as_millis()
    )
}

/// The HTTP status of an answer, or the kind of error. The text of an
/// error is not used, because it can contain the endpoint's reply.
fn result_text(result: &Result<(reqwest::StatusCode, Vec<u8>), SummarizeError>) -> String {
    match result {
        Ok((status, _)) => format!("HTTP {}", status.as_u16()),
        Err(e) => error_text(e),
    }
}

/// The result of a summary request for the end line. Rig gives a success
/// reply only for a 2xx status.
fn completion_text<T>(result: &Result<T, SummarizeError>) -> String {
    match result {
        Ok(_) => "HTTP 2xx".into(),
        Err(e) => error_text(e),
    }
}

/// The kind of an error, for the end line.
pub fn error_text(error: &SummarizeError) -> String {
    match error {
        SummarizeError::Redirect { status, .. } => format!("redirect, HTTP {status}"),
        SummarizeError::Unauthorized(status) => format!("unauthorized, HTTP {status}"),
        SummarizeError::Http { status, .. } => format!("HTTP {status}"),
        SummarizeError::Deadline(what) => format!("no {what} within the deadline"),
        SummarizeError::TooLarge(_) => "reply too large".into(),
        SummarizeError::Transport(_) => "connection error".into(),
        SummarizeError::ReasoningRefused { sent: true } => {
            "reasoning option refused, HTTP 400".into()
        }
        SummarizeError::ReasoningRefused { sent: false } => {
            "reasoning option refused before the request".into()
        }
        _ => "error".into(),
    }
}

/// The `location` of a redirect that has no `Location` header.
pub(crate) const NO_LOCATION: &str = "an unnamed location";

#[derive(Debug, Clone, thiserror::Error)]
pub enum SummarizeError {
    #[error("the summarization endpoint is not a valid http(s) URL: {0}")]
    BadUrl(String),
    #[error(
        "the endpoint answered HTTP {status} redirecting to {location}; Longhand follows no redirects"
    )]
    Redirect { status: u16, location: String },
    #[error(
        "the endpoint refused the request as unauthorized (HTTP {0}); check the credential stored for this host"
    )]
    Unauthorized(u16),
    #[error("the prompt is longer than the model accepts")]
    ContextExceeded,
    /// The reply ran out of room (`finish_reason: length`): the prompt fit,
    /// the answer did not. A reasoning model can spend the reply budget
    /// thinking before it writes anything.
    #[error("the reply was cut off at its length limit")]
    ReplyCutOff,
    #[error("the endpoint answered HTTP {status}: {excerpt}")]
    Http { status: u16, excerpt: String },
    #[error("no {0} from the endpoint within its deadline")]
    Deadline(&'static str),
    #[error("the endpoint's reply exceeded {0} bytes")]
    TooLarge(usize),
    #[error("could not reach the endpoint: {0}")]
    Transport(String),
    #[error("the endpoint's reply is not a chat completion: {0}")]
    Malformed(String),
    /// The model or the provider does not accept the reasoning option of
    /// the Thinking level (KTD6). `sent` is false when Rig refused the
    /// option before it sent the request.
    #[error(
        "the model does not accept this Thinking level; choose another level in {}",
        THINKING_SETTING
    )]
    ReasoningRefused { sent: bool },
}

/// The place of the Thinking setting, for error text that tells the user to
/// change it. The Thinking row is in the Advanced group.
pub const THINKING_SETTING: &str = "Settings > AI Provider > Advanced > Thinking";

impl SummarizeError {
    /// The prompt is longer than the model accepts: the model's context is
    /// smaller than the budget. The run stops, and the user sets the limit.
    pub fn is_context_pressure(&self) -> bool {
        matches!(self, Self::ContextExceeded)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Message {
    pub role: &'static str,
    pub content: String,
}

/// The Thinking level of the requests of a client (R5), and whether the
/// user chose it (KTD7). The default is Model default, which sends no
/// reasoning option.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Thinking {
    pub level: ThinkingLevel,
    /// `false` when the level is the default of the provider kind. A
    /// refusal of such a level is dropped (R17).
    pub chosen: bool,
}

impl Default for Thinking {
    fn default() -> Self {
        Self {
            level: ThinkingLevel::ModelDefault,
            chosen: false,
        }
    }
}

/// The OpenRouter routing rules of a client's requests. The app sets none,
/// so its requests do not change. A dev tool sets them to keep note text
/// away from hosts that store request data.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OpenRouterRouting {
    /// Send only to hosts that store no request data.
    pub deny_data_collection: bool,
    /// Send only to hosts with zero data retention. This can leave a model
    /// with no host.
    pub zero_retention: bool,
}

/// One model call of a summary agent: the system text, the history, the
/// latest message and the tools that the model can call.
#[derive(Debug, Clone)]
pub struct AgentTurn {
    pub preamble: String,
    /// The messages before `prompt`, as Rig keeps them.
    pub history: Vec<RigMessage>,
    pub prompt: RigMessage,
    pub tools: Vec<ToolDefinition>,
    /// The reply allowance.
    pub max_tokens: u32,
    /// The context size for an Ollama request (KTD7).
    pub num_ctx: Option<u32>,
}

/// The reply to an [`AgentTurn`]: the whole Rig response, so that the
/// caller can build the next turn from it, with the host that served it
/// and its cost.
#[derive(Debug, Clone)]
pub struct AgentReply {
    pub response: CompletionResponse,
    /// The upstream host that OpenRouter chose. `None` on other providers.
    pub served_by: Option<String>,
    /// The cost in USD, when the provider reports it.
    pub cost: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Completion {
    pub text: String,
    pub finish_reason: Option<String>,
    /// The tokens that the provider reported for the request.
    pub usage: Usage,
    /// The cost in USD, when the provider reports it.
    pub cost: Option<f64>,
}

/// The waits before each new try of a request that could not reach the
/// endpoint: about 7 minutes in total. A Mac can wake from sleep for some
/// seconds with no network. The time of a wait does not advance while the
/// Mac sleeps, so a request that started in such a wake tries again after
/// the next full wake.
pub const RETRY_WAITS: [Duration; 10] = [
    Duration::from_secs(5),
    Duration::from_secs(10),
    Duration::from_secs(20),
    Duration::from_secs(30),
    Duration::from_secs(60),
    Duration::from_secs(60),
    Duration::from_secs(60),
    Duration::from_secs(60),
    Duration::from_secs(60),
    Duration::from_secs(60),
];

/// The Rig model that sends the summary requests of one endpoint, one kind
/// for each [`Route`].
enum Engine {
    Chat(Box<Model<Chat>>),
    Anthropic(Box<Model<Messages>>),
    Gemini(Box<Model<GenerateContent>>),
    Ollama(Box<Model<OllamaChat>>),
}

/// The Rig client of one provider at one address (KTD2). It sends each
/// request through the transport that it is made with.
enum RigClient {
    OpenAi(Box<OpenAI>),
    Anthropic(Box<Anthropic>),
    Gemini(Box<Gemini>),
    Ollama(Box<Ollama>),
}

impl RigClient {
    fn new(
        provider: Provider,
        address: &str,
        key: &str,
        transport: impl HttpClientExt + 'static,
    ) -> Self {
        let address = address.trim_end_matches('/');
        match provider {
            Provider::OpenAi | Provider::OpenRouter | Provider::LmStudio | Provider::Custom => {
                // Rig's llama.cpp dialect for LM Studio and Custom (KTD4):
                // `max_tokens` for every model id, and no key header when no
                // key is saved.
                let dialect = match provider {
                    Provider::OpenAi => &OPENAI,
                    Provider::OpenRouter => &OPENROUTER,
                    _ => &LLAMACPP,
                };
                let config = OpenAIConfig::with_key(dialect, key)
                    .with_base_url(address)
                    .with_auth(Auth::OptionalBearer);
                Self::OpenAi(Box::new(config.connect(transport)))
            }
            Provider::Anthropic => Self::Anthropic(Box::new(
                AnthropicConfig::new(key)
                    .with_base_url(address)
                    .connect(transport),
            )),
            Provider::Gemini => Self::Gemini(Box::new(
                GeminiConfig::new(key)
                    .with_base_url(address)
                    .connect(transport),
            )),
            Provider::Ollama => {
                let root = address.strip_suffix("/v1").unwrap_or(address);
                let mut config = OllamaConfig::new().with_base_url(root);
                if !key.is_empty() {
                    config = config.with_api_key(key);
                }
                Self::Ollama(Box::new(config.connect(transport)))
            }
        }
    }

    /// The models that the provider lists, every page read (KTD5).
    #[expect(
        clippy::result_large_err,
        reason = "Rig's own error type, passed on as Rig returns it"
    )]
    async fn list_models(&self) -> Result<RigModelList, ProviderError> {
        match self {
            Self::OpenAi(client) => client.list_models().await,
            Self::Anthropic(client) => client.list_models().await,
            Self::Gemini(client) => client.list_models().await,
            Self::Ollama(client) => client.list_models().await,
        }
    }
}

impl Engine {
    /// The model for `provider` at `address` (KTD2), sending through
    /// `transport`.
    fn new(
        provider: Provider,
        address: &str,
        model: &str,
        key: &str,
        transport: Transport,
    ) -> Self {
        match RigClient::new(provider, address, key, transport) {
            RigClient::OpenAi(client) => Self::Chat(Box::new(client.chat(model))),
            RigClient::Anthropic(client) => Self::Anthropic(Box::new(client.completion(model))),
            RigClient::Gemini(client) => Self::Gemini(Box::new(client.completion(model))),
            RigClient::Ollama(client) => Self::Ollama(Box::new(client.native_completion(model))),
        }
    }

    #[expect(
        clippy::result_large_err,
        reason = "Rig's own error type, passed on as Rig returns it"
    )]
    async fn call(&self, request: CompletionRequest) -> Result<CompletionResponse, ProviderError> {
        match self {
            Self::Chat(model) => model.call(request).await,
            Self::Anthropic(model) => model.call(request).await,
            Self::Gemini(model) => model.call(request).await,
            Self::Ollama(model) => model.call(request).await,
        }
    }
}

/// The result of a model list request through Rig.
pub(crate) struct Listing {
    pub(crate) models: Result<RigModelList, SummarizeError>,
    /// The body of the last success reply, when one came.
    pub(crate) body: Option<bytes::Bytes>,
}

pub struct Client {
    guard: Option<Arc<LiveGuard>>,
    live_summary: bool,
    title_tools: Vec<ToolDefinition>,
    cache_writer: bool,
    cache_transcript: bool,
    endpoint: Endpoint,
    base: Url,
    route: Route,
    /// The Rig model for summary requests, over a [`Transport`] with the
    /// completion limits.
    engine: Engine,
    /// The probe client, with the probe's shorter connect timeout.
    probe_http: reqwest::Client,
    completion: Limits,
    probe: Limits,
    /// The waits before each new try of a request that could not reach the
    /// endpoint. Empty: a request is sent once.
    retry_waits: Vec<Duration>,
    /// The Thinking level of the summary requests.
    thinking: Thinking,
    /// The OpenRouter routing rules. `None`: requests have no `provider`
    /// field.
    openrouter: Option<OpenRouterRouting>,
}

impl Client {
    pub fn new(endpoint: Endpoint) -> Result<Self, SummarizeError> {
        Self::with_limits(endpoint, Limits::completion(), Limits::probe())
    }

    pub fn with_limits(
        endpoint: Endpoint,
        completion: Limits,
        probe: Limits,
    ) -> Result<Self, SummarizeError> {
        Self::build(endpoint, completion, probe, None)
    }

    /// Check the worker's permission at each HTTP send for this update.
    pub fn new_live_summary(
        endpoint: Endpoint,
        guard: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> Result<Self, SummarizeError> {
        Self::build(
            endpoint,
            Limits::completion(),
            Limits::probe(),
            Some(Arc::new(LiveGuard::new(guard))),
        )
        .map(Self::for_live_summary)
    }

    fn build(
        endpoint: Endpoint,
        completion: Limits,
        probe: Limits,
        guard: Option<Arc<LiveGuard>>,
    ) -> Result<Self, SummarizeError> {
        let address = endpoint
            .address()
            .ok_or_else(|| SummarizeError::BadUrl(endpoint.base_url.clone()))?
            .to_string();
        let base =
            Url::parse(&address).map_err(|e| SummarizeError::BadUrl(format!("{address}: {e}")))?;
        if !matches!(base.scheme(), "http" | "https") || base.host_str().is_none() {
            return Err(SummarizeError::BadUrl(address));
        }
        let probe_http = http_client(probe.connect, Some(&base), guard.is_some())
            .map_err(|e| SummarizeError::Transport(without_url(e)))?;
        let transport =
            Transport::for_endpoint(completion, &base, guard.clone()).map_err(|e| match e {
                TransportError::Request(text) => SummarizeError::Transport(text),
                _ => SummarizeError::Transport("the HTTP client could not be made".into()),
            })?;
        let key = endpoint.credential.as_deref().unwrap_or_default();
        let engine = Engine::new(endpoint.provider, &address, &endpoint.model, key, transport);
        Ok(Self {
            route: endpoint.provider.route(),
            endpoint,
            base,
            engine,
            probe_http,
            guard,
            completion,
            probe,
            retry_waits: Vec::new(),
            live_summary: false,
            thinking: Thinking::default(),
            title_tools: vec![],
            cache_writer: false,
            cache_transcript: false,
            openrouter: None,
        })
    }

    pub fn with_prompt_cache(mut self, writer: bool, transcript: bool) -> Self {
        let model = &self.endpoint.model;
        let claude = match self.endpoint.provider {
            Provider::Anthropic => true,
            Provider::Custom => {
                model.starts_with("claude-") || model.starts_with("anthropic/claude-")
            }
            Provider::OpenRouter => model.starts_with("anthropic/claude-"),
            _ => false,
        };
        self.cache_writer = writer && claude;
        self.cache_transcript = transcript && claude;
        self
    }

    pub fn with_title_tools(mut self, tools: Vec<ToolDefinition>) -> Self {
        self.title_tools = tools;
        self
    }
    fn prefix(&self, kind: RequestKind) -> Option<crate::transport::Prefix> {
        use crate::transport::Prefix;
        match kind {
            // Native Anthropic invalidates message caches when tool choice changes to none.
            RequestKind::Title if self.endpoint.provider == Provider::Anthropic => None,
            RequestKind::Writer | RequestKind::Title if self.cache_writer => Some(Prefix::Writer),
            RequestKind::Timeline | RequestKind::Audit if self.cache_transcript => {
                Some(Prefix::Transcript)
            }
            _ => None,
        }
    }

    /// Send each summary request with the Thinking level `thinking` (R8).
    pub fn with_thinking(mut self, thinking: Thinking) -> Self {
        self.thinking = thinking;
        self
    }

    /// Try a request again after each of `waits` when the connection to the
    /// endpoint fails. A request that can have reached the endpoint is never
    /// sent again.
    pub fn with_retry_waits(mut self, waits: Vec<Duration>) -> Self {
        self.retry_waits = waits;
        self
    }

    /// Send each request with the OpenRouter routing rules `routing`. The
    /// rules apply only when the provider is OpenRouter.
    pub fn with_openrouter(mut self, routing: OpenRouterRouting) -> Self {
        self.openrouter = Some(routing);
        self
    }

    /// Keep learned output caps and automatic Thinking refusals separate
    /// from those of the final summary, even for the same model.
    pub fn for_live_summary(mut self) -> Self {
        self.live_summary = true;
        self
    }

    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    /// The Thinking level of the requests.
    pub fn thinking(&self) -> Thinking {
        self.thinking
    }

    /// The OpenRouter provider preferences of a request, or `None` when the
    /// request gets no `provider` field. An agent turn also requires a host
    /// that accepts every parameter, so that a host with no tool support is
    /// not chosen.
    fn preferences(&self, agent: bool) -> Option<ProviderPreferences> {
        if self.endpoint.provider != Provider::OpenRouter {
            return None;
        }
        let routing = self.openrouter?;
        let mut preferences = ProviderPreferences::new();
        if routing.deny_data_collection {
            preferences = preferences.data_collection(DataCollection::Deny);
        }
        if routing.zero_retention {
            preferences = preferences.zdr(true);
        }
        if agent {
            preferences = preferences.require_parameters(true);
        }
        Some(preferences)
    }

    /// Send one agent turn and return the whole reply. A reply with only
    /// tool calls is a success. A reply that the endpoint cut off is
    /// [`SummarizeError::ReplyCutOff`], and a prompt that filled the
    /// context is [`SummarizeError::ContextExceeded`].
    ///
    /// The request has the Thinking level of the client, with the rules of
    /// [`Self::complete`]: when the model or the provider refuses an
    /// automatic level, the client sends the turn again with no reasoning
    /// option, and later requests to the same model send none. The refusal
    /// of a level that the user chose is
    /// [`SummarizeError::ReasoningRefused`].
    pub async fn agent_turn(
        &self,
        label: &Label,
        turn: &AgentTurn,
    ) -> Result<AgentReply, SummarizeError> {
        let Thinking { level, chosen } = self.thinking;
        let key = ModelKey::of(self);
        let level = if !chosen && key.learned().reasoning_refused {
            ThinkingLevel::ModelDefault
        } else {
            level
        };
        match self.agent_turn_at(label, turn, &key, effort(level)).await {
            Err(SummarizeError::ReasoningRefused { .. }) if !chosen => {
                log::info!(
                    "{} refused the automatic Thinking level for model {}; sending the agent turn again with no reasoning option",
                    self.host(),
                    self.endpoint.model
                );
                key.remember_refused();
                self.agent_turn_at(label, turn, &key, None).await
            }
            other => other,
        }
    }

    /// [`Self::agent_turn`] with the reasoning option `reasoning`.
    async fn agent_turn_at(
        &self,
        label: &Label,
        turn: &AgentTurn,
        key: &ModelKey,
        reasoning: Option<Reasoning>,
    ) -> Result<AgentReply, SummarizeError> {
        let max_tokens = key
            .learned()
            .output_cap
            .map_or(turn.max_tokens, |cap| turn.max_tokens.min(cap));
        let send = |max_tokens| async move {
            let with =
                |cap_field| self.agent_turn_with(label, turn, cap_field, max_tokens, reasoning);
            match with(CapField::MaxTokens).await {
                Err(SummarizeError::Http {
                    status: 400,
                    excerpt,
                }) if self.route == Route::OpenAiChat
                    && excerpt.contains("max_completion_tokens") =>
                {
                    with(CapField::MaxCompletionTokens).await
                }
                other => other,
            }
        };
        // A model that refuses the reply allowance and names its own cap
        // gets the turn again with that cap, as in `complete_at`.
        let result = send(max_tokens).await;
        let cap = match &result {
            Err(SummarizeError::Http {
                status: 400,
                excerpt,
            }) => {
                let text = without_model(excerpt, &self.endpoint.model);
                let cap = named_cap(&text, max_tokens);
                // A refusal that names an output cap is an output-cap
                // refusal, as in `complete_level`.
                if reasoning.is_some() && cap.is_none() && names_reasoning(&text) {
                    return Err(SummarizeError::ReasoningRefused { sent: true });
                }
                cap
            }
            _ => None,
        };
        let response = match cap {
            Some(cap) => {
                log::info!(
                    "{} refused {max_tokens} reply tokens for model {}; sending the agent turn again with {cap}",
                    self.host(),
                    self.endpoint.model
                );
                key.remember_cap(cap);
                send(cap).await
            }
            None => result,
        }?;
        let extras = response.extras_lossy::<OpenRouterExt>();
        let cost = response.usage.cost.map(|cost| cost.total).or(extras.cost);
        Ok(AgentReply {
            response,
            served_by: extras.provider,
            cost,
        })
    }

    async fn agent_turn_with(
        &self,
        label: &Label,
        turn: &AgentTurn,
        cap_field: CapField,
        max_tokens: u32,
        reasoning: Option<Reasoning>,
    ) -> Result<CompletionResponse, SummarizeError> {
        let mut request = CompletionRequest::new(turn.prompt.clone())
            .messages(turn.history.clone())
            .tools(turn.tools.clone());
        if !turn.preamble.is_empty() {
            request = request.preamble(turn.preamble.clone());
        }
        let request = limited(
            self.route,
            request,
            cap_field,
            max_tokens,
            reasoning,
            turn.num_ctx,
            self.preferences(true),
        );
        let (host, model) = (self.host(), &self.endpoint.model);
        log::info!("{}", start_line(label, &host, model));
        let mut guard = EndGuard::new(label, &host, model);
        let result = match crate::transport::PREFIX
            .scope(self.prefix(label.kind), self.call_raw(request))
            .await
        {
            Ok(response) => agent_reply(self.route, response),
            Err(e) => Err(e),
        };
        log::info!(
            "{}",
            end_line(
                label,
                &host,
                model,
                guard.elapsed(),
                &completion_text(&result)
            )
        );
        guard.disarm();
        result
    }

    pub fn host(&self) -> String {
        self.base.host_str().unwrap_or_default().to_string()
    }

    /// Plain HTTP to another machine: allowed, and the surface says so (R30a).
    pub fn crosses_network_unencrypted(&self) -> bool {
        crosses(&self.base)
    }

    /// `path` under the base, e.g. `chat/completions` under `…/v1`.
    pub fn api_url(&self, path: &str) -> String {
        format!("{}/{path}", self.base.as_str().trim_end_matches('/'))
    }

    /// `path` at the server root, for probes that live beside `/v1`.
    pub fn root_url(&self, path: &str) -> String {
        let base = self.base.as_str().trim_end_matches('/');
        let root = base.strip_suffix("/v1").unwrap_or(base);
        format!("{root}/{path}")
    }

    fn authorize(&self, request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match &self.endpoint.credential {
            Some(token) if !token.is_empty() => request.bearer_auth(token),
            _ => request,
        }
    }

    pub async fn probe_json(&self, label: &Label, url: &str) -> Result<Value, SummarizeError> {
        self.probe_request(label, self.probe_http.get(url)).await
    }

    /// [`Self::probe_json`] with a POST of the JSON `body`, for a probe
    /// such as Ollama's `/api/show`.
    pub async fn probe_post_json(
        &self,
        label: &Label,
        url: &str,
        body: &Value,
    ) -> Result<Value, SummarizeError> {
        self.probe_request(label, self.probe_http.post(url).json(body))
            .await
    }

    async fn probe_request(
        &self,
        label: &Label,
        request: reqwest::RequestBuilder,
    ) -> Result<Value, SummarizeError> {
        let (status, body) = self
            .send(label, self.authorize(request), &self.probe)
            .await?;
        if !status.is_success() {
            return Err(http_error(Route::OpenAiChat, status.as_u16(), &body));
        }
        serde_json::from_slice(&body).map_err(|e| SummarizeError::Malformed(e.to_string()))
    }

    /// The probe limits of this client.
    pub(crate) fn probe_limits(&self) -> Limits {
        self.probe
    }

    /// The address that requests go to. [`Client::with_limits`] refuses an
    /// endpoint with no address.
    pub(crate) fn address(&self) -> &str {
        self.endpoint.address().unwrap_or_default()
    }

    /// True when the client sends a key.
    pub(crate) fn sends_key(&self) -> bool {
        self.endpoint
            .credential
            .as_deref()
            .is_some_and(|key| !key.is_empty())
    }

    /// The models that the provider lists, through Rig over a
    /// [`Transport`] with the probe limits (KTD5). Rig sends no request
    /// again. The listing also gives the body of the last success reply.
    pub(crate) async fn rig_models(&self, label: &Label) -> Listing {
        let transport = match Transport::for_endpoint(self.probe, &self.base, self.guard.clone()) {
            Ok(transport) => Recording::new(transport),
            Err(_) => {
                return Listing {
                    models: Err(SummarizeError::Transport(
                        "the HTTP client could not be made".into(),
                    )),
                    body: None,
                };
            }
        };
        let key = self.endpoint.credential.as_deref().unwrap_or_default();
        let rig = RigClient::new(
            self.endpoint.provider,
            self.address(),
            key,
            transport.clone(),
        );
        let (host, model) = (self.host(), &self.endpoint.model);
        log::info!("{}", start_line(label, &host, model));
        let mut guard = EndGuard::new(label, &host, model);
        let models = match timeout(self.probe.total, rig.list_models()).await {
            Err(_) => Err(SummarizeError::Deadline("complete reply")),
            Ok(Ok(list)) => Ok(list),
            Ok(Err(error)) => Err(match failure(self.route, &error) {
                Failure::Answered(e) => e,
                Failure::NotReached(text) => SummarizeError::Transport(text),
            }),
        };
        let result = match &models {
            Ok(_) => "HTTP 2xx".to_string(),
            Err(e) => error_text(e),
        };
        log::info!(
            "{}",
            end_line(label, &host, model, guard.elapsed(), &result)
        );
        guard.disarm();
        Listing {
            models,
            body: transport.body(),
        }
    }

    /// Send one chat request with a reply cap of one token, to check a
    /// server that has no model list (KTD9). The request is sent once
    /// unless the client has retry waits.
    pub(crate) async fn check_chat(&self, label: &Label) -> Result<Completion, SummarizeError> {
        let messages = [Message {
            role: "user",
            content: "Reply with OK.".into(),
        }];
        let request = Request {
            label,
            messages: &messages,
            num_ctx: None,
        };
        self.complete_with(&request, CapField::MaxTokens, 1, None)
            .await
    }

    /// Send `messages` and return the reply, with at most `max_tokens` in
    /// the reply. `num_ctx` is the context size for an Ollama request
    /// (KTD7). The other providers do not use it.
    ///
    /// The request has the Thinking level of the client (R8). When the
    /// model or the provider refuses an automatic level, the client sends
    /// the request again with no reasoning option, and later requests to
    /// the same model send none until Longhand quits (R17, KTD6). A level
    /// that the user chose is always sent, and its refusal is
    /// [`SummarizeError::ReasoningRefused`] (R7).
    pub async fn complete(
        &self,
        label: &Label,
        messages: &[Message],
        max_tokens: u32,
        num_ctx: Option<u32>,
    ) -> Result<Completion, SummarizeError> {
        let Thinking { level, chosen } = self.thinking;
        let key = ModelKey::of(self);
        let learned = key.learned();
        let max_tokens = learned
            .output_cap
            .map_or(max_tokens, |cap| max_tokens.min(cap));
        let level = if !chosen && learned.reasoning_refused {
            ThinkingLevel::ModelDefault
        } else {
            level
        };
        let request = Request {
            label,
            messages,
            num_ctx,
        };
        match self.complete_at(&request, &key, max_tokens, level).await {
            Err(SummarizeError::ReasoningRefused { .. }) if !chosen => {
                log::info!(
                    "{} refused the automatic Thinking level for model {}; sending the request again with no reasoning option",
                    self.host(),
                    self.endpoint.model
                );
                key.remember_refused();
                self.complete_at(&request, &key, max_tokens, ThinkingLevel::ModelDefault)
                    .await
            }
            other => other,
        }
    }

    /// The output maximum of the model of this client: the cap that the
    /// endpoint named in a refusal since Longhand started, else the
    /// maximum in Rig's catalog (KTD3). `None` when neither is known.
    pub fn output_max(&self) -> Option<u32> {
        ModelKey::of(self)
            .learned()
            .output_cap
            .or_else(|| catalog_output_max(self.endpoint.provider, &self.endpoint.model))
    }

    /// [`Self::complete_level`], and when the endpoint refuses the request
    /// with a 400 that names a smaller output cap, the request once more
    /// with that cap. The model keeps the cap until Longhand quits (KTD3).
    async fn complete_at(
        &self,
        request: &Request<'_>,
        key: &ModelKey,
        max_tokens: u32,
        level: ThinkingLevel,
    ) -> Result<Completion, SummarizeError> {
        let result = self.complete_level(request, max_tokens, level).await;
        let cap = match &result {
            Err(SummarizeError::Http {
                status: 400,
                excerpt,
            }) => named_cap(&without_model(excerpt, &self.endpoint.model), max_tokens),
            _ => None,
        };
        let Some(cap) = cap else {
            return result;
        };
        log::info!(
            "{} refused {max_tokens} reply tokens for model {}; sending the request again with {cap}",
            self.host(),
            self.endpoint.model
        );
        key.remember_cap(cap);
        self.complete_level(request, cap, level).await
    }

    /// [`Self::complete`] with the Thinking level `level`. When Rig refuses
    /// an effort level before it sends the request, the request goes with
    /// the thinking budget of the level (KTD5).
    async fn complete_level(
        &self,
        request: &Request<'_>,
        max_tokens: u32,
        level: ThinkingLevel,
    ) -> Result<Completion, SummarizeError> {
        let result = self
            .complete_capped(request, max_tokens, effort(level))
            .await;
        match (result, budget(level, max_tokens)) {
            (Err(SummarizeError::ReasoningRefused { sent: false }), Some(budget)) => {
                self.complete_capped(request, max_tokens, Some(budget))
                    .await
            }
            (result, _) => result,
        }
    }

    /// Send the request with the reasoning option `reasoning`. A request
    /// that the endpoint refuses because of `max_tokens` goes once more
    /// with `max_completion_tokens` (R11).
    async fn complete_capped(
        &self,
        request: &Request<'_>,
        max_tokens: u32,
        reasoning: Option<Reasoning>,
    ) -> Result<Completion, SummarizeError> {
        let with =
            |cap_field: CapField| self.complete_with(request, cap_field, max_tokens, reasoning);
        match with(CapField::MaxTokens).await {
            // Some hosted reasoning models refuse `max_tokens` by name.
            Err(SummarizeError::Http {
                status: 400,
                excerpt,
            }) if self.route == Route::OpenAiChat && excerpt.contains("max_completion_tokens") => {
                with(CapField::MaxCompletionTokens).await
            }
            other => other,
        }
    }

    async fn complete_with(
        &self,
        request: &Request<'_>,
        cap_field: CapField,
        max_tokens: u32,
        reasoning: Option<Reasoning>,
    ) -> Result<Completion, SummarizeError> {
        let rig = rig_request(
            self.route,
            request,
            cap_field,
            max_tokens,
            reasoning,
            self.preferences(false),
        );
        let label = request.label;
        let rig = if label.kind == RequestKind::Title
            && self.prefix(label.kind).is_some()
            && !self.title_tools.is_empty()
        {
            rig.tools(self.title_tools.clone())
                .tool_choice(rig_core::completion::message::ToolChoice::None)
        } else {
            rig
        };
        let (host, model) = (self.host(), &self.endpoint.model);
        log::info!("{}", start_line(label, &host, model));
        let mut guard = EndGuard::new(label, &host, model);
        let result = match crate::transport::PREFIX
            .scope(self.prefix(label.kind), self.call_with_retries(rig))
            .await
        {
            // Only a request with a reasoning option can have a refused
            // reasoning option. A refusal that names an output cap is an
            // output-cap refusal, and `complete_at` sends it again.
            Err(SummarizeError::Http {
                status: 400,
                excerpt,
            }) if reasoning.is_some() && {
                let text = without_model(&excerpt, model);
                names_reasoning(&text) && named_cap(&text, max_tokens).is_none()
            } =>
            {
                Err(SummarizeError::ReasoningRefused { sent: true })
            }
            other => other,
        };
        log::info!(
            "{}",
            end_line(
                label,
                &host,
                model,
                guard.elapsed(),
                &completion_text(&result)
            )
        );
        guard.disarm();
        result
    }

    /// Send `request` through Rig, and send it again after each retry wait
    /// while it cannot reach the endpoint. Each try has the total deadline
    /// (KTD1). A 429 reply is also sent again, after its `Retry-After`
    /// value, or after the retry wait when it has none (KTD9). It uses the
    /// same retry waits, so the number of tries has the same limit.
    async fn call_with_retries(
        &self,
        request: CompletionRequest,
    ) -> Result<Completion, SummarizeError> {
        completion(self.route, &self.call_raw(request).await?)
    }

    /// [`Self::call_with_retries`] that returns the whole Rig reply.
    async fn call_raw(
        &self,
        request: CompletionRequest,
    ) -> Result<CompletionResponse, SummarizeError> {
        let mut waits = self.retry_waits.iter();
        loop {
            let reply = timeout(self.completion.total, self.engine.call(request.clone()))
                .await
                .map_err(|_| SummarizeError::Deadline("complete reply"))?;
            let error = match reply {
                Ok(response) => return Ok(response),
                Err(error) => error,
            };
            if let Some(retry_after) = rate_limit(&error)
                && let Some(wait) = waits.next()
            {
                let wait = retry_after.unwrap_or(*wait);
                log::warn!(
                    "{} limited the request rate; sending the request again in {} ms",
                    self.host(),
                    wait.as_millis()
                );
                tokio::time::sleep(wait).await;
                continue;
            }
            match failure(self.route, &error) {
                Failure::Answered(e) => return Err(e),
                Failure::NotReached(text) => {
                    let Some(wait) = waits.next() else {
                        return Err(SummarizeError::Transport(text));
                    };
                    log::warn!(
                        "could not reach {}: {text}; trying again in {} ms",
                        self.host(),
                        wait.as_millis()
                    );
                    tokio::time::sleep(*wait).await;
                }
            }
        }
    }

    /// Send `request`, and log one line at its start and one at its end
    /// (R13).
    async fn send(
        &self,
        label: &Label,
        request: reqwest::RequestBuilder,
        limits: &Limits,
    ) -> Result<(reqwest::StatusCode, Vec<u8>), SummarizeError> {
        let (host, model) = (self.host(), &self.endpoint.model);
        log::info!("{}", start_line(label, &host, model));
        let mut guard = EndGuard::new(label, &host, model);
        let result = self.send_with_retries(request, limits).await;
        log::info!(
            "{}",
            end_line(label, &host, model, guard.elapsed(), &result_text(&result))
        );
        guard.disarm();
        result
    }

    /// Send `request`, and send it again after each retry wait while it
    /// cannot reach the endpoint.
    async fn send_with_retries(
        &self,
        request: reqwest::RequestBuilder,
        limits: &Limits,
    ) -> Result<(reqwest::StatusCode, Vec<u8>), SummarizeError> {
        let mut waits = self.retry_waits.iter();
        loop {
            let attempt = request.try_clone().ok_or_else(|| {
                SummarizeError::Transport("the request cannot be sent again".into())
            })?;
            match self.send_once(attempt, limits).await {
                Ok(answer) => return Ok(answer),
                Err(Failure::Answered(e)) => return Err(e),
                Err(Failure::NotReached(e)) => {
                    let Some(wait) = waits.next() else {
                        return Err(SummarizeError::Transport(e));
                    };
                    log::warn!(
                        "could not reach {}: {e}; trying again in {} ms",
                        self.host(),
                        wait.as_millis()
                    );
                    tokio::time::sleep(*wait).await;
                }
            }
        }
    }

    async fn send_once(
        &self,
        request: reqwest::RequestBuilder,
        limits: &Limits,
    ) -> Result<(reqwest::StatusCode, Vec<u8>), Failure> {
        let work = async {
            if self.guard.as_ref().is_some_and(|guard| guard.refused()) {
                return Err(SummarizeError::Transport("live summary cancelled".into()).into());
            }
            let mut response = timeout(limits.response, request.send())
                .await
                .map_err(|_| SummarizeError::Deadline("response"))?
                .map_err(|e| {
                    // Only a failed connection proves that the endpoint did
                    // not receive the request. A connection that closes
                    // later can follow a request that the endpoint runs.
                    // A TLS failure is final: a retry gets the same failure.
                    if e.is_connect() && !is_tls_failure(&e) {
                        Failure::NotReached(without_url(e))
                    } else {
                        Failure::Answered(SummarizeError::Transport(without_url(e)))
                    }
                })?;
            let status = response.status();
            if status.is_redirection() {
                return Err(SummarizeError::Redirect {
                    status: status.as_u16(),
                    location: redirect_location(response.headers()),
                }
                .into());
            }
            let mut body = Vec::new();
            loop {
                match timeout(limits.idle, response.chunk()).await {
                    Err(_) => return Err(SummarizeError::Deadline("data").into()),
                    Ok(Err(e)) => return Err(SummarizeError::Transport(without_url(e)).into()),
                    Ok(Ok(None)) => break,
                    Ok(Ok(Some(bytes))) => {
                        if body.len() + bytes.len() > limits.max_bytes {
                            return Err(SummarizeError::TooLarge(limits.max_bytes).into());
                        }
                        body.extend_from_slice(&bytes);
                    }
                }
            }
            Ok((status, body))
        };
        timeout(limits.total, work)
            .await
            .map_err(|_| SummarizeError::Deadline("complete reply"))?
    }
}

/// An HTTP client that follows no redirects and stops a connection attempt
/// after `connect`. A loopback endpoint does not use a proxy.
pub(crate) fn http_client(
    connect: Duration,
    endpoint: Option<&Url>,
    guarded: bool,
) -> reqwest::Result<reqwest::Client> {
    let builder = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(connect);
    // Only the caller can check the guard again before a retry.
    let builder = if guarded {
        builder.retry(reqwest::retry::never())
    } else {
        builder
    };
    if endpoint.is_some_and(is_loopback) {
        builder.no_proxy().build()
    } else {
        builder.build()
    }
}

/// The target that a redirect names, or [`NO_LOCATION`].
pub(crate) fn redirect_location(headers: &reqwest::header::HeaderMap) -> String {
    headers
        .get(reqwest::header::LOCATION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or(NO_LOCATION)
        .to_string()
}

/// How one try of a request failed.
enum Failure {
    /// The connection to the endpoint failed, so the endpoint did not receive
    /// the request. A new try can succeed.
    NotReached(String),
    /// The endpoint can have received the request. A new try could make the
    /// model do the same work again.
    Answered(SummarizeError),
}

impl From<SummarizeError> for Failure {
    fn from(e: SummarizeError) -> Self {
        Self::Answered(e)
    }
}

/// True when a TLS error (for example a certificate problem) is in the
/// cause chain of `e`.
pub(crate) fn is_tls_failure(e: &reqwest::Error) -> bool {
    let mut cause = std::error::Error::source(e);
    while let Some(c) = cause {
        if c.is::<native_tls::Error>() {
            return true;
        }
        cause = c.source();
    }
    false
}

/// The error with each of its causes, with no URL. reqwest's own text is
/// often only "error sending request", which does not tell why.
pub(crate) fn without_url(e: reqwest::Error) -> String {
    let e = e.without_url();
    let mut text = e.to_string();
    let mut cause = std::error::Error::source(&e);
    while let Some(c) = cause {
        let part = c.to_string();
        if !text.ends_with(&part) {
            text.push_str(": ");
            text.push_str(&part);
        }
        cause = c.source();
    }
    text
}

/// Whether a request to `address` crosses the network unencrypted: plain
/// HTTP to another computer (R21). Plain HTTP to this computer (a loopback
/// address or `localhost`) does not. An address that does not parse does
/// not cross the network.
pub fn crosses_network_unencrypted(address: &str) -> bool {
    Url::parse(address.trim()).is_ok_and(|url| crosses(&url))
}

fn crosses(url: &Url) -> bool {
    url.scheme() == "http" && !is_loopback(url)
}

fn is_loopback(url: &Url) -> bool {
    match url.host() {
        Some(url::Host::Domain(d)) => {
            let d = d.strip_suffix('.').unwrap_or(d);
            d == "localhost" || d.ends_with(".localhost")
        }
        Some(url::Host::Ipv4(ip)) => IpAddr::V4(ip).is_loopback(),
        Some(url::Host::Ipv6(ip)) => IpAddr::V6(ip).is_loopback(),
        None => false,
    }
}

const CONTEXT_SIGNS: &[&str] = &[
    "context length",
    "context_length",
    "maximum context",
    "context window",
    "too many tokens",
    "prompt is too long",
    "exceeds the context",
    "input is too long",
    "n_ctx",
    "reduce the length",
];

/// Gemini's text for a prompt that is longer than the model accepts.
const GEMINI_CONTEXT_SIGN: &str = "exceeds the maximum number of tokens";

/// Gemini's texts for a key that it does not accept. Gemini answers such a
/// key with 400 or 403, not 401.
const GEMINI_KEY_SIGNS: &[&str] = &["api key not valid", "api_key_invalid"];

/// True when `lower`, a lowercase error body, says that the prompt is too
/// long for the model on `route`.
fn names_context(route: Route, lower: &str) -> bool {
    CONTEXT_SIGNS.iter().any(|s| lower.contains(s))
        || (route == Route::Gemini && lower.contains(GEMINI_CONTEXT_SIGN))
}

/// The error for a reply with the failure status `status` and the body
/// `body` on `route` (KTD4).
fn http_error(route: Route, status: u16, body: &[u8]) -> SummarizeError {
    let text = String::from_utf8_lossy(body);
    let lower = text.to_lowercase();
    if matches!(status, 400 | 413 | 422) && names_context(route, &lower) {
        return SummarizeError::ContextExceeded;
    }
    let refused_key = match route {
        Route::Gemini => {
            matches!(status, 400 | 401 | 403) && GEMINI_KEY_SIGNS.iter().any(|s| lower.contains(s))
        }
        _ => matches!(status, 401 | 403),
    };
    if refused_key {
        return SummarizeError::Unauthorized(status);
    }
    SummarizeError::Http {
        status,
        excerpt: excerpt(&text),
    }
}

/// Texts in a 400 reply that name the reasoning option of a request:
/// `reasoning_effort`, `reasoning` or `think`, and Ollama's "does not
/// support thinking" (KTD6).
const REASONING_SIGNS: &[&str] = &["reasoning", "think"];

/// True when `excerpt`, the start of an error body, names the reasoning
/// option.
fn names_reasoning(excerpt: &str) -> bool {
    let lower = excerpt.to_lowercase();
    REASONING_SIGNS.iter().any(|s| lower.contains(s))
}

/// `excerpt` in lower case, with each occurrence of the model id `model`
/// removed. The checks of a 400 reply read words and numbers, and must not
/// read them from the model id, for example "DeepThink-7B".
fn without_model(excerpt: &str, model: &str) -> String {
    let lower = excerpt.to_lowercase();
    let model = model.trim().to_lowercase();
    if model.is_empty() {
        return lower;
    }
    lower.replace(&model, " ")
}

/// The Rig reasoning option of `level` (KTD5). Model default sends none.
fn effort(level: ThinkingLevel) -> Option<Reasoning> {
    match level {
        ThinkingLevel::ModelDefault => None,
        ThinkingLevel::Off => Some(Reasoning::Off),
        ThinkingLevel::Low => Some(Effort::Low.into()),
        ThinkingLevel::Medium => Some(Effort::Medium.into()),
        ThinkingLevel::High => Some(Effort::High.into()),
    }
}

/// The thinking budget of `level` for a model that takes only a budget:
/// 1,024, 4,096 or 16,384 tokens, but not more than half of the reply cap
/// `max_tokens` (KTD5). `None` for a level with no effort.
fn budget(level: ThinkingLevel, max_tokens: u32) -> Option<Reasoning> {
    let tokens = match level {
        ThinkingLevel::Low => 1_024,
        ThinkingLevel::Medium => 4_096,
        ThinkingLevel::High => 16_384,
        ThinkingLevel::ModelDefault | ThinkingLevel::Off => return None,
    };
    Some(Reasoning::Budget {
        tokens: tokens.min(max_tokens / 2),
    })
}

/// What the endpoint refused for each model since Longhand started. The
/// map is lost at quit.
static LEARNED: LazyLock<Mutex<HashMap<ModelKey, Learned>>> = LazyLock::new(Default::default);

/// The lock on [`LEARNED`]. A poisoned lock still gives the map.
fn learned_map() -> MutexGuard<'static, HashMap<ModelKey, Learned>> {
    LEARNED.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The provider, the address and the model of the requests of a client:
/// the key of [`LEARNED`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ModelKey {
    live_summary: bool,
    provider: Provider,
    address: String,
    model: String,
}

/// What the endpoint refused for one model.
#[derive(Debug, Clone, Copy, Default)]
struct Learned {
    /// The endpoint refused an automatic Thinking level (R17, KTD6).
    reasoning_refused: bool,
    /// The output cap that the endpoint named in a refusal (KTD3).
    output_cap: Option<u32>,
}

impl ModelKey {
    /// The key for the requests of `client`.
    fn of(client: &Client) -> Self {
        Self {
            live_summary: client.live_summary,
            provider: client.endpoint.provider,
            address: client.address().trim_end_matches('/').to_string(),
            model: client.endpoint.model.clone(),
        }
    }

    fn learned(&self) -> Learned {
        learned_map().get(self).copied().unwrap_or_default()
    }

    fn remember_refused(&self) {
        learned_map()
            .entry(self.clone())
            .or_default()
            .reasoning_refused = true;
    }

    /// Keep `cap`, or the cap already kept when it is smaller.
    fn remember_cap(&self, cap: u32) {
        let mut map = learned_map();
        let kept = &mut map.entry(self.clone()).or_default().output_cap;
        *kept = Some(kept.map_or(cap, |kept| kept.min(cap)));
    }
}

/// The smallest number that [`named_cap`] reads as a model's output cap.
/// A smaller number is a rule about the field, for example "at least 1".
const SMALLEST_NAMED_CAP: u32 = 1_024;

/// The output cap that a 400 reply names, when the reply is about the
/// reply cap and names a number below `sent`, the cap of the request. Of
/// the numbers below `sent`, the largest is the cap: the other numbers are
/// parts of a model id. Examples: "max_tokens: 16384 > 8192" (Anthropic)
/// and "supports at most 4096 completion tokens" (OpenAI).
fn named_cap(excerpt: &str, sent: u32) -> Option<u32> {
    let lower = excerpt.to_lowercase();
    if !["max_tokens", "max_completion_tokens", "output tokens"]
        .iter()
        .any(|s| lower.contains(s))
    {
        return None;
    }
    lower
        .split(|c: char| !c.is_ascii_digit())
        .filter_map(|n| n.parse::<u32>().ok())
        .filter(|&n| (SMALLEST_NAMED_CAP..sent).contains(&n))
        .max()
}

/// The start of a provider's error body, as the user sees it.
fn excerpt(text: &str) -> String {
    let excerpt: String = text.chars().take(200).collect();
    excerpt.trim().to_string()
}

/// The text of a reply that Rig could not read as a completion. The Rig
/// error is not used, because its text can contain the reply.
const UNREADABLE: &str = "the reply could not be read";

/// The parts of a summary request that every try of it keeps.
struct Request<'a> {
    label: &'a Label,
    messages: &'a [Message],
    /// The context size for an Ollama request (KTD7).
    num_ctx: Option<u32>,
}

/// The JSON field of the reply cap on the OpenAI-compatible route (R11).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CapField {
    MaxTokens,
    MaxCompletionTokens,
}

impl CapField {
    fn as_str(self) -> &'static str {
        match self {
            Self::MaxTokens => "max_tokens",
            Self::MaxCompletionTokens => "max_completion_tokens",
        }
    }
}

/// The Rig request for the messages of `request` on `route` (KTD4). Rig
/// builds the body and puts the reply cap in the field of the route. A
/// `cap_field` other than `max_tokens` replaces that field on the
/// OpenAI-compatible route. Ollama gets `num_ctx` when there is one, and
/// always `truncate: false` (KTD7). Rig puts `reasoning` in the field of
/// the provider (KTD5).
fn rig_request(
    route: Route,
    request: &Request<'_>,
    cap_field: CapField,
    max_tokens: u32,
    reasoning: Option<Reasoning>,
    preferences: Option<ProviderPreferences>,
) -> CompletionRequest {
    let num_ctx = request.num_ctx;
    let mut history: Vec<RigMessage> = request
        .messages
        .iter()
        .map(|m| match m.role {
            "system" => RigMessage::system(m.content.clone()),
            "assistant" => RigMessage::assistant(m.content.clone()),
            _ => RigMessage::user(m.content.clone()),
        })
        .collect();
    let prompt = history.pop().unwrap_or_else(|| RigMessage::user(""));
    let request = CompletionRequest::new(prompt).messages(history);
    limited(
        route,
        request,
        cap_field,
        max_tokens,
        reasoning,
        num_ctx,
        preferences,
    )
}

/// `request` with the reply cap, the reasoning option, the Ollama options
/// and the OpenRouter provider preferences of [`rig_request`].
fn limited(
    route: Route,
    mut request: CompletionRequest,
    cap_field: CapField,
    max_tokens: u32,
    reasoning: Option<Reasoning>,
    num_ctx: Option<u32>,
    preferences: Option<ProviderPreferences>,
) -> CompletionRequest {
    if let Some(preferences) = preferences {
        request = request.provider_option(OpenRouterOptions::new().provider(preferences));
    }
    if let Some(reasoning) = reasoning {
        request = request.reasoning(reasoning);
    }
    match route {
        // Rig writes the cap only as `max_tokens` here, so another field
        // name goes in the additional parameters instead.
        Route::OpenAiChat if cap_field != CapField::MaxTokens => {
            request.additional_params(json!({ cap_field.as_str(): max_tokens }))
        }
        Route::OpenAiChat | Route::Anthropic | Route::Gemini => {
            request.max_tokens(u64::from(max_tokens))
        }
        Route::Ollama => {
            let mut params = Map::new();
            params.insert("truncate".into(), Value::Bool(false));
            if let Some(num_ctx) = num_ctx {
                params.insert("num_ctx".into(), json!(num_ctx));
            }
            request
                .max_tokens(u64::from(max_tokens))
                .additional_params(Value::Object(params))
        }
    }
}

/// The completion in a Rig reply on `route`, or the error that the reply
/// signals (KTD4).
fn completion(route: Route, response: &CompletionResponse) -> Result<Completion, SummarizeError> {
    if context_filled(route, &response.raw) {
        return Err(SummarizeError::ContextExceeded);
    }
    let finish_reason = response.finish_reason();
    if finish_reason == Some(FinishReason::Length) {
        return Err(SummarizeError::ReplyCutOff);
    }
    let text = response.text().trim().to_string();
    if text.is_empty() {
        return Err(SummarizeError::Malformed("an empty reply".into()));
    }
    let extras = response.extras_lossy::<OpenRouterExt>();
    Ok(Completion {
        text,
        finish_reason: finish_reason.map(finish_name),
        usage: response.usage,
        cost: response.usage.cost.map(|cost| cost.total).or(extras.cost),
    })
}

/// The Rig reply of an agent turn on `route`, or the error that it signals.
/// The context and cut-off rules are those of [`completion`]. An empty
/// text is not an error: the reply can have only tool calls, and the agent
/// loop decides what an empty final reply means.
fn agent_reply(
    route: Route,
    response: CompletionResponse,
) -> Result<CompletionResponse, SummarizeError> {
    if context_filled(route, &response.raw) {
        return Err(SummarizeError::ContextExceeded);
    }
    if response.finish_reason() == Some(FinishReason::Length) {
        return Err(SummarizeError::ReplyCutOff);
    }
    Ok(response)
}

/// True when the raw reply says that the prompt filled the context.
fn context_filled(route: Route, raw: &Value) -> bool {
    match route {
        // llama.cpp says so when it cut the prompt to fit.
        Route::OpenAiChat => raw.get("truncated").and_then(Value::as_bool) == Some(true),
        // Rig reads this stop reason as `Length`, but the prompt filled the
        // context window: a bigger reply cap does not help.
        Route::Anthropic => {
            raw.get("stop_reason").and_then(Value::as_str) == Some("model_context_window_exceeded")
        }
        _ => false,
    }
}

/// The wire name of a finish reason, as OpenAI spells it.
fn finish_name(reason: FinishReason) -> String {
    match reason {
        FinishReason::Stop => "stop".into(),
        FinishReason::Length => "length".into(),
        FinishReason::ToolCalls => "tool_calls".into(),
        FinishReason::ContentFilter => "content_filter".into(),
        FinishReason::Other(name) => name,
        _ => "other".into(),
    }
}

/// The longest `Retry-After` wait that the client waits for. A 429 reply
/// that asks for a longer wait fails at once (KTD9).
pub const MAX_RETRY_AFTER: Duration = Duration::from_secs(120);

/// `Some` when `error` is a 429 reply that the client can send again
/// (KTD9). The inner value is the wait that its `Retry-After` header gives
/// in seconds, or `None` when the reply has no such header. A `Retry-After`
/// date is not read: the retry wait applies. A 429 reply that names a
/// quota, or that asks for a wait longer than [`MAX_RETRY_AFTER`], gives
/// `None`: a new try does not help.
fn rate_limit(error: &ProviderError) -> Option<Option<Duration>> {
    let ProviderError::ProviderResponse(reply) = error else {
        return None;
    };
    if reply.status.map(|s| s.as_u16()) != Some(429) {
        return None;
    }
    // "insufficient_quota" (OpenAI) and "RESOURCE_EXHAUSTED ... quota"
    // (Gemini) both contain "quota".
    if reply.body.to_lowercase().contains("quota") {
        return None;
    }
    let retry_after = reply
        .headers
        .as_ref()
        .and_then(|headers| headers.get("retry-after"))
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<u64>().ok())
        .map(Duration::from_secs);
    match retry_after {
        Some(wait) if wait > MAX_RETRY_AFTER => None,
        wait => Some(wait),
    }
}

/// How a Rig request on `route` failed, as a Longhand error (KTD4). Only a
/// transport error that proves the endpoint did not receive the request
/// can be sent again.
fn failure(route: Route, error: &ProviderError) -> Failure {
    let answered = |e| Failure::Answered(e);
    match error {
        ProviderError::Http(inner) => match TransportError::find(inner) {
            Some(e) => transport_failure(e),
            None => answered(SummarizeError::Transport(
                "the connection to the endpoint failed".into(),
            )),
        },
        ProviderError::ProviderResponse(reply)
        | ProviderError::InvalidAuthentication(reply)
        | ProviderError::CacheExpired {
            response: reply, ..
        } => answered(match reply.status {
            Some(status) => http_error(route, status.as_u16(), reply.body.as_bytes()),
            // An error reply with no status, for example an error in a 2xx
            // body.
            None if names_context(route, &reply.body.to_lowercase()) => {
                SummarizeError::ContextExceeded
            }
            None => SummarizeError::Malformed(format!("an error reply: {}", excerpt(&reply.body))),
        }),
        // Rig refused the reasoning option before it sent the request.
        ProviderError::UnsupportedOption(option) if option.option == "reasoning" => {
            answered(SummarizeError::ReasoningRefused { sent: false })
        }
        ProviderError::Request(_) | ProviderError::Url(_) | ProviderError::UnsupportedOption(_) => {
            answered(SummarizeError::Transport(
                "the request could not be made".into(),
            ))
        }
        _ => answered(SummarizeError::Malformed(UNREADABLE.into())),
    }
}

/// The Longhand error for a transport error. Each text is written by
/// Longhand, or is a cause that [`Transport`] got with no URL.
fn transport_failure(error: &TransportError) -> Failure {
    let e = match error {
        TransportError::Unreachable(text) => return Failure::NotReached(text.clone()),
        TransportError::Redirect { status, location } => SummarizeError::Redirect {
            status: *status,
            location: location.clone(),
        },
        TransportError::Tls(text)
        | TransportError::Connection(text)
        | TransportError::Request(text) => SummarizeError::Transport(text.clone()),
        TransportError::ResponseDeadline => SummarizeError::Deadline("response"),
        TransportError::IdleDeadline => SummarizeError::Deadline("data"),
        TransportError::TooLarge(limit) => SummarizeError::TooLarge(*limit),
        TransportError::Unsupported(_) => {
            SummarizeError::Transport("the transport cannot send this request".into())
        }
    };
    Failure::Answered(e)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// KTD3: the cap in the refusals of Anthropic and OpenAI. A 400 that
    /// is not about the reply cap names no cap.
    #[test]
    fn a_refusal_names_the_output_cap() {
        assert_eq!(
            named_cap(
                "max_tokens: 16384 > 8192, which is the maximum allowed number of output tokens for claude-3-5-sonnet-20241022",
                16_384
            ),
            Some(8_192)
        );
        assert_eq!(
            named_cap(
                "max_tokens is too large: 16384. This model supports at most 4096 completion tokens, whereas you provided 16384.",
                16_384
            ),
            Some(4_096)
        );
        assert_eq!(named_cap("messages: 2 roles in a row", 16_384), None);
        // A small number is a rule about the field, not a model's cap.
        assert_eq!(named_cap("max_tokens: must be at least 1", 16_384), None);
    }

    #[test]
    fn only_plain_http_to_another_computer_crosses_the_network_unencrypted() {
        assert!(crosses_network_unencrypted("http://192.168.1.20:11434"));
        assert!(crosses_network_unencrypted("http://llm.example.net/v1"));
        assert!(!crosses_network_unencrypted("http://localhost:11434"));
        assert!(!crosses_network_unencrypted("http://127.0.0.1:1234/v1"));
        assert!(!crosses_network_unencrypted("http://[::1]:1234/v1"));
        assert!(!crosses_network_unencrypted("https://api.openai.com/v1"));
        assert!(!crosses_network_unencrypted("not a url"));
    }

    #[test]
    fn the_request_log_names_the_request_and_not_its_content() {
        let label = Label::note("2026-10-14-0900", RequestKind::Timeline)
            .queued(Duration::from_millis(4_200));
        let start = start_line(&label, "llm.example.net", "qwen3-30b");
        assert_eq!(
            start,
            "request start: note 2026-10-14-0900, timeline, host llm.example.net, \
             model qwen3-30b, 4200 ms in the queue"
        );
        let reply = Ok((reqwest::StatusCode::OK, b"secret summary text".to_vec()));
        let end = end_line(
            &label,
            "llm.example.net",
            "qwen3-30b",
            Duration::from_millis(91_000),
            &result_text(&reply),
        );
        assert_eq!(
            end,
            "request end: note 2026-10-14-0900, timeline, host llm.example.net, \
             model qwen3-30b, 4200 ms in the queue, 91000 ms, HTTP 200"
        );
        assert!(!end.contains("secret"));
    }

    #[test]
    fn the_request_log_names_an_agent_turn() {
        let label = Label::note("2026-10-14-0900", RequestKind::AgentTurn);
        assert_eq!(
            start_line(&label, "openrouter.ai", "m"),
            "request start: note 2026-10-14-0900, agent turn, host openrouter.ai, \
             model m, 0 ms in the queue"
        );
    }

    #[test]
    fn the_request_log_names_each_step_of_the_timeline_pipeline() {
        for (kind, name) in [
            (RequestKind::Timeline, "timeline"),
            (RequestKind::Writer, "writer"),
            (RequestKind::Audit, "audit"),
            (RequestKind::Revise, "revise"),
        ] {
            let label = Label::note("2026-10-14-0900", kind);
            assert_eq!(
                start_line(&label, "h", "m"),
                format!(
                    "request start: note 2026-10-14-0900, {name}, host h, model m, 0 ms in the queue"
                )
            );
        }
    }

    #[test]
    fn the_end_line_gives_the_error_kind_and_not_the_error_text() {
        // An error text can hold the endpoint's reply or a URL.
        let cases = [
            (
                SummarizeError::Deadline("response"),
                "no response within the deadline",
            ),
            (
                SummarizeError::Transport("http://h/v1?key=sk-secret refused".into()),
                "connection error",
            ),
            (
                SummarizeError::Redirect {
                    status: 307,
                    location: "https://other/?key=sk-secret".into(),
                },
                "redirect, HTTP 307",
            ),
            (SummarizeError::TooLarge(8), "reply too large"),
            (SummarizeError::Unauthorized(401), "unauthorized, HTTP 401"),
            (
                SummarizeError::Http {
                    status: 500,
                    excerpt: "secret reply text".into(),
                },
                "HTTP 500",
            ),
        ];
        for (error, expected) in cases {
            assert_eq!(result_text(&Err(error)), expected);
        }
        let label = Label::without_note(RequestKind::Models);
        let line = end_line(&label, "h", "m", Duration::ZERO, "connection error");
        assert!(line.starts_with("request end: note none, models, host h,"));
    }

    #[test]
    fn a_dropped_request_gives_a_cancelled_end_line_unless_it_ended() {
        // `block_on` drops the send future when a note is resumed or the
        // app quits. The log must then show that the request stopped.
        let label = Label::note("2026-10-14-0900", RequestKind::Timeline);
        let armed = EndGuard::new(&label, "h", "m");
        let text = armed.cancelled_text().expect("an armed guard gives a line");
        assert!(text.starts_with("request end: note 2026-10-14-0900, timeline, host h, model m,"));
        assert!(text.ends_with(" ms, cancelled"));

        let mut ended = EndGuard::new(&label, "h", "m");
        ended.disarm();
        assert_eq!(ended.cancelled_text(), None);
    }
}
