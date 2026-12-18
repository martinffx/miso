//! How Miso reaches a Provider Profile: over an HTTP API from the Provider Table, or by driving a
//! local agent process.

use super::{CLAUDE_AGENT_PROVIDER, ProviderId, ProviderTable};

/// A Provider Profile's Provider Kind. HTTP profiles are configuration in the Provider Table;
/// `claude-agent` is written in code because it has no URL, Endpoint or credential. Resolve a name
/// once with [`ProviderKind::resolve`] and match on the result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderKind {
    Http(ProviderId),
    ClaudeAgent,
}

impl ProviderKind {
    /// The Provider Kind of a Provider Profile name: `claude-agent` is the agent process, a name
    /// in the Provider Table is an HTTP API, and any other name is no profile.
    pub fn resolve(provider: &ProviderId, table: &ProviderTable) -> Option<Self> {
        if provider.as_str() == CLAUDE_AGENT_PROVIDER {
            Some(Self::ClaudeAgent)
        } else {
            table.get(provider).map(|_| Self::Http(provider.clone()))
        }
    }

    /// Every Provider Profile: the table's HTTP profiles in name order, then `claude-agent`.
    pub fn all(table: &ProviderTable) -> Vec<Self> {
        table
            .iter()
            .map(|(id, _)| Self::Http(id.clone()))
            .chain([Self::ClaudeAgent])
            .collect()
    }

    pub fn id(&self) -> ProviderId {
        match self {
            Self::Http(id) => id.clone(),
            Self::ClaudeAgent => ProviderId::new(CLAUDE_AGENT_PROVIDER)
                .expect("claude-agent is a valid provider name"),
        }
    }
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
