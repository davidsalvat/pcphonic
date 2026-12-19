//! The control stream: one bidirectional QUIC stream of length-prefixed frames (spec §4.3).
//!
//! Receiving is bounded: the buffer holds at most one frame (`MAX_BODY + 3` bytes), because a
//! length over [`MAX_BODY`] is rejected from the 2-byte header and a complete frame is decoded
//! before more is read. Unknown message types (a newer minor) are skipped and counted.

use pcphonic_proto::{ControlError, ControlMsg, Decoded, MAX_BODY, decode_frame, encode_frame};
use quinn::{RecvStream, SendStream};

use crate::TransportError;

/// Frame header: `len u16` + `type u8`.
const HEADER: usize = 3;
/// The largest frame, and so the most the receive buffer ever holds.
pub const MAX_FRAME: usize = MAX_BODY + HEADER;

/// Both halves of the control stream, with frame (de)coding.
pub struct ControlStream {
    send: SendStream,
    recv: RecvStream,
    buf: Vec<u8>,
    unknown: u64,
}

impl ControlStream {
    /// Wraps the two halves of a bidirectional stream.
    pub fn new(send: SendStream, recv: RecvStream) -> Self {
        Self {
            send,
            recv,
            buf: Vec::with_capacity(MAX_FRAME),
            unknown: 0,
        }
    }

    /// Sends one message.
    ///
    /// Not cancel-safe: a dropped future may leave part of a frame on the stream, after which
    /// the stream is unusable. Do not race it against other futures; close the connection instead.
    pub async fn send(&mut self, msg: &ControlMsg) -> Result<(), TransportError> {
        let mut frame = Vec::with_capacity(64);
        encode_frame(msg, &mut frame)?;
        self.send.write_all(&frame).await?;
        Ok(())
    }

    /// The next known message; `None` once the peer finished the stream cleanly between frames.
    /// A stream that ends mid-frame is [`TransportError::ControlTruncated`]; a malformed frame
    /// is [`TransportError::Control`] (the session should close with a protocol error).
    ///
    /// Cancel-safe: dropping the future (in `select!`, a timeout) loses no bytes; the next call
    /// resumes where this one stopped.
    pub async fn recv(&mut self) -> Result<Option<ControlMsg>, TransportError> {
        loop {
            match decode_frame(&self.buf)? {
                Some((decoded, used)) => {
                    self.buf.drain(..used);
                    match decoded {
                        Decoded::Msg(msg) => return Ok(Some(msg)),
                        Decoded::Unknown { .. } => {
                            self.unknown = self.unknown.saturating_add(1);
                            continue;
                        }
                    }
                }
                None => {
                    if !self.fill().await? {
                        return if self.buf.is_empty() {
                            Ok(None)
                        } else {
                            Err(TransportError::ControlTruncated)
                        };
                    }
                }
            }
        }
    }

    /// Reads more bytes, never past [`MAX_FRAME`] buffered. `false` = the stream finished.
    async fn fill(&mut self) -> Result<bool, TransportError> {
        let start = self.buf.len();
        // `decode_frame` asked for more, so the buffer holds less than one whole frame.
        let room = MAX_FRAME.saturating_sub(start);
        if room == 0 {
            // Unreachable with a correct decoder; never grow past the bound regardless.
            return Err(ControlError::TooLong.into());
        }
        // `read_chunk` is cancel-safe and `buf` is only touched once it returns: a dropped `recv`
        // leaves the buffer exactly as it was (no placeholder bytes across the await).
        match self.recv.read_chunk(room, true).await? {
            Some(chunk) => {
                self.buf.extend_from_slice(&chunk.bytes);
                Ok(true)
            }
            None => Ok(false),
        }
    }

    /// Finishes our sending half (the peer's `recv` then returns `None`).
    pub fn finish(&mut self) -> Result<(), TransportError> {
        self.send
            .finish()
            .map_err(|_| TransportError::ControlClosed)
    }

    /// Completes once the peer has acknowledged everything sent after [`finish`](Self::finish)
    /// (or stopped the stream, or the connection is gone). Cancel-safe.
    pub async fn stopped(&mut self) {
        let _ = self.send.stopped().await;
    }

    /// How many messages of unknown type were skipped.
    pub fn unknown_count(&self) -> u64 {
        self.unknown
    }
}
