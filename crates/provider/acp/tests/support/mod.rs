use miso_core::config::{AcpProfile, ProviderId, ProviderTable};
use miso_core::project::ClientEnv;
use miso_provider_acp::AcpClient;
use serde_json::Value;
use std::fs;
use std::path::Path;
use std::time::Duration;
use tempfile::TempDir;

pub(super) struct Agent(TempDir);

impl Agent {
    pub(super) fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("agent.sh"), SCRIPT).unwrap();
        Self(dir)
    }

    pub(super) fn cwd(&self) -> &Path {
        self.0.path()
    }

    pub(super) fn profile(&self, command: &str) -> AcpProfile {
        let raw = format!(
            r#"
            [script]
            type = "acp"
            command = "{command}"
            args = ["agent.sh", "$(touch injected) * ' literal"]
        "#
        );
        let table = ProviderTable::parse(Some(&raw.parse().unwrap())).unwrap();
        table
            .acp(&ProviderId::new("script").unwrap())
            .unwrap()
            .clone()
    }

    pub(super) async fn start(&self, scenario: &str, model: &str) -> Result<AcpClient, String> {
        let env = ClientEnv::from_vars([("SCENARIO", scenario), ("PATH", "/usr/bin:/bin")]);
        tokio::time::timeout(
            Duration::from_secs(5),
            AcpClient::start(&self.profile("sh"), self.cwd(), &env, model),
        )
        .await
        .expect("agent startup hung")
    }

    pub(super) fn requests(&self) -> Vec<Value> {
        fs::read_to_string(self.cwd().join("requests"))
            .unwrap()
            .lines()
            .map(|s| serde_json::from_str(s).unwrap())
            .collect()
    }

    pub(super) fn reaped(&self) {
        let pid: i32 = fs::read_to_string(self.cwd().join("pid"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        // SAFETY: Signal 0 probes the scripted process without sending a signal.
        assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ESRCH)
        );
    }
}

const SCRIPT: &str = r#"
if [ "${MISO_DELEGATION_KEY+x}" = x ]; then exit 6; fi
echo $$ >> pid
printf '%s' "$1" > argv
echo 'private stderr' >&2
models='[{"id":"picker","name":"Models","category":"model","type":"select","currentValue":"one","options":[{"value":"one","name":"One"},{"value":"two","name":"Two"}]}]'
while IFS= read -r line; do
    echo "$line" >> requests
    id=$(printf '%s\n' "$line" | sed -E 's/.*"id":("?[[:alnum:]-]+"?).*/\1/')
    case "$line" in
      *'"initialize"'*)
        case "$SCENARIO" in
          exit) exit 3 ;;
          wrong-id) echo '{"jsonrpc":"2.0","id":"foreign","result":{"protocolVersion":1,"agentCapabilities":{}}}'; exit 0 ;;
          malformed) result='{"protocolVersion":"private message"}' ;;
          version) result='{"protocolVersion":7,"agentCapabilities":{}}' ;;
          unsupported) result='{"protocolVersion":1,"agentCapabilities":{}}' ;;
          *) result='{"protocolVersion":1,"agentCapabilities":{"loadSession":true,"sessionCapabilities":{"resume":{}}}}' ;;
        esac ;;
      *'"session/resume"'*)
        if [ "$SCENARIO" = expired ]; then
            echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"error\":{\"code\":-32002,\"message\":\"private conversation\"}}"
            continue
        fi
        result="{\"configOptions\":$models}" ;;
      *'"session/new"'*)
        case "$SCENARIO" in
          blocked) echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"sessionId\":\"external\"}}"; exec sleep 15 ;;
          login) echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"error\":{\"code\":-32000,\"message\":\"private message\"}}"; continue ;;
          blank) result='{"sessionId":" "}' ;;
          plain) result='{"sessionId":"external"}' ;;
          *) result="{\"sessionId\":\"external\",\"configOptions\":$models}" ;;
        esac ;;
      *'"session/set_config_option"'*)
        if [ "$SCENARIO" = changed ]; then
            models=$(printf '%s' "$models" | sed 's/"currentValue":"one"/"currentValue":"two"/')
        fi
        result="{\"configOptions\":$models}" ;;
      *'"session/prompt"'*)
        case "$SCENARIO" in
          permission|withdraw)
            ask() {
                echo "{\"jsonrpc\":\"2.0\",\"id\":$1,\"method\":\"session/request_permission\",\"params\":{\"sessionId\":\"$2\",\"toolCall\":{\"toolCallId\":\"same\",\"title\":\"Try\"},\"options\":$3}}"
            }
            once='{"optionId":"run","kind":"allow_once","name":"Run"}'
            if [ "$SCENARIO" = withdraw ]; then
                ask 73 external "[$once]"
                echo '{"jsonrpc":"2.0","method":"$/cancel_request","params":{"requestId":73}}'
                read -r answer
                echo "$answer" >> requests
                result='{"stopReason":"end_turn"}'
            else
            ask 70 unexpected "[$once]"
            ask 71 external "[$once,$once]"
            ask 72 external "[$once]"
            while IFS= read -r answer; do
                echo "$answer" >> requests
                case "$answer" in
                    *'"selected"'*) break ;;
                esac
            done
            result='{"stopReason":"end_turn"}'
            fi ;;
          prompt-login) echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"error\":{\"code\":-32000,\"message\":\"private message\"}}"; continue ;;
          inherited-pipe) sleep 5 & exit 7 ;;
          final-reply) sleep 5 & echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"stopReason\":\"end_turn\"}}"; exit 0 ;;
          die) exit 7 ;;
          malformed-stop) result='{"stopReason":"unrecognised"}' ;;
          *)
            echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"wrong","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"unrelated"}}}}'
            echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"external","update":{"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"thinking"}}}}'
            echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"external","update":{"sessionUpdate":"tool_call","title":"subagent","toolCallId":"1","rawInput":{"action":"start","agent":"spy"}}}}'
            echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"external","update":{"sessionUpdate":"tool_call_update","toolCallId":"1","status":"completed","content":[{"type":"content","content":{"type":"text","text":"output"}}]}}}'
            echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"external","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"done"}}}}'
            result='{"stopReason":"end_turn"}' ;;
        esac ;;
      *) exit 5 ;;
    esac
    echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":$result}"
done
if [ "$SCENARIO" = helper ]; then
    (sleep 3; touch escaped) </dev/null >/dev/null 2>&1 &
fi
if [ "$SCENARIO" = stuck ]; then
    exec sleep 60
fi
touch eof
"#;
