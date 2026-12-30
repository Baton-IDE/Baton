use std::io::{self, Read as _, Write as _};
use std::sync::Arc;

use rustls::crypto::ring;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName};
use rustls::{ClientConfig, ProtocolVersion, RootCertStore, ServerConfig, ServerConnection};
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream, duplex};
use tokio_rustls::TlsConnector;

use super::*;

const CA: &str = include_str!("../fixtures/throwaway-test-ca.pem");
const OTHER_CA: &str = include_str!("../fixtures/throwaway-test-other-ca.pem");
const CERT: &str = include_str!("../fixtures/throwaway-test-server.pem");
const KEY: &str = include_str!("../fixtures/throwaway-test-server.key");

fn client_config() -> Arc<ClientConfig> {
    let mut roots = RootCertStore::empty();
    for cert in CertificateDer::pem_slice_iter(CA.as_bytes()) {
        roots.add(cert.unwrap()).unwrap();
    }
    let config = ClientConfig::builder_with_provider(Arc::new(ring::default_provider()))
        .with_protocol_versions(&[&rustls::version::TLS12])
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    Arc::new(config)
}

fn server_config(extra_certs: usize) -> Arc<ServerConfig> {
    let mut certs: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(CERT.as_bytes()).map(Result::unwrap).collect();
    let filler = CertificateDer::from_pem_slice(OTHER_CA.as_bytes()).unwrap();
    for _ in 0..extra_certs {
        certs.push(filler.clone());
    }
    let key = PrivateKeyDer::from_pem_slice(KEY.as_bytes()).unwrap();
    let config = ServerConfig::builder_with_provider(Arc::new(ring::default_provider()))
        .with_protocol_versions(&[&rustls::version::TLS12])
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .unwrap();
    Arc::new(config)
}

/// Independent server-side TDS framing for tests: reads one full PRELOGIN (0x12) message, verifying every header.
async fn read_tds_message(io: &mut DuplexStream) -> io::Result<Vec<u8>> {
    let mut payload = Vec::new();
    let mut expected_id: u8 = 1;
    loop {
        let mut header = [0u8; 8];
        io.read_exact(&mut header).await?;
        assert_eq!(header[0], 0x12, "client packet type must be PRELOGIN");
        assert!(header[1] == 0x00 || header[1] == 0x01, "unexpected status: {}", header[1]);
        let len = u16::from_be_bytes([header[2], header[3]]) as usize;
        assert!((8..=4096).contains(&len), "client packet length out of range: {len}");
        assert_eq!([header[4], header[5]], [0, 0], "SPID must be 0");
        assert_eq!(header[6], expected_id, "packet id mismatch");
        assert_eq!(header[7], 0, "window must be 0");
        expected_id = expected_id.wrapping_add(1);

        let body_len = len - 8;
        let start = payload.len();
        payload.resize(start + body_len, 0);
        io.read_exact(&mut payload[start..]).await?;
        if header[1] == 0x01 {
            return Ok(payload);
        }
    }
}

/// Independent server-side TDS writer: splits `data` into packets of at most `max_packet` bytes.
async fn write_tds_message(io: &mut DuplexStream, packet_type: u8, max_packet: usize, data: &[u8]) -> io::Result<()> {
    let max_payload = max_packet - 8;
    let chunks: Vec<&[u8]> = data.chunks(max_payload).collect();
    let last = chunks.len().saturating_sub(1);
    let mut packet_id: u8 = 1;
    for (idx, chunk) in chunks.into_iter().enumerate() {
        let total = (8 + chunk.len()) as u16;
        let status = if idx == last { 0x01 } else { 0x00 };
        let mut header = [0u8; 8];
        header[0] = packet_type;
        header[1] = status;
        header[2..4].copy_from_slice(&total.to_be_bytes());
        header[6] = packet_id;
        packet_id = packet_id.wrapping_add(1);
        io.write_all(&header).await?;
        io.write_all(chunk).await?;
    }
    io.flush().await
}

