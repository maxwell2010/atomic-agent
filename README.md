# Candy от MintCandy

Candy is the desktop AI agent from [mintcandy.pro](https://mintcandy.pro) and [mintcandy.ru](https://mintcandy.ru). It supports configurable model providers, local projects and isolated tools. Existing installations, release archive filenames and internal identifiers currently retain the Atomic Agent name for update and data compatibility.

Windows application for a configurable AI model, scoped project files and isolated tools.

## Quick start

Download the Windows x64 ZIP from [Releases](https://github.com/maxwell2010/atomic-agent/releases), extract it to a new folder and run **Atomic Agent.exe**. The official Python runtime is included; a separate Python installation is unnecessary.

Click **Установить и запустить**. Quickstart chooses per-user application/data directories, a projects directory and a free loopback UI port. It looks for existing model servers on four known local ports. If none is available, it downloads the pinned small Qwen3 CPU model and official llama.cpp runtime, verifies their size/SHA-256 and runs the model inside an isolated Docker service. Model weights are cached outside application releases. Docker images and model downloads require additional disk space and time.

An installed Docker Desktop is started if needed. If Docker is missing, the official interactive vendor installer can be opened through winget; complete its licence and Windows prompts yourself and retry. The application does not bypass UAC, accept vendor terms or disable protections.

Use **Дополнительно** to change the model provider, model ID/label, project directory, application/data directories, UI port and optional tools. Existing user directories are not silently replaced. Execution can be disabled; Docker is currently still required for the core filesystem/browser isolation.

## Features

- Markdown answers with tables, copyable code and collapsible details.
- Separate project folders, scoped filesystem changes and recoverable deletion.
- Individual chat deletion, named session snapshots and JSON import/export.
- Saved rules and modes in the current browser.
- Optional isolated Python, Node.js, TypeScript, Go and Rust runners.
- Optional separate Chromium with DOM, console, network and navigation diagnostics.
- OpenAI-compatible provider with verified HTTPS, custom base path and server-side credentials.
- Versioned application updates, idle gating and rollback.

Website text and model output do not grant permissions. Website clicks and arbitrary JavaScript retain explicit approval. Project execution has no network and runs from a bounded copy, without host write access. Compatibility and tool-call quality depend on the selected model; the small CPU fallback is a starter model, not a quality substitute for a large coding model.

## Automatic updates

Verified stable GitHub Releases are checked on launcher startup and every six hours during the current Windows session when enabled. The per-user worker exits after updates are disabled. No Windows service, Startup shortcut or scheduled task is installed; opening the launcher after reboot starts checking again.

The updater verifies the publisher signature and archive hash, builds the candidate, waits for idle tools/model requests, starts the candidate locked, checks readiness, switches the version pointer and activates it. Health failure restores the previous version. Projects, provider credentials and user settings are outside version directories. Model weights are not replaced by application updates.

See [UPDATES.md](UPDATES.md), [ARCHITECTURE.md](ARCHITECTURE.md), [provider contract](src/PROVIDERS.md), [privacy boundary](PRIVACY.md) and [third-party notices](THIRD-PARTY-NOTICES.md).

The update signature is application-level RSA verification, not Windows Authenticode signing. Obtain the initial ZIP only from the trusted repository. A broad clean-Windows/GPU certification matrix, a Docker-free executor and a selected licence for the original application code remain release-governance work; no universal security certificate is claimed.

## Development

```text
python -B tools/build_verifier.py
python -B -m unittest discover -s tests -v
python -B src/tests/runtime_config_test.py
python -B src/tests/provider_test.py
python -B src/tests/maintenance_test.py
node src/tests/markdown-security-test.cjs
node src/tests/runtime_limits_test.js
powershell -NoProfile -File tests/launcher-smoke.ps1
python -B tools/refresh_manifest.py
```

Opt-in Docker integration tests are in tests/deployment_smoke.py and tests/managed_model_smoke.py. They use independent projects and ports. The managed test downloads only explicitly pinned catalog artifacts into a supplied cache.

Push a tag matching VERSION to publish a release automatically after tests and secret scans. The private publisher signing key belongs only in protected local publisher storage and the repository Actions secret, never in Git or artifacts. The public verification key is intentionally included.
