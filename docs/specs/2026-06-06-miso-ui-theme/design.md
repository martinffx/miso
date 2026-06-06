# Miso UI Color Theme + Component Library

## Problem

Miso's TUI is plain and unstyled: basic `Block` borders, `Color::Yellow` hardcoded for approval dialogs, no visual feedback for status changes, and ad-hoc rendering throughout `view.rs`. There is no way to customize colors or switch to a different aesthetic.

Users who prefer different terminal aesthetics — or whose terminal color schemes make the basic defaults hard to read — have no recourse. The result is a one-size-fits-all UI that looks unfinished.

## Scope

- **In scope:**
  - A user-configurable color theme system for all TUI surfaces
  - Named "color roles" that abstract semantic meaning from concrete colors
  - Bundled preset themes: `default` (upgraded, prettier) and `catppuccin`
  - A user theme configuration file at `~/.config/miso/config.toml`
  - Four foundational reusable UI components: `Panel`, `Badge`, `Button`, `Spinner`
  - Global static theme access (no signature changes across the codebase)
  - Config loaded once at TUI startup

- **Out of scope:**
  - Live theme switching without restart (edit config + restart for MVP)
  - Custom user-defined theme files (only bundled presets)
  - Per-element granular theming (e.g., "make only the composer border purple")
  - Syntax highlighting themes
  - More than 2 presets (add more post-MVP)

## User Stories

- **US-1:** As a user, I want miso to look polished out of the box with a nicer default theme so it doesn't look like a prototype.
- **US-2:** As a user who likes colorful terminals, I want a `catppuccin` preset so miso matches my aesthetic.
- **US-3:** As a user waiting for a tool call, I want an animated spinner so I know something is happening.
- **US-4:** As a user approving a tool call, I want actual buttons instead of plain text `y/n` so the UI feels interactive.

## Constraints

- Must work with `ratatui`'s `Color` and `Style` types
- Must be optional — users without a config file should see the upgraded `default` theme
- Global static theme (`OnceLock<<UiTheme>`) for zero signature changes
- Config file is TOML at `~/.config/miso/config.toml`
- All components must render using `theme::current()`

---

## Context

### Miso's Current Architecture

Miso is a Rust TUI using `ratatui` with a message-passing architecture:

**Main loop** (`main.rs`): Spawns input task + agent executor task, then runs the `App`.

**App** (`ui/app.rs`): Owns `Terminal<<CrosstermBackend>`, `State`, and message channels. Calls `view(&state, frame)` to render.

**State** (`ui/state.rs`): Holds all UI data:
```rust
pub struct State {
    pub composer: Composer,      // text input buffer
    pub status: StatusLine,      // status text + mode
    pub turn: Turn,              // idle / streaming / awaiting approval / running tool
    pub stream: Option<StreamBuf>, // LLM token buffer
    pub last_interrupt: Option<<Instant>,
}
```

**View** (`ui/view.rs`): Renders three areas vertically:
1. **Stream/Approval area** — shows LLM stream or approval dialog
2. **Status line** — one line showing mode (Idle/InFlight/Error)
3. **Composer** — text input with border

Current rendering uses plain `Block::default().borders(Borders::ALL)` and hardcoded `Color::Yellow` for approval text.

**No config system exists.** Miso reads no files at startup.

### What We Can Reuse from Codex

From studying Codex's codebase:
- **Config pattern**: TOML → struct → runtime usage. We'll do the same but simpler.
- **Theme picker UI**: Not needed for MVP (no live switching), but the config persistence pattern is useful.
- **Component pattern**: `ratatui::widgets::Widget` trait implementations for reusable renderables.

---

## Architecture

### Theme Data Model

```rust
pub struct UiTheme {
    pub accent: Color,              // streaming, links, selection
    pub accent_bold: Style,         // bold accent
    pub success: Color,             // approved, ok
    pub error: Color,               // errors, rejected
    pub warning: Color,             // warnings
    pub secondary: Style,           // dim text
    pub primary_bold: Style,        // headers
    pub panel_border: Style,        // panel borders
    pub panel_bg: Option<<Color>,   // panel background
    pub button_selected: Style,     // selected button
    pub button_unselected: Style,   // unselected button
    pub badge_idle: Style,          // idle badge
    pub badge_streaming: Style,     // streaming badge
    pub badge_error: Style,         // error badge
    pub spinner: Style,             // spinner text
}
```

### Global Static Access

```rust
use std::sync::OnceLock;

static CURRENT_THEME: OnceLock<<UiTheme> = OnceLock::new();

pub fn init_theme(theme: UiTheme) {
    CURRENT_THEME.set(theme).expect("theme already initialized");
}

pub fn current() -> &'static UiTheme {
    CURRENT_THEME.get().expect("theme not initialized")
}
```

