//! A request has exactly one encoder, one decoder, and one cancellation scope.
mod options;
pub(crate) mod web;
pub(crate) use options::route;

use crate::{
    anthropic, chat,
    model::{Completion, Delta, Protocol, Request, WireRequest},
    responses,
    settings::ProviderAuth,
    transport::{self, SseFrame, TransportError},
    xai,
};
use tokio_util::sync::CancellationToken;

enum Decoder {
    Chat(chat::Decoder),
    Responses(responses::Decoder),
    Anthropic(anthropic::Decoder),
    Xai(xai::Decoder),
}

impl Decoder {
    fn open(request: &Request, key: &str) -> Result<(WireRequest, Self), String> {
        let route = route(&request.model)?;
        let (mut wire, decoder) = match route {
            Protocol::Anthropic => (
                anthropic::build(
                    request,
                    if request.model.protocol == Protocol::OpenRouter {
                        ""
                    } else {
                        key
                    },
                )?,
                Self::Anthropic(anthropic::Decoder::new(request)),
            ),
            Protocol::Xai => (
                xai::build(request, key)?,
                Self::Xai(xai::Decoder::new(request)),
            ),
            Protocol::Responses => (
                responses::build(request, key)?,
                Self::Responses(responses::Decoder::new(request)),
            ),
            _ => (
                chat::build(request, key)?,
                Self::Chat(chat::Decoder::new(request)),
            ),
        };
        if request.model.protocol == Protocol::OpenRouter && route == Protocol::Anthropic {
            wire.headers.extend(chat::openrouter_headers());
            if !key.is_empty() {
                wire.headers
                    .push(("Authorization".into(), format!("Bearer {key}")));
            }
            chat::apply_provider(&mut wire.body, &request.model)?;
        }
        options::apply(&request.model, route, &mut wire.body)?;
        web::apply(&request.model, route, &mut wire)?;
        Ok((wire, decoder))
    }

    fn push(&mut self, frame: SseFrame) -> Result<Vec<Delta>, String> {
        match self {
            Self::Chat(d) => d.push(frame),
            Self::Responses(d) => d.push(frame),
            Self::Anthropic(d) => d.push(frame),
            Self::Xai(d) => d.push(frame),
        }
    }

    fn deliver(
        &mut self,
        deltas: Result<Vec<Delta>, String>,
        receive: &mut impl FnMut(Delta) -> Result<(), String>,
    ) -> Result<(), String> {
        match deltas {
            Ok(deltas) => {
                for delta in deltas {
                    receive(delta)?;
                }
            }
            Err(error) => {
                let usage = match self {
                    Decoder::Chat(chat) => chat.take_error_usage(),
                    Decoder::Responses(responses) => responses.take_error_usage(),
                    Decoder::Anthropic(anthropic) => anthropic.take_error_usage(),
                    Decoder::Xai(xai) => xai.take_error_usage(),
                };
                if let Some(usage) = usage {
                    receive(Delta::Usage(usage))?;
                }
                return Err(error);
            }
        }
        Ok(())
    }

    fn finish(self) -> Result<Completion, String> {
        match self {
            Self::Chat(d) => d.finish(),
            Self::Responses(d) => d.finish(),
            Self::Anthropic(d) => d.finish(),
            Self::Xai(d) => d.finish(),
        }
    }
}

pub async fn invoke(
    client: &reqwest::Client,
    key: &str,
    request: &Request,
    cancel: CancellationToken,
    receive: impl FnMut(Delta) -> Result<(), String> + Send,
) -> Result<Completion, TransportError> {
    let auth = ProviderAuth {
        key: key.into(),
        ..Default::default()
    };
    invoke_with_auth(client, &auth, request, cancel, receive).await
}

pub async fn invoke_with_auth(
    client: &reqwest::Client,
    auth: &ProviderAuth,
    request: &Request,
    cancel: CancellationToken,
    mut receive: impl FnMut(Delta) -> Result<(), String> + Send,
) -> Result<Completion, TransportError> {
    if responses::requires_renewal(request) {
        return Err(TransportError::Deadline);
    }
    let (mut wire, mut decoder) =
        Decoder::open(request, &auth.key).map_err(TransportError::Protocol)?;
    if !auth.headers.is_empty() {
        wire.headers
            .retain(|(name, _)| !auth.headers.contains_key(name));
        for (name, value) in &auth.headers {
            wire.headers.push((
                name.to_string(),
                value.to_str().map_err(|_| TransportError::Request)?.into(),
            ));
        }
    }
    if request.non_streaming {
        let body = transport::json(client, wire, cancel).await?;
        let deltas = match &mut decoder {
            Decoder::Chat(d) => d.load_message(&body),
            Decoder::Anthropic(d) => d.load_message(body),
            Decoder::Responses(d) => d.load_message(body),
            Decoder::Xai(d) => d.load_message(body),
        };
        decoder
            .deliver(deltas, &mut receive)
            .map_err(TransportError::Protocol)?;
        return decoder.finish().map_err(TransportError::Protocol);
    }
    let response = transport::stream_until(client, wire, cancel, |frame| {
        let deltas = decoder.push(frame);
        decoder.deliver(deltas, &mut receive)?;
        Ok(match &decoder {
            Decoder::Chat(_) => false, // [DONE] is handled by the SSE transport.
            Decoder::Responses(d) => d.is_terminal(),
            Decoder::Anthropic(d) => d.is_terminal(),
            Decoder::Xai(d) => d.is_terminal(),
        })
    })
    .await;
    if responses::is_persistent(&request.model) {
        match &response {
            Err(TransportError::Protocol(_)) if matches!(&decoder, Decoder::Responses(d) if d.deadline_exceeded()) =>
            {
                return Err(TransportError::Deadline);
            }
            Err(TransportError::HttpHint(code @ (400 | 422), hint)) => {
                return Err(TransportError::Protocol(format!(
                    "Astra 持续推理请求失败（HTTP {code}），{hint}"
                )));
            }
            Err(TransportError::Http(400 | 422)) => {
                return Err(TransportError::Protocol("供应商拒绝了 Astra 持续推理请求，请确认该端点支持 Responses、persistent 和 clock。".into()));
            }
            _ => {}
        }
    } else if matches!(response, Err(TransportError::Deadline)) {
        return Err(TransportError::Protocol("服务端推理已到期".into()));
    }
    // A refusal is definitive even when the gateway closes before the final marker.
    let rejected = matches!(&decoder, Decoder::Chat(d) if d.rejected())
        || matches!(&decoder, Decoder::Anthropic(d) if d.rejected());
    let terminal = match response {
        Ok(ended) => ended || rejected,
        Err(TransportError::Interrupted | TransportError::IncompleteFrame) if rejected => true,
        Err(error) => return Err(error),
    };
    decoder.finish().map_err(|reason| {
        if terminal {
            TransportError::Protocol(reason)
        } else {
            TransportError::MissingEnd(reason)
        }
    })
}
