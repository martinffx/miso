use super::*;
use crate::tool::{ApprovalRequest, ToolDefinition, ToolEligibility, ToolOutput, ToolScope};
use serde_json::json;
use uuid::Uuid;

struct Fixture(ToolDefinition);
#[async_trait::async_trait]
impl Tool for Fixture {
    fn definition(&self) -> &ToolDefinition {
        &self.0
    }
    async fn execute(
        &self,
        args: Value,
        mut context: ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        if args["unready"] == true {
            context.cancelled().await;
            context.check_cancelled()?;
        }
        if args["panic_before"] == true {
            panic!("before gate");
        }
        if args["skip"] == true {
            return Ok("invalid success".into());
        }
        let mut gate = GateRequest::new(args.clone());
        gate.exclusive_resource = args["resource"].as_str().map(PathBuf::from);
        if args["approval"] == true {
            gate.approval = Some(ApprovalRequest {
                subject: crate::tool::ApprovalSubject::Other,
                title: "Review".into(),
                details: args.clone(),
            });
        }
        context.permission(gate).await?;
        if args["panic_after"] == true {
            panic!("after gate");
        }
        if args["hold"] == true {
            context.report_progress("running".into());
            context.cancelled().await;
            return Err(ToolError::interrupted("partial".into()));
        }
        Ok("executed".into())
    }
}
fn invocation(sequence: usize, args: Value) -> ToolInvocation {
    ToolInvocation::registered(
        sequence,
        Uuid::new_v4(),
        Arc::new(Fixture(ToolDefinition {
            name: "runtime".into(),
            description: "test".into(),
            parameters: json!({"type":"object"}),
            eligibility: ToolEligibility::AllModes,
            scope: ToolScope::AllSessions,
        })),
        args,
    )
}
async fn event(s: &mut Scheduler) -> SchedulerEvent {
    tokio::time::timeout(std::time::Duration::from_secs(2), s.next_event())
        .await
        .unwrap()
        .unwrap()
}

mod configured_limits;
mod exclusion_and_refusal;
mod shared_scheduler_admission;
mod user_reads_and_cancellation;
