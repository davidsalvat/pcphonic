# Phase 2 — easy and secure connection: design

Date: 2026-12-18. Status: approved by the controller (the user pre-approved the designs of this phase).
Scope: phase 2 of `docs/DESIGN.md` §11: QR/App Link pairing, QUIC with pinned keys, mDNS, reconnection, cable mode.
Builds on phase 1 (`2026-12-18-phase1-latency-prototype-design.md`): the audio engine, jitter buffer, clock sync and
measurement stay; what changes is how the two devices find, trust and talk to each other.
**Ruling (branching):** phase 2 is built on the stacked branch `feat/phase2-secure-connection`, cut from the tip of
`feat/phase1-latency-prototype`.
**Ruling (no physical speakers):** nothing in this phase plays sound through the PC's physical speakers unattended;
virtual devices (VB-CABLE) only. Method B (`measure acoustic`) runs only with the user present and their go-ahead.

Rulings in this document are marked **Ruling:**. Library versions were checked on 2026-12-18 (crates.io, context7,
Google Maven); the builder re-checks them with context7 before writing code.

---

## 1. Intent, goals, non-goals, anti-goals

**Intent.** After phase 2, a person scans one code once and from then on the phone finds the PC on its own, over wifi
or a USB cable, with every byte encrypted and only paired devices accepted, without the voice delay getting worse
than phase 1.

**Goals**
- Pairing by QR: the PC shows a code (terminal + PNG); the phone reads it with the Google code scanner (no camera
  permission) or the system camera (App Link). One scan, no typing.
- Every byte between phone and PC goes over QUIC (TLS 1.3) with **mutual authentication by pinned self-signed
  certificates**. No CA, no cloud, no accounts.
- The PC remembers trusted phones; the phone remembers trusted PCs. "Forget this phone" revokes at once.
- Discovery without typing: last known addresses → mDNS → broadcast probe, in that order, in parallel.
- Reconnection: wifi changes, PC restarts, PC closed: the phone keeps searching quietly and reconnects by itself.
- Cable mode: USB tethering works as a network; the PC detects it and the phone guides the user to turn it on.
- Latency: the voice path over QUIC stays within phase-1 numbers (principle 4, §10.5 gives the pass criteria).

**Non-goals (later phases)**
- Tauri desktop UI, tray, trusted-devices screen (phase 5). **Ruling:** no UI in phase 2. The headless binary prints
  the QR in the terminal with Unicode half blocks and writes a PNG next to it; that is enough to scan, and building
  the window now would duplicate phase-5 work. Console text stays English (developer tool, like phase 1); the
  Spanish strings the phase-5 UI will need are listed in §8.4.
- The installer, the firewall rule and the service that fixes tethering routes with admin rights (phase 5).
- Opus, FEC, packet duplication, the DSP chain (phase 3). Speaker module (phase 4).
- Website `pcphonic.app` and its `assetlinks.json` (the domain is provisional, DESIGN §12).
- "Create a direct connection" via PC hotspot (DESIGN §8): out of scope; it needs Wi‑Fi credentials in the QR.
- Choosing among several paired PCs on the phone (stored as a list, the most recent one is used).

**Anti-goals** (failure even if it works)
- Any plaintext path carrying audio, names or tokens in a release build (the legacy UDP path is a hidden measurement
  flag that is deleted in task 8b, §11).
- Any "accept any certificate" switch, even in debug.
- Camera or location permission; reading the SSID; typing an IP or a port.
- Names, addresses, tokens or keys in logs, panics, CSV/JSON measurement files or diagnostic reports.
- A worse voice delay than phase 1 without a recorded, accepted reason.

## 2. Approaches considered

### 2.a Transport

| Option | For | Against |
|---|---|---|
| **A. One QUIC connection: audio as QUIC datagrams (RFC 9221), control on a reliable stream** | One handshake, one key, one port, connection migration, keepalive and loss detection for free; matches DESIGN §13 (all modules on one connection) | QUIC congestion control applies to datagrams: on lossy wifi the window can shrink and queue or drop voice (DESIGN §12 risk). Phase-1 evidence: the home wifi delivers phone→PC frames in ~100 ms clumps for 5–30 s stretches; RTT samples taken during a clump look like 100 ms, which shrinks the congestion window's throughput |
| B. Own encrypted UDP for voice (AEAD with keys exported from a QUIC session) + QUIC for control | No congestion control at all on voice; exact copy of phase-1 timing | Second socket and port, own replay window and nonce handling (new security code to review), NAT/migration logic twice, every future real-time module would need to choose |
| C. Plain DTLS / WebRTC stack | Mature for media | Heavy, C dependencies on Android, a second protocol beside QUIC anyway |

**Ruling: A**, with two mitigations and a measured decision gate:
1. **Congestion floor.** A custom `quinn::congestion::ControllerFactory` that wraps `CubicConfig` and reports
   `window = max(inner.window(), 64 KiB)`. Voice is ~0.8 Mbit/s, application-limited, on a LAN; a 64 KiB floor at
   the worst observed RTT (100 ms clump) still allows ~5 Mbit/s, so a shrinking window can never throttle voice,
   while bulk modules (video, later) still get Cubic above the floor.
2. **Short datagram send queue.** `TransportConfig::datagram_send_buffer_size` ≈ 4 frames (~4.4 KB): quinn drops
   the *oldest* queued datagram when full, so a stall costs old audio, never added delay.
3. **Gate (tasks 8a/8b).** **Ruling:** the choice of A is *provisional* on task 8a (automated, deterministic
   netsim comparison of QUIC-with-floor vs QUIC default Cubic vs phase-1 UDP, §10.5) and *confirmed* by task 8b
   (on-device method A over real wifi and cable, with the user present). The floor switch lives on the **sending**
   side: a hidden dev field in the phone's `EngineConfig` (dev-menu toggle) for Mic; the PC's `--cc` flag only
   affects PC-originated traffic. No protocol addition. If QUIC-with-floor fails §10.5, fall back to option B for the Mic datagrams only: keys from
   `Connection::export_keying_material` (label `"pcphonic mic v1"`), ChaCha20-Poly1305 via `ring`, 64-bit sequence
   numbers as nonce + replay window, same datagram layout (§4.4) inside the AEAD. The datagram format is designed so
   this switch does not change `crates/proto` beyond one flag.

Crates: `quinn 0.11.12` (default features include `rustls-ring` and `runtime-tokio`; keep `ring` as the crypto
backend: `aws-lc-rs` needs CMake/NASM for Android cross-builds), `rustls 0.23.x` (0.23.49 now; 0.24 is still a dev
pre-release — do not use), `rcgen 0.14.x` (`ring` feature), `tokio 1.x` (rt, net, time, macros).

### 2.b Discovery

