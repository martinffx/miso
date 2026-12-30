#[cfg(test)]
use ratatui::style::ParseColorError;
use ratatui::style::{Color, Modifier, Style};
use std::sync::LazyLock;
use two_face::theme::EmbeddedThemeName;

pub use miso_core::config::ThemeName;

/// A UI theme defining semantic color roles for the realm UI.
///
/// Only fields actively referenced by the migrated UI are kept; legacy roles
/// for buttons, badges, panels, and spinners were removed when the old
/// component layer was replaced.
#[derive(Debug, Clone, PartialEq)]
pub struct UiTheme {
    pub accent: Color,
    pub accent_bold: Style,
    /// The colours of the built-in Modes, both different from the accent.
    pub mode_code: Color,
    pub mode_plan: Color,
    pub secondary: Style,
    pub primary_bold: Style,
    /// Plain body text: the primary colour without the weight.
    pub primary: Style,
    /// A filled accent chip, such as the selected tab.
    pub accent_reversed: Style,
    pub assistant_block: Style,
    pub user_block: Style,
    pub user_block_accent: Style,
    pub user_block_text: Style,
    pub answer_text: Style,
    pub item_card_prefix: Style,
    pub item_card_body: Style,
    pub thinking_accent: Style,
    pub shell_accent: Style,
    pub search_accent: Style,
    pub read_accent: Style,
    pub edit_accent: Style,
    pub web_accent: Style,
    pub docs_accent: Style,
    pub git_accent: Style,
    pub permission_accent: Style,
    pub error_accent: Style,
    /// A filled error chip. Not reversed, which marks selected and found text.
    pub error_chip: Style,
    pub badge_ok: Style,
    pub badge_warn: Style,
    pub badge_bad: Style,
    pub badge_info: Style,
    #[cfg(test)]
    pub badge_edit: Style,
    pub pre_text: Style,
    pub diff_add: Style,
    pub diff_delete: Style,
    pub diff_context: Style,
    pub muted: Style,
    pub subtle: Style,
    pub markdown: MarkdownStyles,
}

/// What an answer's Markdown adds to its text style.
#[derive(Debug, Clone, PartialEq)]
pub struct MarkdownStyles {
    /// Levels 1 to 6.
    pub headings: [Style; 6],
    pub code: Style,
    pub emphasis: Style,
    pub strong: Style,
    pub strikethrough: Style,
    pub ordered_marker: Style,
    pub link: Style,
    pub quote: Style,
    /// What code blocks are highlighted in.
    pub(crate) code_theme: EmbeddedThemeName,
}

#[derive(Debug, Clone, Copy)]
struct ThemePalette {
    accent: Color,
    mode_code: Color,
    mode_plan: Color,
    secondary: Color,
    primary_text: Option<Color>,
    body_text: Color,
    user_block_accent: Color,
    item_prefix: Color,
    thinking: Color,
    shell: Color,
    search: Color,
    read: Color,
    edit: Color,
    web: Color,
    docs: Color,
    git: Color,
    permission: Color,
    error: Color,
    success: Color,
    warning: Color,
    info: Color,
    muted: Color,
    subtle: Color,
    code_theme: EmbeddedThemeName,
}

impl Default for UiTheme {
    fn default() -> Self {
        default_theme()
    }
}

/// The colours of `name`, built once per theme.
pub fn colors(name: ThemeName) -> &'static UiTheme {
    static THEMES: LazyLock<[UiTheme; 5]> = LazyLock::new(|| {
        [
            default_theme(),
            catppuccin_theme(),
            dracula_theme(),
            gruvbox_theme(),
            solarized_theme(),
        ]
    });
    match name {
        ThemeName::Default => &THEMES[0],
        ThemeName::Catppuccin => &THEMES[1],
        ThemeName::Dracula => &THEMES[2],
        ThemeName::Gruvbox => &THEMES[3],
        ThemeName::Solarized => &THEMES[4],
    }
}

/// Resolve a theme name to a UiTheme instance. Production code uses [`colors`].
#[cfg(any(test, feature = "test-support"))]
pub fn resolve(name: &str) -> UiTheme {
    colors(ThemeName::parse(name)).clone()
}

/// Parse a user-provided `#RRGGBB` color for custom themes.
#[cfg(test)]
pub fn parse_hex_color(value: &str) -> Result<Color, ParseColorError> {
    let value = value.trim();
    if !value.starts_with('#') {
        return Err(ParseColorError);
    }
    value.parse()
}

