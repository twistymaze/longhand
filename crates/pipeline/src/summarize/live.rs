//! One provisional summary. The recording worker owns the draft and retries.

use std::sync::Arc;
use std::time::Duration;

use summarize::client::{Label, RequestKind};
use summarize::tokens::ReplyKind;
use summarize::{Client, Provider, SummarizeError, context, prompts, tokens};

use super::{LiveSummaryInput, SummaryEndpoint, client_endpoint, context_size, with_routing};

/// Keep provider excerpts and model replies out of diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum LiveSummaryError {
    #[error("the live summary exceeds the model's context limit")]
    ContextExceeded,
    #[error("the model did not return a complete live summary")]
    Incomplete,
    #[error("the live summary request timed out")]
    Timeout,
    #[error("the summary provider could not complete the request")]
    Provider,
}

impl From<SummarizeError> for LiveSummaryError {
    fn from(error: SummarizeError) -> Self {
        match error {
            SummarizeError::ContextExceeded => Self::ContextExceeded,
            SummarizeError::ReplyCutOff | SummarizeError::Malformed(_) => Self::Incomplete,
            SummarizeError::Deadline(_) => Self::Timeout,
            _ => Self::Provider,
        }
    }
}

/// Return the whole replacement draft only after the model finishes.
/// The deadline includes context discovery and provider option negotiation.
pub async fn live_summary(
    endpoint: &SummaryEndpoint,
    input: LiveSummaryInput<'_>,
) -> Result<String, LiveSummaryError> {
    live_summary_guarded(endpoint, input, Arc::new(|| true)).await
}

/// Check the recording's eligibility before each probe and completion attempt.
/// A refusal ends this update with a provider error.
pub async fn live_summary_guarded(
    endpoint: &SummaryEndpoint,
    input: LiveSummaryInput<'_>,
    guard: Arc<dyn Fn() -> bool + Send + Sync>,
) -> Result<String, LiveSummaryError> {
    tokio::time::timeout(Duration::from_secs(60), request(endpoint, input, guard))
        .await
        .map_err(|_| LiveSummaryError::Timeout)?
}

async fn request(
    endpoint: &SummaryEndpoint,
    input: LiveSummaryInput<'_>,
    guard: Arc<dyn Fn() -> bool + Send + Sync>,
) -> Result<String, LiveSummaryError> {
    let client = Client::new_live_summary(client_endpoint(endpoint), guard)?;
    let client = with_routing(client, endpoint).with_thinking(endpoint.thinking);
    let found = if endpoint.context_limit.is_some() {
        None
    } else if let Some(budget) = context::catalog_budget(endpoint.provider, &endpoint.model) {
        Some(budget)
    } else {
        context::probe(&client, &Label::without_note(RequestKind::Probe)).await?
    };
    let budget = context::resolve(endpoint.context_limit, found);
    let limit = budget.limit;
    let messages = prompts::live_summary(input);
    let used = tokens::with_margin(prompts::cost(&messages));
    if used + tokens::split_reserve(limit) as usize > limit as usize {
        return Err(LiveSummaryError::ContextExceeded);
    }
    let output_max = [budget.output_max, client.output_max()]
        .into_iter()
        .flatten()
        .min();
    let kind = ReplyKind::of(endpoint.provider, budget.source);
    let cap = tokens::reply_allowance(limit, used, output_max, kind).first;
    let num_ctx =
        (endpoint.provider == Provider::Ollama).then(|| context_size(used + cap as usize, limit));
    let label = Label::without_note(RequestKind::LiveSummary);
    let reply = client.complete(&label, &messages, cap, num_ctx).await?;
    if reply.finish_reason.as_deref() != Some("stop") {
        return Err(LiveSummaryError::Incomplete);
    }
    Ok(reply.text)
}
