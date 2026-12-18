//! The Directory Trust question as one form for the editor, tied to the call that opens a thread,
//! and what its answer says.

use std::path::Path;

use agent_client_protocol::v1::schema::{
    CreateElicitationRequest, ElicitationAction, ElicitationContentValue, ElicitationFormMode,
    ElicitationRequestScope, ElicitationSchema, EnumOption, RequestId, StringPropertySchema,
};

use super::text::escaped;
use crate::config::DirectoryTrust;

/// The name of the form's one field.
const CHOICE: &str = "trust";

/// The form that asks whether to trust `root`, scoped to the editor's unanswered open call
/// `request`: the thread has no id yet.
pub(in crate::acp) fn trust_form(request: &RequestId, root: &Path) -> CreateElicitationRequest {
    let option = |trust: DirectoryTrust, label| EnumOption::new(trust.as_str(), label);
    let choice = StringPropertySchema::new()
        .title("Trust this folder?")
        .one_of(vec![
            option(DirectoryTrust::Trusted, "Trust"),
            option(DirectoryTrust::Untrusted, "Don't trust"),
        ]);
    let scope = ElicitationRequestScope::new(request.clone());
    let message = format!(
        "Trust {}? This decides whether sandboxed shell commands may write there. Dismissing the \
         form runs untrusted and asks again next time.",
        escaped(&root.display().to_string())
    );
    CreateElicitationRequest::new(
        ElicitationFormMode::new(
            scope,
            ElicitationSchema::new().property(CHOICE, choice, true),
        ),
        message,
    )
}

/// The decision the editor's answer makes. Dismissing the form, an accept that holds no choice and
/// an action this version does not know make none.
pub(in crate::acp) fn trust_answer(action: &ElicitationAction) -> Option<DirectoryTrust> {
    let ElicitationAction::Accept(accept) = action else {
        return None;
    };
    let Some(ElicitationContentValue::String(choice)) = accept.content.as_ref()?.get(CHOICE) else {
        return None;
    };
    [DirectoryTrust::Trusted, DirectoryTrust::Untrusted]
        .into_iter()
        .find(|trust| trust.as_str() == choice)
}
