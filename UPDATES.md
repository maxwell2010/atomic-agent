# Verified application updates

## Native client 0.3.0 and later

Candy.exe and the compatibility Atomic Agent.exe are native Rust binaries. The Rust client verifies the publisher signature and archive hash, stages only the exact root Candy.exe in its own version directory, and re-verifies it before activation on the next launch. Both automatic checks and automatic activation are controlled by the native auto_updates preference. Checks run on startup and every six hours while the app is open. No user browser, browser credentials, Python or PowerShell is used for client updates.

Native updates leave the optional server backend independent. The Python deployment commands below apply to the legacy server installation, not the native client's settings or history. Client staging does not overwrite project/model/data files. There is no automatic model download in the first native client release.

## Optional legacy backend updater

Application updates use stable GitHub Releases from maxwell2010/atomic-agent. Model weights, projects, provider credentials and user settings are independent of application versions.

A release ZIP is accompanied by a small signed manifest and a detached RSA-3072/SHA-256 signature. The installed application pins the public verification key in updates/trusted-key.xml. It verifies the signature before trusting release metadata, then checks the exact archive length and SHA-256. A public verification key is intentionally distributed; it is not a credential and cannot sign releases. The private signing key is never part of source, packages or logs. CI accesses it only through the repository Actions secret.

Only stable increasing semantic versions are installed automatically. Draft/prerelease releases, foreign repository URLs, insecure HTTP, oversized downloads, redirects outside GitHub release infrastructure, archive traversal, links, device paths, duplicate names, user-data entries and unannounced signing-key changes are rejected. GitHub authentication headers are sent only to api.github.com and are removed on asset-host redirects.

The updater stages a candidate outside user data, verifies the internal manifest and builds candidate images while the old application remains available. It then obtains an exclusive maintenance lease. Active model requests, browser/tool requests, running project jobs or unknown idle status postpone the update. A healthy candidate becomes current through an atomic pointer update. A failed readiness check restores the previous release. Explicit rollback is available through the CLI; the high-water version prevents automatic replay of a release the user rolled back.

```text
python updater.py --install-root <application-root> --data-dir <data-directory> check
python updater.py --install-root <application-root> --data-dir <data-directory> apply
python updater.py --install-root <application-root> --data-dir <data-directory> rollback
```

The Windows launcher reads current.json, so the desktop entry keeps using the selected version. Automatic checks are controlled by autoUpdates in user settings. They do not update model weights, acquire new permissions or replace project folders. Updates do not accept vendor license agreements or bypass Windows prompts.

## Release publishing

Push a version tag matching VERSION. The pinned GitHub Actions workflow runs tests, scans tracked source and complete Git history for secrets, builds the launcher, downloads the pinned official Python embeddable runtime, verifies its SHA-256, scans the complete archive, signs the manifest and publishes the release assets. Pull-request jobs never receive the signing secret. Signing is a separate tag-only job with explicit release-write permission.

The application-level update signature is not a Windows Authenticode certificate. First installation still depends on obtaining the initial package from the trusted repository and reviewing the publisher. A future trust-key rotation must be an explicit, reviewed migration, not an automatic acceptance of a key shipped by an untrusted release.
