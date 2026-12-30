//! `claude-agent` as the Provider Pool builds it, on a scripted `claude`.

use super::*;
use crate::test_support::active_openai;
use futures::StreamExt;
use miso_core::projection::{PromptProjection, PromptTurn};
use miso_core::prompt::SystemContext;
use miso_core::provider::types::{CallPurpose, StopReason};
use miso_core::types::CallSettings;
use miso_provider_claude::{FakeClaude, says};
use std::time::Duration;

/// One Session on the pool's `claude-agent`, as the Agent loop calls it.
struct Chat {
    claude: FakeClaude,
    provider: Arc<ActiveProvider>,
    scope: CallScope,
    turns: Vec<PromptTurn>,
}

impl Chat {
    fn on(provider: Arc<ActiveProvider>) -> Self {
        let claude = FakeClaude::new();
        let scope = CallScope {
            session_id: Uuid::new_v4(),
            workspace_root: std::env::temp_dir(),
            env: claude.env(&[]),
            purpose: CallPurpose::Conversation,
        };
        Self {
            claude,
            provider,
            scope,
            turns: Vec::new(),
        }
    }

    /// The user says `text` and Claude replies `reply`, all in the history after it.
    async fn exchange(&mut self, text: &str, reply: &str) {
        self.claude.reply(says(reply));
        self.turns.push(PromptTurn::User {
            content: text.into(),
        });
        let projection = PromptProjection::new(
            SystemContext::from_prompt_body("Be Miso."),
            self.turns.clone(),
        );
        let settings = CallSettings::with_model("claude-agent/opus".parse().unwrap());
        let mut stream = self
            .provider
            .stream(&self.scope, &projection, &settings)
            .await;
        let done = ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        };
        for expected in [ProviderEvent::TextDelta(reply.into()), done] {
            let event = tokio::time::timeout(Duration::from_secs(10), stream.next())
                .await
                .expect("the call ends");
            assert_eq!(event, Some(expected));
        }
        self.turns.push(PromptTurn::Assistant {
            content: reply.into(),
        });
    }
}

/// The pool builds the provider as the Daemon does: seeded with another one, `claude-agent` on demand.
async fn claude_from_a_pool(claude_code_prompt: bool) -> (ProviderPool, Arc<ActiveProvider>) {
    let seeded = active_openai(OpenAiProvider::for_api_key("key".into()).unwrap());
    let config = Config {
        claude_code_prompt,
        ..Config::default()
    };
    let pool = ProviderPool::new(
        ProviderId::new("openai").unwrap(),
        Arc::new(seeded),
        "unused".into(),
        &config,
    );
    let claude = pool
        .get(&ProviderId::new("claude-agent").unwrap())
        .await
        .unwrap();
    (pool, claude)
}

#[tokio::test]
async fn the_pool_gives_claude_agent_the_configured_prompt_and_always_says_it_runs_in_miso() {
    for (claude_code_prompt, field) in [(true, "appendSystemPrompt"), (false, "systemPrompt")] {
        let (_pool, claude) = claude_from_a_pool(claude_code_prompt).await;
        let mut chat = Chat::on(claude);
        chat.exchange("hello", "hi").await;

        let request = chat.claude.starts()[0].handshake["request"].take();
        let prompt = match field {
            "systemPrompt" => &request[field][0],
            _ => &request[field],
        };
        let prompt = prompt.as_str().expect(field);
        assert!(
            prompt.contains("running in Miso through Claude Code"),
            "{prompt}"
        );
    }
}

#[tokio::test]
async fn two_roots_share_the_pools_instance_and_it_hears_when_a_session_ends() {
    let (pool, claude) = claude_from_a_pool(true).await;
    assert!(Arc::ptr_eq(
        &claude,
        &pool
            .get(&ProviderId::new("claude-agent").unwrap())
            .await
            .unwrap()
    ));

    let mut chat = Chat::on(claude);
    chat.exchange("hello", "hi").await;
    chat.provider.end_session(chat.scope.session_id);
    chat.exchange("more", "sure").await;
    // The process went with its Session, so the next call replays to a new one.
    assert_eq!(chat.claude.starts().len(), 2);
}
