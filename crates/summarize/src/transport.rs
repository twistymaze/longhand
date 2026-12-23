//! The HTTP transport that Rig sends each request through (KTD1, R3).
//!
//! Rig's own transport uses a second TLS stack and has no size cap. This
//! transport uses the same reqwest client as [`crate::Client`]: it follows
//! no redirects, and it applies the connect deadline, the response
//! deadline until the headers, the idle deadline between body chunks and
//! the size cap. The cap applies to a success reply and to an error reply.
//!
//! The transport does not apply the total deadline. The caller puts each
//! Rig call under a `tokio` timeout.
//!
//! Each error is a [`TransportError`] in [`Error::Permanent`]. Its text is
//! written by Longhand and has no URL. Use [`TransportError::find`] to get
//! it back from a Rig error.

use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use rig_core::http_client::{
    Error, HttpClientExt, LazyBody, MultipartForm, Request, Response, StreamingResponse,
};
use tokio::time::timeout;
use url::Url;

use crate::client::{Limits, http_client, is_tls_failure, redirect_location, without_url};

/// Why a request through [`Transport`] failed.
#[derive(Debug, thiserror::Error)]
pub enum TransportError {
    /// The endpoint answered with a 3xx status. The transport does not
    /// follow it.
    #[error(
        "the endpoint answered HTTP {status} redirecting to {location}; Longhand follows no redirects"
    )]
    Redirect { status: u16, location: String },
    /// The connection to the endpoint failed, so the endpoint did not
    /// receive the request. Only this kind can be sent again (R3).
    #[error("could not reach the endpoint: {0}")]
    Unreachable(String),
    /// The TLS handshake failed. A new try gets the same failure.
    #[error("the secure connection to the endpoint failed: {0}")]
    Tls(String),
    /// The connection failed after the request was possibly sent.
    #[error("the connection to the endpoint failed: {0}")]
    Connection(String),
    /// The request could not be made, for example from a URL that reqwest
    /// does not accept.
    #[error("the request could not be made: {0}")]
    Request(String),
    #[error("no response from the endpoint within its deadline")]
    ResponseDeadline,
    #[error("no data from the endpoint within its deadline")]
    IdleDeadline,
    #[error("the endpoint's reply exceeded {0} bytes")]
    TooLarge(usize),
    /// Longhand sends no streamed or multipart request.
    #[error("the transport does not send {0} requests")]
    Unsupported(&'static str),
}

impl TransportError {
    /// The transport error in `error`, if `error` came from [`Transport`].
    pub fn find(error: &Error) -> Option<&TransportError> {
        match error {
            Error::Permanent(inner) => inner.downcast_ref(),
            _ => None,
        }
    }

    /// Longhand decides which requests it sends again (see the client's
    /// retry rules). A permanent error tells Rig not to send one again.
    fn into_rig(self) -> Error {
        Error::permanent(self)
    }
}

/// A later context probe can treat a transport error as a missing route.
/// Once the worker refuses a send, keep this update cancelled.
pub(crate) struct LiveGuard {
    allowed: Arc<dyn Fn() -> bool + Send + Sync>,
    cancelled: AtomicBool,
}

impl std::fmt::Debug for LiveGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveGuard").finish_non_exhaustive()
    }
}

impl LiveGuard {
    pub(crate) fn new(allowed: Arc<dyn Fn() -> bool + Send + Sync>) -> Self {
        Self {
            allowed,
            cancelled: AtomicBool::new(false),
        }
    }

    pub(crate) fn refused(&self) -> bool {
        if self.cancelled.load(Ordering::Relaxed) {
            return true;
        }
        if (self.allowed)() {
            return false;
        }
        self.cancelled.store(true, Ordering::Relaxed);
        true
    }
}

/// A Rig HTTP client over one reqwest client, under [`Limits`]. The
/// `total` field of the limits is not used here.
#[derive(Debug, Clone)]
pub struct Transport {
    http: reqwest::Client,
    limits: Limits,
    guard: Option<Arc<LiveGuard>>,
}

// Rig does not expose a per-block cache marker for chat endpoints.
#[derive(Clone, Copy)]
pub(crate) enum Prefix {
    Writer,
    Transcript,
}
tokio::task_local! {pub(crate) static PREFIX: Option<Prefix>;}

fn mark_prefix(request: &mut Request<Bytes>, prefix: Prefix) -> Option<()> {
    use serde_json::{Value, json};
    let mut body: Value = serde_json::from_slice(request.body()).ok()?;
    let user = body["messages"]
        .as_array_mut()?
        .iter_mut()
        .find(|m| m["role"] == "user")?;
    let content = &mut user["content"];
    if let Some(text) = content.as_str() {
        *content = json!([{"type":"text","text":text}]);
    }
    let blocks = content.as_array_mut()?;
    if let Prefix::Transcript = prefix {
        let text = blocks.first()?["text"].as_str()?;
        let (before, after) = text.split_once("</transcript>\n")?;
        let rest = json!({"type":"text","text":after});
        blocks[0]["text"] = json!(format!("{before}</transcript>\n"));
        blocks.insert(1, rest);
    }
    let stable = match prefix {
        Prefix::Writer => blocks.last_mut()?,
        Prefix::Transcript => blocks.first_mut()?,
    };
    stable["cache_control"] = json!({"type":"ephemeral"});
    *request.body_mut() = Bytes::from(serde_json::to_vec(&body).ok()?);
    request.headers_mut().remove("content-length");
    Some(())
}

impl Transport {
    /// A transport with the deadlines and the size cap of a summary request.
    pub fn new() -> Result<Self, TransportError> {
        Self::with_limits(Limits::completion())
    }

    pub fn with_limits(limits: Limits) -> Result<Self, TransportError> {
        Self::build(limits, None, None)
    }

