//! Wraps a TLS handshake in TDS packets (`PRELOGIN`, 0x12) as SQL Server (TDS 7.x) expects after the initial PRELOGIN
//! exchange, then switches to plain passthrough once the handshake completes.

use std::io;
use std::pin::Pin;
use std::task::{Context, Poll, ready};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

const TDS_HEADER_LEN: usize = 8;
const TDS_TYPE_TABULAR: u8 = 0x04;
const TDS_TYPE_PRELOGIN: u8 = 0x12;
const TDS_STATUS_NORMAL: u8 = 0x00;
const TDS_STATUS_EOM: u8 = 0x01;
const MAX_WRITE_PACKET: usize = 4096;
const MAX_WRITE_PAYLOAD: usize = MAX_WRITE_PACKET - TDS_HEADER_LEN;
const MAX_READ_PACKET: usize = 32767;
const MAX_EMPTY_PACKETS: usize = 64;

enum ReadState {
    /// Reading the 8-byte TDS packet header.
    Header { buf: [u8; TDS_HEADER_LEN], filled: usize, empty_count: usize },
    /// Reading the remaining payload bytes of the current TDS packet.
    Payload { remaining: usize, eom: bool },
}

/// An `AsyncRead + AsyncWrite` adapter that frames TLS handshake flights in TDS packets and switches to passthrough
/// via [`TdsStream::finish_handshake`] once the handshake finishes.
pub(crate) struct TdsStream<S> {
    inner: S,
    wrapping: bool,
    /// Unframed TLS bytes collected during the handshake until flushed or read.
    write_buf: Vec<u8>,
    /// Framed TDS bytes currently being written to `inner`.
    wire_write: Vec<u8>,
    wire_write_pos: usize,
    needs_inner_flush: bool,
    /// After delivering the end of a TDS message (`EOM`), yield `Pending` once before reading the next header so
    /// `tokio-rustls` can notice `is_handshaking() == false` and stop without reading into post-handshake plain TLS.
    yield_after_eom: bool,
    read_state: ReadState,
}

impl<S> TdsStream<S> {
    pub fn new(inner: S) -> Self {
        Self {
            inner,
            wrapping: true,
            write_buf: Vec::new(),
            wire_write: Vec::new(),
            wire_write_pos: 0,
            needs_inner_flush: false,
            yield_after_eom: false,
            read_state: ReadState::Header { buf: [0; TDS_HEADER_LEN], filled: 0, empty_count: 0 },
        }
    }

    /// Switches to passthrough mode after the TLS handshake completes. Any remaining payload of the current TDS packet
    /// is still delivered first, and nothing past it has been buffered.
    pub fn finish_handshake(&mut self) {
        if self.wrapping {
            if !self.write_buf.is_empty() {
                frame_tds_message(&self.write_buf, &mut self.wire_write);
                self.write_buf.clear();
                self.needs_inner_flush = true;
            }
            self.wrapping = false;
            self.yield_after_eom = false;
        }
    }
}

impl<S: AsyncWrite + Unpin> TdsStream<S> {
    fn poll_drain_wire(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        while self.wire_write_pos < self.wire_write.len() {
            let written = ready!(Pin::new(&mut self.inner).poll_write(cx, &self.wire_write[self.wire_write_pos..]))?;
            if written == 0 {
                return Poll::Ready(Err(io::Error::new(io::ErrorKind::WriteZero, "failed to write TDS packet")));
            }
            self.wire_write_pos += written;
        }
        if !self.wire_write.is_empty() {
            self.wire_write.clear();
            self.wire_write_pos = 0;
        }
        Poll::Ready(Ok(()))
    }

    fn poll_flush_handshake(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        ready!(self.poll_drain_wire(cx))?;
        if !self.write_buf.is_empty() {
            frame_tds_message(&self.write_buf, &mut self.wire_write);
            self.write_buf.clear();
            self.wire_write_pos = 0;
            self.needs_inner_flush = true;
            ready!(self.poll_drain_wire(cx))?;
        }
        if self.needs_inner_flush {
            ready!(Pin::new(&mut self.inner).poll_flush(cx))?;
            self.needs_inner_flush = false;
        }
        Poll::Ready(Ok(()))
    }
}