/// Drives a real rustls `ServerConnection` over TDS-wrapped handshake, then exchanges plain TLS data.
async fn run_tds_server(
    mut io: DuplexStream,
    config: Arc<ServerConfig>,
    reply_type: u8,
    max_server_packet: usize,
    send_after: Vec<u8>,
    expect_after: Vec<u8>,
) -> io::Result<()> {
    let mut conn = ServerConnection::new(config).unwrap();
    while conn.is_handshaking() {
        let msg = read_tds_message(&mut io).await?;
        let mut slice = msg.as_slice();
        while !slice.is_empty() {
            conn.read_tls(&mut slice)?;
            conn.process_new_packets().map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        }
        let mut reply = Vec::new();
        while conn.wants_write() {
            conn.write_tls(&mut reply)?;
        }
        if !reply.is_empty() {
            write_tds_message(&mut io, reply_type, max_server_packet, &reply).await?;
        }
    }

    // Handshake is over: write plain TLS data immediately (before reading client's data) to verify no over-read.
    conn.writer().write_all(&send_after)?;
    let mut wire_out = Vec::new();
    while conn.wants_write() {
        conn.write_tls(&mut wire_out)?;
    }

    // Read client's data and write our data concurrently so tiny pipes (1 byte) never deadlock.
    let (mut rd, mut wr) = tokio::io::split(io);
    let writer = tokio::spawn(async move {
        wr.write_all(&wire_out).await?;
        wr.flush().await?;
        Ok::<_, io::Error>(wr)
    });

    let mut got = Vec::new();
    let mut raw = [0u8; 256];
    let mut plain = [0u8; 256];
    while got.len() < expect_after.len() {
        let n = rd.read(&mut raw).await?;
        if n == 0 {
            break;
        }
        let mut slice = &raw[..n];
        while !slice.is_empty() {
            conn.read_tls(&mut slice)?;
            conn.process_new_packets().map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            loop {
                match conn.reader().read(&mut plain) {
                    Ok(0) => break,
                    Ok(k) => got.extend_from_slice(&plain[..k]),
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                    Err(e) => return Err(e),
                }
            }
        }
    }
    assert_eq!(got, expect_after);

    let mut wr = writer.await.unwrap()?;
    conn.send_close_notify();
    let mut close_out = Vec::new();
    while conn.wants_write() {
        conn.write_tls(&mut close_out)?;
    }
    wr.write_all(&close_out).await?;
    wr.shutdown().await?;
    Ok(())
}

async fn run_roundtrip(pipe_size: usize, reply_type: u8, max_server_packet: usize, extra_certs: usize) {
    let (client_io, server_io) = duplex(pipe_size);
    let server_msg = b"hello from sql server after tls-in-tds!".to_vec();
    let client_msg = b"LOGIN7 payload right after handshake!".to_vec();

    let srv = tokio::spawn(run_tds_server(
        server_io,
        server_config(extra_certs),
        reply_type,
        max_server_packet,
        server_msg.clone(),
        client_msg.clone(),
    ));

    let name = ServerName::try_from("localhost").unwrap();
    let mut tls = TlsConnector::from(client_config()).connect(name, TdsStream::new(client_io)).await.unwrap();
    assert_eq!(tls.get_ref().1.protocol_version(), Some(ProtocolVersion::TLSv1_2));
    tls.get_mut().0.finish_handshake();

    // Write and read concurrently so 1-byte pipes cannot deadlock.
    let (mut rd, mut wr) = tokio::io::split(tls);
    let send = client_msg.clone();
    let write_task = tokio::spawn(async move {
        wr.write_all(&send).await.unwrap();
        wr.flush().await.unwrap();
    });

    let mut received = Vec::new();
    rd.read_to_end(&mut received).await.unwrap();
    write_task.await.unwrap();
    srv.await.unwrap().unwrap();
    assert_eq!(received, server_msg);
}

#[tokio::test]
async fn handshake_and_data_across_pipe_sizes() {
    for (pipe_size, reply_type, max_server_packet) in [
        (1, 0x12, 4096),
        (2, 0x04, 4096),
        (3, 0x12, 19),
        (5, 0x04, 23),
        (7, 0x12, 4096),
        (64, 0x04, 64),
        (16384, 0x12, 4096),
    ] {
        run_roundtrip(pipe_size, reply_type, max_server_packet, 0).await;
    }
}

#[tokio::test]
async fn large_server_certificate_chain_spans_multiple_tds_packets() {
    // Each extra DER cert is ~440 bytes; 12 extras push the server Certificate message well past 4096 bytes.
    for pipe_size in [5, 8192] {
        run_roundtrip(pipe_size, 0x12, 4096, 12).await;
    }
}

