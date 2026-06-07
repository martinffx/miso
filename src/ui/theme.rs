use ratatui::prelude::Stylize;
use ratatui::style::{Color, ParseColorError, Style};
use std::sync::OnceLock;

/// A UI theme defining semantic color roles for all TUI surfaces.
#[derive(Debug, Clone, PartialEq)]
pub struct UiTheme {
    pub accent: Color,
    pub accent_bold: Style,
    pub success: Color,
    pub error: Color,
    pub warning: Color,
    pub secondary: Style,
    pub primary_bold: Style,
    pub panel_border: Style,
    pub panel_bg: Option<Color>,
    pub button_selected: Style,
    pub button_unselected: Style,
    pub badge_idle: Style,
    pub badge_streaming: Style,
    pub badge_error: Style,
    pub spinner: Style,
}

impl Default for UiTheme {
    fn default() -> Self {
        default_theme()
    }
}

static CURRENT_THEME: OnceLock<UiTheme> = OnceLock::new();

/// Initialize the global theme. Called once at application startup.
/// Panics if called more than once.
pub fn init_theme(theme: UiTheme) {
    let _ = CURRENT_THEME.set(theme);
}

/// Get the current theme. Panics if init_theme() has not been called.
pub fn use_theme() -> &'static UiTheme {
    CURRENT_THEME.get().expect("theme not initialized")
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
        success: Color::Green,
        error: Color::Red,
        warning: Color::Yellow,
        secondary: Style::default().fg(Color::Gray),
        primary_bold: Style::default().bold(),
        panel_border: Style::default().fg(Color::DarkGray),
        panel_bg: None,
        button_selected: Style::default().fg(Color::Black).bg(Color::Cyan),
        button_unselected: Style::default().fg(Color::Cyan),
        badge_idle: Style::default().fg(Color::Gray),
        badge_streaming: Style::default().fg(Color::Cyan).bold(),
        badge_error: Style::default().fg(Color::Red).bold(),
        spinner: Style::default().fg(Color::Cyan),
    }
}

pub fn catppuccin_theme() -> UiTheme {
    // Catppuccin Mocha palette
    let lavender = Color::Rgb(203, 166, 247);
    let green = Color::Rgb(166, 227, 161);
    let red = Color::Rgb(243, 139, 168);
    let peach = Color::Rgb(250, 179, 135);
    let overlay0 = Color::Rgb(108, 112, 134);
    let text = Color::Rgb(205, 214, 244);
    let surface1 = Color::Rgb(69, 71, 90);
    let base = Color::Rgb(30, 30, 46);

    UiTheme {
        accent: lavender,
        accent_bold: Style::default().fg(lavender).bold(),
        success: green,
        error: red,
        warning: peach,
        secondary: Style::default().fg(overlay0),
        primary_bold: Style::default().fg(text).bold(),
        panel_border: Style::default().fg(surface1),
        panel_bg: Some(base),
        button_selected: Style::default().fg(base).bg(lavender),
        button_unselected: Style::default().fg(lavender),
        badge_idle: Style::default().fg(overlay0),
        badge_streaming: Style::default().fg(lavender).bold(),
        badge_error: Style::default().fg(red).bold(),
        spinner: Style::default().fg(lavender),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_default_returns_valid_theme() {
        let theme = resolve("default");
        assert_eq!(theme.accent, Color::Cyan);
        assert_eq!(theme.panel_bg, None);
    }

    #[test]
    fn resolve_catppuccin_has_expected_rgb_values() {
        let theme = resolve("catppuccin");
        assert_eq!(theme.accent, Color::Rgb(203, 166, 247));
        assert_eq!(theme.success, Color::Rgb(166, 227, 161));
        assert_eq!(theme.error, Color::Rgb(243, 139, 168));
        assert_eq!(theme.warning, Color::Rgb(250, 179, 135));
        assert_eq!(theme.panel_bg, Some(Color::Rgb(30, 30, 46)));
    }

    #[test]
    fn resolve_unknown_falls_back_to_default() {
        let theme = resolve("unknown");
        assert_eq!(theme.accent, Color::Cyan);
        assert_eq!(theme.panel_bg, None);
    }

    #[test]
    fn use_theme_after_init_returns_theme() {
        init_theme(default_theme());
        let theme = use_theme();
        assert_eq!(theme.accent, Color::Cyan);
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