Set once at startup in `App::new()`, read everywhere else.

### Preset Definitions

```rust
pub fn default_theme() -> UiTheme {
    UiTheme {
        accent: Color::Cyan,
        accent_bold: Style::default().cyan().bold(),
        success: Color::Green,
        error: Color::Red,
        warning: Color::Yellow,
        secondary: Style::default().dim(),
        primary_bold: Style::default().bold(),
        panel_border: Style::default().fg(Color::Gray),
        panel_bg: None,
        button_selected: Style::default().fg(Color::Black).bg(Color::Cyan),
        button_unselected: Style::default().fg(Color::Cyan),
        badge_idle: Style::default().dim(),
        badge_streaming: Style::default().fg(Color::Cyan).bold(),
        badge_error: Style::default().fg(Color::Red).bold(),
        spinner: Style::default().fg(Color::Cyan),
    }
}

pub fn catppuccin_theme() -> UiTheme {
    // Catppuccin Mocha palette
    UiTheme {
        accent: Color::Rgb(203, 166, 247),       // lavender
        accent_bold: Style::default().fg(Color::Rgb(203, 166, 247)).bold(),
        success: Color::Rgb(166, 227, 161),       // green
        error: Color::Rgb(243, 139, 168),         // red
        warning: Color::Rgb(250, 179, 135),       // peach
        secondary: Style::default().fg(Color::Rgb(108, 112, 134)).dim(), // overlay0
        primary_bold: Style::default().fg(Color::Rgb(205, 214, 244)).bold(), // text
        panel_border: Style::default().fg(Color::Rgb(69, 71, 90)),      // surface1
        panel_bg: Some(Color::Rgb(30, 30, 46)),   // base
        button_selected: Style::default().fg(Color::Rgb(30, 30, 46)).bg(Color::Rgb(203, 166, 247)),
        button_unselected: Style::default().fg(Color::Rgb(203, 166, 247)),
        badge_idle: Style::default().fg(Color::Rgb(108, 112, 134)),
        badge_streaming: Style::default().fg(Color::Rgb(203, 166, 247)).bold(),
        badge_error: Style::default().fg(Color::Rgb(243, 139, 168)).bold(),
        spinner: Style::default().fg(Color::Rgb(203, 166, 247)),
    }
}
```

### Config Loading

```toml
# ~/.config/miso/config.toml
# Optional — if missing, "default" theme is used

theme = "catppuccin"
```

```rust
// config.rs
use serde::Deserialize;

#[derive(Deserialize, Default)]
struct Config {
    #[serde(default)]
    theme: String, // defaults to "" which means "default"
}

pub fn load_config() -> UiTheme {
    let config_dir = dirs::config_dir().unwrap_or_default().join("miso");
    let config_path = config_dir.join("config.toml");
    
    let theme_name = if config_path.exists() {
        let contents = std::fs::read_to_string(&config_path).unwrap_or_default();
        let config: Config = toml::from_str(&contents).unwrap_or_default();
        config.theme
    } else {
        String::new()
    };
    
    match theme_name.as_str() {
        "catppuccin" => catppuccin_theme(),
        _ => default_theme(),
    }
}
```

### Component APIs

All components implement `ratatui::widgets::Widget` and read `theme::current()` internally.

```rust
// Panel — bordered container with optional title
pub struct Panel<'a> {
    pub title: Option<&'a str>,
    pub content: Paragraph<'a>,
}

// Badge — colored status label
pub struct Badge<'a> {
    pub label: &'a str,
}
impl<'a> Badge<'a> {
    pub fn idle(label: &'a str) -> Self { ... }
    pub fn streaming(label: &'a str) -> Self { ... }
    pub fn error(label: &'a str) -> Self { ... }
}

// Button — styled action box
pub struct Button<'a> {
    pub label: &'a str,
    pub selected: bool,
    pub shortcut: Option<&'a str>, // e.g., Some("y")
}

// Spinner — animated indicator
pub struct Spinner<'a> {
    pub label: &'a str,
    pub frame: usize, // animation frame (0-3)
}
```

---

## API Design

### Config File Schema

```toml
# ~/.config/miso/config.toml
# Optional. If missing or theme unspecified, "default" is used.

theme = "catppuccin"  # "default" | "catppuccin"
```

### Theme Access API

```rust
// theme.rs

/// Initialize the global theme. Called once in App::new().
pub fn init_theme(theme: UiTheme);

/// Get the current theme. Panics if not initialized.
pub fn current() -> &'static UiTheme;

/// Resolve theme name to UiTheme instance.
pub fn resolve(name: &str) -> UiTheme;
```

### Component API

