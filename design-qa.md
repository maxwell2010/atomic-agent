# Candy 0.4.2 native interface QA

final result: passed

Scope: native UI regression and interaction acceptance, not pixel-identical reproduction of Codex.

## Evidence

Source visual truth: user-selected Codex screenshot, 1682 x 915. Private reference: %LOCALAPPDATA%/CandyBuild/release-0.4.2/design/codex-reference.png. Source and screenshots are not included in releases or this repository.

Tested signed Windows candidate: ec88f25cd7e58b7570837163d69cc55df027527c, CI 48583197780. Actual native capture: 1282 x 854, project-restored.png; project-deleted.png records removal. Compared source and capture together, with the viewport difference explicitly retained. Two native resize attempts were rejected by the automation API because the destination lay outside current window bounds; no matched-size screenshot is claimed. Headless layout regressions additionally cover small/large viewports and DPI scaling.

## Visual checks

- Typography: body, context header and flat chat rows align left; user bubble sits right with left-aligned text. The prior centered row/header regressions are fixed.
- Layout: separate narrow icon rail, bounded collapsible project sidebar, centered bounded conversation/composer, model/mode controls within the rounded composer. No overlapping or clipped controls observed at the captured viewport.
- Colors: dark charcoal surfaces, muted secondary text, restrained selected row and existing Candy accent. Native Windows title-bar chrome intentionally differs.
- Assets: Candy identity retained, genuine licensed icon font; actual Windows accessibility tree exposes Russian button names, not private-use glyphs.
- Content: Candy-specific tools and configurable models retained. No unsupported Codex features are presented as functional.

## Interaction acceptance

Actual Windows GUI: right-click project name, separate project-delete confirmation, move synthetic folder to recoverable trash, project disappears from sidebar and disk, chat remains under recent chats. Close process, reopen same test profile, open sessions/project trash, restore folder, verify nested file hash unchanged. Repeat deletion and close test window; independent filesystem postconditions pass. Ordinary user projects were not removed.

SDK acceptance used the same unchanged task engine in the previous signed candidate: verified source edit, Stop, new OS process, Continue, five unchanged tests, real report write, automatic Review at nine steps/nine calls. Final candidate source comparison confirms the engine is unchanged. The model's prose report has documented semantic inaccuracies; instrument evidence is authoritative and report content still requires review.

Linux: 143 PASS, 0 FAIL, 1 ignored. Windows MSVC: 145 PASS, 0 FAIL, 1 ignored, including actual-casing restore, workspace confirmation binding, file-panel routing and checkpoint reader-lock regressions.

## Remaining minor differences

P3: header tool menu sits next to context rather than at the far-right edge. Native title bar, current data, narrower sidebar and Candy branding differ from the selected reference. These do not block project deletion, input or recovery. A pixel-perfect Codex clone is not claimed.

Previous 2026-12-09 web-front-end QA applies only to that earlier web interface.

## Candy 0.4.3 targeted trash UI acceptance

Targeted regression result: passed. Signed candidate a7e02be9494bac27d9c80b676415ba63b785b3ef, CI48602257963. Native Windows capture1282x854 in a separate synthetic profile, including a workspace with spaces/Cyrillic names.

Visible More menus were inspected beside recent chats; click opens the same delete action as right-click. Actual recoverable deletion removed a synthetic recent chat and preserved its full message in chat trash. Sessions shows separate chat/project cleanup actions. Confirmation button stays disabled for blank/wrong phrase, becomes enabled for the exact typed phrase, and Cancel preserves both trash records. Project confirmation shows the bound workspace and starts with an empty phrase; Cancel preserves all project bytes. No permanent GUI purge was executed; destructive backend behavior was tested only on isolated temporary fixtures. Actual user history and trash were not cleared.

Layout: chat labels stay left aligned with separate bounded menu buttons; all tested confirmation controls fit the captured viewport. UI accessibility exposes named menu buttons. Private evidence is outside the repository at %LOCALAPPDATA%/CandyBuild/release-0.4.3/gui-chat-confirm.* and gui-project-confirm.*. Independent JSON postconditions PASS. Linux151PASS/0FAIL/1ignored; Windows152PASS/0FAIL/1ignored.
