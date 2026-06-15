use crate::config::{OPENAI_API_KEY_PROVIDER, OPENAI_OAUTH_PROVIDER, OPENROUTER_PROVIDER};
use crate::ui::realm::slash::picker::PickerItem;

pub fn model_catalog(provider: &str, active_model: &str) -> Vec<PickerItem> {
    let mut models = match provider {
        OPENAI_OAUTH_PROVIDER | OPENAI_API_KEY_PROVIDER => vec!["openai/gpt-5.5".to_string()],
        OPENROUTER_PROVIDER => vec!["moonshotai/kimi-k2.6".to_string()],
        _ => Vec::new(),
    };

    if !active_model.trim().is_empty() && !models.iter().any(|model| model == active_model) {
        models.push(active_model.to_string());
    }

    models
        .into_iter()
        .map(|model| {
            let is_current = model == active_model;
            PickerItem::new(
                model.clone(),
                model,
                if is_current {
                    "Current session model"
                } else {
                    "Available model"
                },
            )
            .current(is_current)
        })
        .collect()
}

pub fn theme_catalog(active_theme: &str) -> Vec<PickerItem> {
    [
        ("default", "Default runtime theme"),
        ("catppuccin", "Catppuccin Mocha theme"),
    ]
    .into_iter()
    .map(|(value, description)| {
        let is_current = if value == "default" {
            active_theme.is_empty() || active_theme == "default"
        } else {
            value == active_theme
        };
        PickerItem::new(value, value, description).current(is_current)
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{OPENAI_API_KEY_PROVIDER, OPENAI_OAUTH_PROVIDER, OPENROUTER_PROVIDER};

    #[test]
    fn openai_profiles_include_gpt_5_5() {
        for provider in [OPENAI_OAUTH_PROVIDER, OPENAI_API_KEY_PROVIDER] {
            let models = model_catalog(provider, "openai/gpt-5.5");
            assert!(models.iter().any(|item| item.value == "openai/gpt-5.5"));
        }
    }

    #[test]
    fn openrouter_includes_kimi_k2_6() {
        let models = model_catalog(OPENROUTER_PROVIDER, "moonshotai/kimi-k2.6");
        assert!(
            models
                .iter()
                .any(|item| item.value == "moonshotai/kimi-k2.6")
        );
    }

    #[test]
    fn current_model_is_included_when_missing_from_defaults() {
        let models = model_catalog(OPENAI_OAUTH_PROVIDER, "custom/model");
        assert!(
            models
                .iter()
                .any(|item| item.value == "custom/model" && item.current)
        );
    }

    #[test]
    fn theme_catalog_contains_default_and_catppuccin() {
        let themes = theme_catalog("default");
        let values = themes
            .iter()
            .map(|item| item.value.as_str())
            .collect::<Vec<_>>();
        assert_eq!(values, vec!["default", "catppuccin"]);
    }

    #[test]
    fn empty_theme_name_marks_default_as_current() {
        let themes = theme_catalog("");
        let current = themes.iter().find(|item| item.current).unwrap();
        assert_eq!(current.value, "default");
    }
}
