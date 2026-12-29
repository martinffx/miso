use super::*;

fn load(contents: &str) -> LoadedConfig {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("miso.toml");
    std::fs::write(&path, contents).unwrap();
    Config::load_with_state_from(&path, &ModelNames::default()).unwrap()
}

#[test]
fn the_shape_and_blink_are_read_from_the_file() {
    for shape in CursorShape::ALL {
        for blink in [true, false] {
            let contents = format!("cursor = \"{}\"\ncursor_blink = {blink}\n", shape.as_str());
            let loaded = load(&contents);
            let style = CursorStyle { shape, blink };
            assert_eq!(loaded.config.cursor, style);
            assert_eq!(loaded.saved.cursor, style);
        }
    }
}

#[test]
fn a_cursor_nothing_describes_is_a_blinking_block() {
    let block = CursorStyle {
        shape: CursorShape::Block,
        blink: true,
    };
    let loaded = load("");
    assert_eq!(Config::default().cursor, block);
    assert_eq!(loaded.config.cursor, block);
    assert_eq!(loaded.saved.cursor, block);

    // As from an older Daemon.
    let mut wire = serde_json::to_value(loaded.saved).unwrap();
    wire.as_object_mut().unwrap().remove("cursor").unwrap();
    let read: SavedDefaults = serde_json::from_value(wire).unwrap();
    assert_eq!(read.cursor, block);
}

#[test]
fn other_values_are_rejected_by_name() {
    for (line, named) in [
        ("cursor = \"beam\"", "underline"),
        ("cursor = 1", "cursor"),
        ("cursor = { bar = {} }", "cursor"),
        ("cursor_blink = \"slow\"", "cursor_blink"),
    ] {
        let error = toml::from_str::<Config>(line).unwrap_err().to_string();
        assert!(error.contains(named), "{line}: {error}");
    }
}

#[test]
fn a_save_keeps_the_comments() {
    let doc = "cursor = \"block\" # shape\ncursor_blink = true # blink\n";
    let doc = edit::set(doc, &Setting::Cursor(CursorShape::Underline)).unwrap();
    let doc = edit::set(&doc, &Setting::CursorBlink(false)).unwrap();
    assert_eq!(
        doc,
        "cursor = \"underline\" # shape\ncursor_blink = false # blink\n"
    );
}