| Option | For | Against |
|---|---|---|
| Keep phase-1 broadcast only | Works today, simple | Blocked on some routers; sends one packet per 500 ms forever; phase-1 hello carried the device name in clear |
| mDNS only | Standard, routers forward it more often, Android has a system browser (`NsdManager`) | Some routers / Windows firewall profiles block multicast; Windows already runs an mDNS responder on 5353 |
| **Both, plus last known addresses** | Fast path needs no discovery at all; two independent fallbacks | Two small code paths |

**Ruling: all three, in parallel, first success wins** (§5): (1) connect directly to the last known addresses of
the PC; (2) mDNS browse; (3) a phase-2 broadcast probe that carries only an opaque PC id (no names).
On the phone, mDNS is browsed with **Android `NsdManager` in Kotlin** (system service: no multicast lock, no
`CHANGE_WIFI_MULTICAST_STATE`, survives Xiaomi multicast filtering better, cheaper on battery); results are passed to
Rust as candidate addresses (low-rate, allowed across the boundary). On the PC, **`mdns-sd 0.23.x`** (no async
runtime, MIT/Apache) advertises the service.

### 2.c Pairing trust model

| Option | For | Against |
|---|---|---|
| **QR with PC certificate fingerprint + single-use token; phone presents its own self-signed cert, PC pins it after the token check** | The phone authenticates the PC from the first packet (pinned fingerprint, no MITM window); the PC authenticates the phone by possession of a secret only shown on its screen; no PIN typing | Anyone who photographs the screen within the token lifetime could pair (mitigated: ≤2 min, single use, PC announces every new pairing) |
| SAS / 6-digit confirmation on both screens | Classic | Extra step and jargon-adjacent ("compare these numbers"); principle 3 |
| PAKE (SPAKE2) with a short code | Strong even with short codes | No QR advantage; new crypto to review |
| Raw public keys (RFC 7250) instead of X.509 | Smaller, no fake cert fields | rustls API for it is changing in 0.24 (dev); quinn 0.11 integration unproven |

**Ruling: the first row.** Self-signed X.509 certificates generated by `rcgen` (ECDSA P-256 / SHA-256), pinned by
SHA-256 of the full certificate DER. Certificate validity dates and names are ignored by our verifiers (identity is
the key, DESIGN principle 5), but handshake signatures are verified normally.

## 3. Pairing protocol

### 3.1 QR content (pairing format v2)

```
https://pcphonic.app/p#<base64url, no padding, of the binary payload>
```

The data stays in the fragment: browsers never send it to a server, and Android App Link matching ignores fragments.

Binary payload (all integers little-endian, like the wire format):

