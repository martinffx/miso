# Providers

Miso reaches any provider that speaks the OpenAI Responses or OpenAI Chat Completions API by adding a `[providers.<name>]` table to `miso.toml`. The keys and rules are in [Providers and models](usage.md#providers-and-models). Replace `<model>` with a model the provider serves, and set the environment variable named by `credential` to your token.

Sources for the HTTP examples are at the end.

## External agents over ACP

Install the agent or adapter you have permission to use and sign in through
its CLI. Check the command and arguments for your version. Miso starts the
program in the workspace and speaks ACP v1 over standard input and output.
The CLI runs its own tools with its own permissions. Use a bare executable name
from a trusted PATH or an absolute path for \`command\`. Relative paths could run
a program supplied by the workspace.

Add the profiles you want to [`miso.toml`](usage.md#misotoml). Set `model` above
the first table to make one the default, or use `/model` to choose it later.

```toml
model = "codex/default"

[providers.codex]
type = "acp"
command = "codex-acp"

[providers.antigravity]
type = "acp"
command = "agy"
args = ["acp"]

[providers.cursor]
type = "acp"
command = "cursor-agent"
args = ["acp"]
```

### Compatibility

All three examples passed Miso's configuration tests. **Live compatibility
is unverified** for Codex (`codex-acp`), Antigravity (`agy acp`) and Cursor
(`cursor-agent acp`). No vendor CLI version was tested as Main or a Subagent.
Model selection, streaming, approvals, cancellation, recovery and delegation
depend on the installed agent.

Scripted ACP v1 agents exercised model selection, streaming, permission
choices, cancellation and reopening a conversation. A scripted Main used
Miso's MCP server to delegate to both native and ACP Subagents.
See [Running an external agent](usage.md#running-an-external-agent) for what
to expect when a feature is unavailable.

## Cloudflare AI Gateway

Base URL `https://api.cloudflare.com/client/v4/accounts/<account_id>/ai/v1`. This entry uses Chat Completions. A token needs Account > Workers AI > Read. `cf-aig-gateway-id` is required for Workers AI models. Cloudflare rejects unknown body fields; its documentation does not mention the stream-usage request, so set `stream_usage = false` if the gateway rejects it.

```toml
# Checked against the provider's documentation; not tested live.
model = "cloudflare/<model>"

[providers.cloudflare]
url = "https://api.cloudflare.com/client/v4/accounts/<account_id>/ai/v1"
endpoint = "chat_completions"
credential = "CLOUDFLARE_API_TOKEN"
models_dev = ["cloudflare-ai-gateway", "cloudflare-workers-ai"]
headers = { "cf-aig-gateway-id" = "<gateway-id>" }
```

## Modal

Base URL is your Endpoint host plus `/v1`. Modal documents both Endpoints and a bearer token (or two named headers; Miso sends its one token as a bearer token, or in one named header with `credential_header`). It sends usage without a request.

```toml
# Checked against the provider's documentation; not tested live.
model = "modal/<model>"

[providers.modal]
url = "https://<endpoint-host>/v1"
endpoint = "chat_completions"
credential = "MODAL_TOKEN"
stream_usage = false
```

```toml
# Checked against the provider's documentation; not tested live.
model = "modal/<model>"

[providers.modal]
url = "https://<endpoint-host>/v1"
endpoint = "responses"
credential = "MODAL_TOKEN"
```

## Fireworks

Base URL `https://api.fireworks.ai/inference/v1`. Fireworks documents both Endpoints, sends usage without a request and rejects unknown body fields.

```toml
# Checked against the provider's documentation; not tested live.
model = "fireworks/<model>"

[providers.fireworks]
url = "https://api.fireworks.ai/inference/v1"
endpoint = "chat_completions"
credential = "FIREWORKS_API_KEY"
models_dev = ["fireworks-ai"]
stream_usage = false
```

```toml
# Checked against the provider's documentation; not tested live.
model = "fireworks/<model>"

[providers.fireworks]
url = "https://api.fireworks.ai/inference/v1"
endpoint = "responses"
credential = "FIREWORKS_API_KEY"
models_dev = ["fireworks-ai"]
```

## Together

Base URL `https://api.together.ai/v1`. Together documents both Endpoints. Reasoning arrives in `reasoning` or `reasoning_content`, by model; Miso accepts either by default. Its documentation does not say whether it honours a request for stream usage.

```toml
# Checked against the provider's documentation; not tested live.
model = "together/<model>"

[providers.together]
url = "https://api.together.ai/v1"
endpoint = "chat_completions"
credential = "TOGETHER_API_KEY"
models_dev = ["togetherai"]
```

```toml
# Checked against the provider's documentation; not tested live.
model = "together/<model>"

[providers.together]
url = "https://api.together.ai/v1"
endpoint = "responses"
credential = "TOGETHER_API_KEY"
models_dev = ["togetherai"]
```

## Groq

Base URL `https://api.groq.com/openai/v1`. Groq documents Chat Completions and a beta, stateless Responses API. Usage is requested. `n` must be 1 (Miso sends none). Reasoning needs `reasoning_format` or `include_reasoning` in the body; `max_completion_tokens` carries the output-token limit.

```toml
# Checked against the provider's documentation; not tested live.
model = "groq/<model>"

[providers.groq]
url = "https://api.groq.com/openai/v1"
endpoint = "chat_completions"
credential = "GROQ_API_KEY"
body = { reasoning_format = "parsed" }
```

```toml
# Checked against the provider's documentation; not tested live.
model = "groq/<model>"

[providers.groq]
url = "https://api.groq.com/openai/v1"
endpoint = "responses"
credential = "GROQ_API_KEY"
```

## DeepInfra

Base URL `https://api.deepinfra.com/v1/openai`. DeepInfra documents both Endpoints, requests usage and uses `max_tokens` for the output-token limit.

```toml
# Checked against the provider's documentation; not tested live.
model = "deepinfra/<model>"

[providers.deepinfra]
url = "https://api.deepinfra.com/v1/openai"
endpoint = "chat_completions"
credential = "DEEPINFRA_API_KEY"
```

```toml
# Checked against the provider's documentation; not tested live.
model = "deepinfra/<model>"

[providers.deepinfra]
url = "https://api.deepinfra.com/v1/openai"
endpoint = "responses"
credential = "DEEPINFRA_API_KEY"
```

## Cerebras

Base URL `https://api.cerebras.ai/v1`. Cerebras documents Chat Completions only. `n` must be 1 (Miso sends none). Reasoning needs `reasoning_format` in the body.

```toml
# Checked against the provider's documentation; not tested live.
model = "cerebras/<model>"

[providers.cerebras]
url = "https://api.cerebras.ai/v1"
endpoint = "chat_completions"
credential = "CEREBRAS_API_KEY"
body = { reasoning_format = "parsed" }
```

## Nebius Token Factory

Base URL `https://api.tokenfactory.nebius.com/v1`. Nebius Token Factory documents both Endpoints and sends usage only when requested.

```toml
# Checked against the provider's documentation; not tested live.
model = "nebius/<model>"

[providers.nebius]
url = "https://api.tokenfactory.nebius.com/v1"
endpoint = "chat_completions"
credential = "NEBIUS_API_KEY"
models_dev = ["nebius"]
```

```toml
# Checked against the provider's documentation; not tested live.
model = "nebius/<model>"

[providers.nebius]
url = "https://api.tokenfactory.nebius.com/v1"
endpoint = "responses"
credential = "NEBIUS_API_KEY"
models_dev = ["nebius"]
```

## Baseten

Base URL `https://inference.baseten.co/v1`. Baseten documents both Endpoints, sends usage only when requested and rejects unknown body fields.

```toml
# Checked against the provider's documentation; not tested live.
model = "baseten/<model>"

[providers.baseten]
url = "https://inference.baseten.co/v1"
endpoint = "chat_completions"
credential = "BASETEN_API_KEY"
```

```toml
# Checked against the provider's documentation; not tested live.
model = "baseten/<model>"

[providers.baseten]
url = "https://inference.baseten.co/v1"
endpoint = "responses"
credential = "BASETEN_API_KEY"
```

## OpenCode Go

Base URL `https://opencode.ai/inference/go/openai/v1`, OpenAI-compatible Chat Completions. OpenCode Go requires a session ID in `x-opencode-session` and a `User-Agent`; Miso sends no user agent of its own. `{session_id}` becomes the Session's ID.

```toml
# Checked against the provider's documentation; not tested live.
model = "opencode-go/<model>"

[providers.opencode-go]
url = "https://opencode.ai/inference/go/openai/v1"
endpoint = "chat_completions"
credential = "OPENCODE_API_KEY"
models_dev = ["opencode-go"]
headers = { "x-opencode-session" = "{session_id}", "User-Agent" = "miso" }
```

## OpenCode Zen

Base URL `https://opencode.ai/zen/v1`, Responses (and a Decisions endpoint that differs from OpenRouter's; configured profiles use Responses here). `opencode` is the models.dev name for OpenCode Zen.

```toml
# Checked against the provider's documentation; not tested live.
model = "opencode-zen/<model>"

[providers.opencode-zen]
url = "https://opencode.ai/zen/v1"
endpoint = "responses"
credential = "OPENCODE_API_KEY"
models_dev = ["opencode"]
```

## Sources

Read on 2026-12-17:

- Cloudflare AI Gateway: developers.cloudflare.com/ai-gateway/usage/rest-api
- Modal: modal.com/docs/guide/endpoints
- Fireworks: docs.fireworks.ai/tools-sdks/openai-compatibility
- Together: docs.together.ai/docs/inference/openai-compatibility
- Groq: console.groq.com/docs/api-reference
- DeepInfra: docs.deepinfra.com/chat/overview
- Cerebras: inference-docs.cerebras.ai/resources/openai
- Nebius Token Factory: docs.tokenfactory.nebius.com/api-reference/introduction
- Baseten: docs.baseten.co/reference/inference-api/overview
- OpenCode Go: opencode.ai/docs/console/go
- OpenCode Zen: open-code.ai/en/docs/zen
