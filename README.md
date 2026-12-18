# PCphonic

Use your phone as a peripheral for your PC: microphone, speaker and, later on, screen and gamepad.
It connects by scanning a QR code, with no weird setup, and everything travels encrypted over your local network.

> Status: early development. There are no installable apps yet.

## What it will do

- **Microphone:** your phone shows up as a microphone in Windows and Discord, with voice cleanup.
- **Speaker:** hear on the phone what is playing on the PC.
- **Later on:** screen sharing in both directions and using a gamepad connected to the phone as if it were plugged into the PC.

The full design is in [docs/DESIGN.md](docs/DESIGN.md).

## Development

You need stable Rust (with the Visual Studio Build Tools on Windows). For the Android app you also need Android Studio with the SDK and NDK.

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

Current structure:

| Folder | Contents |
|---|---|
| `crates/proto` | Modules and QR code format |
| `crates/sync` | Hybrid logical clock and clock synchronization |
| `crates/dsp` | Jitter buffer |
| `crates/diagnostics` | Checks for the troubleshooting assistants |

The project includes Claude Code configuration in `.claude/` (skills such as `/tests`, `/review-copy`, `/review-permissions`) and the project rules in `CLAUDE.md`.

## License

You can choose either of these two licenses:

- Apache License 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT ([LICENSE-MIT](LICENSE-MIT))

Unless you explicitly state otherwise, any contribution you submit for inclusion in PCphonic
is licensed under both of these licenses, without any additional terms or conditions.