```rust
// components/panel.rs
pub struct Panel<'a> { ... }
impl<'a> Widget for Panel<'a> { ... }

// components/badge.rs  
pub struct Badge<'a> { ... }
impl<'a> Badge<'a> {
    pub fn idle(label: &'a str) -> Self;
    pub fn streaming(label: &'a str) -> Self;
    pub fn error(label: &'a str) -> Self;
}
impl<'a> Widget for Badge<'a> { ... }

// components/button.rs
pub struct Button<'a> { ... }
impl<'a> Widget for Button<'a> { ... }

// components/spinner.rs
pub struct Spinner<'a> { ... }
impl<'a> Widget for Spinner<'a> { ... }
```

---

## Data Model

### Theme Storage

Themes are **code-defined** in `theme.rs`. A `HashMap<&'static str, fn() -> UiTheme>` maps names to constructor functions.

```rust
lazy_static! {
    static ref PRESETS: HashMap<&'static str, fn() -> UiTheme> = {
        let mut m = HashMap::new();
        m.insert("default", default_theme as fn() -> UiTheme);
        m.insert("catppuccin", catppuccin_theme as fn() -> UiTheme);
        m
    };
}
```

### Config → Theme Resolution

```rust
pub fn resolve(name: &str) -> UiTheme {
    match PRESETS.get(name) {
        Some(constructor) => constructor(),
        None => default_theme(),
    }
}
```

---

## Migration Plan (view.rs Changes)

Current `view.rs` rendering → New themed rendering:

| Current | New |
|---------|-----|
| Plain `Paragraph` with `Color::Yellow` for approval | `Panel` with `Badge` + `Button` |
| Plain status text | `Badge::idle/streaming/error` |
| Plain composer `Block` | `Panel` with title |
| No spinner when streaming | `Spinner` in status area |

Specific changes:
1. **Approval dialog**: Wrap in `Panel { title: "Approval Required" }`, use `Button { "Yes", shortcut: "y" }` and `Button { "No", shortcut: "n" }`
2. **Status line**: Replace plain text with `Badge::streaming("streaming...")` / `Badge::error("error")` / `Badge::idle("idle")`
3. **Composer**: Wrap in `Panel { title: "Composer" }` with theme border
4. **Streaming**: Show `Spinner { label: "streaming..." }` alongside status badge

---

## Trade-offs

| Decision | Chosen Approach | Alternatives Considered |
|----------|----------------|------------------------|
| **Theme storage** | Code-defined presets | User-editable files — too complex for MVP |
| **Theme access** | Global static (`OnceLock`) | Pass through `State` — would change many signatures |
| **Config loading** | Once at startup | Watch file for changes — too complex for MVP |
| **Live switching** | No — edit + restart | `/theme` command — deferred to post-MVP |
| **Number of presets** | 2 | 5+ — can add more later easily |
| **Component count** | 4 | 5+ — progress bar deferred until needed |

**Why this approach wins:**
- Minimal changes to existing architecture
- No signature changes to `view()` or `update()`
- Users get immediate visual improvement
- Easy to add more presets later (just add a constructor to `theme.rs`)

---

## Open Questions

1. **Should we include `dirs` crate for cross-platform config directory detection?**
   - *Recommendation:* Yes. It handles `~/.config/miso` on Linux, `~/Library/Application Support/miso` on macOS, etc.

2. **Should the spinner animation cycle be driven by `Msg::Tick`?**
   - *Recommendation:* Yes. `view.rs` reads `state.tick_count % 4` to pick the spinner frame.

3. **Should Button support keyboard navigation (arrow keys to select, Enter to activate)?**
   - *Recommendation:* No for MVP. Buttons are visual only; `y`/`n` keys still handled by existing key logic in `input.rs`.

---

## Implementation Notes

### New Files
```
src/ui/theme.rs           # Theme data model + presets + global static
src/ui/config.rs          # TOML config loader
src/ui/components/mod.rs  # Component module exports
src/ui/components/panel.rs
src/ui/components/badge.rs
src/ui/components/button.rs
src/ui/components/spinner.rs
```

### Modified Files
```
src/ui/mod.rs      # Add theme, config, components modules
src/ui/app.rs      # Load config + init theme in App::new()
src/ui/view.rs     # Use themed components
src/ui/state.rs    # Add tick_count for spinner animation
Cargo.toml         # Add toml, serde, lazy_static, dirs dependencies
```

### Dependency Order
1. `theme.rs` — data model (no dependencies on other new code)
2. `config.rs` — reads TOML, calls `theme::resolve()`
3. `components/` — each reads `theme::current()`
4. `app.rs` — calls `config::load_config()` then `theme::init_theme()`
5. `view.rs` — uses components
6. `state.rs` — add `tick_count`

### Test Strategy
- **Unit tests** in each component file using `insta` snapshot testing (if added) or manual assertions
- **Integration test**: Create config file, run app, verify theme is loaded
- **Visual verification**: Run miso, confirm borders, colors, spinner appear correctly
