use super::*;

#[test]
fn the_cli_owns_the_choice_and_only_its_offer_goes_back() {
    let mut w = waiting_undrawn(&[]);
    check_external_choice(&mut w);
    use miso_core::types::LiveChange;
    w.live
        .live_change(LiveChange::ExternalPermissions(Default::default()));
    w.publish_children(vec![]);
    assert_eq!(
        miso_ui_store::agent::waiting_kind(w.agent.borrow().state()),
        None
    );
}

#[test]
fn escape_withdraws_only_the_drawn_request_and_a_republish_cannot_send_it_twice() {
    use miso_core::types::{ExternalChoice, ExternalOption, ExternalPermission, LiveChange};
    let mut w = waiting_undrawn(&[]);
    let id = uuid::Uuid::new_v4();
    w.live
        .live_change(LiveChange::ExternalPermissions(std::sync::Arc::new(vec![
            ExternalPermission {
                call_id: "same".into(),
                id,
                title: "Write?".into(),
                options: vec![ExternalOption {
                    id: "allow".into(),
                    name: "Write once".into(),
                    kind: ExternalChoice::AllowOnce,
                }],
            },
        ])));
    w.publish_children(vec![]);
    w.tap(Key::Esc);
    assert!(w.commands.try_recv().is_err());
    draw(&mut w.prompt, 30, 15);
    w.tap(Key::Esc);
    assert_eq!(
        w.commands.try_recv().unwrap(),
        Action::ExternalPermission {
            request_id: id,
            option_id: None
        }
    );
    w.publish_children(vec![]);
    draw(&mut w.prompt, 30, 15);
    w.tap(Key::Enter);
    assert!(w.commands.try_recv().is_err());
}

#[test]
fn resizing_after_a_server_tab_keeps_the_cli_choice_visible() {
    let mut w = waiting_undrawn(&[mcp_call(
        "docs",
        "search",
        serde_json::json!({"query":"rust"}),
    )]);
    assert!(shows(&draw(&mut w.prompt, 72, 20), "rust"));
    check_external_choice(&mut w);
}

#[test]
fn a_subagents_cli_permission_is_named_from_its_own_session() {
    use miso_core::types::{ExternalPermission, LiveChange};
    let mut w = waiting_undrawn(&[]);
    let root = w.live.live.session().clone();
    let mut child = waiting_child(&root, "Researcher");
    let model = "cursor/default".parse().unwrap();
    miso_core::types::apply_model(&mut child, model);
    let child = child.apply_live(&LiveChange::ExternalPermissions(std::sync::Arc::new(vec![
        ExternalPermission {
            id: uuid::Uuid::new_v4(),
            call_id: "call".into(),
            title: "Run cargo test?".into(),
            options: Vec::new(),
        },
    ])));
    w.publish_children(vec![child]);
    let shown = draw(&mut w.prompt, 72, 20);
    assert!(shows(&shown, "Researcher label · cursor CLI"), "{shown:?}");
}

fn check_external_choice(w: &mut Waiting) {
    use miso_core::types::{ExternalChoice, ExternalOption, ExternalPermission, LiveChange};
    let id = uuid::Uuid::new_v4();
    w.live
        .live_change(LiveChange::ExternalPermissions(std::sync::Arc::new(vec![
            ExternalPermission {
                call_id: "same".into(),
                id,
                title: "Run cargo test?".into(),
                options: vec![
                    ExternalOption {
                        id: "y".into(),
                        name: "Run once".into(),
                        kind: ExternalChoice::AllowOnce,
                    },
                    ExternalOption {
                        id: "n".into(),
                        name: "Skip".into(),
                        kind: ExternalChoice::RejectOnce,
                    },
                ],
            },
        ])));
    w.publish_children(vec![]);
    let first = draw(&mut w.prompt, 36, 16);
    assert_eq!(first, draw(&mut w.prompt, 36, 16));
    assert!(shows(&draw(&mut w.prompt, 43, 16), "Run cargo test?"));
    assert!(shows(&first, "Run cargo test?"), "{first:?}");
    assert!(shows(&first, "2. Skip"), "{first:?}");
    assert!(shows(&first, "CLI"), "{first:?}");
    w.tap(Key::Char('2'));
    assert_eq!(
        w.commands.try_recv().unwrap(),
        Action::ExternalPermission {
            request_id: id,
            option_id: Some("n".into()),
        }
    );
}
