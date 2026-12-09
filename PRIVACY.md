# Privacy boundary

The exporter uses a fixed source allowlist, not recursive copying of the deployment directory. It omits environment files, secret stores, model/tokenizer/prepared pack files, image exports, compiled launcher, custom images/avatar, browser profiles, projects, chat databases, recovery storage, logs, local test results and audit reports.

Text source is normalized to generic workspace/model display defaults. The export validates that source contains no absolute personal Windows/macOS/home paths or obvious literal secret assignments. The generated manifest records every exported file's hash and size; it does not record source-machine absolute paths.

This privacy check reduces accidental leakage; it is not a universal secret detector. Review the allowlist and diff before publishing. Do not copy deployment directories or Docker volumes into the repository. Never commit generated `browser.env`, target `settings.json`, project data or model assets.

`check` mode creates nothing. `prepare` creates fresh random credentials on the target instead of reading existing credentials. Keep prepared installations separate from source exports. Windows secret-file ACL validation remains required before enabling optional browser services; Python chmod alone does not establish a Windows user-only ACL.

No package was installed and no existing Compose was changed during export validation. No GitHub publication is performed by these tools.
