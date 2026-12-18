---
name: new-module
description: Adds a new feature to PCphonic as a module (screen, gamepad, clipboard…) without touching transport, pairing or other modules. Use it when the user wants to add a new capability between phone and PC.
---

Read `docs/DESIGN.md` §13 and `crates/proto/src/module.rs` first.

1. **Short design first.** Before writing code, present to the user in a few lines:
   what travels in each direction, delivery (`Reliable` or `RealTime`), priority relative to the others,
   delay budget, permissions it will request (and the sentence for each one), and whether it needs a driver on Windows.
   Wait for their approval.
2. **`ModuleId`:** add the variant with the **next free number** (never reuse or renumber),
   update `ALL`, `delivery()` and `priority()`. The existing tests check that priorities are unique.
3. **Module messages:** in `crates/proto/src/<module>.rs`, no I/O, versioned, with round-trip tests.
   Unknown fields are ignored (forward compatibility).
4. **Testable logic** in a crate under `crates/` (or an existing one if it fits), with no platform dependencies.
5. **PC side and phone side** in `apps/desktop` and `apps/mobile`, behind a toggle the user turns on.
   Permissions are requested when the module is turned on, never before.
6. **Strings** in `ui/src/i18n/es.json` under `<module>.*`; run `/review-copy`.
7. **Diagnostics:** if the module can fail because of configuration (missing driver, denied permission), add the check with `/new-diagnostic`.
8. **Documentation:** a subsection in `docs/DESIGN.md` §13 and a row in "Extended phases".
9. If it touches a real-time path, run `/review-realtime` and `/measure-latency`.
10. Run `/tests`.
