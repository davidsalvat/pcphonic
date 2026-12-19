# Transport ready for game video: fragment size, video floor, robust timing tests

Date: 2026-12-19. Scope: `crates/transport`, `crates/video` (one constant), `crates/proto` (docs and test vectors
only). Follows the game streaming design (`2026-12-19-game-streaming-design.md` §5, §7.1, §8, §16 #11), the WS5
follow-up in the master plan ("Integration notes") and the D7 wifi clumping finding
(`docs/measurements/2026-12-phase3.md`).

## 1. Fragment size versus quinn's datagram limit

**Facts.** A full `VideoFragment` is a 22-byte header plus `MAX_FRAGMENT_PAYLOAD` (1 150) = 1 172 bytes. quinn 0.11
computes `max_datagram_size()` as `current_mtu − 1-RTT overhead − DATAGRAM frame bound`; with our 8-byte connection
IDs that is 1 162 bytes at the 1 200-byte initial MTU. MTU discovery can raise it later (1 452 on Ethernet/wifi), but
never lowers the MTU below the initial 1 200, and QUIC only promises that 1 200 works on every path.

**Options.**

| | Shrink the payload to 1 140 | Raise `INITIAL_MTU` | Rely on MTU discovery |
|---|---|---|---|
| Fits on every path | yes, from the first packet | no: a path below the new MTU (VPN, tethering, the future relay) black-holes every packet until quinn's black-hole detection falls back | no: video waits for (or fails) discovery, and a path that never passes 1 200 can never carry a full fragment |
| Voice | unchanged | Mic packets lost during the black hole | unchanged |
| Cost | 0.9 % more fragments (and headers) per frame | none when it works | none when it works |

**Ruling: shrink `MAX_FRAGMENT_PAYLOAD` to 1 140.** 22 + 1 140 = 1 162 bytes, exactly the datagram limit at the
minimum MTU, so every fragment fits every path from the first packet, and the Reed–Solomon shard size stays fixed for
the life of the protocol (a size that followed the path MTU would need a per-frame shard size on the wire). 1 140 is
even, as Reed–Solomon shards must be. `MAX_ACCESS_UNIT` becomes 512 × 1 140 − 4 = 583 676 bytes (a 1080p H.264
keyframe at 25 Mbit/s is far below).

**Pinned by tests.** `pcphonic_transport::BASE_MAX_DATAGRAM = 1 162` is asserted equal to `max_datagram_size()` of a
real connection built from the production transport config with MTU discovery off (the 1 200-byte floor of every
path); a quinn upgrade that changes its overhead fails there. A second test encodes a full fragment with
`pcphonic_proto` (header) and `pcphonic_video::MAX_FRAGMENT_PAYLOAD` (payload) and sends it on that connection.
`Scheduler::send_video` keeps its 1 200-byte refusal bound (`VIDEO_ALLOWANCE`): the guarantee to the Mic is about
bytes queued, not the fragment size.

**Compatibility.** The receiver's `Fragment::validate` requires full fragments of exactly `MAX_FRAGMENT_PAYLOAD`, so
1 150 and 1 140 builds would not interoperate. No build sends game datagrams yet (`PROTO_MINOR` is 1; the game minor
4 ships with integration), so the constant changes before anything depends on it. The proto format itself (no length
field, payload ≥ 1 byte) does not change.

## 2. Congestion floor while video is open

**Problem.** Every packet, Mic included, waits on two quinn gates: the congestion window (`in_flight + packet ≥
window` blocks) and quinn's pacer (`1.25 × window / srtt`). The floor (`max(cubic, 64 KiB)`) was tuned for voice
(0.8 Mbit/s). At the ~100–130 ms RTT of a D7 clump, 64 KiB allows ~5 Mbit/s in flight and quinn paces at ~6.5 Mbit/s:
below video's 10 Mbit/s start (12.5 Mbit/s pace). Then (a) video is throttled by quinn instead of by its own
delay-first controller, and (b) the window fills with video and a Mic frame waits for ACKs, up to a whole clump
(~100 ms), although the scheduler keeps it at most one fragment behind video in quinn's queue.

**Alternatives considered.**
- *Gate video on bytes in flight in the scheduler.* The controller can publish quinn's `in_flight` (given in
  `on_end_acks`) plus what it sent since, but after a loss found by a timer the figure stays high until the next ACK.
  On the PC → phone direction, with video held, the next ACK may only come with a probe timeout (hundreds of ms):
  video would stall exactly when the link hiccups. Rejected as the main mechanism; the published figure is kept for
  diagnostics and tests.
