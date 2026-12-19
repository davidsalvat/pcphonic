---
name: tests
description: Runs the project's full suite of checks (formatting, clippy, tests, licenses). Use it before every commit or when the user asks to "run the tests".
---

Run in this order and stop at the first failure, showing the relevant output:

1. `cargo fmt --all -- --check`
2. `cargo clippy --workspace --all-targets -- -D warnings`
3. `cargo nextest run --workspace` (if `cargo-nextest` is not installed, use `cargo test --workspace`)
4. `cargo deny check` (licenses and vulnerabilities; if it is not installed, warn and continue)
5. `cargo run -p design-tokens -- --check` (the generated design files match `design/`; if stale, run it without `--check` and commit the result)
6. If `ui/package.json` exists, in `ui/`: `bun install --frozen-lockfile`, `bun run check` (`bun check` for the .ts files plus `svelte-check` for the .svelte files), `bun run test` and `bun run build`

When done, summarize in a table: step, result, and for each failure the file and line.
Don't fix anything unless the user asks, except formatting (`cargo fmt --all`).
