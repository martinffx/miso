# Implementation Plan: Miso UI Theme + Components

## Goal

Add a user-configurable color theme system (default + catppuccin presets) and four reusable UI components (Panel, Badge, Button, Spinner) to miso's TUI, making it look polished and colorful.

## Phase 1: Dependencies & Project Setup

### T1: Add Cargo dependencies
**Inputs:**
- Current `Cargo.toml` (has `ratatui`, `tokio`, `unicode-segmentation`)
- Spec: theme system needs `serde` + `toml` for config parsing

**Description:**
Add `toml` and `serde` to `Cargo.toml`. No `lazy_static` needed — we use `std::sync::OnceLock` for the global theme. No `dirs` needed yet — config path can be hardcoded as `~/.config/miso/config.toml` for MVP (or use `dirs` if you prefer cross-platform, but user said keep it simple).

**Files:**
- Modify: `Cargo.toml`

**Validation:**
- `cargo check` passes
- All crates compile cleanly with existing code

---

## Phase 2: Config (Global, Eager, Read-Only)

### T2: Create src/config.rs with global Config struct
**Inputs:**
- Spec: TOML config at `~/.config/miso/config.toml`
- Config is global (not UI-specific), read eagerly at startup

**Description:**
Create `src/config.rs` at crate root with:
- `Config` struct with `theme: String` (defaulting to `""` meaning default theme)
- `load_config()` function that:
  1. Reads `~/.config/miso/config.toml` if it exists
  2. Parses with `toml::from_str::<Config>()`
  3. Returns Config with theme field set (or empty string if missing/file doesn't exist)
- Config is read eagerly once in `main.rs` and passed into `App::new()`
- Config is read-only after startup

**Files:**
- Create: `src/config.rs`
- Modify: `src/main.rs` (load config before creating App)

**Validation:**
- `load_config()` returns default theme when no config file exists
- `load_config()` returns catppuccin when file has `theme = "catppuccin"`
- `load_config()` handles malformed TOML gracefully (returns default)

---

## Phase 3: Theme Data Model

### T3: Create src/ui/theme.rs with UiTheme and presets
**Inputs:**
- Spec section "Theme Data Model"
- `Config` struct from T2

**Description:**
Create `src/ui/theme.rs` with:
- `UiTheme` struct with all color roles (14 fields)
- `default_theme()` constructor — prettier than current hardcoded colors (not just a clone of today's look)
- `catppuccin_theme()` constructor — Catppuccin Mocha palette
- `resolve(name: &str) -> UiTheme` — simple match, no HashMap:
  ```rust
  pub fn resolve(name: &str) -> UiTheme {
      match name {
          "catppuccin" => catppuccin_theme(),
          _ => default_theme(),
      }
  }
  ```
- Global `OnceLock<<UiTheme>` for runtime access
- `init_theme(theme: UiTheme)` — called once at startup
- `use_theme() -> &'static UiTheme` — React-style hook, used by components

**Files:**
- Create: `src/ui/theme.rs`
- Modify: `src/ui/mod.rs` (add `pub mod theme`)

**Validation:**
- `UiTheme` compiles with all fields present
- `theme::resolve("default")` and `theme::resolve("catppuccin")` return valid themes
- `theme::use_theme()` panics before init, returns theme after init
- `use_theme()` is the only public accessor (hide the OnceLock)

### T4: Wire config into theme init in main.rs
**Inputs:**
- T2 (config.rs)
- T3 (theme.rs)

**Description:**
In `main.rs`:
1. Call `config::load_config()` before creating App
2. Call `theme::init_theme(theme::resolve(&config.theme))`
3. Pass config to `App::new(config, ...)` if App needs it

**Files:**
- Modify: `src/main.rs`
- Modify: `src/ui/app.rs` (accept Config if needed)

**Validation:**
- App compiles and runs
- Theme is initialized before any rendering happens

---

## Phase 4: Components

### T5: Create Panel component
**Inputs:**
- Spec section "Component APIs" (Panel)
- `use_theme()` for border/panel styles

**Description:**
Create `src/ui/components/panel.rs` with:
- `Panel<'a>` struct with `title: Option<&'a str>` and inner content
- `Widget` implementation that:
  - Draws a `Block` with border using `theme.panel_border`
  - Optionally sets background with `theme.panel_bg`
  - Renders title (if any) in `theme.primary_bold`
  - Renders inner content inside the block

**Files:**
- Create: `src/ui/components/panel.rs`
- Create: `src/ui/components/mod.rs` (add `pub mod panel`)

**Validation:**
- `Panel` implements `Widget`
- Renders without panic in a test with a small `Buffer`
- Border color comes from current theme

### T6: Create Badge component
**Inputs:**
- Spec section "Component APIs" (Badge)
- `use_theme()` for badge styles

**Description:**
Create `src/ui/components/badge.rs` with:
- `Badge<'a>` struct with `label: &'a str` and `style: Style`
- Static constructors: `Badge::idle()`, `Badge::streaming()`, `Badge::error()`
- `Widget` implementation rendering single-line label with appropriate style

**Files:**
- Create: `src/ui/components/badge.rs`
- Modify: `src/ui/components/mod.rs` (add `pub mod badge`)

**Validation:**
- `Badge` implements `Widget`
- `Badge::idle("test")` renders with theme's `badge_idle` style
- All three variants render without panic

### T7: Create Button component
**Inputs:**
- Spec section "Component APIs" (Button)
- `use_theme()` for button styles

**Description:**
Create `src/ui/components/button.rs` with:
- `Button<'a>` struct with `label: &'a str`, `selected: bool`, `shortcut: Option<&'a str>`
- `Widget` implementation rendering `[ Yes (y) ]` format
- Selected vs unselected styles from theme

**Files:**
- Create: `src/ui/components/button.rs`
- Modify: `src/ui/components/mod.rs` (add `pub mod button`)

**Validation:**
- `Button` implements `Widget`
- Selected and unselected styles differ
- Shortcut text appears when provided

### T8: Create Spinner component
**Inputs:**
- Spec section "Component APIs" (Spinner)
- `use_theme()` for spinner color

**Description:**
Create `src/ui/components/spinner.rs` with:
- `Spinner<'a>` struct with `label: &'a str`, `frame: usize`
- `Widget` implementation rendering one of 4 characters (`⠋⠙⠹⠸`) based on `frame % 4`
- Color from `theme.spinner`, label after spinner char

**Files:**
- Create: `src/ui/components/spinner.rs`
- Modify: `src/ui/components/mod.rs` (add `pub mod spinner`)

**Validation:**
- `Spinner` implements `Widget`
- Frame 0 renders `⠋`, frame 1 renders `⠙`, etc.
- Uses theme spinner color

---

## Phase 5: Wire Components Into View

### T9: Add tick_count to State for spinner animation
**Inputs:**
- Spec: spinner needs frame counter
- Current `State` struct

**Description:**
Add `pub tick_count: usize` to `State`. Initialize to 0 in `Default`. Increment on `Msg::Tick` in `update.rs`.

**Files:**
- Modify: `src/ui/state.rs`
- Modify: `src/ui/update.rs`

**Validation:**
- `cargo check` passes
- `State::default()` has `tick_count = 0`
- After `Msg::Tick`, `tick_count` increments

### T10: Rewrite view.rs to use themed components
**Inputs:**
- All component files (T5-T8)
- `use_theme()` for any remaining styling
- Current `view.rs` rendering logic

**Description:**
Replace `view.rs` rendering:
1. **Approval dialog**: `Panel { title: "Approval Required" }` + `Button { "Yes", shortcut: "y" }` + `Button { "No", shortcut: "n" }`
2. **Status line**: `Badge::streaming("streaming...")` / `Badge::error("error")` / `Badge::idle("idle")`
3. **Composer**: `Panel { title: "Composer" }` with theme border
4. **Streaming**: `Spinner { label: "streaming...", frame: state.tick_count }` alongside status badge
5. **Stream content**: Remove `Color::Yellow` hardcoding

**Files:**
- Modify: `src/ui/view.rs`
- Modify: `src/ui/components/mod.rs` (re-export all components)

**Validation:**
- `cargo check` passes
- App compiles and runs

---

## Phase 6: Integration & Quality Gates

### T11: Run cargo test and verify all tests pass
**Inputs:**
- All previous tasks

**Description:**
Run full test suite. Fix any failures from State changes breaking existing tests.

**Files:**
- Modify: any test files needing fixes

**Validation:**
- `cargo test` passes (including existing tests in `update.rs`)
- No regressions in existing functionality

### T12: Manual visual verification
**Inputs:**
- Running miso TUI

**Description:**
Run `cargo run`. Visually verify:
1. Default theme: panel borders, status badges, composer looks polished
2. Catppuccin theme: lavender accents, nice backgrounds
3. Spinner animates during "streaming" state
4. Approval dialog shows Yes/No buttons
5. No visual glitches or panics

**Files:**
- None (manual test)

**Validation:**
- All 5 visual checks pass
- No crashes or rendering artifacts

### T13: Update docs if needed
**Inputs:**
- Any documentation about config or theming

**Description:**
If `AGENTS.md` or `CLAUDE.md` mentions config locations, update them.

**Files:**
- Modify: `AGENTS.md` or `CLAUDE.md` (if needed)

**Validation:**
- Docs reflect new config path (`~/.config/miso/config.toml`)

---

## Dependency Map

```
T1 (Cargo deps)
  → T2 (Config loader)
    → T3 (Theme model) → T4 (Wire config → theme init)
      → T5 (Panel) → T6 (Badge) → T7 (Button) → T8 (Spinner)
        → T9 (State tick_count)
          → T10 (Rewrite view.rs)
            → T11 (cargo test)
              → T12 (Manual verify)
                → T13 (Docs)
```

## Task Summary

| ID | Name | Est. Time | Depends On |
|----|------|-----------|------------|
| T1 | Add Cargo dependencies | 5 min | — |
| T2 | Create src/config.rs | 20 min | T1 |
| T3 | Create src/ui/theme.rs | 20 min | T1 |
| T4 | Wire config → theme init in main.rs | 10 min | T2, T3 |
| T5 | Panel component | 20 min | T3 |
| T6 | Badge component | 15 min | T3 |
| T7 | Button component | 20 min | T3 |
| T8 | Spinner component | 15 min | T3 |
| T9 | Add tick_count to State | 10 min | — |
| T10 | Rewrite view.rs with components | 30 min | T5-T9 |
| T11 | cargo test verification | 10 min | T10 |
| T12 | Manual visual verification | 10 min | T11 |
| T13 | Update docs | 10 min | T12 |

**Total estimate: ~3.5 hours**
