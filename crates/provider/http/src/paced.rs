//! Provider Pauses: waiting out a refusal for load, shared by every call to a model.

use chrono::{DateTime, DurationRound, TimeDelta, Utc};
use futures::{Stream, StreamExt};
use miso_core::projection::PromptProjection;
use miso_core::provider::trait_def::Provider;
use miso_core::provider::types::{
    CallScope, DecisionAnswers, DecisionRequest, ModelEndpoint, ProviderError, ProviderEvent,
    ProviderPause, Refusal, RefusalReason,
};
use miso_core::types::CallSettings;
use std::collections::HashMap;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::time::{Instant, sleep_until};
use uuid::Uuid;

const FIRST_STEP: Duration = Duration::from_secs(1);
const MAX_STEP: Duration = Duration::from_secs(60);
/// A provider that asks for more than this fails the call.
const MAX_RETRY_AFTER: Duration = Duration::from_secs(5 * 60);

/// The most a waiting call may add to a pause, to a random amount of it.
type Jitter = fn(Duration) -> Duration;

/// The wall clock a wait's `retry_at` is read from.
type WallClock = fn() -> DateTime<Utc>;

/// A provider that waits out refusals for load and sends the call again.
#[derive(Debug)]
pub struct Paced<P> {
    inner: Arc<P>,
    pauses: Arc<Pauses>,
}

impl<P> Paced<P> {
    pub fn new(provider: P) -> Self {
        Self::with(provider, |max| max.mul_f64(fastrand::f64()), Utc::now)
    }

    fn with(provider: P, jitter: Jitter, wall: WallClock) -> Self {
        Self {
            inner: Arc::new(provider),
            pauses: Arc::new(Pauses {
                models: Mutex::default(),
                jitter,
                wall,
            }),
        }
    }
}

impl<P: Provider + Send + Sync + 'static> Provider for Paced<P> {
    async fn stream(
        &self,
        scope: &CallScope,
        projection: &PromptProjection,
        settings: &CallSettings,
    ) -> Pin<Box<dyn Stream<Item = ProviderEvent> + Send>> {
        let inner = self.inner.clone();
        let pauses = self.pauses.clone();
        let (scope, projection, settings) = (scope.clone(), projection.clone(), settings.clone());
        // With no pause on, the stream opens before this resolves. Otherwise the wait, and the
        // send after it, happen inside the stream.
        let mut opened = match pauses.turn(settings.model.model()) {
            Turn::Send { generation } => Some((
                generation,
                inner.stream(&scope, &projection, &settings).await,
            )),
            Turn::Wait { .. } => None,
        };

        Box::pin(async_stream::stream! {
            let model = settings.model.model();
            loop {
                let (generation, mut events) = match opened.take() {
                    Some(opened) => opened,
                    None => {
                        let generation = loop {
                            match pauses.turn(model) {
                                Turn::Send { generation } => break generation,
                                Turn::Wait { until, pause } => {
                                    yield ProviderEvent::Paused(pause);
                                    sleep_until(until).await;
                                }
                            }
                        };
                        (generation, inner.stream(&scope, &projection, &settings).await)
                    }
                };
                match events.next().await {
                    Some(ProviderEvent::Error(error)) => {
                        match pauses.refused(model, generation, error) {
                            Ok(()) => continue,
                            Err(error) => yield ProviderEvent::Error(error),
                        }
                    }
                    Some(event) => {
                        pauses.accepted(model);
                        yield event;
                    }
                    None => break,
                }
                while let Some(event) = events.next().await {
                    yield event;
                }
                break;
            }
        })
    }

    fn end_session(&self, session_id: Uuid) {
        self.inner.end_session(session_id);
    }

    fn unavailable(&self) -> Option<&str> {
        self.inner.unavailable()
    }

    async fn model_endpoint(&self, model: &str) -> ModelEndpoint {
        self.inner.model_endpoint(model).await
    }

    async fn decide(
        &self,
        model: &str,
        request: &DecisionRequest,
    ) -> Result<DecisionAnswers, ProviderError> {
        loop {
            let generation = loop {
                match self.pauses.turn(model) {
                    Turn::Send { generation } => break generation,
                    Turn::Wait { until, .. } => sleep_until(until).await,
                }
            };
            match self.inner.decide(model, request).await {
                Ok(answers) => {
                    self.pauses.accepted(model);
                    return Ok(answers);
                }
                Err(error) => self.pauses.refused(model, generation, error)?,
            }
        }
    }
}

