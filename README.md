# Atomic Agent - clean source foundation

This is a source-only development export, not a complete portable installation or a ready-to-run offline installer. It excludes all model weights, prepared inference packs, container images, credentials, personal projects, chat histories, logs, screenshots and the machine-specific Windows launcher.

Python 3 and Docker Desktop/Engine with Compose are prerequisites. Installing Docker, enabling virtualization, accepting vendor terms, installing drivers, obtaining model weights and choosing a compatible inference server remain explicit target-machine steps. This package never downloads software or starts containers automatically.

`install.ps1` defaults to check mode. Supply an absolute installation directory, a separate absolute project root, a credential-free HTTP OpenAI-compatible provider base URL ending `/v1`, and a model identifier. The check verifies the bundle manifest and available prerequisites without creating directories or secrets. `-Mode prepare` explicitly creates an independent configuration and new secret. It never overwrites an existing installation. No existing browser profile or localStorage is exported.

Equivalent CLI:

```text
python deploy.py --mode check --install-dir <absolute-install-dir> --workspace <absolute-project-root> --provider http://host.docker.internal:1234/v1 --model <model-id>
```

For `prepare`, use a fresh directory. Review generated `settings.json` and `compose.json`; then build/start only through separate explicit commands on the target machine. The generated Compose core contains only API/UI and scoped filesystem service. Its port is currently fixed to loopback 8088. Other instances using that port must be stopped or a future port refactor completed. Its model provider must be reachable from Docker; localhost inside a container is not the host. A model server running directly on the target should bind an appropriate local Docker-reachable interface and enforce its own access policy.

Supported provider contract is currently HTTP, custom host/port, `/v1` paths and model ID. The UI also requires a working provider `GET /health` response compatible with its readiness check. Many otherwise OpenAI-compatible servers do not implement this endpoint, so they require a health adapter before use. HTTPS providers, API-key authentication, custom base paths, non-OpenAI APIs and universal model tool-call compatibility are not implemented. Model files do not determine their compatibility simply by having an OpenAI-like endpoint. Existing Qwen-oriented token filtering remains conservative and may reject some other providers' requests.

Execution backend is explicit: `disabled` is implemented in this foundation. `docker` is recognized but preparation refuses it until the full runner deployment is configured; it never falls back to native shell. Docker is still required for the core web/filesystem deployment. Browser and five sandbox runner sources are retained for further integration, but their deployment is omitted from this minimal generator. Runtime configuration gates disabled browser/execution features in both the API and UI; they must not be described as enabled in this generated core.

## Remaining product work

- Provider adapter: HTTPS/TLS, authorization secrets, custom base path, contract tests against multiple models.
- Single validated application configuration for project root, provider, ports and service names.
- Full optional browser and runner deployment generation and image builds from trusted, pinned inputs.
- Replace machine-specific compiled launcher with configuration-driven launch/UI startup checks.
- Install target hardware checks, resource sizing, model acquisition/preparation and license acceptance.
- Signed reproducible releases, complete dependency SBOM and verification of target Docker/WSL security features (Landlock and Chromium sandbox).
- Choose an explicit license for the original application code before publishing a repository. No project license has been assigned by this export.

Build Docker images from these sanitized sources rather than exporting the original machine's existing images. Images can contain earlier hardcoded paths or branding even if their external configuration is changed. Runtime tests performed on the original machine do not certify another PC.

## Source regression tests and re-export

Run `python -B -m unittest discover -s tests -v` for distribution/privacy tests. They use synthetic temporary fixtures, reject tampering and extra source files, and never read real secrets/projects. Run `node src/tests/markdown-security-test.cjs` for safe Markdown rendering tests and `python -B src/tests/runtime_config_test.py` for runtime configuration/gating tests.

The allowlist exporter is included as `tools/build_bundle.py`. To re-export this source repository, use `python tools/build_bundle.py --source src --out <new-export-directory>`. The output directory/archive must not already exist. Test and rebuild the manifest after source changes; a stale manifest intentionally causes installer checks to fail.
