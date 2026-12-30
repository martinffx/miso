//! OpenRouter Decisions Endpoint: model lookup and one-shot typed questions.

use super::OpenRouterProvider;
use crate::http_errors::{
    MAX_ERROR_BODY_BYTES, non_success_error, read_error_body_capped, request_error,
};
use miso_core::provider::types::{
    Answer, ChoiceQuestion, DecisionAnswers, DecisionRequest, ModelEndpoint, ProviderError,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::time::Duration;

const DECISIONS_PATH: &str = "/api/alpha/decisions";
const DECISIONS_MODALITY: &str = "decisions";
/// The most one Decisions request may take, reading its reply included.
const DECISION_TIMEOUT: Duration = Duration::from_secs(30);

impl OpenRouterProvider {
    /// Looks `model` up once per slug. A failed lookup is not cached, so the next
    /// review retries it and, meanwhile, behaves as before: a Responses model.
    pub(super) async fn lookup_endpoint(&self, model: &str) -> ModelEndpoint {
        if let Some(known) = self.endpoints.lock().expect("endpoint cache").get(model) {
            return *known;
        }
        match self.fetch_model_record(model).await {
            Ok(record) => {
                let endpoint = record.endpoint();
                self.endpoints
                    .lock()
                    .expect("endpoint cache")
                    .insert(model.to_string(), endpoint);
                endpoint
            }
            Err(err) => {
                tracing::warn!(model, error = %err, "OpenRouter model lookup failed; assuming Responses");
                ModelEndpoint::Responses
            }
        }
    }

    async fn fetch_model_record(&self, model: &str) -> Result<ModelRecord, ProviderError> {
        let url = format!("{}/api/v1/model/{model}", self.base_url);
        let response = self.client.get(url).send().await.map_err(request_error)?;
        let status = response.status();
        if !status.is_success() {
            return Err(ProviderError::Api {
                message: format!("OpenRouter model lookup failed: {status}"),
                status_code: Some(status.as_u16()),
                error_code: None,
                refusal: None,
            });
        }
        let body = response
            .text()
            .await
            .map_err(|err| ProviderError::Network {
                message: err.to_string(),
                retryable: false,
            })?;
        ModelRecord::parse(&body)
    }

    pub(super) async fn post_decision(
        &self,
        model: &str,
        request: &DecisionRequest,
    ) -> Result<DecisionAnswers, ProviderError> {
        self.post_decision_within(DECISION_TIMEOUT, model, request)
            .await
    }

    // review-decision: tests call this private method to set a short limit — they must show, over a
    // real socket, that the limit covers a reply whose body stalls, and a paused clock would run out
    // before the body is read. Reconsider if the limit can be set from outside the provider.
    async fn post_decision_within(
        &self,
        limit: Duration,
        model: &str,
        request: &DecisionRequest,
    ) -> Result<DecisionAnswers, ProviderError> {
        tokio::time::timeout(limit, self.send_decision(model, request))
            .await
            .unwrap_or_else(|_| {
                Err(ProviderError::Network {
                    message: "the decisions request timed out".to_string(),
                    retryable: false,
                })
            })
    }

    async fn send_decision(
        &self,
        model: &str,
        request: &DecisionRequest,
    ) -> Result<DecisionAnswers, ProviderError> {
        tracing::info!(
            provider = "openrouter",
            endpoint = "decisions",
            model,
            "starting OpenRouter decisions request"
        );
        let response = self
            .client
            .post(format!("{}{DECISIONS_PATH}", self.base_url))
            .json(&decision_body(model, request))
            .send()
            .await
            .map_err(request_error)?;
        let status = response.status();
        if !status.is_success() {
            let headers = response.headers().clone();
            let body = read_error_body_capped(response, MAX_ERROR_BODY_BYTES).await;
            return Err(non_success_error(
                "OpenRouter",
                "openrouter",
                "Decisions",
                None,
                status,
                &headers,
                &body,
            ));
        }
        let body = response
            .text()
            .await
            .map_err(|err| ProviderError::Network {
                message: err.to_string(),
                retryable: false,
            })?;
        parse_answers(&body)
    }
}

/// The public model record, top-level or wrapped in `data`.
#[derive(Debug, Default, Deserialize)]
struct ModelRecord {
    #[serde(default)]
    endpoints: Vec<String>,
    #[serde(default)]
    architecture: Architecture,
    #[serde(default)]
    data: Option<Box<ModelRecord>>,
}

#[derive(Debug, Default, Deserialize)]
struct Architecture {
    #[serde(default)]
    output_modalities: Vec<String>,
}

impl ModelRecord {
    fn parse(body: &str) -> Result<Self, ProviderError> {
        serde_json::from_str(body)
            .map_err(|err| ProviderError::Parse(format!("OpenRouter model record: {err}")))
    }

    fn endpoint(&self) -> ModelEndpoint {
        if let Some(inner) = &self.data {
            return inner.endpoint();
        }
        let decisions = self.endpoints.iter().any(|path| path == DECISIONS_PATH)
            || self
                .architecture
                .output_modalities
                .iter()
                .any(|modality| modality == DECISIONS_MODALITY);
        if decisions {
            ModelEndpoint::Decisions
        } else {
            ModelEndpoint::Responses
        }
    }
}

#[derive(Serialize)]
struct WireRequest<'a> {
    model: &'a str,
    state: &'a str,
    questions: BTreeMap<&'a str, WireQuestion<'a>>,
}

#[derive(Serialize)]
struct WireQuestion<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    instructions: &'a str,
    criteria: &'a BTreeMap<String, String>,
}

fn decision_body<'a>(model: &'a str, request: &'a DecisionRequest) -> WireRequest<'a> {
    WireRequest {
        model,
        state: &request.state,
        questions: request
            .questions
            .iter()
            .map(
                |(
                    key,
                    ChoiceQuestion {
                        instructions,
                        criteria,
                    },
                )| {
                    (
                        key.as_str(),
                        WireQuestion {
                            kind: "choice",
                            instructions,
                            criteria,
                        },
                    )
                },
            )
            .collect(),
    }
}

#[derive(Deserialize)]
struct WireResponse {
    #[serde(default)]
    answers: BTreeMap<String, WireAnswer>,
}

#[derive(Deserialize)]
struct WireAnswer {
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    choice: Option<String>,
    #[serde(default)]
    probabilities: BTreeMap<String, f64>,
}

impl From<WireAnswer> for Answer {
    fn from(wire: WireAnswer) -> Self {
        match (wire.kind.as_str(), wire.choice) {
            ("choice", Some(choice)) => Answer::Choice {
                choice,
                probabilities: wire.probabilities,
            },
            _ => Answer::Declined,
        }
    }
}

fn parse_answers(body: &str) -> Result<DecisionAnswers, ProviderError> {
    let wire: WireResponse = serde_json::from_str(body)
        .map_err(|err| ProviderError::Parse(format!("OpenRouter decisions response: {err}")))?;
    Ok(DecisionAnswers(
        wire.answers
            .into_iter()
            .map(|(key, answer)| (key, answer.into()))
            .collect(),
    ))
}

#[cfg(test)]
mod tests;
