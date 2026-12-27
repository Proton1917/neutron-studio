//! Apply renderer selections only after the protocol has set its required fields.
use crate::{
    model::{ModelConfig, Protocol},
    responses,
};
use serde_json::{Value, json};

pub(crate) fn route(model: &ModelConfig) -> Result<Protocol, String> {
    if responses::is_persistent(model) {
        return Ok(Protocol::Responses);
    }
    if model.protocol != Protocol::OpenRouter {
        return Ok(model.protocol);
    }
    match model
        .options
        .as_ref()
        .and_then(|v| v.get("openRouterProtocol"))
    {
        None => Ok(Protocol::OpenRouter),
        Some(Value::String(s)) if s == "openai-chat-completions" => Ok(Protocol::OpenRouter),
        Some(Value::String(s)) if s == "openai-responses" => Ok(Protocol::Responses),
        Some(Value::String(s)) if s == "anthropic-messages" => Ok(Protocol::Anthropic),
        _ => Err("OpenRouter 接口无效，请重新选择模型的对话协议".into()),
    }
}

pub(super) fn apply(model: &ModelConfig, route: Protocol, body: &mut Value) -> Result<(), String> {
    let Some(options) = &model.options else {
        return Ok(());
    };
    if let Some(top_p) = options.get("topP") {
        if !top_p.as_f64().is_some_and(|n| (0.0..=1.0).contains(&n)) {
            return Err("Top P 必须介于 0 和 1 之间".into());
        }
        body["top_p"] = top_p.clone();
    }
    if let Some(tier) = options["serviceTier"].as_str() {
        if !matches!(
            tier,
            "auto" | "default" | "standard_only" | "priority" | "fast" | "ultrafast" | "flex"
        ) {
            return Err("所选服务档位无效，请检查模型的响应设置".into());
        }
        body["service_tier"] = json!(tier);
    }
    if route == Protocol::Responses
        && body["reasoning"].is_object()
        && body["reasoning"]["effort"] != "none"
        && let Some(summary) = options["reasoningSummary"].as_str()
    {
        if !matches!(summary, "auto" | "concise" | "detailed") {
            return Err("请检查推理摘要设置".into());
        }
        body["reasoning"]["summary"] = json!(summary);
    }
    if let Some(params) = options["customParameters"].as_object() {
        for (key, value) in params {
            let field = match key.as_str() {
                "frequencyPenalty" | "frequency_penalty" => "frequency_penalty",
                "presencePenalty" | "presence_penalty" => "presence_penalty",
                "topK" | "top_k" => "top_k",
                "stopSequences" | "stop" | "stop_sequences" => {
                    if route == Protocol::Anthropic {
                        "stop_sequences"
                    } else {
                        "stop"
                    }
                }
                "seed" | "min_p" | "repetition_penalty" | "logit_bias" | "logprobs"
                | "top_logprobs" | "response_format" => key,
                _ => {
                    return Err(format!(
                        "当前对话接口不支持自定义参数「{key}」，请在助手设置中移除。"
                    ));
                }
            };
            body[field] = value.clone();
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        model::{Request, Turn},
        provider::Decoder,
    };

    fn model(protocol: &str, name: &str) -> Request {
        Request {
            model: ModelConfig {
                protocol: Protocol::OpenRouter,
                model: name.into(),
                endpoint: "http://127.0.0.1:9810/api/v1".into(),
                options: Some(json!({"openRouterProtocol":protocol,"serviceTier":"flex"})),
                provider: Some(json!({"only":["fixed"],"order":["fixed"],"allow_fallbacks":false})),
                ..Default::default()
            },
            turns: vec![Turn {
                text: "求和".into(),
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    #[test]
    fn router_protocol_keeps_upstream_identity_and_matching_decoder() {
        for (protocol, path) in [
            ("openai-chat-completions", "chat/completions"),
            ("openai-responses", "responses"),
            ("anthropic-messages", "messages"),
        ] {
            let req = model(protocol, "anthropic/claude-sonnet-5.5");
            let (wire, decoder) = Decoder::open(&req, "loopback-only").unwrap();
            assert_eq!(wire.url, format!("http://127.0.0.1:9810/api/v1/{path}"));
            assert!(
                wire.headers
                    .contains(&("X-OpenRouter-Title".into(), "Neutron Studio".into()))
            );
            assert!(
                wire.headers
                    .contains(&("Authorization".into(), "Bearer loopback-only".into()))
            );
            assert!(!wire.headers.iter().any(|(k, _)| k == "x-api-key"));
            assert_eq!(wire.body["provider"], *req.model.provider.as_ref().unwrap());
            assert_eq!(wire.body["service_tier"], "flex");
            assert_eq!(wire.body["model"], req.model.model);
            match decoder {
                Decoder::Chat(_) => assert_eq!(path, "chat/completions"),
                Decoder::Responses(_) => assert_eq!(path, "responses"),
                Decoder::Anthropic(_) => {
                    assert_eq!(path, "messages");
                    assert_eq!(wire.body["max_tokens"], 128000);
                }
                Decoder::Xai(_) => panic!("unexpected xAI decoder"),
            }
        }
    }

    #[test]
    fn persistent_overrides_router_protocol_and_keeps_user_summary() {
        let mut req = model("anthropic-messages", "openai/gpt-6.3-astra");
        req.model.effort = Some("pro".into());
        req.model.options.as_mut().unwrap()["reasoningSummary"] = json!("detailed");
        let (wire, decoder) = Decoder::open(&req, "").unwrap();
        assert!(matches!(decoder, Decoder::Responses(_)));
        assert!(wire.url.ends_with("/responses"));
        assert_eq!(
            wire.body["reasoning"],
            json!({"experimental":{"persistent":{"deadline":"24h"}},"summary":"detailed"})
        );
        assert_eq!(wire.body["tools"], json!([{"type":"clock"}]));
    }

    #[test]
    fn hosted_search_keeps_local_tools_and_uses_the_selected_wire_protocol() {
        let mut req = model(
            "openai-chat-completions",
            "deepseek/deepseek-v4.1-flash-1214",
        );
        req.model.tools = true;
        req.tools.push(crate::model::Tool {
            name: "math".into(),
            ..Default::default()
        });
        let web = json!({"maxResults":7,"excludedDomains":["example.org"],"fetch":true,"contextSize":"low"});
        req.model.options = Some(json!({"webSearch":web}));
        let (router, _) = Decoder::open(&req, "").unwrap();
        assert_eq!(router.body["tools"][0]["function"]["name"], "math");
        assert_eq!(
            router.body["tools"][1],
            json!({"type":"openrouter:web_search","max_results":7,"excluded_domains":["example.org"]})
        );
        assert_eq!(router.body["tools"][2]["type"], "openrouter:web_fetch");
        req.model.protocol = Protocol::Anthropic;
        req.model.model = "claude-sonnet-5-5".into();
        let (claude, _) = Decoder::open(&req, "").unwrap();
        assert_eq!(
            claude.body["tools"][1],
            json!({"type":"web_search_20260209","name":"web_search","max_uses":7,"blocked_domains":["example.org"]})
        );
        assert_eq!(claude.body["tools"][2]["type"], "web_fetch_20260209");
        assert!(claude.headers.iter().any(
            |(k, v)| k == "anthropic-beta" && v.contains("code-execution-web-tools-2026-02-09")
        ));
        req.model.protocol = Protocol::Xai;
        req.model.model = "grok-4".into();
        let (xai, _) = Decoder::open(&req, "").unwrap();
        assert_eq!(
            xai.body["tools"][1],
            json!({"type":"web_search","enable_image_understanding":true,"excluded_domains":["example.org"]})
        );
        assert_eq!(xai.body["tools"][2]["type"], "x_search");
        req.model.protocol = Protocol::Responses;
        req.model.model = "gpt-6.3-astra".into();
        req.model.effort = Some("pro".into());
        let (astra, _) = Decoder::open(&req, "").unwrap();
        assert_eq!(
            astra.body["tools"][1],
            json!({"type":"web_search","search_context_size":"low"})
        );
        assert_eq!(astra.body["tools"][2]["type"], "clock");
        assert!(
            astra.body["include"]
                .as_array()
                .unwrap()
                .contains(&json!("web_search_call.action.sources"))
        );
        req.model.options = None;
        assert_eq!(
            Decoder::open(&req, "").unwrap().0.body["tools"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
    }

    #[test]
    fn custom_parameters_cannot_replace_transport_limits_or_tools() {
        let mut req = model(
            "openai-chat-completions",
            "deepseek/deepseek-v4.1-flash-1214",
        );
        req.model.provider = Some(json!({"only":["DeepSeek"],"allow_fallbacks":false}));
        let opts = req.model.options.as_mut().unwrap();
        opts["topP"] = json!(0.8);
        opts["customParameters"] = json!({"frequencyPenalty":0.2,"stopSequences":["END"]});
        let (wire, _) = Decoder::open(&req, "").unwrap();
        assert_eq!(wire.body["max_tokens"], 393216);
        assert_eq!(wire.body["top_p"], 0.8);
        assert_eq!(wire.body["frequency_penalty"], 0.2);
        assert_eq!(wire.body["stop"], json!(["END"]));
        req.model.max_tokens = Some(72000);
        assert_eq!(Decoder::open(&req, "").unwrap().0.body["max_tokens"], 72000);
        for name in [
            "stream",
            "tools",
            "api_key",
            "headers",
            "provider",
            "model",
            "max_tokens",
            "reasoning",
            "service_tier",
            "input",
            "system",
            "background",
            "n",
        ] {
            req.model.options.as_mut().unwrap()["customParameters"] =
                json!({(name):"sensitive-value"});
            let message = Decoder::open(&req, "").err().unwrap();
            assert!(!message.contains("sensitive-value"));
        }
    }
}
