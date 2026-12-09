# Privacy boundary

## Native desktop data

Native Candy stores chats, rules, modes, snapshots, recoverable chat trash and settings under the current user's local application data directory, separately from application releases and the project workspace. Existing browser history is imported only from an explicitly selected full JSON backup; the source is never deleted. Existing backup files cannot be overwritten by export. Import does not restore active website approvals or executable pending actions.

The native client never reads user Chrome/Edge profiles, cookies or credentials, and does not open the default browser. A provider receives chat/rule/tool context only when a model request is made. Remote provider keys are read from a separate protected file, sent only to that provider and not included in exported history. Optional browser diagnostics observe only the isolated current session, not a user's browsing history. The public release contains no personal history, projects, settings, keys or model weights.

## Optional backend and compatibility storage

The exporter uses a fixed source allowlist, not recursive copying of the deployment directory. It omits environment files, secret stores, model/tokenizer/prepared pack files, image exports, compiled launcher, custom images/avatar, browser profiles, projects, chat databases, recovery storage, logs, local test results and audit reports.

Text source is normalized to generic workspace/model display defaults. The export validates that source contains no absolute personal Windows/macOS/home paths or obvious literal secret assignments. The generated manifest records every exported file's hash and size; it does not record source-machine absolute paths.

This privacy check reduces accidental leakage; it is not a universal secret detector. Review the allowlist and diff before publishing. Do not copy deployment directories or Docker volumes into the repository. Never commit generated `browser.env`, target `settings.json`, project data or model assets.

`check` mode creates nothing. `prepare` creates fresh random credentials on the target instead of reading existing credentials. Keep prepared installations separate from source exports. Windows secret-file ACL validation remains required before enabling optional browser services; Python chmod alone does not establish a Windows user-only ACL.

No package was installed and no existing Compose was changed during export validation. No GitHub publication is performed by these tools.