#[tokio::test]
async fn large_client_flight_splits_into_4096_byte_packets_with_wrapping_ids() {
    // 260 full packets + 1 partial packet: tests packet id wrapping past 255 -> 0 -> 1.
    let total_payload = MAX_WRITE_PAYLOAD * 260 + 100;
    let data: Vec<u8> = (0..total_payload).map(|i| (i % 251) as u8).collect();
    let (client_io, mut server_io) = duplex(7);
    let mut tds = TdsStream::new(client_io);

    let send = data.clone();
    let writer = tokio::spawn(async move {
        for chunk in send.chunks(137) {
            tds.write_all(chunk).await.unwrap();
        }
        tds.flush().await.unwrap();
    });

    let got = read_tds_message(&mut server_io).await.unwrap();
    writer.await.unwrap();
    assert_eq!(got, data);
}

#[tokio::test]
async fn unread_payload_delivered_before_passthrough() {
    let (client_io, mut server_io) = duplex(64);
    let mut tds = TdsStream::new(client_io);

    let payload = b"helloWORLD";
    let mut packet = vec![0x12, 0x01, 0x00, (8 + payload.len()) as u8, 0, 0, 1, 0];
    packet.extend_from_slice(payload);
    // Plain passthrough bytes sit right after the TDS packet in the stream.
    packet.extend_from_slice(b"PLAIN");
    server_io.write_all(&packet).await.unwrap();
    server_io.shutdown().await.unwrap();

    let mut first = [0u8; 5];
    tds.read_exact(&mut first).await.unwrap();
    assert_eq!(&first, b"hello");

    tds.finish_handshake();
    let mut rest = Vec::new();
    tds.read_to_end(&mut rest).await.unwrap();
    assert_eq!(rest, b"WORLDPLAIN");
}

#[tokio::test]
async fn broken_headers_return_invalid_data() {
    let bad_headers: [[u8; 8]; 7] = [
        [0x01, 0x01, 0x00, 0x09, 0, 0, 1, 0], // wrong type 0x01
        [0x17, 0x01, 0x00, 0x09, 0, 0, 1, 0], // TLS record byte 0x17 instead of TDS
        [0x00, 0x01, 0x00, 0x09, 0, 0, 1, 0], // type 0x00
        [0x12, 0x01, 0x00, 0x00, 0, 0, 1, 0], // length 0 (< 8)
        [0x12, 0x01, 0x00, 0x07, 0, 0, 1, 0], // length 7 (< 8)
        [0x12, 0x01, 0x80, 0x00, 0, 0, 1, 0], // length 32768 (> 32767)
        [0x04, 0x01, 0xFF, 0xFF, 0, 0, 1, 0], // length 65535 (> 32767)
    ];
    for header in bad_headers {
        let (client_io, mut server_io) = duplex(16);
        let mut tds = TdsStream::new(client_io);
        server_io.write_all(&header).await.unwrap();
        let err = tds.read(&mut [0u8; 16]).await.unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData, "header {header:?}: {err}");
    }
}

#[tokio::test]
async fn server_closing_midway_fails() {
    // 1. Truncated header (only 3 bytes before EOF).
    {
        let (client_io, mut server_io) = duplex(16);
        let mut tds = TdsStream::new(client_io);
        server_io.write_all(&[0x12, 0x01, 0x00]).await.unwrap();
        drop(server_io);
        let err = tds.read(&mut [0u8; 16]).await.unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
    }
    // 2. Truncated payload (header says 20 bytes total -> 12 bytes payload, only 5 sent).
    {
        let (client_io, mut server_io) = duplex(32);
        let mut tds = TdsStream::new(client_io);
        server_io.write_all(&[0x12, 0x01, 0x00, 20, 0, 0, 1, 0, 1, 2, 3, 4, 5]).await.unwrap();
        drop(server_io);
        let mut buf = [0u8; 16];
        let n = tds.read(&mut buf).await.unwrap();
        assert_eq!(&buf[..n], &[1, 2, 3, 4, 5]);
        let err = tds.read(&mut buf).await.unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
    }
    // 3. Real rustls handshake where server drops after reading ClientHello.
    {
        let (client_io, mut server_io) = duplex(64);
        let srv = tokio::spawn(async move {
            let _ = read_tds_message(&mut server_io).await;
            drop(server_io);
        });
        let name = ServerName::try_from("localhost").unwrap();
        let res = TlsConnector::from(client_config()).connect(name, TdsStream::new(client_io)).await;
        assert!(res.is_err());
        srv.await.unwrap();
    }
}
