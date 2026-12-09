# Product boundaries

Atomic Agent is an application around a model provider and scoped tools. The model weights, model server and tool sandbox are separate dependencies.

| Component | Configuration and contract | Current implementation |
| --- | --- | --- |
| Model provider | MODEL_ID, MODEL_LABEL, UPSTREAM_HOST, UPSTREAM_PORT | Credential-free HTTP chat-completions streaming, existing GET /health contract |
| Project storage | Explicit workspace directory, mounted as /workspace | Docker filesystem service with relative paths and staged changes |
| Code execution | EXECUTION_BACKEND and capabilities | Docker runners in the existing deployment; disabled in the clean core generator |
| Website browser | BROWSER_ENABLED and capabilities | Optional isolated Chromium service; disabled in the clean core generator |
| User preferences | Rules, mode, profiles and sessions | Browser-local storage; deliberately excluded from source exports |

The UI reads only the public projection from /client-config. It never receives provider credentials. Changing the displayed workspace path alone must not grant access to another directory; the deployment must bind the same explicitly selected directory. Existing installations are not silently migrated or overwritten.

The prepared settings.json is a description of a generated deployment, not a live settings editor. Editing it does not automatically regenerate compose.json or remount directories. Configuration changes require reviewed regeneration/restart; a migration/settings workflow remains product work.

Docker is currently the implemented isolation technology, not an architectural requirement for every future version. A future executor must preserve the tool contract (project scope, task, bounded output, exit code, cancellation and time/resource limits). No native-host execution fallback exists. Selecting an unsupported backend must fail explicitly.

Before enabling another model, run provider contract tests for streaming, tool calls, errors, context limits and health. A new model ID does not guarantee compatible tool calling or safety. HTTPS/API-key providers, custom base paths and provider-specific adapters remain to be implemented.

Before shipping to end users: replace the old machine-specific launcher; implement first-run selection and validation of storage/provider/backend; integrate optional services into the clean deployment generator; validate install/update/uninstall on clean Windows VMs; select the application license; complete third-party notices, SBOM and release signing. No weights or runtime user data belong in the repository or release source archive.

## Development checks

```text
python -B -m unittest discover -s tests -v
python -B src/tests/runtime_config_test.py
node src/tests/markdown-security-test.cjs
python tools/build_bundle.py --source src --out <new-export-directory>
```

These are source/contract checks. They do not prove a complete installation works on another machine.

## Response formatting

The DOM-based Markdown renderer supports headings, bold/italic/strikethrough, lists, task lists, block quotes, tables, links and fenced code with copy controls. Raw HTML is displayed as text. External images and arbitrary HTML are not rendered.

Use a collapsible block for lengthy optional details:

```text
::: spoiler Details
Hidden text with **formatting**.
:::
```

Inline `||spoiler text||` and a narrowly recognized details/summary wrapper are also supported. This is a deliberately bounded Markdown subset, not a complete CommonMark implementation or a syntax-highlighting engine.
