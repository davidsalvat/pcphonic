---
name: review-security
description: PCphonic-specific security review (QR pairing, pinned certificates, tokens, encryption, logs, network permissions and firewall). Use it when touching transport, pairing, the QR code, the installer, the firewall rule or any code that handles keys.
---

Complements the generic `/security-review` with the project's rules. Review the `git diff` and the code it touches.

**Pairing and trust**
- The phone only accepts the certificate whose fingerprint came in the QR code. No "accept any certificate", not even in a debug mode compiled into release.
- The QR token is 128-bit random (CSPRNG), expires in ≤ 2 min, is single-use and is compared in constant time.
- After pairing, the PC only accepts keys from saved devices. Removing a device invalidates its key immediately.
- Changing IP never implies re-trusting: identity is the key, not the address.

**Encryption and transport**
- All traffic goes over QUIC/TLS 1.3 (`rustls`). No cleartext "discovery only" channel carrying data beyond the minimal mDNS announcement.
- The mDNS announcement includes no user name or personal data: only an opaque identifier.
- The PC server listens only on local interfaces; the firewall rule is restricted to `LocalSubnet` and to our executable.

**Data and logs**
- No tokens, keys, public IPs or wifi names in logs, panics or diagnostic reports.
- Private keys stored in each system's secure store (DPAPI/Credential Manager on Windows, Android Keystore).

**Attack surface**
- Every parser of network or QR data has size limits and does not `unwrap`. Candidate for `cargo-fuzz`.
- No `unsafe` in `crates/`.
- Android permissions: also run `/review-permissions`.

Return findings sorted by severity with file:line and the concrete attack scenario.