pub fn default_theme() -> UiTheme {
    build_theme(ThemePalette {
        accent: Color::Cyan,
        mode_code: Color::Blue,
        mode_plan: Color::Yellow,
        secondary: Color::Gray,
        primary_text: None,
        body_text: Color::White,
        user_block_accent: Color::Cyan,
        item_prefix: Color::Cyan,
        thinking: Color::Blue,
        shell: Color::Green,
        search: Color::LightCyan,
        read: Color::LightBlue,
        edit: Color::Yellow,
        web: Color::LightBlue,
        docs: Color::Magenta,
        git: Color::Green,
        permission: Color::Yellow,
        error: Color::Red,
        success: Color::Green,
        warning: Color::Yellow,
        info: Color::Cyan,
        muted: Color::Gray,
        subtle: Color::DarkGray,
        code_theme: EmbeddedThemeName::Ansi,
    })
}

pub fn catppuccin_theme() -> UiTheme {
    // Catppuccin Mocha palette
    let lavender = Color::Rgb(203, 166, 247);
    let overlay0 = Color::Rgb(108, 112, 134);
    let text = Color::Rgb(205, 214, 244);

    build_theme(ThemePalette {
        accent: lavender,
        mode_code: Color::Rgb(137, 180, 250),
        mode_plan: Color::Rgb(250, 179, 135),
        secondary: overlay0,
        primary_text: Some(text),
        body_text: text,
        user_block_accent: Color::Rgb(137, 180, 250),
        item_prefix: lavender,
        thinking: Color::Rgb(180, 190, 254),
        shell: Color::Rgb(166, 227, 161),
        search: Color::Rgb(116, 199, 236),
        read: Color::Rgb(137, 180, 250),
        edit: Color::Rgb(250, 179, 135),
        web: Color::Rgb(137, 220, 235),
        docs: lavender,
        git: Color::Rgb(166, 227, 161),
        permission: Color::Rgb(249, 226, 175),
        error: Color::Rgb(243, 139, 168),
        success: Color::Rgb(166, 227, 161),
        warning: Color::Rgb(249, 226, 175),
        info: Color::Rgb(137, 180, 250),
        muted: Color::Rgb(127, 132, 156),
        subtle: overlay0,
        code_theme: EmbeddedThemeName::CatppuccinMocha,
    })
}

pub fn dracula_theme() -> UiTheme {
    build_theme(ThemePalette {
        accent: Color::Rgb(189, 147, 249),
        mode_code: Color::Rgb(139, 233, 253),
        mode_plan: Color::Rgb(255, 121, 198),
        secondary: Color::Rgb(98, 114, 164),
        primary_text: Some(Color::Rgb(248, 248, 242)),
        body_text: Color::Rgb(248, 248, 242),
        user_block_accent: Color::Rgb(139, 233, 253),
        item_prefix: Color::Rgb(189, 147, 249),
        thinking: Color::Rgb(255, 121, 198),
        shell: Color::Rgb(80, 250, 123),
        search: Color::Rgb(139, 233, 253),
        read: Color::Rgb(255, 184, 108),
        edit: Color::Rgb(255, 184, 108),
        web: Color::Rgb(139, 233, 253),
        docs: Color::Rgb(189, 147, 249),
        git: Color::Rgb(80, 250, 123),
        permission: Color::Rgb(241, 250, 140),
        error: Color::Rgb(255, 85, 85),
        success: Color::Rgb(80, 250, 123),
        warning: Color::Rgb(255, 184, 108),
        info: Color::Rgb(139, 233, 253),
        muted: Color::Rgb(98, 114, 164),
        subtle: Color::Rgb(68, 71, 90),
        code_theme: EmbeddedThemeName::Dracula,
    })
}

pub fn gruvbox_theme() -> UiTheme {
    build_theme(ThemePalette {
        accent: Color::Rgb(250, 189, 47),
        mode_code: Color::Rgb(131, 165, 152),
        mode_plan: Color::Rgb(254, 128, 25),
        secondary: Color::Rgb(146, 131, 116),
        primary_text: Some(Color::Rgb(235, 219, 178)),
        body_text: Color::Rgb(235, 219, 178),
        user_block_accent: Color::Rgb(142, 192, 124),
        item_prefix: Color::Rgb(250, 189, 47),
        thinking: Color::Rgb(211, 134, 155),
        shell: Color::Rgb(184, 187, 38),
        search: Color::Rgb(142, 192, 124),
        read: Color::Rgb(131, 165, 152),
        edit: Color::Rgb(254, 128, 25),
        web: Color::Rgb(131, 165, 152),
        docs: Color::Rgb(211, 134, 155),
        git: Color::Rgb(184, 187, 38),
        permission: Color::Rgb(250, 189, 47),
        error: Color::Rgb(251, 73, 52),
        success: Color::Rgb(184, 187, 38),
        warning: Color::Rgb(250, 189, 47),
        info: Color::Rgb(131, 165, 152),
        muted: Color::Rgb(168, 153, 132),
        subtle: Color::Rgb(146, 131, 116),
        code_theme: EmbeddedThemeName::GruvboxDark,
    })
}