- *Replace Cubic while video is open.* Larger change, and the floor already gives the same effect.

**Ruling: a floor that rises only while video is open, sized from the video rate.**

```
video_floor(rate) = FLOOR_WINDOW + pace_bytes_per_s(rate) × VIDEO_FLOOR_RTT
pace_bytes_per_s(rate) = rate × PACE_PERCENT / 100 / 8        (the scheduler's pace)
VIDEO_FLOOR_RTT = 150 ms                                       (above D7's 105–130 ms clump maximum)
```

10 Mbit/s → ~300 KB; 25 Mbit/s → ~651 KB; the 60 Mbit/s sanity clamp → ~1.47 MB. While the RTT stays under
150 ms, video in flight (pace × RTT) leaves the 64 KiB voice floor free for Mic, Speaker, gamepad and control, and
quinn's pacer runs at ≥ 1.25 × pace, never below video's own pace. Above 150 ms the window can bind again; by then the
delay-first rate controller (§16 #10) has already cut the rate, which lowers the floor with it.

**Who decides "open".** `Scheduler` (one per connection) raises the floor on the first `send_video` and on every
`set_video_rate` while open; `Scheduler::close_video()` (new: empties the video queue) and dropping the `Scheduler`
restore the 64 KiB floor. With no video the controller behaves exactly as today.

**Mechanism.** `FloorController` gets an `Arc` of shared atomics, created per controller by `FloorFactory::build`:
the extra floor (written by the scheduler, read by `window()`), and published diagnostics: bytes in flight (quinn's
figure at each `on_end_acks`, plus the bytes sent since: quinn passes `on_sent` the transmit buffer length so far, which grows across the
segments of one `poll_transmit`, so only the growth at the same instant counts; ACK-only packets count, so the figure
errs high and the headroom low, never the other way) and the smallest headroom `window − in_flight` seen after a
send. `congestion::floor_handle(&Connection)` reaches it through `Connection::congestion_state()` (a clone that shares
the `Arc`; one allocation, never on an audio thread). A migration to a new IP builds a new controller; the scheduler
re-attaches on every `set_video_rate` (the rate controller calls it every 50–100 ms), so the raised floor follows
within one report. The PC and phone sockets are dual-stack, so quinn builds a new controller even for a port change.
When path validation fails, quinn restores the previous path with its old controller; if video closed in between,
that controller keeps a raised floor. That is harmless: a floor only allows bytes in flight, and without video the
Mic never fills even the voice floor. A `close_video` racing a `send_video` or two `set_video_rate` calls can leave a
stale floor until the next rate report, which corrects it. `Congestion::Default` (comparison runs) has no handle: the scheduler then just does not raise a
floor.

**Real time.** `window()` adds one relaxed atomic load; `on_sent`/`on_end_acks` add a few relaxed atomic stores.
These run under quinn's connection lock on the network task, never on an audio callback. `send_now` is unchanged.

**Security.** While video is open the sender ignores congestion signals below the video floor: the video rate
controller (fed by `VideoReport` from the paired phone, clamped to 3–25 Mbit/s by the controller and 1–60 Mbit/s by
the scheduler) is the congestion response, as in other real-time video stacks. A peer cannot raise the floor beyond
what the PC itself decides to send; the floor is never above ~1.47 MB.

**Measurement.** `tests/video_floor.rs` runs the Mic alone, beside video at 10 Mbit/s with the video floor, and
beside video with the floor forced back to 64 KiB (transport before this change), all at the same instants, through
two relay scripts: D7 clumps (everything held 100 ms once a second) and D7's slow state (50 ms each way). Acceptance:
with the video floor the window never limits a send (smallest headroom ≥ one datagram), the sender drops nothing,
the receive buffer drops nothing, and video adds ≤ 1 ms to the Mic at p50 (per-tick difference against the Mic
alone). The forced 64 KiB run must show the window limiting (the mutation check). The existing
`mic_waits_behind_at_most_one_video_datagram` and `mic_path_unchanged_without_video` must still pass, and without
video nothing changes on the send side (no floor change).

## 2.1 Receiving side: a clump lands at once (found by the measurement)

The first run of that test lost 9–13 Mic frames *at the receiver* with the video floor on: when a clump released
~100 ms of video at once, quinn's 64 KiB datagram receive buffer (~40 ms of 12.5 Mbit/s) dropped its oldest
datagrams, and the loopback UDP socket overflowed too. On the phone the same burst would cost Speaker frames, which
share that buffer with video. **Ruling:** `DATAGRAM_RECEIVE_BUFFER` becomes 2 MiB and `bind_udp` asks for a
2 MiB socket receive buffer (best effort: Linux and Android cap it at `rmem_max`), both sized to hold one 150 ms
clump at the highest pace (~1.4 MB). The buffer only fills while a reader lags, so it adds no delay; the
`max_datagram_frame_size` quinn advertises is capped at 65 535 either way, so nothing changes on the wire. With
them, the same run loses nothing.

## 2.2 What else the measurement showed (not changed here)

- **Windows timer.** In the slow state video reached only ~7–8 Mbit/s with either floor; with the pacer's 1 ms
  drain back-off replaced by yields it reached 12.7 Mbit/s. The limit is the 15.6 ms default Windows timer, the WS5
  follow-up already filed: the desktop app requests 1 ms timer resolution while streaming (G2).
- **Mic with the 64 KiB floor.** On loopback the window filled (headroom 0) but Mic p50/p99 barely moved: Cubic
  grows above the floor when no loss follows, and ACKs keep arriving while the link is busy. The floor matters after
  clump-induced spurious losses collapse Cubic, and for quinn's pacer at a high RTT; G2 measures it on real wifi.

## 3. Flaky timing tests

**`scheduler::mic_waits_behind_at_most_one_video_datagram`** (lost 1 of 200 Mic frames on Windows CI). Reproduced
with six copies pinned to two cores (2 of 18 failed). Evidence from quinn's counters in the failing run: the receiving
connection got every DATAGRAM frame the sender sent (`rx.frame_rx = tx.frame_tx = 23 517`) but the test's reader task
logged only 23 491: starved of CPU, it let quinn's 64 KiB receive buffer (~17 ms of 30 Mbit/s video) drop its oldest
datagrams, a Mic frame among them. Loopback UDP loss also appears under that load. Neither is the sender's doing.
**Fix:** prove the sender exactly (quinn has room for each Mic frame before it is sent, and after draining quinn
transmitted every datagram it was given), accept a missing Mic frame only when the receiving side demonstrably lost
datagrams, and compare delays over frames both connections received (at least 190 of 200). Mutations (video allowed
to fill quinn's queue; allowance raised with the per-send checks removed) still fail.

**`netsim::clumps_with_floor_drop_nothing_at_1pct_loss`**. Not reproduced on two cores; reproduced on one core
(eight copies: 36–498 queue drops each). The drops are real quinn send-queue drops, caused by the phone's QUIC driver
not running for ≥ 40 ms (the queue holds ~4 Mic frames, by design: a stall costs old audio, never added delay), not by
the congestion window, which is what the floor guarantees. Two more weak points: the sink is read after a fixed
500 ms sleep, and the margin of `received + relay_dropped ≥ sent` is a few packets. **Fix:** assert what the floor
guarantees, from the published diagnostics: the window never limited a send (smallest headroom ≥ one datagram).
With the window never limiting, a queue drop can only come from a stalled driver: it is reported, not failed. Wait
for the sink with a condition instead of a fixed sleep;
account `received + relay_dropped + queue_drops ≥ sent`. Mutation: a 2 400-byte floor (Cubic's minimum) fails the
window assertion under the same clumps and loss (headroom 0). Under the one-core stress, 5 of 8 copies now pass
(queue drops reported); the other 3 had the PC send no ACK for over 600 ms, so 64 KiB of Mic filled the window: a
real window limit that no floor prevents, under a load (eight 30 s runs sharing one core) beyond any CI runner. Two
cores never failed, before or after.

The new `tests/video_floor.rs` hit the same trap in the full parallel suite (3 of 4 runs): every Mic frame
arrived, but a few video datagrams that quinn had already counted were not yet logged by the starved reader,
and they showed as receive-buffer drops. The test now waits until the log and quinn's count agree (log read
first, so an equal pair proves nothing counted was lost). A real drop never balances: with a 4 KiB receive
buffer the test still fails with about 4,000 drops. Afterwards the full suite passed 4 of 4 runs.

## 4. Ruling

Approved (2026-12-19) under the user's standing rule to approve designs and iterate: shrink the fragment payload to
1 140; raise the floor to `video_floor(rate)` only while video is open, through a per-connection handle that also
publishes bytes in flight; size the receive buffers for one clump of video (§2.1); fix both tests by attributing
losses to their real cause, without widening any bound.
