---
name: dev-desktop
description: Starts the desktop (Windows) app in development mode with hot reload. Use it when the user wants to try or see the PC app.
---

1. Check that `cargo tauri --version` works; if not, suggest `cargo install tauri-cli --locked`.
2. If `ui/node_modules` does not exist: `npm --prefix ui install`.
3. Launch in the background: `cargo tauri dev` inside `apps/desktop` with `RUST_LOG=info,pcphonic=debug`.
4. Wait for the line saying the window has opened and tell the user.
5. If the build fails, show the first full `rustc` error, not the end of the log.
