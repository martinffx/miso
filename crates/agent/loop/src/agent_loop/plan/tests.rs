use super::*;

#[test]
fn plan_limit_leaves_room_for_worst_case_json_escaping_and_framing() {
    assert_eq!(PlanFile::MAX_BYTES, 1024 * 1024);
    let escaped = serde_json::to_string(&"\0".repeat(PlanFile::MAX_BYTES)).unwrap();
    assert!(escaped.len() + 1024 < miso_client::MAX_LINE_BYTES);
}