| Field | Size | Meaning |
|---|---|---|
| `format` | 1 | `2`. (The key=value hex text format in today's `crates/proto/src/pairing.rs` is v1; it never shipped. v1 is reserved and rejected as `UnsupportedVersion`) |
| `fp` | 32 | SHA-256 of the PC certificate DER |
| `token` | 16 | single-use pairing token, CSPRNG (`getrandom`) |
| `port` | 2 | PC QUIC port (non-zero) |
| `n_addr` | 1 | 1..=3 |
| `addr` × n | 5 or 17 | `tag` (4 or 6) + 4 or 16 bytes; private/ULA/CGNAT addresses only, never link-local or public |
| extensions | rest | TLV `type u8, len u8, value`; unknown types skipped. Type 1 = supported connection majors (`u8` list, e.g. `[2]`), always written by phase-2 PCs. Others reserved (e.g. hotspot credentials) |

Limits: decoded payload ≤ 255 bytes, base64 text ≤ 344 chars; anything longer, shorter, with `n_addr` out of range,
a zero port, a bad tag or a truncated TLV → `PairingError::Invalid`. A `format` > 2 → `UnsupportedVersion`, which
the phone shows as "Actualiza esta app" (the code comes from a newer PC app).

Size: 67 bytes for three IPv4 addresses → 90 base64 chars → 113-char URL → QR version 7 at ECC level **M**
(45×45 modules). Worst case (three IPv6) 161 chars → version 9. **Ruling:** ECC M, byte mode, quiet zone 4.
Rendered with `qrcode 0.15` (`render::<unicode::Dense1x2>()` for the terminal; the `image` feature with
`image 0.25` for the PNG, ≥ 8 px per module).

`PairingInfo` keeps its name and gains `pc_id()` (§5.1). Encoding/decoding stays in `crates/proto`, no I/O.

### 3.2 Token lifetime and single use

- Lifetime **2 minutes**. While the pairing window is open, the PC regenerates the token every 2 minutes and
  redraws the QR (and rewrites the PNG). The previous token stays valid for a 15 s grace period so a scan made
  just before the redraw still works.
- **Single use:** the first successful `PairRequest` consumes it and closes the pairing window (QR removed from
  screen, PNG deleted).
- **Attempt limit:** 5 failed token checks per pairing window close it ("Too many wrong codes — run `pair` again").
  The token has 128 bits, so this limits noise and DoS, not guessing.
- Comparison with `subtle 2.6` `ConstantTimeEq`, always against both the current and the grace token (no early exit).
- The token lives only in memory; it is never written to disk except inside the QR PNG, which is deleted when the
  window closes (and on start-up, if a stale one exists).

### 3.3 The handshake

```
Phone                                                      PC (pairing window open)
  scan → PairingInfo{fp, token, addrs, port}
  QUIC connect (ALPN "pcphonic/2"), client cert = phone's ───►  client verifier: unknown cert accepted
  server cert checked: sha256(DER) == fp (constant time)        ONLY because a window is open
  ◄─── TLS 1.3 done (both directions authenticated by keys) ───
  control stream: Hello{phone} , PairRequest{token}         ───►  token check (3.2)
                                                            ◄───  PairResult{ok, pc_name} + Hello{pc} + Addresses
  phone stores {fp, pc_name, addrs, port}                       PC stores {phone cert fp, device name}
  (connection closed; the phone starts normally, §7.3)
```

Why it is safe: the phone only ever completes TLS with the key whose fingerprint was on the PC's screen, so the
token travels only to the genuine PC; the PC learns the phone's key from the same TLS session in which the token
arrived, so the key it pins is the one of the device that read the screen. No 0-RTT (**Ruling:** disabled; replay).

An untrusted peer that completes TLS during a window must send a valid `PairRequest` within 5 s or it is closed; it
cannot open modules before (§4.2 session states).

### 3.4 What each side stores

| Side | Item | Where | Protection |
|---|---|---|---|
| PC | identity: PKCS#8 private key | `%APPDATA%\PCphonic\identity.key` | DPAPI user scope (`CryptProtectData`, `windows` crate, isolated commented `unsafe` in `apps/desktop/src/secure_store.rs`) |
| PC | identity: certificate DER | `%APPDATA%\PCphonic\identity.crt` | public; integrity checked against the key at load |
| PC | trusted phones | `%APPDATA%\PCphonic\phones.json`: `[{fp (hex), name, paired_at, last_seen}]`, ≤ 32 entries | plain (no secrets); atomic write (temp + rename) |
| Phone | identity: PKCS#8 key + cert DER | `filesDir/identity.bin` | AES-256-GCM with a non-exportable key in **Android Keystore** (alias `pcphonic_identity_wrap`); Kotlin decrypts at start and hands the bytes to Rust once (`EngineConfig.identity`); Rust zeroizes its copy (`zeroize 1.x`) after building the rustls config |
| Phone | trusted PCs | `filesDir/computers.json`: `[{fp, pc_id, name, port, addrs[≤4], last_used}]`, ≤ 8 | app-private, excluded from backup (`allowBackup=false` + `data_extraction_rules` already present) |

Identity is generated lazily: the PC at its first `pair`/`run`, the phone at its first scan
(`generate_identity()` in Rust, §7.2). Keys are never logged, printed or put in a report.

**Ruling:** `crates/transport` holds the pure parts (identity generation, fingerprints, verifiers, trust-list data
type with serde JSON, pairing window); file paths and at-rest encryption live in the apps.

### 3.5 Revocation

- `pcphonic-desktop phones forget <n>` / `--all` rewrites `phones.json`. A running `run` process polls the file's
  modification time every second, reloads it, and closes any live connection of a removed phone with
  `Bye{forgotten}`. Its next handshake is rejected by the client verifier.
- Phone side: a phone whose PC rejects its certificate *after* the phone has verified the PC's pinned certificate
  (TLS alert received under handshake encryption, so it comes from the genuine PC) three times in a row, or that
  receives `Bye{forgotten}`, marks that PC as "forgot me" and shows "Este ordenador ya no reconoce tu móvil" with
  "Conectar de nuevo" (opens the scanner). It keeps the record until the user rescans (a rescan with the same `fp`
  replaces it).
- `pcphonic-desktop reset` deletes identity and all phones (every phone must rescan).
- Phone: "Olvidar este ordenador" in the developer menu in phase 2 (proper screen in phase 5).

## 4. Connection

### 4.1 QUIC configuration

- Roles: **PC = server, phone = client** (the phone initiates; it is the one that knows what it is looking for).
- Ports: discovery responder UDP **47800** (phase-1 `DEFAULT_PORT`), QUIC UDP **47801**. If 47801 is taken, bind an
  OS-assigned port; the real port is advertised in QR, mDNS SRV and probe replies. **Ruling:** two sockets, because
  quinn owns its socket and demultiplexing discovery inside it is not worth the complexity.
- The QUIC socket is created with `socket2`, DSCP 46 set best-effort (as phase 1), then handed to
  `quinn::Endpoint::new`. Dual-stack `[::]` where available, else `0.0.0.0`.
- rustls: TLS 1.3 only, ALPN `pcphonic/2`, `ServerConfig::builder().with_client_cert_verifier(PinnedClients)`,
  `ClientConfig::builder().dangerous().with_custom_certificate_verifier(PinnedServer{fp})` +
  `with_client_auth_cert(cert, key)`; wrapped with `QuicServerConfig::try_from` / `QuicClientConfig::try_from`.
  Server name sent by the phone: the constant `pcphonic` (ignored by our verifier).
- Verifiers: `verify_server_cert` / `verify_client_cert` hash `end_entity`, reject any `intermediates`, compare in
  constant time; `verify_tls13_signature` delegates to `rustls::crypto::verify_tls13_signature` with the ring
  provider's algorithms; `verify_tls12_signature` returns an error (TLS 1.2 never negotiated). `PinnedClients`
  holds an `Arc` to the live trust list + "pairing window open" flag; `client_auth_mandatory() = true`.
- `TransportConfig`: `keep_alive_interval(1 s)`, `max_idle_timeout(5 s)`, `datagram_receive_buffer_size(64 KiB)`,
  `datagram_send_buffer_size(~4.4 KB)`, congestion floor factory (§2.a), `initial_mtu(1200)` with MTU discovery on
  (default). Max datagram at MTU 1200 ≈ 1150 bytes; a 10 ms PCM frame is 985 bytes (§4.4), checked at session start
  against `Connection::max_datagram_size()`; if it does not fit, the session fails with an internal error (never
  expected on a LAN).
- Incoming filter (PC): `Incoming::remote_address()` must be a private address (RFC 1918, 100.64/10, 169.254/16,
  fc00::/7, fe80::/10) — anything else is `refuse()`d before the handshake. At most 4 handshakes in flight.
- **One connection per phone.** A newly authenticated connection from a phone `fp` replaces the old one (old gets
  `Bye{replaced}`): this is how reconnection, wifi → cable switching and PC-side restarts converge without
  relying on QUIC migration. Only one phone streams the Mic at a time (VB-CABLE is one sink): a second trusted phone
  gets `ModuleState{Mic, busy}`. **Ruling:** the waiting phone stays connected (control stream + keepalive, no
  capture, no reconnect loop); when the Mic frees, the PC sends `ModuleState{Mic, open}` to the longest-waiting
  phone, which then starts capture and sends `ModuleOpen`.
- Async runtime: tokio on dedicated threads. PC: multi-thread runtime with 2 workers; phone: current-thread runtime
  on one "net" thread. **Audio callbacks never touch tokio or quinn** (§4.6).

### 4.2 Channels and session states

| Module | Delivery | Mapping |
|---|---|---|
| `Control` (0) | Reliable | One bidirectional stream opened by the phone right after the handshake; plus two datagram kinds for clock sync (an explicit, documented exception in `module.rs`: clock samples must not wait behind retransmissions) |
| `Mic` (1) | RealTime | QUIC datagrams |
| 2–4 | — | Not used in phase 2; an unknown or unopened module's datagrams are counted and dropped |

Session states (both sides): `Handshaking → Unauthenticated (pairing only) → Ready → Closing`. In `Unauthenticated`
only `Hello` and `PairRequest` are accepted. Modules open only in `Ready`.

### 4.3 Control stream format

Frame: `len u16` (body length, ≤ 4096) + `type u8` + body. Body = TLV fields `tag u8, len u8, value`.
Unknown `type` → ignored (counted); unknown `tag` → skipped; a repeated tag → last wins; missing required tag →
message rejected (session closed with a protocol error). Decoding never allocates more than the frame and never panics.

| type | Message | Fields (tag: content) | Direction |
|---|---|---|---|
| 1 | `Hello` | 1: proto minor `u8`; 2: app version (UTF-8 ≤ 32); 3: display name (UTF-8 ≤ 64); 4: module bitmask `u32` | both, first message |
| 2 | `PairRequest` | 1: token `[16]` | phone → PC |
| 3 | `PairResult` | 1: code `u8` (0 ok, 1 expired, 2 wrong or used, 3 window closed); 2: PC name (on ok) | PC → phone |
| 4 | `ModuleOpen` | 1: module `u8`; 2: sample rate `u32`; 3: samples per frame `u16`; 4: codec `u8` (0 = PCM i16 LE) | phone → PC |
| 5 | `ModuleState` | 1: module; 2: state `u8` (0 open, 1 busy, 2 closed, 3 unsupported) | PC → phone; phone → PC only as `{Mic, closed}`: the phone stops streaming and frees the Mic |
| 6 | `Bye` | 1: reason `u8` (0 user stopped, 1 PC stopping, 2 forgotten, 3 replaced, 4 update needed) | both |
| 7 | `Addresses` | 1: port `u16`; 2 (repeated): address `tag+bytes` | PC → phone, after Hello and when they change |

Display names: the phone sends `Build.MANUFACTURER + " " + Build.MODEL` (never the user-set device name); the PC
sends the Windows computer name. Both are shown only on the other device's screen/console, never logged.

### 4.4 Datagram format

Every datagram: `module u8`, `kind u8`, body. No magic or version per datagram: the ALPN and `Hello` fix the format
for the whole connection.

| module | kind | Body |
|---|---|---|
| 0 Control | 0 ClockPing | `id u32, t0 u64` |
| 0 Control | 1 ClockPong | `id u32, t0 u64, t1 u64, t2 u64` |
| 1 Mic | 0 Frame | `seq u32, capture_time_us u64, send_time_us u64, codec u8, samples u16`, then the payload (PCM: `samples × i16`) |

Mic header = 2 + 23 bytes; 480 samples → 985 bytes total. `sample_rate` moves to `ModuleOpen` (fixed for the
session). Same semantics for times as phase 1 (phone monotonic clock, µs). Unknown module/kind → ignored, counted.

### 4.5 Versioning and compatibility (`/review-protocol`)

- **Major** = ALPN: `pcphonic/2`. Each side offers every major it supports; no overlap → handshake fails with
  `no_application_protocol`. The PC's mDNS TXT carries `v=<majors>` so the phone can tell who is older and say
  "Actualiza la app del ordenador" or "Actualiza esta app" (the QR TLV type 1 and the probe reply carry the same
  list, §5.2; unknown → generic `UpdateNeeded`). **Minor** = `Hello` tag 1: additive changes only (new
  message types, new tags, new modules, new datagram kinds), always ignorable.
- QR `format` (§3.1) is independent of the connection major.
- Phase-1 wire version 1 (kinds 0–5) is retired: its kinds stay listed as reserved in `wire.rs`; the phase-2
  discovery probe uses version `2` with new kinds 6/7 (§5.2). `ModuleId` values unchanged.
- Every new message has a round-trip property test and a hand-written byte vector test ("previous version" vectors
  are kept in `crates/proto/tests/vectors/` so the next phase can test against them).

### 4.6 Real-time boundaries

- Phone: AAudio callback → SPSC ring (unchanged). The send thread is replaced by a task on the net thread that drains
  the ring when woken (the callback unparks/notifies exactly as today) and calls `Connection::send_datagram(Bytes)`
  (synchronous, takes quinn's internal lock — allowed: not a callback). Buffers come from a small `BytesMut` pool to
  avoid per-frame allocation.
- PC: the datagram reader task stamps arrival time immediately after `read_datagram()` and feeds the existing
  `NetSide` (new `on_mic_frame`), which pushes into the SPSC ring; the WASAPI callback is unchanged.
- `/review-realtime` applies to the send/receive tasks and the pool.

### 4.7 Keepalive, loss and reconnection

- Keepalive: QUIC keepalive 1 s (matters when the mic is paused); audio itself keeps the path warm.
- PC loss detection on the phone: no datagram or ClockPing for **3 s** (phase-1 `PEER_TIMEOUT`) or connection
  closed → state `PcAway`.
- **"PC away → phone keeps searching quietly"** (replaces phase-1 "Ctrl+C on the PC stops the phone"): on Ctrl+C the
  PC sends `Bye{PC stopping}` and closes. The phone does **not** stop its service: it shows "Esperando a tu
  ordenador…", stops AAudio capture after 5 s away (the mic indicator turns off: privacy and battery), releases the
  Wi‑Fi lock, and searches with backoff. When the PC is back it reopens capture, re-acquires the lock and streams.
- Backoff (pure state machine in `crates/transport::reconnect`, fake-clock tested): attempt now, then 0.5, 1, 2, 4,
  8 s, then every 10 s, ±20 % jitter. Reset to "now" on: network change, new mDNS/probe candidate, screen on. After
  **30 minutes** of searching the service stops itself and posts a normal notification "Conexión parada: no
  encontramos tu ordenador." (tap = open app).
- Each attempt: happy-eyeballs over the candidate list (cable addresses first, then last-known, then mDNS/probe),
  250 ms stagger, 2 s handshake timeout per address, first authenticated connection wins.
- Wifi change on the phone (Kotlin `ConnectivityManager.NetworkCallback` → `network_changed()`): the engine rebinds
  the client endpoint (`Endpoint::rebind` with a fresh socket) so quinn migrates the path; if no datagram arrives
  within 1 s after rebinding, it opens a fresh connection (which replaces the old one on the PC).
- PC restart / PC address change: the connection times out; the phone reconnects via mDNS/probe; the PC's new
  `Addresses` message refreshes the phone's stored addresses.

### 4.8 Clock sync over QUIC

Unchanged algorithm (`crates/sync::ClockSync`, drift estimator): the PC sends ClockPing datagrams 10/s for the first
5 s of a session, then 2/s; the phone answers with ClockPong immediately from the net thread. Datagram, not stream,
so a retransmission never inflates a sample. The quinn RTT estimate is reported alongside in Advanced/CSV for
comparison, not used for sync.

## 5. Discovery

### 5.1 PC id

`pc_id = first 8 bytes of SHA-256("pcphonic-pc-id" || fp)`, written as 13 lowercase base32 characters. Opaque, stable
per PC identity, derivable by any phone that paired, reveals nothing about the user. **Ruling:** a stable id is
acceptable on a home LAN; rotation would force phones to re-learn and buys little against a local observer who can
already see the PC's traffic.

### 5.2 Mechanisms

- **mDNS (PC advertises with `mdns-sd`)**: service type `_pcphonic._udp.local.`, instance `pcphonic-<pc_id>`,
  host name `pcphonic-<pc_id>.local.` (**never** the Windows computer name, which is often the user's name),
  SRV port = QUIC port, TXT: `v=2` (supported majors, comma list), `id=<pc_id>`. Nothing else. Advertised on all
  up, non-loopback interfaces including the tethering one; re-registered on address changes (polled every 2 s).
- **mDNS (phone browses with `NsdManager`)**: `discoverServices("_pcphonic._udp", PROTOCOL_DNS_SD)`; resolve with
  `registerServiceInfoCallback` on API 34+, `resolveService` on 29–33; only instances whose `id` matches a stored
  `pc_id` are passed to Rust (`add_candidates`). Browsing runs only while the engine is searching.
- **Broadcast probe (fallback, `crates/transport`)**: UDP to port 47800 on each IPv4 interface's directed broadcast
  address (interfaces listed by Kotlin, §7.4), 1 per second while searching, 1 per 10 s after 1 minute.
  Datagram: `"PC"`, version `2`, kind `6` Probe: `pc_id [8], nonce u64`. The PC answers only if `pc_id` is its own,
  unicast to the source: kind `7` ProbeReply: `nonce u64, quic_port u16, n_majors u8, majors [u8; n ≤ 4]` (still no
  larger than the probe: no amplification). **Ruling:** the supported majors travel in the probe reply, in the QR
  (TLV type 1) and in the mDNS TXT `v=`, so after an ALPN mismatch the phone can say "Actualiza la app del
  ordenador" (PC's max major < phone's min) or "Actualiza esta app" (the reverse); when no source told it the PC's
  majors, it shows the generic outcome `UpdateNeeded`: "Actualiza la app del móvil y la del ordenador."
  The reply authenticates nothing — the QUIC handshake does.
- **Last known addresses**: from the QR and every `Addresses` message; tried first.

### 5.3 Same-network check without SSID

After a scan, or after 10 s of unsuccessful searching, the phone compares its interface addresses/prefixes
(from Kotlin) with the PC's known addresses:
- some PC address inside a phone interface's subnet → "same network"; if handshakes still fail and probes get no
  reply → `crates/diagnostics` outcome "Tu router no deja que tus aparatos se hablen." (new check
  `router_isolation`, added with `/new-diagnostic`), suggesting the cable;
- no overlap and the phone is on wifi → existing `same_network` check: "Tu móvil y tu ordenador están en redes
  distintas.";
- phone not on wifi → existing `phone_wifi` check.
Never the SSID, never location.

## 6. Cable mode (USB tethering)

**How it works.** With "USB tethering" on, the phone becomes a router on a private subnet; Windows sees a new
adapter (RNDIS "Remote NDIS based Internet Sharing Device" or NCM "UsbNcm Host Device") and gets an address by DHCP
from the phone; the phone's address on that link is the adapter's default gateway. No developer options, no ADB.

**PC detection** (`apps/desktop/src/netif.rs`, via `netdev 0.48`, which exposes description, gateway and type on
Windows and Android): an interface is "tethered phone" if its description matches RNDIS/NCM *and* its gateway is in a
private range. The PC advertises mDNS on it, answers probes on it, and lists its address first in `Addresses`.

**Internet through the phone.** Windows' automatic metric can prefer the tethered link (high link speed) and spend
mobile data. Changing an interface metric needs admin.
- **Phase 2 (no admin):** detect "the default route uses the tethered interface" (`netdev::get_default_interface()`)
  and print a warning; offer `pcphonic-desktop cable protect`, which relaunches itself elevated (one UAC prompt,
  `ShellExecuteW` with `runas`) to set that interface's metric to 9000 (`SetIpInterfaceEntry`, IPv4 and IPv6). The
  setting persists for that adapter.
- **Installer/service (phase 5):** a small elevated service applies the metric whenever a tethered adapter appears;
  the warning disappears from the normal flow.
The phone also warns once when the cable path is used: "Si el móvil usa datos, el ordenador podría gastarlos."
(phase 5 adds the automatic fix's confirmation).

**Phone guidance.** Button "Conectar con cable" → one line "Conecta el cable al ordenador y activa «Compartir
conexión por USB»." + "Abrir ajustes" → `Intent("android.settings.TETHER_SETTINGS")`, falling back to
`Settings.ACTION_WIRELESS_SETTINGS`, then `Settings.ACTION_SETTINGS` (the tethering screen has no public action
constant; the fallbacks keep it working on any brand). When a tether interface appears (Kotlin interface list:
names `rndis*`, `ncm*`, `usb*` with IPv4), the engine probes on it immediately; a working cable connection replaces
the wifi one (make-before-break, §4.1). Cable unplugged → back to wifi via normal reconnection.
"Cable sin datos": tether enabled but no PC reply on that interface for 10 s → "Este cable parece que solo carga.
Prueba con otro." (diagnostic check `charge_only_cable`).

**Latency expectation.** USB adds < 1 ms and no radio clumps; the adaptive jitter buffer should stay at its base
target, so cable should land near the ~40 ms budget. Measured on the device in task 8b.

## 7. Android side

### 7.1 Scanner (no camera permission)

`com.google.android.gms:play-services-code-scanner:16.1.0` (latest on Google Maven). Flow:
`GmsBarcodeScannerOptions.Builder().setBarcodeFormats(Barcode.FORMAT_QR_CODE).enableAutoZoom().build()` →
`GmsBarcodeScanning.getClient(activity, options).startScan()` → `Barcode.rawValue` → Rust
`parse_pairing_link()`. The scanner UI module is downloaded by Play Services on first use; check/request it with
`ModuleInstall.getClient(context)` and show "Preparando el lector de códigos…" while it downloads. Cancelled → back
to the previous screen, nothing said. No Play Services → "Abre la cámara del móvil y apunta al código del ordenador."
(the system camera opens the App Link). **Never** `CAMERA` in the manifest.

### 7.2 App Link

```xml
<intent-filter android:autoVerify="true">
  <action android:name="android.intent.action.VIEW" />
  <category android:name="android.intent.category.DEFAULT" />
  <category android:name="android.intent.category.BROWSABLE" />
  <data android:scheme="https" android:host="pcphonic.app" android:pathPrefix="/p" />
</intent-filter>
```
on `MainActivity` (`singleTop`; handle in `onCreate` and `onNewIntent`). The domain is provisional: verification
(`https://pcphonic.app/.well-known/assetlinks.json` with the release signing fingerprint) is a phase-5 task. Until
then, on Android 12+ an unverified link opens the browser.
**Ruling for development:** the in-app scanner is the primary path and needs no App Link. To test the link path on
the dev phone: `adb shell pm set-app-links-user-selection --user cur --package app.pcphonic true pcphonic.app`
(or Settings → Apps → PCphonic → Open by default → add link), then `adb shell am start -a android.intent.action.VIEW
-d "<url>"`. **No custom URL scheme** in the QR: it would break the "no app → Google Play" path.

### 7.3 Flow and states

1. First open, no PC stored: big button "Conectar con tu ordenador" + "Abre PCphonic en tu ordenador y escanea el
   código que aparece." → scanner (7.1).
2. Code read → "Conectando con tu ordenador…" → local network permission if needed (existing reason text) →
   `pair_once()` (blocking Rust call on `Dispatchers.IO`, 10 s timeout; runs before the mic service because a
   `microphone` foreground service cannot start without the mic permission).
3. Paired → "¡Listo! Tu móvil ya conoce este ordenador." → the normal Start flow begins automatically (mic reason →
   permission → `MicService`), because the user's intent is clear.
4. Later opens: "Empezar" as in phase 1 (**Ruling:** auto-start on app open waits for phase 5 together with the
   automatic pause, so the mic never turns on just by opening the app).

| Engine state | Status line (es) |
|---|---|
| `Searching` | Buscando tu ordenador… |
| `Connecting` | Conectando con tu ordenador… |
| `Streaming` | Conectado al ordenador |
| `PcAway` | Esperando a tu ordenador… · Se conectará solo cuando lo enciendas. |
| `Busy` | Otro móvil ya está enviando su voz a este ordenador. |
| `Forgotten` | Este ordenador ya no reconoce tu móvil. [Conectar de nuevo] |
| `UpdatePc` / `UpdatePhone` / `UpdateNeeded` | Actualiza la app del ordenador. / Actualiza esta app. / Actualiza la app del móvil y la del ordenador. |
| `Failed` | (existing text) |

Pairing errors: not our code → "Ese código no es de PCphonic. Escanea el que aparece en tu ordenador."; expired →
"Ese código ha caducado. Escanea el nuevo que aparece en tu ordenador."; wrong/used/closed → "Ese código ya no sirve.
Vuelve a mostrarlo en tu ordenador y escanéalo otra vez."; unreachable → diagnostic (§5.3).

**Ruling (link confirmation, task 7 review):**
- A pairing link that reaches the app from outside it (App Link / `VIEW` intent: the system camera, or any other installed app, which can send one with no permission) never pairs by itself.
- The app first shows "¿Conectar este móvil con tu ordenador?" with a "Conectar" button and a cancel (`confirm_link_title`, `confirm_link_button`, `cancel`), and pairs only on that tap.
- A link arriving while a pairing is in progress is ignored.
- The in-app scanner is already the user's explicit choice and pairs directly.
- This amends step 3 for every path: after "¡Listo!" the app shows "Empezar" and waits for the user's tap. The microphone service always starts from a tap with the screen in front.
- Pairing runs in an application-wide scope, and the paired PC is saved before the screen is updated, so a rotation or a closed screen does not lose a pairing whose single-use code the PC has already consumed.

All strings: keys in English, Spanish in `values-es/strings.xml`, English in `values/strings.xml`; run
`/review-copy`. Suggested keys: `connect_to_pc`, `connect_hint`, `scanner_preparing`, `scanner_unavailable`,
`connecting`, `paired`, `pc_away`, `pc_away_hint`, `busy`, `forgotten`, `reconnect`, `update_pc`, `update_phone`, `update_needed`,
`code_not_ours`, `code_expired`, `code_used`, `cable_connect`, `cable_hint`, `cable_open_settings`,
`cable_mobile_data`, `cable_charge_only`, `different_networks`, `router_isolation`, `search_stopped_notif`,
`forget_pc` (dev menu).

### 7.4 Kotlin ↔ Rust (UniFFI) changes

- `generate_identity(): Identity{key_pkcs8, cert_der}`; Kotlin wraps it with Keystore (§3.4).
- `parse_pairing_link(uri): PairingLink{pc_id, port, addrs, …}` (no token or fp exposed to Kotlin beyond what it
  must store: Kotlin stores `fp` and `pc_id`; the token is passed back opaquely).
- `pair_once(identity, link, device_name, interfaces): PairOutcome{Ok{pc_name, fp, addrs, port} | Expired | Used
  | NotOurs | UpdatePc | UpdatePhone | UpdateNeeded | Unreachable{diagnostic}}`.
- `start(config)`: `EngineConfig` gains `identity`, `pc: TrustedPc{fp, pc_id, port, addrs}`, `interfaces`, and two
  hidden developer fields set only from the dev menu. **Ruling:** `transport: Quic | UdpLegacy` (default `Quic`;
  `UdpLegacy` keeps the phase-1 UDP engine, no pairing, unencrypted, for the A/B comparison; deleted with all
  phase-1 UDP code after task 8b) and `congestion: Floor | Default` (default `Floor`; selects the Mic sender's
  congestion controller — the floor is a sending-side choice, so no protocol field is needed).
- `add_candidates(addrs)` (from NsdManager), `network_changed(interfaces)`, `stats()` gains the states above and
  `pc_addresses` (so Kotlin can persist refreshed addresses; polled at the existing 4 Hz).
- Audio still never crosses the boundary.

### 7.5 Permissions (`/review-permissions`)

No new runtime permission. New install-time ones: `ACCESS_NETWORK_STATE` (network callback). `ACCESS_LOCAL_NETWORK`
(already declared) is requested right before the first scan-connect or search, with the existing sentence.
Never `CAMERA`, `ACCESS_FINE_LOCATION`, `NEARBY_WIFI_DEVICES` or `CHANGE_WIFI_MULTICAST_STATE`.

## 8. Desktop side

### 8.1 Commands

| Command | Behaviour |
|---|---|
| `run` | Long-running: QUIC server, mDNS, probe responder, audio as in phase 1. With zero trusted phones it opens a pairing window automatically (behaves as `pair`) |
| `pair` | `run` + pairing window: draws the QR in the terminal, writes `%APPDATA%\PCphonic\pair.png`, rotates every 2 min, closes on success ("Paired: <phone name>") or after 5 failures; then keeps running normally |
| `phones list` | Index, name, paired date, last seen (no fingerprints by default; `--show-ids` prints the first 8 hex chars) |
| `phones forget <index>` / `--all` | Edits the trust list; a running `run` drops the phone within ~1 s |
| `reset` | Asks "type yes", deletes identity + trust list |
| `cable protect` | One UAC prompt; raises the tethered interface metric (§6) |
| `measure …` | Unchanged |

Hidden until task 8b ends: `run --transport udp-legacy` (phase-1 path, prints a plaintext warning; pairs with the
phone's `UdpLegacy` dev setting) and `run --cc default|floor`. **Ruling:** `--cc` only selects the controller for
PC-originated traffic (clock pings, control, future Speaker); the Mic's controller is chosen on the phone (§7.4).

### 8.2 Storage

`%APPDATA%\PCphonic\` (via `directories 6` `ProjectDirs` or `SHGetKnownFolderPath`); files in §3.4. Measurement
outputs stay under `target/measurements/` as in phase 1.

### 8.3 Firewall

Dev machine: Windows asks once per executable on first listen (covers 47800, 47801 and mDNS 5353). If the network
is Public and the dev clicked only "Private", inbound is blocked: the PC prints "Windows may be blocking the
connection" when no probe/handshake arrives for 30 s while a phone is expected. The product rule (exe-scoped,
`RemoteAddress=LocalSubnet`, all profiles) is the installer's job in phase 5. Windows' own mDNS responder shares
5353; `mdns-sd` uses address reuse — verified on the dev PC in task 4.

### 8.4 Strings for the phase-5 UI (not built now)

"Escanea este código con tu móvil", "El código cambia cada 2 minutos por seguridad", "Móvil conectado: {name}",
"Olvidar este móvil", "Tu ordenador podría usar los datos del móvil. [Evitarlo]".

## 9. Security review points (`/review-security`)

| Point | Design answer |
|---|---|
| Token brute force | 128-bit CSPRNG token; ≤ 2 min; single use; 5 failures close the window; unpaired TLS accepted only while a window is open |
| Replay | TLS 1.3, no 0-RTT; token consumed on first use; probe replies carry the probe's nonce but authenticate nothing |
| MITM at pairing | Phone pins the PC fingerprint from the QR before sending the token; PC pins the key from the same TLS session |
| Fingerprint/token compare | `subtle::ConstantTimeEq`, no early exit, both tokens always compared |
| Downgrade | TLS 1.3 only; ALPN majors only; no plaintext fallback in release (legacy UDP flag deleted after task 8b); unknown QR format rejected, never "best effort" |
| Untrusted peers | Public source addresses refused before handshake; ≤ 4 handshakes in flight; 5 s to authenticate; no module before `Ready`; all parsers bounded and fuzzed |
| Revocation | Trust list reloaded within 1 s; live connection closed; next handshake rejected at TLS |
| Key storage | DPAPI (PC), Android Keystore-wrapped (phone); zeroized after load; never logged |
| Logs | No tokens, keys, fingerprints (only a local index), addresses, names, SSIDs. Phone/PC names appear on the console/screen only. Errors to users are jargon-free; technical detail only in Advanced/dev |
| Privacy on the wire before auth | mDNS: opaque id, no computer name in the host name; probe: opaque id + nonce; QR: fingerprint, token, private addresses |
| `unsafe` | Only `apps/desktop/src/secure_store.rs` (DPAPI) and `cable protect` (Win32 calls), commented and isolated |

## 10. Testing

### 10.1 Unit and property tests (`crates/`)
- `proto`: QR v2 round trip (proptest over all field ranges), rejection table (bad base64, wrong length, v1, v3,
  `n_addr` 0/4, zero port, link-local/public addresses, truncated TLV), unknown extension skipped; control TLV and
  datagram round trips, unknown type/tag/kind ignored, oversize rejected; byte vectors in `tests/vectors/`.
- `transport`: fingerprint and `pc_id` known-answer tests; verifiers (accept pinned, reject other, reject
  intermediates, unknown client accepted only with window open); pairing window (expiry, grace token, single use,
  failure limit, constant-time path called for both tokens); trust list JSON round trip and the 32-entry cap;
  reconnect backoff schedule with a fake clock; candidate ordering (cable → last known → mDNS → probe).

### 10.2 In-process QUIC loopback (`crates/transport/tests/loopback.rs`, tokio)
Two endpoints on `127.0.0.1`: pair OK; wrong token; expired token; reuse of a consumed token; unknown phone without
window (TLS rejected; phone classifies as "forgotten" after verifying the server); forgotten while connected
(`Bye{forgotten}` within 1.5 s of the trust file change); ALPN mismatch → `UpdatePc`/`UpdatePhone` when the PC's
majors are known (QR TLV / probe reply), `UpdateNeeded` when not; second connection from the same phone replaces
the first; second phone gets `busy`, stays connected, and receives `ModuleState{Mic, open}` when the first phone
stops (no reconnection in between); 1 000 Mic datagrams arrive and decode; clock ping/pong round trip.

### 10.3 Netsim-lite (`crates/transport/tests/netsim.rs`)
A tokio UDP relay between the endpoints with scripted impairments (seeded): loss %, delay + jitter, 100 ms clumps
(hold and release, reproducing the phase-1 wifi pattern), blackhole for N s, and a source-port change (simulated
NAT rebinding / wifi change). Asserts: reconnection within the backoff bound after a blackhole; migration survives the
port change with no new handshake; with clumps and the congestion floor, no Mic datagram is dropped by the send queue
at 1 % loss; with default Cubic the drop count is reported (input for the §2.a gate). `tools/netsim` (DESIGN §9)
can later absorb this relay.

### 10.4 Fuzzing
`cargo-fuzz` targets (run on WSL2/Linux): `qr_parse`, `control_decode`, `datagram_decode`, `probe_decode`. Seeds from
the vectors. CI runs each for 60 s on Linux; the corpus is committed.

### 10.5 Latency re-measurement (principle 4, `/measure-latency`)
**Ruling:** split in two, because method B plays a chirp through the PC's physical speakers and must not run
unattended.

**8a — automated, deterministic (no devices, no speakers).** An in-process harness (`crates/transport/tests/` or a
`bench`-style test binary) drives a sender that emits 10 ms Mic frames at real time into each transport through the
netsim-lite relay (§10.3), and a receiver that stamps arrival times. Three transports: (1) phase-1 UDP (plain
`UdpLink` + phase-1 wire), (2) QUIC with the congestion floor, (3) QUIC with default Cubic. Scenarios (seeded):
clean link; 1 % random loss; 5 ms ± 3 ms jitter; 100 ms clumps every 1 s for 30 s (the phase-1 wifi pattern);
2 s blackhole. Metrics per frame: added one-way delay vs the relay's scripted delay (QUIC processing + queuing),
frames lost beyond the relay's own loss, frames dropped by the send queue, inter-arrival spread.
**8a pass (provisional transport ruling):** (2) adds ≤ 1 ms p50 and ≤ 2 ms p99 over (1) on the clean link; under
1 % loss and jitter, (2) loses no frame the relay delivered and its spread is within 1 ms of (1); under clumps,
(2) delivers every frame of each clump (none dropped by quinn's queue or window) and the first frame after a clump
is not later than (1)'s by more than 2 ms; after the blackhole, (2) resumes ≤ 1 s after the link returns (same
connection) or reconnects within the backoff bound. (3) is reported for comparison. If (2) fails, switch the Mic to
option B (§2.a) and repeat 8a before any device work.

**8b — on the device, with the user present.** Same phone, PC, room, 5 GHz, `VoiceCommunication`, 10 ms frames,
adaptive buffer base 2; each configuration a 10-minute **method A** run into VB-CABLE (no physical speaker), order
rotated, in one sitting: (1) phase-1 UDP (phone dev menu `UdpLegacy` + PC `--transport udp-legacy`) — baseline;
(2) QUIC with floor; (3) QUIC with default Cubic (phone dev menu); (4) QUIC over cable.
**8b pass (confirms the transport ruling):** (2) method A p50 ≤ baseline + 2 ms and p95 ≤ baseline + 3 ms; loss
≤ 1 %; silence frames/min no worse than baseline; one 30-minute screen-off run of (2) meets the phase-1 30-minute
criteria; (4) should approach the ~40 ms budget. Method B (20 runs per configuration, headline number) only if the
user gives the go-ahead in that session. Results in `docs/measurements/2026-12-phase2.md` + raw files. The phase-1
UDP code (both apps) is deleted only after 8b passes. Failing (2) in 8b → option B for Mic, re-run 8a and 8b.

### 10.6 Device test protocol (manual, recorded in the measurements file)
Fresh install → scan with in-app scanner → stream; system camera + App Link (dev user selection); PC Ctrl+C → phone
"Esperando…", mic indicator off within 5 s → PC `run` again → streams within 10 s; toggle phone wifi off/on; PC
reboot; switch phone between 2.4/5 GHz networks of the same router; plug cable + tethering → switches to cable,
unplug → back to wifi; `phones forget` while streaming; second phone paired → busy, then streams by itself when the first stops; expired QR; screen photo after
pairing (token reuse refused); Public-profile firewall case; 30 min screen-off session.

## 11. Task breakdown

Each task is TDD, ends with `/tests`, and runs the reviews named.

1. **proto v2 formats** — QR v2 binary + `pc_id` + majors TLV, control TLV codec, datagram codec, probe/reply; reserved notes for
   v1/phase-1 kinds; vectors; fuzz target skeletons. Reviews: `/review-protocol`, `/review-security`.
2. **identity & trust (transport)** — rcgen identity, fingerprints, `PinnedServer`/`PinnedClients` verifiers,
   pairing window, trust-list type. Review: `/review-security`.
3. **QUIC session (transport)** — endpoint builders, `TransportConfig`, congestion-floor controller, control stream
   framing, session state machine (Hello, pairing, modules, Bye, replace-on-reconnect), datagram API, clock sync;
   loopback tests (§10.2). Reviews: `/review-security`, `/review-realtime`.
4. **discovery & reconnection (transport)** — mDNS advertise, probe sender/responder, candidate ordering, backoff
   state machine; netsim-lite (§10.3). Reviews: `/review-security`, `/review-protocol`.
5. **desktop** — storage + DPAPI, commands (§8.1), QR terminal/PNG, tokio net loop into the existing engine,
   incoming filter, tether detection + `cable protect`, legacy/cc flags. Reviews: `/review-security`,
   `/review-realtime`.
6. **phone engine (Rust)** — UniFFI API (§7.4), QUIC client, candidate racing, rebind on network change, PcAway
   capture stop/restart, states, busy-wait, hidden `transport`/`congestion` dev fields (phase-1 UDP engine kept
   behind `UdpLegacy`). Reviews: `/review-realtime`, `/review-security`.
7. **Android shell** — scanner, App Link filter, Keystore storage, NsdManager, network callback + interface list,
   states/copy, cable guidance, dev-menu "forget" + transport/congestion toggles. Reviews: `/review-permissions`, `/review-copy`,
   `/review-security`.
8a. **automated transport comparison** — the §10.5 8a harness and scenarios; record numbers in
   `docs/measurements/2026-12-phase2.md`; provisional §2.a ruling (switch Mic to option B if it fails). Runs
   unattended. Review: `/review-realtime`.
8b. **device measurement, confirm, clean up** (user present) — §10.5 8b and §10.6; confirm the §2.a ruling; then
   delete the legacy UDP path in both apps (PC flag, phone `transport` field) and the phase-1 `UdpLink`/hello code;
   new diagnostics (`router_isolation`, `charge_only_cable`) via `/new-diagnostic`;
   update `docs/DESIGN.md` (§9 structure, §12 risk resolved with numbers), `CLAUDE.md` structure, skills
   (`dev-desktop`: `pair`; `dev-android`: App Link dev selection; `measure-latency`: QUIC). Review: `/review-copy`.

**Left to the builder:** module/file layout inside each crate; exact patch versions (re-check with context7);
`BytesMut` pool size; the exact interface-description patterns for RNDIS/NCM; how `run` polls the trust file;
QR PNG scale; Compose layout of the new screens; the TLS alert the PC verifier maps to (any alert after server auth
is treated as "forgotten" by the phone, §3.5); CI wiring of the fuzz job.

## 12. Open questions, resolved

1. *Tauri UI for the QR?* **Ruling:** no; terminal + PNG (§1).
2. *Pin the certificate or the public key?* **Ruling:** the full certificate DER hash, matching the existing
   `cert_fingerprint` field; the certificate never changes unless `reset` is run, and dates are ignored.
3. *Same port for discovery and QUIC?* **Ruling:** no; 47800 discovery, 47801 QUIC (§4.1).
4. *Keep the hex key=value QR format?* **Ruling:** no; binary base64url v2 (smaller QR, fewer parsing edge cases).
   v1 never shipped.
5. *Rust mDNS or NsdManager on the phone?* **Ruling:** NsdManager (§2.b).
6. *Clock sync on the stream or datagrams?* **Ruling:** datagrams (§4.8).
7. *Rely on QUIC migration for wifi changes?* **Ruling:** try it (rebind) but always fall back to a fresh
   connection that replaces the old one; replacement is the primary convergence rule (§4.1, §4.7).
8. *Several phones?* **Ruling:** many trusted, one streams the Mic; first come first served; the second sees "busy", stays connected and is offered the Mic (`ModuleState{Mic, open}`) when it frees (§4.1).
9. *Several PCs on the phone?* **Ruling:** stored list (≤ 8), most recently used is the target; choosing is phase 5.
10. *PC-side confirmation of a new phone?* **Ruling:** none (screen possession is the proof); the console announces
    every pairing, and `phones list/forget` undo it.
11. *Phone device name in the clear?* **Ruling:** removed from all pre-auth traffic; sent only inside QUIC, and only
    manufacturer + model.
12. *Auto-start on app open?* **Ruling:** not in phase 2 (§7.3).
13. *ACK traffic cost on the phone* (QUIC acks every ~2 ack-eliciting packets ≈ 50 small packets/s to the phone).
    **Ruling:** measure radio/battery impact in task 8b; if material, enable quinn's ACK-frequency extension
    (`ack_frequency_config`) to ack every ~20 ms. Not a blocker.
14. *Admin for tethering metric in phase 2?* **Ruling:** opt-in `cable protect` with one UAC prompt; automatic in
    phase 5 (§6).
