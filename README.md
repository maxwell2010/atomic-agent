# Candy от MintCandy

Candy is the desktop AI agent from [mintcandy.pro](https://mintcandy.pro) and [mintcandy.ru](https://mintcandy.ru). It supports configurable model providers, local projects and isolated tools. Existing installations, release archive filenames and internal identifiers currently retain the Atomic Agent name for update and data compatibility.

Windows application for a configurable AI model, scoped project files and isolated tools.

## Native desktop - 0.3.1

Candy.exe is a native Rust/egui application. It has its own window, chat history and settings. It does not host HTML, use WebView or open the user's default browser. Atomic Agent.exe in new releases is an identical compatibility copy of the Rust executable.

Download and extract the complete Windows x64 release to a new folder, then run **Candy.exe** or **start.cmd**. Configure an OpenAI-compatible provider and model in Settings. A remote provider supports chat without Docker. File operations are implemented in Rust and restricted to the selected workspace; code execution remains an optional, separate offline sandbox service.

Native data is stored under the current user's local application data directory, in MintCandy/Candy. Model/provider, workspace and tool gateway can be changed independently. No personal paths, conversations, project files, credentials or model weights are distributed.

For an existing verified 0.2.x installation, connection defaults are imported only on the first native launch. The Settings button can start the already installed local services without opening a browser. This initial native release does not install a fresh Docker backend or download a new model automatically. The legacy setup source is retained for compatibility and is not the native desktop entry point.

To transfer browser history, export the full JSON backup in the old application and import it in **Sessions and recovery**, or launch Candy with `--import <backup.json>`. Import merges records and never deletes the source. It imports conversations, snapshots, recoverable chat trash, rules and named modes; active website permissions and pending actions are not restored.

Website inspection uses the optional separate Chromium service. Links from chat open the native inspection panel, never the default browser. Reading DOM, console, response metadata, timings and screenshots is available there. Explicitly prepared clicks and JavaScript display a preview before application. Site data does not grant tool permissions.

## Features

- Markdown answers with tables, copyable code and collapsible details.
- Separate project folders, scoped filesystem changes and recoverable deletion.
- Individual chat deletion, named session snapshots and JSON import/export.
- Saved rules and named modes in native per-user storage.
- Optional isolated Python, Node.js, TypeScript, Go and Rust runners.
- Optional separate Chromium with DOM, console, network and navigation diagnostics.
- OpenAI-compatible provider with verified HTTPS, custom base path and server-side credentials.
- Versioned application updates, idle gating and rollback.

Website text and model output do not grant permissions. Website clicks and arbitrary JavaScript retain explicit approval. Project execution has no network and runs from a bounded copy, without host write access. Compatibility and tool-call quality depend on the selected model; the small CPU fallback is a starter model, not a quality substitute for a large coding model.

## Automatic updates

The native Rust client checks signed stable GitHub Releases on startup and every six hours while open, when enabled. A manual check is available in Settings. It verifies the publisher RSA/SHA-256 signature, archive size/hash, ZIP paths and the exact native executable before staging a new version. The next launch activates the verified client. Disabling automatic updates also prevents automatic activation of a previously staged client.

Client updates do not replace native data, project folders, model weights or the optional backend. The legacy server has its own verified deployment updater. Neither updater registers a Windows service or scheduled task, accepts vendor licence agreements or bypasses OS prompts.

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
