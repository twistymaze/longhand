//! The chat-completions client: redirects, deadlines, credentials, errors.

mod common;

use std::collections::HashMap;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use common::{Reply, completion, serve};
use summarize::client::{Label, Message, RequestKind};
use summarize::{Client, Endpoint, Limits, ModelList, Provider, SummarizeError, list_models};

fn endpoint(base: &str, credential: Option<&str>) -> Endpoint {
    Endpoint {
        provider: Provider::Custom,
        base_url: base.into(),
        model: "m".into(),
        credential: credential.map(str::to_string),
    }
}

fn label() -> Label {
    Label::note("s1", RequestKind::Writer)
}

fn hello() -> Vec<Message> {
    vec![Message {
        role: "user",
        content: "hello".into(),
    }]
}

#[tokio::test]
async fn loopback_provider_bypasses_the_system_proxy() {
    const PROXY_TEST: &str = "LONGHAND_TEST_HTTP_PROXY";
    const REMOTE: &str = "http://provider.invalid/v1";
    if std::env::var_os(PROXY_TEST).is_none() {
        let proxy = serve(HashMap::from([(
            "http://provider.invalid/v1/probe",
            Reply::Json(200, r#""proxy""#.into()),
        )]))
        .await;
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "loopback_provider_bypasses_the_system_proxy",
                "--nocapture",
            ])
            .env(PROXY_TEST, "1")
            .env("HTTP_PROXY", proxy.base.trim_end_matches("/v1"))
            .env("NO_PROXY", "no-proxy.invalid")
            .env_remove("REQUEST_METHOD")
            .spawn()
            .unwrap();
        let status = tokio::task::spawn_blocking(move || child.wait())
            .await
            .unwrap()
            .unwrap();
        assert!(status.success(), "{status}");
        return;
    }

    let remote = Client::new(endpoint(REMOTE, None)).unwrap();
    let reply = remote
        .probe_json(&label(), &remote.api_url("probe"))
        .await
        .expect("remote request must reach the proxy");
    assert_eq!(reply, "proxy");

    let provider = serve(HashMap::from([
        (
            "/v1/chat/completions",
            Reply::Json(200, completion("local")),
        ),
        (
            "/v1/models",
            Reply::Json(200, r#"{"data":[{"id":"m"}]}"#.into()),
        ),
        ("/v1/probe", Reply::Json(200, r#""local""#.into())),
    ]))
    .await;
    let local = Client::new(endpoint(&provider.base, None)).unwrap();
    let reply = local
        .complete(&label(), &hello(), 100, None)
        .await
        .expect("loopback summary must reach the provider directly");
    assert_eq!(reply.text, "local");
    assert_eq!(
        list_models(&local).await,
        ModelList::Listed {
            ids: vec!["m".into()]
        }
    );
    let reply = local
        .probe_json(&label(), &local.api_url("probe"))
        .await
        .expect("loopback probe must reach the provider directly");
    assert_eq!(reply, "local");
}

#[tokio::test]
async fn a_redirect_is_a_typed_failure_and_nothing_reaches_its_target() {
    let target = serve(HashMap::from([(
        "/v1/chat/completions",
        Reply::Json(200, completion("stolen")),
    )]))
    .await;
    let mock = serve(HashMap::from([(
        "/v1/chat/completions",
        Reply::Redirect(307, format!("{}/chat/completions", target.base)),
    )]))
    .await;
    let client = Client::new(endpoint(&mock.base, Some("secret"))).unwrap();
    let err = client
        .complete(&label(), &hello(), 100, None)
        .await
        .unwrap_err();
    let SummarizeError::Redirect { status, location } = &err else {
        panic!("{err:?}");
    };
    assert_eq!(*status, 307);
    assert!(location.starts_with(&target.base));
    assert!(target.seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_request_waits_for_the_endpoint_to_come_back_after_a_network_failure() {
    // A Mac that wakes from sleep can have no network for some seconds. The
    // request tries again after each wait, and the endpoint answers later.
    // The retry waits add up to a hang limit of 60 s.
    let (socket, port) = common::closed_socket();
    let client = Client::new(endpoint(&format!("http://127.0.0.1:{port}/v1"), None))
        .unwrap()
        .with_retry_waits(vec![Duration::from_millis(50); 1_200]);
    tokio::spawn(async move {
        // Until then, each connection is refused.
        tokio::time::sleep(Duration::from_millis(300)).await;
        let listener = socket.listen(1024).unwrap();
        // The server task owns the listener and keeps it open.
        common::serve_on(
            listener,
            HashMap::from([("/v1/chat/completions", Reply::Json(200, completion("back")))]),
        );
    });
    let reply = client
        .complete(&label(), &hello(), 100, None)
        .await
        .unwrap();
    assert_eq!(reply.text, "back");
}

#[tokio::test]
async fn a_connection_that_closes_before_the_answer_is_not_sent_again() {
    // The endpoint read the request, so the model can be at work on it.
    use tokio::io::AsyncReadExt;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let connections = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = Arc::clone(&connections);
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let mut buf = [0u8; 8192];
            let _ = socket.read(&mut buf).await;
            drop(socket);
        }
    });
    let client = Client::new(endpoint(&base, None))
        .unwrap()
        .with_retry_waits(vec![Duration::from_millis(10); 3]);
    let err = client
        .complete(&label(), &hello(), 100, None)
        .await
        .unwrap_err();
    assert!(matches!(err, SummarizeError::Transport(_)), "{err:?}");
    assert_eq!(connections.load(std::sync::atomic::Ordering::SeqCst), 1);
    // The error names the cause, not only "error sending request".
    let SummarizeError::Transport(text) = err else {
        unreachable!()
    };
    assert!(text.starts_with("error sending request: "), "{text}");
}

#[tokio::test]
async fn a_tls_failure_is_not_sent_again() {
    // A server that answers plain HTTP to an https URL fails the TLS
    // handshake. A retry gets the same failure, so the user must see the
    // error at once.
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("https://{}/v1", listener.local_addr().unwrap());
    let connections = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = Arc::clone(&connections);
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let mut buf = [0u8; 8192];
            let _ = socket.read(&mut buf).await;
            let _ = socket.write_all(b"HTTP/1.1 400 X\r\n\r\n").await;
            drop(socket);
        }
    });
    let client = Client::new(endpoint(&base, None))
        .unwrap()
        .with_retry_waits(vec![Duration::from_millis(10); 3]);
    let err = client
        .complete(&label(), &hello(), 100, None)
        .await
        .unwrap_err();
    assert!(matches!(err, SummarizeError::Transport(_)), "{err:?}");
    assert_eq!(connections.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_request_with_no_retry_waits_fails_at_once_without_the_network() {
    let client = Client::new(endpoint(&common::closed_base(), None)).unwrap();
    let err = client
        .complete(&label(), &hello(), 100, None)
        .await
        .unwrap_err();
    assert!(matches!(err, SummarizeError::Transport(_)), "{err:?}");
}

#[tokio::test]
async fn a_reply_that_breaks_after_it_starts_is_not_sent_again() {
    // The endpoint received the prompt and began to answer. A new try would
    // make the model write the reply again.
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let connections = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = Arc::clone(&connections);
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let mut buf = [0u8; 8192];
            let _ = socket.read(&mut buf).await;
            let _ = socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n{\"cho")
                .await;
            drop(socket);
        }
    });
    let client = Client::new(endpoint(&base, None))
        .unwrap()
        .with_retry_waits(vec![Duration::from_millis(10); 3]);
    let err = client
        .complete(&label(), &hello(), 100, None)
        .await
        .unwrap_err();
    assert!(matches!(err, SummarizeError::Transport(_)), "{err:?}");
    assert_eq!(connections.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_request_that_reaches_the_endpoint_is_not_sent_again() {
    // Only a failure to reach the endpoint is tried again. An answer, also
    // an error status, is the result.
    let mock = serve(HashMap::from([(
        "/v1/chat/completions",
        Reply::Json(500, r#"{"error":"down"}"#.into()),
    )]))
    .await;
    let client = Client::new(endpoint(&mock.base, None))
        .unwrap()
        .with_retry_waits(vec![Duration::from_millis(10); 3]);
    let err = client
        .complete(&label(), &hello(), 100, None)
        .await
        .unwrap_err();
    assert!(
        matches!(err, SummarizeError::Http { status: 500, .. }),
        "{err:?}"
    );
    assert_eq!(mock.seen.lock().unwrap().len(), 1);
}

/// A responder that answers the first `limited` requests with 429 and the
/// header lines `headers`, and the next requests with a summary.
fn rate_limited(limited: usize, headers: &'static str) -> Reply {
    limited_with(limited, headers, r#"{"error":{"message":"rate limited"}}"#)
}

/// [`rate_limited`] with the 429 body `body`.
fn limited_with(limited: usize, headers: &'static str, body: &'static str) -> Reply {
    let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    Reply::Await(Arc::new(move |_| {
        let k = count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Box::pin(async move {
            if k < limited {
                common::Answer {
                    status: 429,
                    headers: headers.into(),
                    body: body.into(),
                }
            } else {
                common::Answer {
                    status: 200,
                    headers: String::new(),
                    body: completion("After the limit."),
                }
            }
        })
    }))
}

/// Covers KTD9: a 429 reply is sent again after its `Retry-After` value,
/// not after the retry wait. The wait of one hour shows that the client
/// used the header.
#[tokio::test]
async fn a_rate_limited_request_is_sent_again_after_its_retry_after_value() {
    let mock = serve(HashMap::from([(
        "/v1/chat/completions",
        rate_limited(1, "Retry-After: 0\r\n"),
    )]))
    .await;
    let client = Client::new(endpoint(&mock.base, None))
        .unwrap()
        .with_retry_waits(vec![Duration::from_secs(3600); 3]);
    let reply = client
        .complete(&label(), &hello(), 100, None)
        .await
        .unwrap();
    assert_eq!(reply.text, "After the limit.");
    assert_eq!(mock.seen.lock().unwrap().len(), 2);
}

/// Covers KTD9: a 429 reply with no `Retry-After` header is sent again
/// after the retry waits, and fails when the waits are used up.
#[tokio::test]
async fn a_rate_limited_request_with_no_header_uses_the_retry_waits() {
    let mock = serve(HashMap::from([(
        "/v1/chat/completions",
        rate_limited(2, ""),
    )]))
    .await;
    let client = Client::new(endpoint(&mock.base, None))
        .unwrap()
        .with_retry_waits(vec![Duration::ZERO; 2]);
    let reply = client
        .complete(&label(), &hello(), 100, None)
        .await
        .unwrap();
    assert_eq!(reply.text, "After the limit.");
    assert_eq!(mock.seen.lock().unwrap().len(), 3);

    let mock = serve(HashMap::from([(
        "/v1/chat/completions",
        rate_limited(3, ""),
    )]))
    .await;
    let client = Client::new(endpoint(&mock.base, None))
        .unwrap()
        .with_retry_waits(vec![Duration::ZERO; 2]);
    let err = client
        .complete(&label(), &hello(), 100, None)
        .await
        .unwrap_err();
    assert!(
        matches!(err, SummarizeError::Http { status: 429, .. }),
        "{err:?}"
    );
    assert_eq!(mock.seen.lock().unwrap().len(), 3);
}

/// A 200 reply whose body is an error with the numeric code `code`, for
/// the first request, and a summary for the next requests. OpenRouter and
/// llama.cpp send such replies.
fn in_band_error_once(code: u16) -> Reply {
    let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    Reply::Await(Arc::new(move |_| {
        let k = count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Box::pin(async move {
            common::Answer {
                status: 200,
                headers: String::new(),
                body: if k == 0 {
                    format!(r#"{{"error":{{"code":{code},"message":"upstream said no"}}}}"#)
                } else {
                    completion("After the error.")
                },
            }
        })
    }))
}

/// A rate limit inside a 200 body gets the retry of a 429 reply.
#[tokio::test]
async fn a_rate_limit_inside_a_success_reply_is_sent_again_after_the_retry_wait() {
    let mock = serve(HashMap::from([(
        "/v1/chat/completions",
        in_band_error_once(429),
    )]))
    .await;
    let client = Client::new(endpoint(&mock.base, None))
        .unwrap()
        .with_retry_waits(vec![Duration::ZERO; 2]);
    let reply = client
        .complete(&label(), &hello(), 100, None)
        .await
        .unwrap();
    assert_eq!(reply.text, "After the error.");
    assert_eq!(mock.seen.lock().unwrap().len(), 2);
}

/// Another error code inside a 200 body is the HTTP error of that code.
#[tokio::test]
async fn an_error_code_inside_a_success_reply_is_the_http_error_of_that_code() {
    let mock = serve(HashMap::from([(
        "/v1/chat/completions",
        in_band_error_once(502),
    )]))
    .await;
    let err = Client::new(endpoint(&mock.base, None))
        .unwrap()
        .with_retry_waits(vec![Duration::ZERO; 2])
        .complete(&label(), &hello(), 100, None)
        .await
        .unwrap_err();
    assert!(
        matches!(err, SummarizeError::Http { status: 502, .. }),
        "{err:?}"
    );
}

/// A 429 reply that names a quota fails at once: a new try gets the same
/// reply until the user changes the account.
#[tokio::test]
async fn a_rate_limited_request_that_names_a_quota_is_not_sent_again() {
    for body in [
        r#"{"error":{"type":"insufficient_quota","message":"You exceeded your current quota"}}"#,
        r#"{"error":{"status":"RESOURCE_EXHAUSTED","message":"Quota exceeded for metric"}}"#,
    ] {
        let mock = serve(HashMap::from([(
            "/v1/chat/completions",
            limited_with(1, "", body),
        )]))
        .await;
        let client = Client::new(endpoint(&mock.base, None))
            .unwrap()
            .with_retry_waits(vec![Duration::ZERO; 3]);
        let err = client
            .complete(&label(), &hello(), 100, None)
            .await
            .unwrap_err();
        assert!(
            matches!(err, SummarizeError::Http { status: 429, .. }),
            "{err:?}"
        );
        assert_eq!(mock.seen.lock().unwrap().len(), 1, "{body}");
    }
}

/// A 429 reply that asks for a wait longer than `MAX_RETRY_AFTER` fails at
/// once, so that a summary does not stop for hours.
#[tokio::test]
async fn a_rate_limited_request_with_a_long_retry_after_is_not_sent_again() {
    let mock = serve(HashMap::from([(
        "/v1/chat/completions",
        rate_limited(1, "Retry-After: 121\r\n"),
    )]))
    .await;
    let client = Client::new(endpoint(&mock.base, None))
        .unwrap()
        .with_retry_waits(vec![Duration::ZERO; 3]);
    let err = client
        .complete(&label(), &hello(), 100, None)
        .await
        .unwrap_err();
    assert!(
        matches!(err, SummarizeError::Http { status: 429, .. }),
        "{err:?}"
    );
    assert_eq!(mock.seen.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn an_endpoint_that_never_answers_hits_the_deadline() {
    let mock = serve(HashMap::from([("/v1/chat/completions", Reply::Hang)])).await;
    // Only the response deadline is short, so only it can fire.
    let quick = Limits {
        connect: Duration::from_secs(60),
        response: Duration::from_millis(300),
        idle: Duration::from_secs(60),
        total: Duration::from_secs(60),
        max_bytes: 1 << 20,
    };
    // Retry waits are set: a deadline must not send the request again (R8).
    let client = Client::with_limits(endpoint(&mock.base, None), quick, quick)
        .unwrap()
        .with_retry_waits(vec![Duration::from_millis(10); 3]);
    let err = client
        .complete(&label(), &hello(), 100, None)
        .await
        .unwrap_err();
    assert!(
        matches!(err, SummarizeError::Deadline("response")),
        "{err:?}"
    );
    assert_eq!(mock.seen.lock().unwrap().len(), 1);
}

#[test]
fn a_completion_waits_30_minutes_for_the_reply() {
    // A slow model can take more than 10 minutes to write a summary (R7).
    // The connect and idle deadlines do not change (KTD7).
    let limits = Limits::completion();
    assert_eq!(limits.response, Duration::from_secs(30 * 60));
    assert_eq!(limits.total, Duration::from_secs(32 * 60));
    assert_eq!(limits.connect, Duration::from_secs(10));
    assert_eq!(limits.idle, Duration::from_secs(60));
}

/// [`Limits::completion`] with one minute as `minute`.
fn scaled(limits: Limits, minute: Duration) -> Limits {
    let scale = |d: Duration| minute.mul_f64(d.as_secs_f64() / 60.0);
    Limits {
        connect: limits.connect,
        response: scale(limits.response),
        idle: scale(limits.idle),
        total: scale(limits.total),
        max_bytes: limits.max_bytes,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reply_slower_than_the_old_limit_arrives_within_the_new_limit() {
    // One minute is 500 ms. The old limits (response 10 min, total 15 min)
    // become 5 s and 7.5 s. The new limits become 15 s and 16 s. The
    // endpoint holds each reply until the test opens the gate.
    let minute = Duration::from_millis(500);
    let gate = common::Gate::default();
    let mock = serve(HashMap::from([(
        "/v1/chat/completions",
        Reply::Gated(gate.clone(), Box::new(Reply::Json(200, completion("slow")))),
    )]))
    .await;
    let old = scaled(
        Limits {
            response: Duration::from_secs(600),
            total: Duration::from_secs(900),
            ..Limits::completion()
        },
        minute,
    );
    let client = Client::with_limits(endpoint(&mock.base, None), old, Limits::probe()).unwrap();
    let err = client
        .complete(&label(), &hello(), 100, None)
        .await
        .unwrap_err();
    assert!(
        matches!(err, SummarizeError::Deadline("response")),
        "{err:?}"
    );

    let client = Client::with_limits(
        endpoint(&mock.base, None),
        scaled(Limits::completion(), minute),
        Limits::probe(),
    )
    .unwrap();
    let request = tokio::spawn(async move { client.complete(&label(), &hello(), 100, None).await });
    // The reply comes after the old response limit, counted from the time
    // that the endpoint read the request. The new limit is 10 s longer.
    mock.requests(2).await;
    tokio::time::sleep(old.response).await;
    gate.open();
    let reply = request.await.unwrap().unwrap();
    assert_eq!(reply.text, "slow");
}

#[tokio::test]
async fn the_credential_goes_only_as_a_bearer_to_the_configured_endpoint() {
    let mock = serve(HashMap::from([(
        "/v1/chat/completions",
        Reply::Json(200, completion("fine")),
    )]))
    .await;
    let with = Client::new(endpoint(&mock.base, Some("sk-test"))).unwrap();
    assert_eq!(
        with.complete(&label(), &hello(), 100, None)
            .await
            .unwrap()
            .text,
        "fine"
    );
    let without = Client::new(endpoint(&mock.base, None)).unwrap();
    without
        .complete(&label(), &hello(), 100, None)
        .await
        .unwrap();
    let seen = mock.seen.lock().unwrap();
    assert_eq!(seen[0].authorization.as_deref(), Some("Bearer sk-test"));
    assert_eq!(seen[1].authorization, None);
    assert!(seen[0].body.contains("\"max_tokens\":100"));
}

#[tokio::test]
async fn a_context_rejection_is_pressure_and_a_cut_off_reply_is_not() {
    let mock = serve(HashMap::from([(
        "/v1/chat/completions",
        Reply::Json(
            400,
            r#"{"error":{"message":"This model's maximum context length is 8192 tokens"}}"#.into(),
        ),
    )]))
    .await;
    let err = Client::new(endpoint(&mock.base, None))
        .unwrap()
        .complete(&label(), &hello(), 100, None)
        .await
        .unwrap_err();
    assert!(err.is_context_pressure(), "{err:?}");

    let cut = serve(HashMap::from([(
        "/v1/chat/completions",
        Reply::Json(
            200,
            r#"{"choices":[{"message":{"content":"half"},"finish_reason":"length"}]}"#.into(),
        ),
    )]))
    .await;
    let err = Client::new(endpoint(&cut.base, None))
        .unwrap()
        .complete(&label(), &hello(), 100, None)
        .await
        .unwrap_err();
    assert!(matches!(err, SummarizeError::ReplyCutOff));
    assert!(
        !err.is_context_pressure(),
        "the prompt fit; the reply needs room"
    );
}

#[tokio::test]
async fn a_model_refusing_max_tokens_is_asked_again_with_max_completion_tokens() {
    let reply = Reply::With(Arc::new(|body: &str| {
        if body.contains("\"max_tokens\"") {
            (
                400,
                r#"{"error":{"message":"Unsupported parameter: 'max_tokens'. Use 'max_completion_tokens' instead."}}"#.into(),
            )
        } else {
            (200, completion("ok"))
        }
    }));
    let mock = serve(HashMap::from([("/v1/chat/completions", reply)])).await;
    let text = Client::new(endpoint(&mock.base, None))
        .unwrap()
        .complete(&label(), &hello(), 50, None)
        .await
        .unwrap()
        .text;
    assert_eq!(text, "ok");
    assert_eq!(mock.seen.lock().unwrap().len(), 2);
}

/// KTD3: a 400 that names a smaller output cap sends the request once more
/// with that cap, and the next request to the model starts at it.
#[tokio::test]
async fn a_refused_output_cap_is_sent_again_with_the_named_cap_and_remembered() {
    let reply = Reply::With(Arc::new(|body: &str| {
        let v: serde_json::Value = serde_json::from_str(body).unwrap();
        if v["max_tokens"].as_u64().unwrap_or(0) > 8_192 {
            (
                400,
                r#"{"error":{"message":"max_tokens: 16384 > 8192, which is the maximum allowed number of output tokens for claude-3-5-sonnet-20241022"}}"#.into(),
            )
        } else {
            (200, completion("ok"))
        }
    }));
    let mock = serve(HashMap::from([("/v1/chat/completions", reply)])).await;
    let client = Client::new(endpoint(&mock.base, None)).unwrap();
    assert_eq!(client.output_max(), None);
    let text = client
        .complete(&label(), &hello(), 16_384, None)
        .await
        .unwrap()
        .text;
    assert_eq!(text, "ok");
    assert_eq!(client.output_max(), Some(8_192));
    // A new client to the same model starts at the remembered cap.
    let again = Client::new(endpoint(&mock.base, None)).unwrap();
    assert_eq!(again.output_max(), Some(8_192));
    again
        .complete(&label(), &hello(), 16_384, None)
        .await
        .unwrap();
    let caps: Vec<u64> = mock
        .seen
        .lock()
        .unwrap()
        .iter()
        .map(|s| {
            serde_json::from_str::<serde_json::Value>(&s.body).unwrap()["max_tokens"]
                .as_u64()
                .unwrap()
        })
        .collect();
    assert_eq!(caps, [16_384, 8_192, 8_192]);
}

#[test]
fn plain_http_to_another_machine_is_flagged_and_loopback_is_not() {
    let flagged = |url: &str| {
        Client::new(endpoint(url, None))
            .unwrap()
            .crosses_network_unencrypted()
    };
    assert!(flagged("http://192.168.1.20:1234/v1"));
    assert!(flagged("http://gpu-box.local/v1"));
    assert!(flagged("http://notlocalhost/v1"));
    assert!(flagged("http://localhost.example.com/v1"));
    assert!(flagged("http://128.0.0.1/v1"));
    assert!(flagged("http://[::2]/v1"));
    assert!(!flagged("http://localhost:1234/v1"));
    assert!(!flagged("http://localhost.:11434/v1"));
    assert!(!flagged("http://model.LOCALHOST:1234/v1"));
    assert!(!flagged("http://foo.localhost./v1"));
    assert!(!flagged("http://127.0.0.1:8080/v1"));
    assert!(!flagged("http://127.255.255.254/v1"));
    assert!(!flagged("http://[::1]/v1"));
    assert!(!flagged("https://api.example.com/v1"));
    assert!(matches!(
        Client::new(endpoint("ftp://x/v1", None)),
        Err(SummarizeError::BadUrl(_))
    ));
}
