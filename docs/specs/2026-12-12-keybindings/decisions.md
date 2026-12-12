# Unattended Decisions

## T2a: plan names src/keymap/keymap.rs; clippy module_inception rejects it

- **Answer:** the Keymap type lives in `src/keymap/map.rs`; later tasks that list `src/keymap/keymap.rs` mean this file.
- **Why:** `clippy::module_inception` fails `make lint` (`-D warnings`) for `keymap/keymap.rs`; the type name and API are unchanged.
- **Source:** Loop batch 1
