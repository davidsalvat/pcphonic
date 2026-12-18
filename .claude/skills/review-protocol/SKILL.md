---
name: review-protocol
description: Checks that a change to messages, the QR code or modules does not break compatibility between different versions of the PC and phone apps. Use it when touching crates/proto or any format that travels over the network or in the QR code.
---

The PC and the phone are updated separately (installer and Google Play), so different versions will coexist for weeks.

On the `git diff` of `crates/proto` (and of any serialization in other crates):

1. **On-the-wire IDs:** no `ModuleId` or message-type value changes number or is reused. Retired ones stay commented as "reserved".
2. **Fields:** adding optional fields is fine; removing, renaming or changing the type of an existing one is a breaking change.
3. **Unknowns:** the reader must ignore fields and values it does not know, not fail (see the `ignores_unknown_fields` test as an example).
4. **Version:** if the change is breaking, bump `PAIRING_VERSION` or the message version and define what each side does when it sees a version it does not support (the app must say "Actualiza la app del ordenador/móvil" ("Update the computer/phone app"), never fail silently).
5. **Tests:** there is a round-trip test for every new message, and a test with a hand-written "previous version" message.
6. **Security:** no new field leaks personal data (network names, public IP, device name without permission).

Return: compatible / compatible with warning / breaking, with the list of points and file:line.
