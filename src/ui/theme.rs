use ratatui::style::{Color, ParseColorError, Style};

/// A UI theme defining semantic color roles for the realm UI.
///
/// Only fields actively referenced by the migrated UI are kept; legacy roles
/// for buttons, badges, panels, and spinners were removed when the old
/// component layer was replaced.
#[derive(Debug, Clone, PartialEq)]
pub struct UiTheme {
    pub accent: Color,
    pub accent_bold: Style,
    pub secondary: Style,
    pub primary_bold: Style,
}

impl Default for UiTheme {
    fn default() -> Self {
        default_theme()
    }
}

/// Resolve a theme name to a UiTheme instance.
pub fn resolve(name: &str) -> UiTheme {
    match name {
        "catppuccin" => catppuccin_theme(),
        _ => default_theme(),
    }
}

/// Parse a user-provided `#RRGGBB` color for custom themes.
pub fn parse_hex_color(value: &str) -> Result<Color, ParseColorError> {
    let value = value.trim();
    if !value.starts_with('#') {
        return Err(ParseColorError);
    }
    value.parse()
}

pub fn default_theme() -> UiTheme {
    UiTheme {
        accent: Color::Cyan,
        accent_bold: Style::default().fg(Color::Cyan).bold(),
        secondary: Style::default().fg(Color::Gray),
        primary_bold: Style::default().bold(),
    }
}

pub fn catppuccin_theme() -> UiTheme {
    // Catppuccin Mocha palette
    let lavender = Color::Rgb(203, 166, 247);
    let overlay0 = Color::Rgb(108, 112, 134);
    let text = Color::Rgb(205, 214, 244);

    UiTheme {
        accent: lavender,
        accent_bold: Style::default().fg(lavender).bold(),
        secondary: Style::default().fg(overlay0),
        primary_bold: Style::default().fg(text).bold(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_default_returns_valid_theme() {
        let theme = resolve("default");
        assert_eq!(theme.accent, Color::Cyan);
        assert_eq!(theme.secondary, Style::default().fg(Color::Gray));
    }

    #[test]
    fn resolve_catppuccin_has_expected_rgb_values() {
        let theme = resolve("catppuccin");
        assert_eq!(theme.accent, Color::Rgb(203, 166, 247));
        assert_eq!(
            theme.secondary,
            Style::default().fg(Color::Rgb(108, 112, 134))
        );
    }

    #[test]
    fn resolve_unknown_falls_back_to_default() {
        let theme = resolve("unknown");
        assert_eq!(theme.accent, Color::Cyan);
        assert_eq!(theme.secondary, Style::default().fg(Color::Gray));
    }

    #[test]
    fn default_theme_struct_is_equal_to_default() {
        assert_eq!(UiTheme::default(), default_theme());
    }

    #[test]
    fn parse_hex_color_accepts_uppercase_hash_rgb() {
        assert_eq!(parse_hex_color("#FF00AA"), Ok(Color::Rgb(255, 0, 170)));
    }

    #[test]
    fn parse_hex_color_accepts_lowercase_hash_rgb() {
        assert_eq!(parse_hex_color("#89b4fa"), Ok(Color::Rgb(137, 180, 250)));
    }

    #[test]
    fn parse_hex_color_trims_whitespace() {
        assert_eq!(parse_hex_color("  #00FF00\n"), Ok(Color::Rgb(0, 255, 0)));
    }

    #[test]
    fn parse_hex_color_rejects_non_hex_color_names() {
        assert!(parse_hex_color("blue").is_err());
    }

    #[test]
    fn parse_hex_color_rejects_invalid_hex() {
        assert!(parse_hex_color("#GG0000").is_err());
        assert!(parse_hex_color("#FFF").is_err());
    }
}
