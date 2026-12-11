# Dependency and license review - 2026-12-09

This source foundation does not bundle Docker Desktop, model weights, Strata engine packages, Python/Node/Go/Rust runtimes, Playwright browsers or container images. References and Docker build recipes are not permission to redistribute every upstream component.

The published Windows ZIP additionally includes the official Python 3.14.11 embeddable distribution for the optional backend installer. Its pinned upstream URL and SHA-256 are recorded in `runtime-provenance.json`; upstream licence files are retained in the runtime directory. The native Candy.exe itself does not require Python. Docker Desktop, model weights and container images are not included in that ZIP.

- Docker Desktop has its own subscription/license conditions; recipients must review eligibility and accept the terms themselves: https://docs.docker.com/subscription-billing/desktop-license/ and Windows prerequisites https://docs.docker.com/desktop/setup/install/windows-install/
- Strata source is MIT, but signed binary distributions and their CUDA/other dependencies need separate notice review before bundling: https://github.com/Niko1221/Strata/blob/main/LICENSE
- Model repository license must be checked at the exact chosen revision; this package includes no model: https://huggingface.co/AtomicChat/Qwen4-35B-A3B-Uncensored-GGUF/blob/main/LICENSE
- Playwright is Apache-2.0; its Chromium distribution includes additional third-party notices. The optional browser build must retain those notices. Docker guidance and sandbox prerequisites: https://playwright.dev/python/docs/docker ; license: https://github.com/microsoft/playwright/blob/v1.64.1/LICENSE
- The derived browser seccomp profile is based on the Playwright repository's Docker profile. Retain its upstream license and provenance: https://github.com/microsoft/playwright/blob/v1.64.1/utils/docker/seccomp_profile.json . Export includes the relevant Apache license text under licenses.
- Python, Node.js, Go, Rust, TypeScript, Ubuntu/Debian and their packages each have their own licensing/notice obligations. No complete generated dependency SBOM or license compliance certification is included. Review actual pinned target images before redistributing them.

- Bootstrap Icons 1.11.3 supplies the chat, folder, sliders and gear icons under MIT. Source: https://github.com/twbs/icons/tree/v1.11.3 ; license text is retained in `licenses/bootstrap-icons.txt`.

- The native desktop uses the regular Phosphor Icons 2.1.2 font under MIT. Exact upstream bytes, package integrity and source are recorded in `native/assets/phosphor/NOTICE.md`; the upstream license is retained alongside the font. Source: https://github.com/phosphor-icons/web . The font is embedded locally and makes no network requests.

Native Candy includes Rust library dependencies and embedded egui fonts. `licenses/Rust-dependencies.txt` retains the locked Windows dependency inventory, declared license expressions, full available crate/upstream license notices, the Rust standard-library copyright inventory and Windows GNU runtime notices. This inventory includes conservative build and optional dependencies; it is not a list of libraries proven to be linked. Embedded fonts retain their MIT, OFL-1.1 and Ubuntu-font-1.0 notices. The Rust compiler and Cargo are build tools and are not shipped with Candy.exe. Regenerate and review these notices when Cargo.lock, the target toolchain or bundled fonts change.

No original application license is selected here. The owner should choose it explicitly before public release; upstream licensing does not automatically license newly authored application code.


## Исправление отображения списков egui_commonmark

В `native/vendor/egui_commonmark` сохранён исходный `egui_commonmark` 0.20.0 с узким исправлением переноса первого абзаца пункта списка. Оригинальные лицензии MIT и Apache-2.0 включены в этот каталог; описание изменения находится в `PATCH-NOTES.md`. Остальные блоки Markdown используют прежний renderer.