pub fn solarized_theme() -> UiTheme {
    build_theme(ThemePalette {
        accent: Color::Rgb(38, 139, 210),
        mode_code: Color::Rgb(42, 161, 152),
        mode_plan: Color::Rgb(203, 75, 22),
        secondary: Color::Rgb(88, 110, 117),
        primary_text: Some(Color::Rgb(238, 232, 213)),
        body_text: Color::Rgb(238, 232, 213),
        user_block_accent: Color::Rgb(42, 161, 152),
        item_prefix: Color::Rgb(38, 139, 210),
        thinking: Color::Rgb(108, 113, 196),
        shell: Color::Rgb(133, 153, 0),
        search: Color::Rgb(42, 161, 152),
        read: Color::Rgb(38, 139, 210),
        edit: Color::Rgb(203, 75, 22),
        web: Color::Rgb(42, 161, 152),
        docs: Color::Rgb(108, 113, 196),
        git: Color::Rgb(133, 153, 0),
        permission: Color::Rgb(181, 137, 0),
        error: Color::Rgb(220, 50, 47),
        success: Color::Rgb(133, 153, 0),
        warning: Color::Rgb(181, 137, 0),
        info: Color::Rgb(38, 139, 210),
        muted: Color::Rgb(147, 161, 161),
        subtle: Color::Rgb(88, 110, 117),
        code_theme: EmbeddedThemeName::SolarizedDark,
    })
}

fn build_theme(palette: ThemePalette) -> UiTheme {
    let primary = match palette.primary_text {
        Some(color) => Style::default().fg(color),
        None => Style::default(),
    };
    let primary_bold = primary.bold();

    UiTheme {
        accent: palette.accent,
        mode_code: palette.mode_code,
        mode_plan: palette.mode_plan,
        accent_bold: Style::default().fg(palette.accent).bold(),
        secondary: Style::default().fg(palette.secondary),
        primary_bold,
        primary,
        accent_reversed: Style::default()
            .fg(palette.accent)
            .bold()
            .add_modifier(Modifier::REVERSED),
        assistant_block: Style::default(),
        user_block: Style::default(),
        user_block_accent: Style::default().fg(palette.user_block_accent).bold(),
        user_block_text: Style::default().fg(palette.body_text),
        answer_text: Style::default().fg(palette.body_text),
        item_card_prefix: Style::default().fg(palette.item_prefix).bold(),
        item_card_body: Style::default().fg(palette.body_text),
        thinking_accent: Style::default().fg(palette.thinking).bold(),
        shell_accent: Style::default().fg(palette.shell).bold(),
        search_accent: Style::default().fg(palette.search).bold(),
        read_accent: Style::default().fg(palette.read).bold(),
        edit_accent: Style::default().fg(palette.edit).bold(),
        web_accent: Style::default().fg(palette.web).bold(),
        docs_accent: Style::default().fg(palette.docs).bold(),
        git_accent: Style::default().fg(palette.git).bold(),
        permission_accent: Style::default().fg(palette.permission).bold(),
        error_accent: Style::default().fg(palette.error).bold(),
        error_chip: Style::default().fg(Color::Black).bg(palette.error).bold(),
        badge_ok: Style::default().fg(palette.success).bold(),
        badge_warn: Style::default().fg(palette.warning).bold(),
        badge_bad: Style::default().fg(palette.error).bold(),
        badge_info: Style::default().fg(palette.info).bold(),
        #[cfg(test)]
        badge_edit: Style::default().fg(palette.edit).bold(),
        pre_text: Style::default().fg(palette.body_text),
        diff_add: Style::default().fg(palette.success),
        diff_delete: Style::default().fg(palette.error),
        diff_context: Style::default().fg(palette.subtle),
        muted: Style::default().fg(palette.muted),
        subtle: Style::default().fg(palette.subtle),
        markdown: markdown_styles(palette),
    }
}

