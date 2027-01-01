//! How Miso reaches a Provider Profile: over an HTTP API from the Provider Table, or by driving a
//! local agent process.

use super::{
    AcpProfile, CLAUDE_AGENT_PROVIDER, ModelId, ModelNames, ProviderId, ProviderTable, RuntimeKind,
};

/// The models.dev provider `claude-agent` takes its models, context windows and prices from.
const CLAUDE_AGENT_MODELS_DEV: &str = "anthropic";
/// The model `claude-agent` starts on when none is named. Claude Code's own aliases (`opus`,
/// `sonnet`, ...) still work as Model IDs, but have no window or price.
const CLAUDE_AGENT_DEFAULT_MODEL: &str = "claude-opus-5-5";

/// A Provider Profile's Provider Kind. HTTP profiles are configuration in the Provider Table;
/// `claude-agent` is written in code because it has no URL, Endpoint or credential. Resolve a name
/// once with [`ProviderKind::resolve`] and match on the result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderKind {
    Http(ProviderId),
    Acp(AcpProfile),
    ClaudeAgent,
}

impl ProviderKind {
    /// Resolve a profile against the user's trusted definitions.
    pub fn resolve(provider: &ProviderId, table: &ProviderTable) -> Option<Self> {
        if provider.as_str() == CLAUDE_AGENT_PROVIDER {
            Some(Self::ClaudeAgent)
        } else if let Some(profile) = table.acp(provider) {
            Some(Self::Acp(profile.clone()))
        } else {
            table.get(provider).map(|_| Self::Http(provider.clone()))
        }
    }

    /// Every Provider Profile in name order, followed by `claude-agent`.
    pub fn all(table: &ProviderTable) -> Vec<Self> {
        let mut profiles: Vec<_> = table
            .ids()
            .filter_map(|id| Self::resolve(id, table))
            .collect();
        profiles.sort_by_key(Self::id);
        profiles.push(Self::ClaudeAgent);
        profiles
    }

    pub fn runtime(self) -> RuntimeKind {
        match self {
            Self::Acp(profile) => RuntimeKind::Acp(profile),
            Self::Http(_) | Self::ClaudeAgent => RuntimeKind::Native,
        }
    }

    pub fn id(&self) -> ProviderId {
        match self {
            Self::Http(id) => id.clone(),
            Self::Acp(profile) => profile.id.clone(),
            Self::ClaudeAgent => claude_agent_id(),
        }
    }

    /// The models.dev providers whose models, windows and prices this profile uses, first match
    /// winning.
    pub fn models_dev(&self, table: &ProviderTable) -> Vec<String> {
        match self {
            Self::Http(id) => table
                .get(id)
                .map(|definition| definition.models_dev().to_vec())
                .unwrap_or_default(),
            Self::ClaudeAgent => vec![CLAUDE_AGENT_MODELS_DEV.to_owned()],
            Self::Acp(_) => Vec::new(),
        }
    }

    /// The model names the pickers list for this profile.
    pub fn model_names(&self, table: &ProviderTable, names: &ModelNames) -> Vec<String> {
        match self {
            Self::Http(id) => table
                .get(id)
                .map(|definition| definition.model_names(names))
                .unwrap_or_default(),
            Self::ClaudeAgent => names.models(CLAUDE_AGENT_MODELS_DEV).to_vec(),
            Self::Acp(_) => vec!["default".to_owned()],
        }
    }

    /// The model a profile named without a model starts on, or `None` when the table's own rule
    /// applies.
    pub(super) fn default_model(&self) -> Option<ModelId> {
        match self {
            Self::Http(_) => None,
            Self::Acp(profile) => Some(ModelId::from_legacy(profile.id.clone(), "default")),
            Self::ClaudeAgent => Some(ModelId::from_legacy(
                claude_agent_id(),
                CLAUDE_AGENT_DEFAULT_MODEL,
            )),
        }
    }
}

fn claude_agent_id() -> ProviderId {
    ProviderId::new(CLAUDE_AGENT_PROVIDER).expect("claude-agent is a valid provider name")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(raw: &str) -> ProviderId {
        ProviderId::new(raw).unwrap()
    }

    #[test]
    fn resolves_claude_agent_without_a_table_entry() {
        let table = ProviderTable::built_in();
        assert_eq!(
            ProviderKind::resolve(&id("claude-agent"), &table),
            Some(ProviderKind::ClaudeAgent)
        );
    }

    #[test]
    fn resolves_a_table_profile_to_http() {
        let table = ProviderTable::built_in();
        assert_eq!(
            ProviderKind::resolve(&id("openai"), &table),
            Some(ProviderKind::Http(id("openai")))
        );
    }

    #[test]
    fn an_unknown_name_resolves_to_nothing() {
        let table = ProviderTable::built_in();
        assert_eq!(ProviderKind::resolve(&id("nope"), &table), None);
    }

    #[test]
    fn all_lists_the_table_then_claude_agent() {
        let table = ProviderTable::built_in();
        let all = ProviderKind::all(&table);
        assert_eq!(all.last(), Some(&ProviderKind::ClaudeAgent));
        assert!(all.contains(&ProviderKind::Http(id("openrouter"))));
        assert_eq!(all.len(), table.iter().count() + 1);
    }
}

#[cfg(test)]
mod model_name_tests {
    use super::*;

    #[test]
    fn claude_agent_lists_the_anthropic_models_of_the_cache() {
        let table = ProviderTable::built_in();
        let names = ModelNames::new(
            [(
                "anthropic".to_owned(),
                vec!["claude-sonnet-5-5".to_owned(), "claude-opus-5-5".to_owned()],
            )]
            .into(),
        );
        assert_eq!(
            ProviderKind::ClaudeAgent.model_names(&table, &names),
            ["claude-opus-5-5", "claude-sonnet-5-5"]
        );
        assert_eq!(
            ProviderKind::ClaudeAgent.models_dev(&table),
            ["anthropic".to_owned()]
        );
    }
}
