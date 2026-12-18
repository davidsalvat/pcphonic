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
    pub async fn send(&mut self, msg: &ControlMsg) -> Result<(), TransportError> {
        let mut frame = Vec::with_capacity(64);
        encode_frame(msg, &mut frame)?;
        self.send.write_all(&frame).await?;
        Ok(())
    }

    /// The next known message; `None` once the peer finished the stream cleanly between frames.
    /// A stream that ends mid-frame is [`TransportError::ControlTruncated`]; a malformed frame
    /// is [`TransportError::Control`] (the session should close with a protocol error).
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
        self.buf.resize(start + room, 0);
        let read = self.recv.read(&mut self.buf[start..]).await;
        match read {
            Ok(Some(n)) => {
                self.buf.truncate(start + n);
                Ok(true)
            }
            Ok(None) => {
                self.buf.truncate(start);
                Ok(false)
            }
            Err(e) => {
                self.buf.truncate(start);
                Err(e.into())
            }
        }
    }

    /// Finishes our sending half (the peer's `recv` then returns `None`).
    pub fn finish(&mut self) -> Result<(), TransportError> {
        self.send
            .finish()
            .map_err(|_| TransportError::ControlClosed)
    }

    /// How many messages of unknown type were skipped.
    pub fn unknown_count(&self) -> u64 {
        self.unknown
    }
}
