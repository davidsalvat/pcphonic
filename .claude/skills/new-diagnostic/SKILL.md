---
name: new-diagnostic
description: Adds a new check to the troubleshooting assistants following the project's pattern. Use it when the user describes a connection or configuration failure the app should detect.
---

Each check lives in `crates/diagnostics/src/checks/<name>.rs` and implements the `Check` trait:
- A stable `id()` in snake_case.
- `run(&Context) -> Outcome` with no direct I/O: I/O comes through `Context` (so it can be tested with fake data).
- `Outcome` = `Ok` | `Problem { message_key, fix: Option<Fix> }`.

Steps:
1. Create the check and register it in `crates/diagnostics/src/checks/mod.rs`.
2. Add the strings to `ui/src/i18n/es.json` under `diagnostics.<id>.*`: a one-sentence, jargon-free message and the fix button label.
3. If the fix needs a platform action (open Android settings, request UAC on Windows), add it as a `Fix` variant and implement it in the corresponding app.
4. Tests: one case that detects the problem and one that doesn't (fake context).
5. Add the row to the table in `docs/DESIGN.md` §8.
6. Run `/review-copy` on the new strings.
