Candy 0.2.4

- Project selection opens that project's chat without a folder modal or reassigning the current conversation. File browsing remains a separate action.
- Wider session-name input, visible UI version, retained message drafts and automatic UI refresh after later application updates when idle.

- Product identity: Candy from MintCandy, with mintcandy.pro and mintcandy.ru links. Existing installation paths, histories and update identifiers are preserved.
- Update the maintenance regression fixture for provider model validation; production validation remains enabled.

- New desktop UI based on the user's Codex reference: dark workspace, navigation rail, project chats, search, tools drawer and compact composer.
- Select and remember models listed by the configured provider; the server validates every selected model before generation.
- Full local backup export/import with merging, preserved snapshots/trash/rules, conflict handling and rollback on storage errors.
- Add wrapping controls and consistent gaps in the workspace folder dialog, including file lists.
- Remove the inner blue focus outline from the chat composer; retain a subtle outer focus border and keyboard focus indicators on other controls.
- Correct the launcher's loopback provider argument and verify it against the real deployment parser.

- Portable Windows launcher and first-run configuration.
- Configurable project storage and OpenAI-compatible provider with verified HTTPS and server-side credentials.
- Optional isolated Python, Node.js, TypeScript, Go and Rust runners and separate Chromium diagnostics.
- Safe Markdown, collapsible details, sessions and recoverable project/chat deletion.
- Versioned application files, external user data and verified GitHub release updates with idle gating and rollback.
- Release and source secret checks; no project data, model weights, credentials or Docker images in the application archive.

Docker Desktop/Linux containers remain a prerequisite for isolated tools. Model compatibility depends on its provider/tool-call protocol. Windows Authenticode signing, broad physical-PC/GPU certification and a Docker-free executor are not included. This is an early product release; test it with a separate project workspace before relying on it for important work.