fn markdown_styles(palette: ThemePalette) -> MarkdownStyles {
    let heading = Style::default().fg(palette.accent);
    MarkdownStyles {
        headings: [
            heading.bold().underlined(),
            heading.bold(),
            heading.bold().italic(),
            heading.italic(),
            heading.italic(),
            heading.italic(),
        ],
        code: Style::default().fg(palette.info),
        emphasis: Style::default().italic(),
        strong: Style::default().bold(),
        strikethrough: Style::default().crossed_out(),
        ordered_marker: Style::default().fg(palette.read),
        link: Style::default().fg(palette.accent).underlined(),
        quote: Style::default().fg(palette.success),
        code_theme: palette.code_theme,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_pretty_session_roles(theme: &UiTheme) {
        assert_eq!(theme.assistant_block, Style::default());
        assert_eq!(theme.user_block, Style::default());
        assert_ne!(theme.user_block_accent, Style::default());
        assert_ne!(theme.user_block_text, Style::default());
        assert_ne!(theme.answer_text, Style::default());
        assert_ne!(theme.item_card_prefix, Style::default());
        assert_ne!(theme.item_card_body, Style::default());
        assert_ne!(theme.thinking_accent, Style::default());
        assert_ne!(theme.shell_accent, Style::default());
        assert_ne!(theme.search_accent, Style::default());
        assert_ne!(theme.read_accent, Style::default());
        assert_ne!(theme.edit_accent, Style::default());
        assert_ne!(theme.web_accent, Style::default());
        assert_ne!(theme.docs_accent, Style::default());
        assert_ne!(theme.git_accent, Style::default());
        assert_ne!(theme.permission_accent, Style::default());
        assert_ne!(theme.error_accent, Style::default());
        assert_ne!(theme.badge_ok, Style::default());
        assert_ne!(theme.badge_warn, Style::default());
        assert_ne!(theme.badge_bad, Style::default());
        assert_ne!(theme.badge_info, Style::default());
        #[cfg(test)]
        assert_ne!(theme.badge_edit, Style::default());
        assert_ne!(theme.pre_text, Style::default());
        assert_ne!(theme.diff_add, Style::default());
        assert_ne!(theme.diff_delete, Style::default());
        assert_ne!(theme.diff_context, Style::default());
        assert_ne!(theme.muted, Style::default());
        assert_ne!(theme.subtle, Style::default());
    }

    #[test]
    fn resolve_default_returns_valid_theme() {
        let theme = resolve("default");
        assert_eq!(theme.accent, Color::Cyan);
        assert_eq!(theme.secondary, Style::default().fg(Color::Gray));
        assert_pretty_session_roles(&theme);
    }

    #[test]
    fn resolve_catppuccin_has_expected_rgb_values() {
        let theme = resolve("catppuccin");
        assert_eq!(theme.accent, Color::Rgb(203, 166, 247));
        assert_eq!(
            theme.secondary,
            Style::default().fg(Color::Rgb(108, 112, 134))
        );
        assert_pretty_session_roles(&theme);
    }

    #[test]
    fn resolve_dracula_has_expected_accent() {
        let theme = resolve("dracula");
        assert_eq!(theme.accent, Color::Rgb(189, 147, 249));
        assert_pretty_session_roles(&theme);
    }

    #[test]
    fn resolve_gruvbox_has_expected_accent() {
        let theme = resolve("gruvbox");
        assert_eq!(theme.accent, Color::Rgb(250, 189, 47));
        assert_pretty_session_roles(&theme);
    }

    #[test]
    fn resolve_solarized_has_expected_accent() {
        let theme = resolve("solarized");
        assert_eq!(theme.accent, Color::Rgb(38, 139, 210));
        assert_pretty_session_roles(&theme);
    }

    #[test]
    fn resolve_unknown_falls_back_to_default() {
        let theme = resolve("unknown");
        assert_eq!(theme.accent, Color::Cyan);
        assert_eq!(theme.secondary, Style::default().fg(Color::Gray));
        assert_pretty_session_roles(&theme);
    }

    #[test]
    fn every_theme_tells_the_accent_and_the_built_in_modes_apart() {
        for name in ["default", "catppuccin", "dracula", "gruvbox", "solarized"] {
            let theme = resolve(name);
            assert_ne!(theme.mode_code, theme.accent, "{name}: code");
            assert_ne!(theme.mode_plan, theme.accent, "{name}: plan");
            assert_ne!(theme.mode_code, theme.mode_plan, "{name}: code and plan");
        }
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
