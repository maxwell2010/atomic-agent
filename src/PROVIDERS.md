# Model provider configuration

The gateway accepts an OpenAI-compatible chat-completions provider. It does not convert Anthropic or Responses protocols into chat completions. Those legacy paths remain pass-through endpoints and work only if the selected provider implements them.

| Environment setting | Meaning |
|---|---|
| `PROVIDER_BASE_URL` | Version-root URL, for example `https://api.example.invalid/custom/v1`. The gateway appends `/chat/completions` and `/models`. Credentials, query strings, fragments and parent-path components are rejected. |
| `PROVIDER_LOOPBACK_HOST` | Optional `true` only for `host.docker.internal`; sends an explicit `Host: 127.0.0.1:<provider-port>` to reach a strict host-side loopback gateway from Docker. Connection target and TLS hostname verification are unchanged. Rejected for external hostnames. Default `false`. |
| `UPSTREAM_HOST`, `UPSTREAM_PORT` | Legacy fallback when no base URL is supplied. Defaults to `http://model-provider:8080/v1`. |
| `PROVIDER_API_KEY_FILE` | Absolute server-side path to a UTF-8 secret file, at most 4096 bytes. Takes priority over the environment key. An absent, unreadable, invalid or empty configured file prevents startup. Mount this file read-only; do not include it in releases or source control. |
| `PROVIDER_API_KEY` | Optional server environment fallback. Never sent to the browser. Prefer the secret-file option. |
| `MODEL_ID`, `MODEL_LABEL` | Model identifier sent in requests and its user-facing label. |
| `MODEL_CONTEXT_LIMIT`, `MODEL_OUTPUT_LIMIT` | Public configured token limits, default 8192 / 4096; each is positive and at most 1048576, with output no greater than context. The gateway rejects requests above the configured output limit. Context token counting remains the provider's responsibility. |
| `UI_PORT`, `LISTEN_PORT` | Published loopback UI port and internal gateway port, default 8088 / 8080. Exact Host checks permit localhost, 127.0.0.1 and IPv6 loopback on these ports, plus the internal gateway service name. Browser Origin checks allow only HTTP loopback origins on the configured UI port. |
| `WORKSPACE_ROOT` | Absolute display path. It does not change host mounts; the deployment generator must configure the actual workspace mount. |
| `EXECUTION_BACKEND` | `disabled` or `docker`. Native execution is not implemented. |
| `BROWSER_ENABLED` | `true` or `false`. A configured capability is not proof that its optional service is running. |

HTTPS uses the platform's default CA trust and verifies hostnames. There is no insecure TLS switch or automatic redirect following. Authenticated external HTTP providers are rejected; HTTP credentials are permitted only for configured local/internal provider names (`localhost`, loopback addresses, `host.docker.internal`, `model-provider`). Use HTTPS for remote providers.

`GET /health` first checks the provider's root `/health`. On HTTP 404, 405 or 501, or a successful response without recognized health fields, it reads the base URL's `/models` list and requires the configured model ID to appear. This is a read-only availability check. A listed model is not a guarantee of inference quality, available quota or successful paid inference. No inference request is needed for this check.

Public `/client-config` contains model ID/label, configured workspace display root, capabilities and configured token limits. It omits credentials, secret-file paths and provider connection details. Provider credentials are injected only into upstream Authorization headers. Provider error bodies and redirect targets are not returned; the gateway preserves HTTP error status and returns a generic message. Response headers do not relay upstream Authorization or cookies. Request bodies and targets are not logged by the gateway.

Successful JSON and SSE bodies are bounded to 16 MiB per response; health metadata is bounded to 1 MiB. Streaming output containing the configured raw credential is redacted across chunk boundaries. Upstream transfers use a socket timeout. If an upstream stream fails or exceeds the limit after response headers were sent, the connection closes; a complete answer must not be inferred from a truncated stream. No automatic retry of generation requests is performed.

Tests in `tests/provider_test.py` use local HTTP fixtures and mocked TLS construction. They cover metadata fallback, chunked SSE, preserved error status, redirects, verified TLS settings, secret-file selection, public projection, stream redaction, limits, exact Origin rejection and gateway routing. These tests do not contact an external provider or make paid model calls.
