use super::*;
use miso_core::types::{BuildContext, PlanDecision};

fn decide(decision: PlanDecision) -> ClientMessage {
    message(ClientCall::Request(RequestParams {
        session_id: Uuid::new_v4(),
        action: Action::PlanDecision {
            session_id: Uuid::new_v4(),
            review_id: Uuid::new_v4(),
            decision,
        },
    }))
}

#[test]
fn plan_decisions_round_trip() {
    for decision in [
        PlanDecision::Dismiss,
        PlanDecision::Refresh,
        PlanDecision::Revise("edit".into()),
        PlanDecision::Approve {
            context: BuildContext::Keep,
            note: None,
        },
        PlanDecision::Approve {
            context: BuildContext::Clear,
            note: Some("small steps".into()),
        },
    ] {
        let call = decide(decision);
        let line = serde_json::to_string(&call).unwrap();
        assert_eq!(ClientMessage::parse(&line).unwrap(), call);
    }
}

/// An older Client's decision is refused as any unknown variant is, and approves nothing.
#[tokio::test]
async fn an_old_plan_decision_is_invalid_params() {
    for old in [
        json!("BuildHere"),
        json!("BuildFresh"),
        json!({"Feedback": "edit"}),
    ] {
        let mut line = wire(&decide(PlanDecision::Dismiss));
        line["params"]["action"]["PlanDecision"]["decision"] = old;
        let fault = fault_for(line.clone()).await;
        assert!(matches!(fault.error, RpcError::InvalidParams(_)), "{line}");
        assert!(fault.id.is_some(), "{line}");
    }
}
