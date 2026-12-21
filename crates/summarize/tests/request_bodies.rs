//! The raw summary request body of each provider preset is the same, byte
//! for byte, as the body that rig-core 0.44 sent. The fixtures in
//! `golden/request-bodies/` hold those bodies. A dependency update that
//! changes a field, a value or the key order fails here.

mod common;

use std::collections::HashMap;

use common::{Reply, anthropic_reply, chat_reply, gemini_reply, ollama_reply, serve};
use summarize::client::{Label, Message, RequestKind};
use summarize::{Client, Endpoint, Provider};

/// The raw body of one summary request for `provider`, sent to a server
/// that answers on `path` with `reply`.
async fn body_of(provider: Provider, path: &'static str, reply: String) -> String {
    let mock = serve(HashMap::from([(path, Reply::Json(200, reply))])).await;
    let base = match provider {
        // Gemini's paths start at the server root.
        Provider::Gemini => mock.base.trim_end_matches("/v1").to_string(),
        _ => mock.base.clone(),
    };
    let endpoint = Endpoint {
        provider,
        base_url: base,
        model: "m".into(),
        credential: Some("k".into()),
    };
    let messages = vec![
        Message {
            role: "system",
            content: "the rules".into(),
        },
        Message {
            role: "user",
            content: "hello".into(),
        },
    ];
    Client::new(endpoint)
        .unwrap()
        .complete(
            &Label::note("s1", RequestKind::Writer),
            &messages,
            100,
            Some(4096),
        )
        .await
        .unwrap();
    let seen = mock.seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    seen[0].body.clone()
}

#[tokio::test]
async fn each_preset_sends_the_same_body_as_before() {
    let cases = [
        (
            Provider::Custom,
            "/v1/chat/completions",
            chat_reply("fine", "stop"),
            include_str!("golden/request-bodies/custom.json"),
        ),
        (
            Provider::OpenAi,
            "/v1/chat/completions",
            chat_reply("fine", "stop"),
            include_str!("golden/request-bodies/openai.json"),
        ),
        (
            Provider::OpenRouter,
            "/v1/chat/completions",
            chat_reply("fine", "stop"),
            include_str!("golden/request-bodies/openrouter.json"),
        ),
        (
            Provider::LmStudio,
            "/v1/chat/completions",
            chat_reply("fine", "stop"),
            include_str!("golden/request-bodies/lm-studio.json"),
        ),
        (
            Provider::Anthropic,
            "/v1/messages",
            anthropic_reply("fine", "end_turn"),
            include_str!("golden/request-bodies/anthropic.json"),
        ),
        (
            Provider::Gemini,
            "/v1beta/models/m:generateContent",
            gemini_reply("fine", "STOP"),
            include_str!("golden/request-bodies/gemini.json"),
        ),
        (
            Provider::Ollama,
            "/api/chat",
            ollama_reply("fine", "stop"),
            include_str!("golden/request-bodies/ollama.json"),
        ),
    ];
    for (provider, path, reply, before) in cases {
        let body = body_of(provider, path, reply).await;
        assert_eq!(body, before, "{provider:?}");
    }
}

#[tokio::test]
async fn writer_and_title_share_cache_markers_only_on_compatible_claude_routes() {
    use serde_json::Value;
    for (provider, model, expected) in [
        (Provider::Custom, "claude-haiku-5-5", 1),
        (Provider::Custom, "gpt-6.1-terra", 0),
        (Provider::OpenRouter, "anthropic/claude-haiku-5-5", 1),
        (Provider::Anthropic, "claude-haiku-5-5", 1),
        (Provider::OpenRouter, "openai/gpt-6.1-terra", 0),
    ] {
        let (path, reply) = if provider == Provider::Anthropic {
            ("/v1/messages", anthropic_reply("fine", "end_turn"))
        } else {
            ("/v1/chat/completions", chat_reply("fine", "stop"))
        };
        let mock = serve(HashMap::from([(path, Reply::Json(200, reply))])).await;
        let tool = rig_core::completion::ToolDefinition::new(
            rig_core::message::ToolName::new("get_note").unwrap(),
            "Read one note.",
            serde_json::json!({"type":"object","properties":{}}),
        );
        let client = Client::new(Endpoint {
            provider,
            base_url: mock.base.clone(),
            model: model.into(),
            credential: Some("k".into()),
        })
        .unwrap()
        .with_prompt_cache(true, true)
        .with_title_tools(vec![tool.clone()]);
        let writer = vec![
            Message {
                role: "system",
                content: "the rules".into(),
            },
            Message {
                role: "user",
                content: "hello".into(),
            },
        ];
        let title = summarize::prompts::title_turn(&writer, "summary", "title", "");
        let turn = summarize::AgentTurn {
            preamble: writer[0].content.clone(),
            history: vec![],
            prompt: rig_core::completion::Message::user(writer[1].content.clone()),
            tools: vec![tool],
            max_tokens: 100,
            num_ctx: None,
        };
        client
            .agent_turn(&Label::note("n", RequestKind::Writer), &turn)
            .await
            .unwrap();
        client
            .complete(&Label::note("n", RequestKind::Title), &title, 100, None)
            .await
            .unwrap();
        let seen = mock.seen.lock().unwrap();
        let mut prefixes = vec![];
        let native = provider == Provider::Anthropic;
        for (index, request) in seen.iter().enumerate() {
            let expected = if native && index == 1 { 0 } else { expected };
            assert_eq!(request.body.matches("cache_control").count(), expected);
            let body: Value = serde_json::from_str(&request.body).unwrap();
            let user = body["messages"]
                .as_array()
                .unwrap()
                .iter()
                .find(|m| m["role"] == "user")
                .unwrap();
            if expected == 1 {
                assert_eq!(user["content"][0]["cache_control"]["type"], "ephemeral");
            }
            prefixes.push(user.clone());
        }
        if !native {
            assert_eq!(prefixes[0], prefixes[1]);
        }
        let writer: Value = serde_json::from_str(&seen[0].body).unwrap();
        let title: Value = serde_json::from_str(&seen[1].body).unwrap();
        if expected == 1 && !native {
            assert_eq!(writer["tools"], title["tools"]);
            assert!(title["tool_choice"] == "none" || title["tool_choice"]["type"] == "none");
        } else {
            assert!(title["tools"].is_null());
        }
    }
}
