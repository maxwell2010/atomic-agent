Candy 0.3.1

- Statically link the Windows C runtime so the desktop executable does not require a separate Visual C++ Redistributable. Validate the final PE imports before packaging.
- Native Rust/egui desktop: independent application window, no HTML/WebView and no user browser profile.
- Project chats, Markdown, collapsible details/spoilers, scoped file editor, session names with full-width input, snapshots, chat trash and saved rules/modes.
- Replaceable OpenAI-compatible provider, model selector and configurable project root; basic chat and native files do not require Docker.
- Lossless merge import from the previous full JSON backup; old browser storage and backup files are not changed.
- Separate Chromium diagnostics for page text, DOM, console, network metadata, navigation timings and screenshots; manual click/JavaScript previews.
- Optional existing sandbox gateway for Python, Node.js, TypeScript, Go and Rust; check result exit codes and cancel jobs between steps.
- Native signed client updates on startup/every six hours, staging and verified activation on the next launch. Client updates leave backend/model/user data independent.
- Both Candy.exe and Atomic Agent.exe now start the same native Rust client. Fresh backend/model provisioning remains separate in this first native release.
