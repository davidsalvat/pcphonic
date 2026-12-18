---
name: review-copy
description: Reviews the app's visible text (UI, notifications, permission dialogs, assistants) so that someone without technical knowledge understands it. Use it when changing any user-facing string or i18n file.
---

Review `ui/src/i18n/*.json`, the Android strings (`apps/mobile/android/app/src/main/res/values*/strings.xml`) and any visible string added in the current change (`git diff`).

Flag as a problem:
- Jargon (checked in each locale; Spanish forms in parentheses): IP, port (puerto), latency (latencia), ms, ping, QUIC, TLS, codec (códec), Opus, packet (paquete), buffer (búfer), pair (emparejar), sync (sincronizar), server (servidor), client (cliente), protocol (protocolo), driver, firewall, SSID, DHCP, mDNS. Exception: keys under `advanced.*` and Android `dev_*` keys (developer menu).
- Error messages that don't say what to do next.
- Sentences longer than ~15 words in buttons, titles or notices.
- Alarmist tone (e.g. "Error crítico" ("Critical error"), "Fallo" ("Failure")) or blaming tone (e.g. "Has hecho…" ("You did…")).
- Literal strings in components instead of i18n keys.

For each problem propose a concrete alternative. Use the "Instead of… / We say…" table in `docs/DESIGN.md` §3 as reference.
Return a table: key or file, current text, problem, proposal.
