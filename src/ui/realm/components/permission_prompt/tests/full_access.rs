//! A call asking to run unsandboxed: what the prompt says it needs, and its options.
use super::*;

/// The call as the shell tool builds it.
fn full_access_call(command: &str, offer: &[&str], reason: &str) -> ApprovalCall {
    let mut call = shell_call(command, offer);
    let ApprovalSubject::Shell(shell) = &mut call.request.subject else {
        panic!("a shell call");
    };
    shell.justification = Some(Box::new(reason.to_owned().try_into().unwrap()));
    call.request.details["justification"] = serde_json::json!(reason);
    call
}

#[test]
fn a_full_access_call_shows_its_reason_and_need_above_the_command() {
    let call = full_access_call("cat Cargo.toml", &["cat Cargo.toml"], "needs the network");
    let mut waiting = waiting(&[call]);
    let screen = draw(&mut waiting.prompt, 80, 30);
    let position = |text: &str| {
        screen
            .iter()
            .position(|row| row.contains(text))
            .unwrap_or_else(|| panic!("missing {text:?} in {screen:#?}"))
    };
    let reason = position("Reason: needs the network");
    let needs = position("Needs: full access to your machine");
    assert!(reason < needs && needs < position("$ cat Cargo.toml"));
    assert!(shows(&screen, "1. Allow once"), "{screen:#?}");
    assert!(shows(&screen, "2. Always allow"), "{screen:#?}");
    assert!(shows(&screen, "3. Deny"), "{screen:#?}");
    assert!(!mentions_the_sandbox(&screen), "{screen:#?}");
    assert_eq!(draw(&mut waiting.prompt, 80, 30), screen);
    waiting.tap(Key::Char('2'));
    assert_eq!(
        waiting.sent(),
        vec![(waiting.ids[0], Decision::Remember { note: None })]
    );
}

#[test]
fn the_reason_and_need_are_required_reading_before_the_tab_arms() {
    let command = (0..12)
        .map(|line| format!("echo line-{line}"))
        .collect::<Vec<_>>()
        .join("\n");
    let call = full_access_call(&command, &[], "needs the network");
    let mut waiting = waiting_undrawn(&[call]);

    let mut tail_drawn = false;
    for _ in 0..80 {
        tail_drawn |= shows(&draw(&mut waiting.prompt, 80, 16), "echo line-11");
        tap(&mut waiting.prompt, Key::Enter);
        if !waiting.sent().is_empty() {
            assert!(tail_drawn, "armed before the last line was drawn");
            return;
        }
        waiting.prompt.on_key(&KeyEvent {
            code: Key::Down,
            modifiers: KeyModifiers::CONTROL,
        });
    }
    panic!("never armed");
}
