# Application architecture

## Native Rust client

The native/ crate is the desktop entry point. egui/eframe draws the complete interface directly in a native window using OpenGL. The client does not embed a web page or launch the user's browser. A blocking HTTP worker performs bounded OpenAI-compatible requests; the UI thread remains responsive. Model/provider and tool gateway are independent configuration values.

Rust modules handle per-user JSON state, merge import, scoped files, provider transport, optional verified backend startup and signed client updates. The workspace must not overlap application/data directories. File paths reject traversal, links, device names and alternate streams; deletions are recoverable. These path checks are not an OS sandbox against a hostile process concurrently replacing directories. Runtime code still executes only through a separately configured offline sandbox gateway.

Optional browser inspection uses an isolated Chromium service with no personal profile or logins. Native Markdown hyperlinks are intercepted and offered in that inspection panel. The existing Python services and language runtimes remain replaceable external components; they have not been rewritten in Rust.

## Optional backend architecture

The Windows bootstrap, application releases, user data, project files and model weights have separate lifecycles.

| Boundary | Implementation |
| --- | --- |
| Application files | Immutable versions/<semver> with current.json pointer; portable EXE delegates to the selected release |
| User settings | Explicit DataDir with settings, protected secrets, generated Compose and update state |
| Project files | Explicit independent workspace, bounded paths, recovery storage and Docker mounts |
| Model provider | Verified HTTPS/custom OpenAI base path, server-only credentials, normalized health/model fallback |
| Managed starter model | Pinned public GGUF and official CPU runtime, cached outside versions, executed only in isolated Docker |
| Code execution | Optional Docker Python, Node.js, TypeScript, Go and Rust runners; no native host-shell fallback |
| Website browser | Optional separate sandboxed Chromium and restricted public-origin proxy |
| Browser preferences | Rules, modes and sessions in browser-local storage; export/import supports migration |
| Release trust | Pinned public RSA key, detached signed manifest, bounded archive verification, private GitHub Actions signing secret |

Quickstart discovers only known local model endpoints, chooses an available UI port and prepares per-user defaults. Missing components are fetched from explicit pinned catalogs or official vendor tools. Installing Docker can require a vendor licence prompt, UAC, virtualization and a reboot; these cannot be silently bypassed. Project files and credentials are never bundled in source or releases.

The UI receives only the nonsensitive projection from /client-config. The displayed project root does not authorize file access: the filesystem service bind mount defines the actual scope. Changing the model ID does not guarantee tool-call compatibility. The small CPU fallback is intentionally modest; source review and protocol tests do not certify every model's reasoning or behaviour.

The deployment generator builds optional tools, enforces resource limits, creates target secrets with user-only ACLs and binds provider credentials to their configured URL. Reconfiguration is explicit through the advanced launcher controls. A different executor can be implemented against the same bounded task/status/cancellation contract, but a Docker-free executor is not included in this release.

Updates build the verified candidate while the old version runs. An exclusive idle lease blocks new requests before stopping old services. The candidate starts locked until readiness, pointer/state commit and activation. A private hashed acknowledgement lets later restarts distinguish an activated candidate from an interrupted update. Projects and settings remain outside replaceable files. Rollback checks the previous release against its recorded manifest baseline before executing it.

See README.md for checks, UPDATES.md for trust/update operations, src/PROVIDERS.md for the model contract and PRIVACY.md for export boundaries. Full cold installation on a matrix of clean Windows VMs/physical GPUs, Windows Authenticode signing, comprehensive dependency SBOM review and an application licence decision remain distinct validation/governance work.

## Response formatting

The text-only DOM renderer supports headings, bold/italic/strikethrough, lists, task lists, block quotes, tables, links and fenced code with copying. Raw HTML is inert. Optional details can use ::: spoiler Title followed by text and a closing ::: line, or ||inline spoiler||. This is a bounded Markdown subset, not a complete CommonMark or syntax-highlighting engine.