/// Appends `data` as one TDS `PRELOGIN` (0x12) message split into packets of at most 4096 bytes each.
fn frame_tds_message(data: &[u8], out: &mut Vec<u8>) {
    let chunks: Vec<&[u8]> = data.chunks(MAX_WRITE_PAYLOAD).collect();
    let last = chunks.len().saturating_sub(1);
    let mut packet_id: u8 = 1;
    for (idx, chunk) in chunks.into_iter().enumerate() {
        let total_len = (TDS_HEADER_LEN + chunk.len()) as u16;
        let status = if idx == last { TDS_STATUS_EOM } else { TDS_STATUS_NORMAL };
        out.push(TDS_TYPE_PRELOGIN);
        out.push(status);
        out.extend_from_slice(&total_len.to_be_bytes());
        out.extend_from_slice(&0u16.to_be_bytes()); // SPID = 0
        out.push(packet_id);
        out.push(0); // window = 0
        out.extend_from_slice(chunk);
        packet_id = packet_id.wrapping_add(1);
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> AsyncRead for TdsStream<S> {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if this.wrapping {
            ready!(this.poll_flush_handshake(cx))?;
        }
        if buf.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        loop {
            match &mut this.read_state {
                ReadState::Payload { remaining, eom } if *remaining > 0 => {
                    let take = buf.remaining().min(*remaining);
                    let dst = buf.initialize_unfilled_to(take);
                    let mut sub = ReadBuf::new(dst);
                    ready!(Pin::new(&mut this.inner).poll_read(cx, &mut sub))?;
                    let read = sub.filled().len();
                    if read == 0 {
                        return Poll::Ready(Err(io::Error::new(
                            io::ErrorKind::UnexpectedEof,
                            "TDS packet truncated before end of payload",
                        )));
                    }
                    buf.advance(read);
                    *remaining -= read;
                    if *remaining == 0 {
                        let finished_msg = *eom;
                        this.read_state = ReadState::Header { buf: [0; TDS_HEADER_LEN], filled: 0, empty_count: 0 };
                        if this.wrapping && finished_msg {
                            this.yield_after_eom = true;
                        }
                    }
                    return Poll::Ready(Ok(()));
                }
                ReadState::Payload { .. } => {
                    this.read_state = ReadState::Header { buf: [0; TDS_HEADER_LEN], filled: 0, empty_count: 0 };
                }
                ReadState::Header { buf: header, filled, empty_count } => {
                    if !this.wrapping {
                        return Pin::new(&mut this.inner).poll_read(cx, buf);
                    }
                    if this.yield_after_eom {
                        this.yield_after_eom = false;
                        cx.waker().wake_by_ref();
                        return Poll::Pending;
                    }
                    while *filled < TDS_HEADER_LEN {
                        let mut sub = ReadBuf::new(&mut header[*filled..]);
                        ready!(Pin::new(&mut this.inner).poll_read(cx, &mut sub))?;
                        let read = sub.filled().len();
                        if read == 0 {
                            if *filled == 0 {
                                return Poll::Ready(Ok(()));
                            }
                            return Poll::Ready(Err(io::Error::new(
                                io::ErrorKind::UnexpectedEof,
                                "TDS packet header truncated",
                            )));
                        }
                        *filled += read;
                    }
                    let packet_type = header[0];
                    let eom = (header[1] & TDS_STATUS_EOM) != 0;
                    let length = u16::from_be_bytes([header[2], header[3]]) as usize;
                    if !matches!(packet_type, TDS_TYPE_PRELOGIN | TDS_TYPE_TABULAR)
                        || !(TDS_HEADER_LEN..=MAX_READ_PACKET).contains(&length)
                    {
                        return Poll::Ready(Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "invalid TDS packet header",
                        )));
                    }
                    let payload = length - TDS_HEADER_LEN;
                    if payload == 0 {
                        *filled = 0;
                        *empty_count += 1;
                        if *empty_count > MAX_EMPTY_PACKETS {
                            return Poll::Ready(Err(io::Error::new(
                                io::ErrorKind::InvalidData,
                                "too many empty TDS packets",
                            )));
                        }
                        continue;
                    }
                    this.read_state = ReadState::Payload { remaining: payload, eom };
                }
            }
        }
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for TdsStream<S> {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        ready!(this.poll_drain_wire(cx))?;
        if this.wrapping {
            this.yield_after_eom = false;
            this.write_buf.extend_from_slice(buf);
            return Poll::Ready(Ok(buf.len()));
        }
        Pin::new(&mut this.inner).poll_write(cx, buf)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if this.wrapping {
            ready!(this.poll_flush_handshake(cx))?;
            return Pin::new(&mut this.inner).poll_flush(cx);
        }
        ready!(this.poll_drain_wire(cx))?;
        Pin::new(&mut this.inner).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if this.wrapping {
            ready!(this.poll_flush_handshake(cx))?;
        } else {
            ready!(this.poll_drain_wire(cx))?;
        }
        Pin::new(&mut this.inner).poll_shutdown(cx)
    }
}

#[cfg(test)]
#[path = "ext_tds_tests.rs"]
mod tests;
