/// A built-in theme, parsed once from its configured name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemeName {
    #[default]
    Default,
    Catppuccin,
    Dracula,
    Gruvbox,
    Solarized,
}

impl ThemeName {
    /// The theme `name` selects; an unknown name falls back to `default`.
    pub fn parse(name: &str) -> Self {
        match name {
            "catppuccin" => Self::Catppuccin,
            "dracula" => Self::Dracula,
            "gruvbox" => Self::Gruvbox,
            "solarized" => Self::Solarized,
            _ => Self::Default,
        }
    }

    /// The name `parse` reads back.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Catppuccin => "catppuccin",
            Self::Dracula => "dracula",
            Self::Gruvbox => "gruvbox",
            Self::Solarized => "solarized",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_name_parses_back_and_an_unknown_one_is_default() {
        for name in ["default", "catppuccin", "dracula", "gruvbox", "solarized"] {
            assert_eq!(ThemeName::parse(name).as_str(), name);
        }
        assert_eq!(ThemeName::parse("unknown"), ThemeName::Default);
    }
}