/// The Provider Pause of each model that has been refused.
#[derive(Debug)]
struct Pauses {
    models: Mutex<HashMap<String, Pause>>,
    jitter: Jitter,
    wall: WallClock,
}

#[derive(Debug)]
struct Pause {
    end: Instant,
    length: Duration,
    reason: RefusalReason,
    /// The step of the latest refusal that raised it, `None` once a call is accepted.
    step: Option<Duration>,
    /// Moves when the step is raised, so that calls sent together raise it once.
    generation: u64,
}

/// What a call does next.
enum Turn {
    Send {
        generation: u64,
    },
    Wait {
        until: Instant,
        pause: ProviderPause,
    },
}

impl Pauses {
    fn models(&self) -> MutexGuard<'_, HashMap<String, Pause>> {
        self.models.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn turn(&self, model: &str) -> Turn {
        let now = Instant::now();
        let (end, length, reason) = match self.models().get(model) {
            Some(pause) if pause.end > now => (pause.end, pause.length, pause.reason),
            pause => {
                return Turn::Send {
                    generation: pause.map_or(0, |pause| pause.generation),
                };
            }
        };
        let until = end + (self.jitter)((length / 4).max(Duration::from_secs(1)));
        // Whole seconds, so a countdown reads the same from a clock cut to whole seconds. A wait
        // is minutes at most, so neither step overflows.
        let retry_at = (self.wall)() + (until - now);
        let retry_at = retry_at
            .duration_round_up(TimeDelta::seconds(1))
            .unwrap_or(retry_at);
        Turn::Wait {
            until,
            pause: ProviderPause { reason, retry_at },
        }
    }

    /// Pauses `model` if `error` refused a call sent in `generation`, which is then to be sent
    /// again. Otherwise gives back the error to fail the call with.
    fn refused(
        &self,
        model: &str,
        generation: u64,
        mut error: ProviderError,
    ) -> Result<(), ProviderError> {
        let ProviderError::Api {
            message, refusal, ..
        } = &mut error
        else {
            return Err(error);
        };
        let Some(Refusal {
            reason,
            retry_after,
        }) = *refusal
        else {
            return Err(error);
        };
        let retry_after = retry_after.unwrap_or_default();
        // Checked before any `Instant` arithmetic, which a huge wait would overflow.
        if retry_after > MAX_RETRY_AFTER {
            *message = format!(
                "{message}; the provider asked to wait {}",
                in_words(retry_after)
            );
            *refusal = None;
            return Err(error);
        }

        let now = Instant::now();
        let mut models = self.models();
        let pause = models.entry(model.to_string()).or_insert(Pause {
            end: now,
            length: Duration::ZERO,
            reason,
            step: None,
            generation: 0,
        });
        if pause.generation == generation {
            pause.step = Some(
                pause
                    .step
                    .map_or(FIRST_STEP, |step| (step * 2).min(MAX_STEP)),
            );
            pause.generation += 1;
        }
        let length = retry_after.max(pause.step.unwrap_or(FIRST_STEP));
        if now + length > pause.end {
            pause.end = now + length;
            pause.length = length;
            pause.reason = reason;
        }
        Ok(())
    }

    fn accepted(&self, model: &str) {
        if let Some(pause) = self.models().get_mut(model) {
            pause.step = None;
        }
    }
}

/// A long wait in hours and minutes, rounded up to the minute.
fn in_words(wait: Duration) -> String {
    let minutes = wait.as_secs().div_ceil(60);
    match (minutes / 60, minutes % 60) {
        (0, minutes) => format!("{minutes}m"),
        (hours, 0) => format!("{hours}h"),
        (hours, minutes) => format!("{hours}h {minutes}m"),
    }
}

#[cfg(test)]
mod tests;