    pub(crate) fn for_endpoint(
        limits: Limits,
        endpoint: &Url,
        guard: Option<Arc<LiveGuard>>,
    ) -> Result<Self, TransportError> {
        Self::build(limits, Some(endpoint), guard)
    }

    fn build(
        limits: Limits,
        endpoint: Option<&Url>,
        guard: Option<Arc<LiveGuard>>,
    ) -> Result<Self, TransportError> {
        let http = http_client(limits.connect, endpoint, guard.is_some())
            .map_err(|e| TransportError::Request(without_url(e)))?;
        Ok(Self {
            http,
            limits,
            guard,
        })
    }

    async fn send_bytes(
        self,
        mut request: Request<Bytes>,
    ) -> Result<Response<LazyBody>, TransportError> {
        if let Ok(Some(prefix)) = PREFIX.try_with(|p| *p) {
            mark_prefix(&mut request, prefix);
        }
        let request = reqwest::Request::try_from(request)
            .map_err(|e| TransportError::Request(without_url(e)))?;
        let Self {
            http,
            limits,
            guard,
        } = self;
        if guard.is_some_and(|guard| guard.refused()) {
            return Err(TransportError::Request("live summary cancelled".into()));
        }
        let response = timeout(limits.response, http.execute(request))
            .await
            .map_err(|_| TransportError::ResponseDeadline)?
            .map_err(|e| {
                // Only a failed connection proves that the endpoint did not
                // receive the request.
                if is_tls_failure(&e) {
                    TransportError::Tls(without_url(e))
                } else if e.is_connect() {
                    TransportError::Unreachable(without_url(e))
                } else {
                    TransportError::Connection(without_url(e))
                }
            })?;
        let status = response.status();
        if status.is_redirection() {
            return Err(TransportError::Redirect {
                status: status.as_u16(),
                location: redirect_location(response.headers()),
            });
        }
        let mut builder = Response::builder()
            .status(status)
            .version(response.version());
        if let Some(headers) = builder.headers_mut() {
            headers.extend(response.headers().clone());
        }
        let body: LazyBody = Box::pin(async move {
            read_body(response, limits)
                .await
                .map_err(TransportError::into_rig)
        });
        builder
            .body(body)
            .map_err(|_| TransportError::Request("the reply headers are not valid".into()))
    }
}

/// Read the whole body under the idle deadline and the size cap.
async fn read_body(
    mut response: reqwest::Response,
    limits: Limits,
) -> Result<Bytes, TransportError> {
    let mut body = Vec::new();
    loop {
        match timeout(limits.idle, response.chunk()).await {
            Err(_) => return Err(TransportError::IdleDeadline),
            Ok(Err(e)) => return Err(TransportError::Connection(without_url(e))),
            Ok(Ok(None)) => return Ok(Bytes::from(body)),
            Ok(Ok(Some(bytes))) => {
                if body.len() + bytes.len() > limits.max_bytes {
                    return Err(TransportError::TooLarge(limits.max_bytes));
                }
                body.extend_from_slice(&bytes);
            }
        }
    }
}

/// A [`Transport`] that keeps the body of the last success reply. The
/// model list of an OpenAI-compatible server is read from that body,
/// because Longhand accepts more list shapes than Rig (see
/// [`crate::models`]).
#[derive(Debug, Clone)]
pub(crate) struct Recording {
    inner: Transport,
    body: Arc<Mutex<Option<Bytes>>>,
}

impl Recording {
    pub(crate) fn new(inner: Transport) -> Self {
        Self {
            inner,
            body: Arc::default(),
        }
    }

    /// The body of the last success reply. `None` when no success reply
    /// came, or its body could not be read.
    pub(crate) fn body(&self) -> Option<Bytes> {
        self.body.lock().ok().and_then(|body| body.clone())
    }
}

impl HttpClientExt for Recording {
    fn send(
        &self,
        req: Request<Bytes>,
    ) -> impl Future<Output = Result<Response<LazyBody>, Error>> + Send + 'static {
        let sending = self.inner.send(req);
        let slot = Arc::clone(&self.body);
        async move {
            let response = sending.await?;
            let success = response.status().is_success();
            Ok(response.map(|body| -> LazyBody {
                Box::pin(async move {
                    let bytes = body.await?;
                    if success && let Ok(mut kept) = slot.lock() {
                        *kept = Some(bytes.clone());
                    }
                    Ok(bytes)
                })
            }))
        }
    }

    fn send_multipart(
        &self,
        req: Request<MultipartForm>,
    ) -> impl Future<Output = Result<Response<LazyBody>, Error>> + Send + 'static {
        self.inner.send_multipart(req)
    }

    fn send_streaming(
        &self,
        req: Request<Bytes>,
    ) -> impl Future<Output = Result<StreamingResponse, Error>> + Send {
        self.inner.send_streaming(req)
    }
}

impl HttpClientExt for Transport {
    fn send(
        &self,
        req: Request<Bytes>,
    ) -> impl Future<Output = Result<Response<LazyBody>, Error>> + Send + 'static {
        let transport = self.clone();
        async move {
            transport
                .send_bytes(req)
                .await
                .map_err(TransportError::into_rig)
        }
    }

    fn send_multipart(
        &self,
        _req: Request<MultipartForm>,
    ) -> impl Future<Output = Result<Response<LazyBody>, Error>> + Send + 'static {
        std::future::ready(Err(TransportError::Unsupported("multipart").into_rig()))
    }

    fn send_streaming(
        &self,
        _req: Request<Bytes>,
    ) -> impl Future<Output = Result<StreamingResponse, Error>> + Send {
        std::future::ready(Err(TransportError::Unsupported("streamed").into_rig()))
    }
}
