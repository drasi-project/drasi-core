// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use shared_tests::databases::{mysql, ImageExt, MySqlVersion, MYSQL_PASSWORD};
use std::{
    num::{NonZeroU32, NonZeroU64},
    pin::Pin,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    task::{Context as TaskContext, Poll},
};
use tokio::io::{duplex, ReadBuf};

/// `require` without a CA still verifies the server certificate (the default
/// `tlsVerify` is `full`): a self-signed server certificate is refused
/// during the TLS handshake.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn require_without_a_ca_verifies_the_server_certificate() -> Result<()> {
    use rustls::pki_types::{pem::PemObject, CertificateDer, PrivateKeyDer};
    use std::io::{Read, Write};
    let certified = drasi_plugin_sdk::testing::network::self_signed(&["127.0.0.1"]);
    let key = PrivateKeyDer::from_pem_slice(certified.private_key.as_bytes())?;
    let certificate = CertificateDer::from_pem_slice(certified.certificate.as_bytes())?;
    let server_config = Arc::new(
        rustls::ServerConfig::builder_with_provider(client_tls::provider())
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(vec![certificate], key)?,
    );
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    let server = std::thread::spawn(move || -> Result<()> {
        let (mut socket, _) = listener.accept()?;
        let mut greeting = Vec::new();
        HandshakePacket::new(
            10,
            b"8.0.36".as_slice(),
            1,
            *b"12345678",
            Some(b"abcdefghijkl\0".as_slice()),
            FLAGS | CapabilityFlags::CLIENT_SSL,
            45,
            mysql_common::constants::StatusFlags::empty(),
            Some(b"caching_sha2_password".as_slice()),
        )
        .serialize(&mut greeting);
        let mut packet = u32::try_from(greeting.len())?.to_le_bytes()[..3].to_vec();
        packet.push(0);
        packet.extend(greeting);
        socket.write_all(&packet)?;
        let mut header = [0; 4];
        socket.read_exact(&mut header)?;
        let mut request =
            vec![0; u32::from_le_bytes([header[0], header[1], header[2], 0]) as usize];
        socket.read_exact(&mut request)?;
        let mut tls =
            rustls::StreamOwned::new(rustls::ServerConnection::new(server_config)?, socket);
        // The client refuses the certificate, so the handshake fails.
        let _ = tls.conn.complete_io(&mut tls.sock);
        Ok(())
    });
    let config = MySqlConnectionConfig {
        host: "127.0.0.1".into(),
        port,
        database: "test".into(),
        user: "user".into(),
        password: "password".into(),
        ssl_mode: TlsMode::Require,
        tls_verify: ServerVerification::default(),
        tls_ca_pem: None,
        tls_client_cert_pem: None,
        tls_client_key_pem: None,
        server_id: NonZeroU32::new(1).context("server ID")?,
        heartbeat_interval_ms: NonZeroU64::new(1000).context("heartbeat")?,
    };
    let error = match Connection::connect(&config, 1024 * 1024, Duration::from_secs(5)).await {
        Ok(connection) => {
            connection.close().await?;
            anyhow::bail!("require accepted an unverified server certificate");
        }
        Err(error) => error,
    };
    assert!(
        matches!(
            error.downcast_ref::<rustls::Error>(),
            Some(rustls::Error::InvalidCertificate(_))
        ),
        "{error:#}"
    );
    server.join().expect("server thread")?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn denied_session_ownership_query_never_falls_back_to_kill_by_id() -> Result<()> {
    use crate::capture::session::SessionCleanup;
    use std::collections::BTreeSet;

    let (socket, peer) = duplex(4096);
    let mut control = Some(Connection {
        packets: Packets::new(Box::new(socket) as Socket, 4096, Duration::from_secs(1)),
        version: (8, 4, 0),
        connection_id: 10,
        encrypted: false,
        session_marker: Some("control".into()),
        command_incomplete: false,
        replication: false,
    });
    let (socket, _session_peer) = duplex(4096);
    let mut sessions = vec![Connection {
        packets: Packets::new(Box::new(socket) as Socket, 4096, Duration::from_secs(1)),
        version: (8, 4, 0),
        connection_id: 12,
        encrypted: false,
        session_marker: Some("owned".into()),
        command_incomplete: false,
        replication: false,
    }];
    let mut peer = Packets::new(peer, 4096, Duration::from_secs(1));
    let server = Some("server".to_owned());
    let settings = crate::capture::tests::config(3306, crate::capture::MySqlOutput::Changes);
    let mut killed = BTreeSet::new();
    let denied = async {
        let request = peer.read().await?;
        assert_eq!(request[0], 3);
        let sql = std::str::from_utf8(&request[1..])?;
        assert!(sql.contains("session_account_connect_attrs"));
        assert!(sql.contains("p.ID=12"));
        peer.send(b"\xff\x76\x04#42000SELECT command denied")
            .await?;
        assert!(
            peer.read().await.is_err(),
            "no KILL may follow a denied proof"
        );
        Ok::<_, anyhow::Error>(())
    };
    let mut cleanup = SessionCleanup {
        config: &settings.connection,
        max_bytes: 4096,
        timeout: settings.timeout(),
        control: &mut control,
        sessions: &mut sessions,
        server: &server,
        killed: &mut killed,
    };
    let (result, denied) = tokio::join!(
        tokio::time::timeout(Duration::from_millis(50), cleanup.cleanup()),
        denied,
    );
    denied?;
    assert!(
        result.is_err(),
        "failed ownership must retain pending cleanup"
    );
    assert!(control.is_none());
    assert!(killed.is_empty());
    assert_eq!(sessions.len(), 1);
    sessions.pop().unwrap().close().await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn finite_history_reads_do_not_register_or_reuse_the_live_replication_id() -> Result<()> {
    let (stream, mut peer) = duplex(256);
    let mut connection = Connection {
        packets: Packets::new(Box::new(stream) as Socket, 256, Duration::from_secs(1)),
        version: (8, 4, 0),
        connection_id: 123,
        encrypted: false,
        session_marker: None,
        command_incomplete: false,
        replication: false,
    };
    connection
        .start_binlog_history("mysql-bin.000001", 4)
        .await?;
    let mut header = [0; 4];
    peer.read_exact(&mut header).await?;
    let size =
        usize::from(header[0]) | (usize::from(header[1]) << 8) | (usize::from(header[2]) << 16);
    assert_eq!(header[3], 0);
    let mut packet = vec![0; size];
    peer.read_exact(&mut packet).await?;
    assert_eq!(
        packet[0], 0x12,
        "first command is BINLOG_DUMP, not REGISTER_SLAVE"
    );
    assert_eq!(
        u32::from_le_bytes(packet[1..5].try_into().expect("position")),
        4
    );
    assert_eq!(
        u16::from_le_bytes(packet[5..7].try_into().expect("flags")),
        1
    );
    assert_eq!(
        u32::from_le_bytes(packet[7..11].try_into().expect("server id")),
        0
    );
    assert_eq!(&packet[11..], b"mysql-bin.000001");
    connection.close().await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn cancelled_reads_retain_each_header_and_payload_byte() -> Result<()> {
    let (stream, mut peer) = duplex(16);
    let mut packets = Packets::new(stream, 64, Duration::from_secs(1));
    let frame = [5, 0, 0, 0, 10, 20, 30, 40, 50];
    for byte in &frame[..frame.len() - 1] {
        peer.write_all(&[*byte]).await?;
        let read = packets.read();
        tokio::pin!(read);
        assert!(futures::poll!(&mut read).is_pending());
    }
    peer.write_all(&[50]).await?;
    assert_eq!(packets.read().await?.as_ref(), &[10, 20, 30, 40, 50]);
    peer.write_all(&[1, 0, 0, 1, 60]).await?;
    assert_eq!(packets.read().await?.as_ref(), &[60]);
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn malformed_or_oversized_packets_fence_without_waiting_for_the_payload() -> Result<()> {
    for frame in [[65, 0, 0, 0], [1, 0, 0, 1]] {
        let (stream, mut peer) = duplex(16);
        let mut packets = Packets::new(stream, 64, Duration::from_secs(1));
        peer.write_all(&frame).await?;
        assert!(timeout(Duration::from_millis(50), packets.read())
            .await?
            .is_err());
        assert!(packets.reset_sequence().is_err());
        assert!(packets.read().await.is_err());
    }
    let (stream, mut peer) = duplex(16);
    let mut packets = Packets::new(stream, 64, Duration::from_secs(1));
    peer.write_all(&[1, 0]).await?;
    drop(peer);
    let error = packets.read().await.expect_err("truncated header");
    assert_eq!(
        error
            .downcast_ref::<std::io::Error>()
            .context("I/O cause")?
            .kind(),
        std::io::ErrorKind::UnexpectedEof
    );
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn partial_packet_deadline_survives_cancellation_but_idle_does_not_expire() -> Result<()> {
    let (stream, mut peer) = duplex(16);
    let mut packets = Packets::new(stream, 64, Duration::from_millis(20));
    assert!(timeout(Duration::from_millis(40), packets.read())
        .await
        .is_err());
    peer.write_all(&[1]).await?;
    {
        let read = packets.read();
        tokio::pin!(read);
        assert!(futures::poll!(&mut read).is_pending());
    }
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert!(packets
        .read()
        .await
        .expect_err("partial deadline")
        .downcast_ref::<tokio::time::error::Elapsed>()
        .is_some());
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn cancelled_writes_resume_the_original_packet_without_interleaving() -> Result<()> {
    let (stream, mut peer) = duplex(2);
    let mut packets = Packets::new(stream, 64, Duration::from_secs(1));
    packets.queue(b"owned")?;
    {
        let write = packets.flush();
        tokio::pin!(write);
        assert!(futures::poll!(&mut write).is_pending());
    }
    assert!(packets.queue(b"replacement").is_err());
    assert!(packets.reset_sequence().is_err());
    let mut actual = [0; 9];
    let (write, read) = tokio::join!(packets.flush(), peer.read_exact(&mut actual));
    write?;
    read?;
    assert_eq!(&actual, b"\x05\x00\x00\x00owned");
    packets.queue(b"x")?;
    let mut actual = [0; 5];
    let (write, read) = tokio::join!(packets.flush(), peer.read_exact(&mut actual));
    write?;
    read?;
    assert_eq!(&actual, b"\x01\x00\x00\x01x");
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn full_size_chunks_require_the_correct_terminator_and_respect_total_limits() -> Result<()> {
    for length in [CHUNK - 1, CHUNK, CHUNK + 1] {
        let (left, right) = duplex(64 * 1024);
        let mut sender = Packets::new(left, length, Duration::from_secs(3));
        let mut receiver = Packets::new(right, length, Duration::from_secs(3));
        let payload = vec![0x5a; length];
        sender.queue(&payload)?;
        let (write, read) = tokio::join!(sender.flush(), receiver.read());
        write?;
        assert_eq!(read?.as_ref(), payload);
        assert_eq!(sender.sequence, receiver.sequence);
        assert_eq!(receiver.sequence, if length < CHUNK { 1 } else { 2 });
    }
    Ok(())
}

struct ShutdownFailure(Arc<AtomicBool>);

impl Drop for ShutdownFailure {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}
impl AsyncRead for ShutdownFailure {
    fn poll_read(
        self: Pin<&mut Self>,
        _: &mut TaskContext<'_>,
        _: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        Poll::Pending
    }
}
impl AsyncWrite for ShutdownFailure {
    fn poll_write(
        self: Pin<&mut Self>,
        _: &mut TaskContext<'_>,
        _: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        Poll::Pending
    }
    fn poll_flush(self: Pin<&mut Self>, _: &mut TaskContext<'_>) -> Poll<std::io::Result<()>> {
        Poll::Ready(Ok(()))
    }
    fn poll_shutdown(self: Pin<&mut Self>, _: &mut TaskContext<'_>) -> Poll<std::io::Result<()>> {
        Poll::Ready(Err(std::io::Error::new(
            std::io::ErrorKind::ConnectionReset,
            "injected shutdown failure",
        )))
    }
}

#[tokio::test(flavor = "current_thread")]
async fn shutdown_errors_keep_the_original_cause_and_release_the_owned_socket() -> Result<()> {
    let dropped = Arc::new(AtomicBool::new(false));
    let connection = Connection {
        packets: Packets::new(
            Box::new(ShutdownFailure(dropped.clone())) as Socket,
            256,
            Duration::from_secs(1),
        ),
        version: (8, 0, 36),
        connection_id: 1,
        encrypted: false,
        session_marker: None,
        command_incomplete: false,
        replication: false,
    };
    let error = connection.close().await.expect_err("shutdown failure");
    assert_eq!(
        error
            .downcast_ref::<std::io::Error>()
            .context("I/O cause")?
            .kind(),
        std::io::ErrorKind::ConnectionReset
    );
    assert!(dropped.load(Ordering::SeqCst));
    Ok(())
}

#[test]
fn malformed_lengths_authentication_and_server_errors_are_explicit() -> Result<()> {
    for bytes in [&[255][..], &[252, 1][..], &[253, 1, 2][..], &[254, 1][..]] {
        assert!(length(&mut &bytes[..]).is_err());
    }
    assert!(validate_plugin(&AuthPlugin::MysqlClearPassword, &[0; 20]).is_err());
    assert!(validate_plugin(&AuthPlugin::MysqlNativePassword, &[0; 19]).is_err());
    let error = check_error(b"\xff\x15\x04#28000Access denied").expect_err("server error");
    let error = error
        .downcast_ref::<MySqlServerError>()
        .context("typed server cause")?;
    assert_eq!(error.code, 1045);
    assert_eq!(error.sql_state.as_deref(), Some("28000"));
    assert!(validate_ok(&[0, 0, 0, 8, 0, 0, 0]).is_err());
    Ok(())
}

#[test]
fn binary_cursor_rows_reject_unsupported_types_and_invalid_temporal_encodings() -> Result<()> {
    use ColumnType::*;
    for kind in [
        MYSQL_TYPE_TIMESTAMP2,
        MYSQL_TYPE_TIME2,
        MYSQL_TYPE_DATETIME2,
    ] {
        assert!(binary_row(&[0, 4], &[Column::new(kind)]).is_err());
    }
    for kind in [MYSQL_TYPE_GEOMETRY, MYSQL_TYPE_VECTOR] {
        assert_eq!(
            binary_row(&[0, 0, 4, 1, 2, 3, 4], &[Column::new(kind)])?,
            vec![mysql_common::Value::Bytes(vec![1, 2, 3, 4])]
        );
    }
    for (kind, body) in [
        (MYSQL_TYPE_DATE, vec![1, 0]),
        (MYSQL_TYPE_DATETIME, vec![5, 0, 0, 0, 0, 0]),
        (MYSQL_TYPE_DATE, vec![4, 0xe8, 7, 13, 1]),
        (MYSQL_TYPE_TIME, vec![8, 2, 0, 0, 0, 0, 0, 0, 0]),
        (MYSQL_TYPE_TIME, vec![8, 0, 255, 255, 255, 255, 0, 0, 0]),
    ] {
        let mut packet = vec![0, 0];
        packet.extend(body);
        assert!(binary_row(&packet, &[Column::new(kind)]).is_err());
    }
    assert_eq!(
        binary_row(&[0, 0, 0], &[Column::new(MYSQL_TYPE_DATE)])?,
        vec![mysql_common::Value::Date(0, 0, 0, 0, 0, 0, 0)]
    );
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn binary_cursor_fetch_rejects_incomplete_extra_rows_and_invalid_status() -> Result<()> {
    let row = vec![0, 0, 7, 0, 0, 0];
    let end = vec![0xfe, 0, 0, 128, 0];
    for (frames, expected) in [
        (
            vec![row.clone(), end.clone()],
            Some(vec![mysql_common::Value::Int(7)]),
        ),
        (
            vec![vec![0, 4], end.clone()],
            Some(vec![mysql_common::Value::NULL]),
        ),
        (vec![vec![0]], None),
        (vec![vec![0, 0, 7]], None),
        (vec![vec![0, 0, 7, 0, 0, 0, 99]], None),
        (vec![vec![1, 0, 7, 0, 0, 0]], None),
        (vec![row.clone(), row.clone(), end], None),
        (vec![vec![0xfe, 0, 0, 64, 0]], None),
        (vec![row.clone(), vec![0xfe, 0]], None),
        (vec![row, vec![0xfe, 0, 0, 0, 0]], None),
    ] {
        let (stream, peer) = duplex(2048);
        let mut connection = Connection {
            packets: Packets::new(Box::new(stream) as Socket, 1024, Duration::from_secs(1)),
            version: (8, 0, 36),
            connection_id: 1,
            encrypted: false,
            session_marker: None,
            command_incomplete: false,
            replication: false,
        };
        let mut peer = Packets::new(peer, 1024, Duration::from_secs(1));
        let mut cursor = Cursor {
            id: 17,
            columns: vec![Column::new(ColumnType::MYSQL_TYPE_LONG)],
            finished: false,
        };
        let responses = async {
            assert_eq!(
                peer.read().await?.as_ref(),
                &[0x1c, 17, 0, 0, 0, 1, 0, 0, 0]
            );
            for frame in frames {
                peer.send(&frame).await?;
            }
            Result::<()>::Ok(())
        };
        let (result, responses) = tokio::join!(connection.fetch(&mut cursor), responses);
        responses?;
        match expected {
            Some(value) => {
                assert_eq!(result?, Some(value));
                assert!(!connection.command_incomplete);
                assert!(connection.fetch(&mut cursor).await?.is_none());
            }
            None => {
                assert!(result.is_err());
                assert!(connection.execute("SELECT 1").await.is_err());
            }
        }
        connection.close().await?;
    }
    Ok(())
}

#[test]
fn greeting_rejects_every_invalid_raw_nonce_length_before_dependency_parsing() -> Result<()> {
    let mut packet = Vec::new();
    HandshakePacket::new(
        10,
        b"8.0.36".as_slice(),
        1,
        *b"12345678",
        Some(b"abcdefghijkl\0".as_slice()),
        FLAGS,
        45,
        mysql_common::constants::StatusFlags::empty(),
        Some(b"caching_sha2_password".as_slice()),
    )
    .serialize(&mut packet);
    let nonce_index = 7 + 21;
    packet[nonce_index] = 21;
    assert_eq!(greeting(&packet)?.nonce(), b"12345678abcdefghijkl");
    for length in 0..=255 {
        if length != 21 {
            packet[nonce_index] = length;
            assert!(greeting(&packet).is_err(), "nonce length {length}");
        }
    }
    packet[nonce_index] = 21;
    for end in 0..packet.len() - 1 {
        assert!(
            greeting(&packet[..end]).is_err(),
            "truncated greeting {end}"
        );
    }
    packet[7 + 44] = 1;
    assert!(greeting(&packet).is_err());
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires Docker"]
async fn owned_mysql_connections_authenticate_query_and_close_without_driver_tasks() -> Result<()> {
    use drasi_plugin_sdk::testing::network::{TestCa, Usage};
    let ca = TestCa::valid_for_days("Drasi MySQL fixture CA", 0, 7);
    let server = ca.issue_valid_for_days(&["localhost"], Usage::Server, 0, 7);
    let files = [
        ("/tmp/plugin-ca.pem", ca.certificate_pem()),
        ("/tmp/plugin-server.pem", server.certificate),
        ("/tmp/plugin-key.pem", server.private_key),
    ];
    let container = mysql(MySqlVersion::V8_4)
        .with(move |request| {
            files.into_iter().fold(request, |request, (path, pem)| {
                request.with_copy_to(path, pem.into_bytes())
            })
        })
        .with_args([
            "--log-bin=mysql-bin",
            "--binlog-format=ROW",
            "--binlog-row-image=FULL",
            "--binlog-row-metadata=FULL",
            "--server-id=1",
            "--ssl-ca=/tmp/plugin-ca.pem",
            "--ssl-cert=/tmp/plugin-server.pem",
            "--ssl-key=/tmp/plugin-key.pem",
        ])
        .start("components/mysql-common/src/replication/connection/tests.rs")
        .await?;
    let config = MySqlConnectionConfig {
        host: "127.0.0.1".into(),
        port: container.port(),
        database: "test".into(),
        user: "root".into(),
        password: MYSQL_PASSWORD.into(),
        ssl_mode: TlsMode::Disable,
        tls_verify: ServerVerification::Full,
        tls_ca_pem: None,
        tls_client_cert_pem: None,
        tls_client_key_pem: None,
        server_id: NonZeroU32::new(456).context("server ID")?,
        heartbeat_interval_ms: NonZeroU64::new(1000).context("heartbeat")?,
    };
    let mut admin = Connection::connect(&config, 1024 * 1024, Duration::from_secs(5)).await?;
    admin
        .execute("CREATE USER 'owned'@'%' IDENTIFIED WITH caching_sha2_password BY 'owned'")
        .await?;
    admin
        .execute("GRANT SELECT, REPLICATION SLAVE, REPLICATION CLIENT ON *.* TO 'owned'@'%'")
        .await?;
    for ssl_mode in [TlsMode::Disable, TlsMode::Require, TlsMode::Prefer] {
        admin
            .execute("ALTER USER 'owned'@'%' IDENTIFIED WITH caching_sha2_password BY 'owned'")
            .await?;
        let mut settings = config.clone();
        settings.user = "owned".into();
        settings.password = "owned".into();
        settings.ssl_mode = ssl_mode;
        settings.tls_verify = ServerVerification::Skip;
        let mut connection =
            Connection::connect(&settings, 1024 * 1024, Duration::from_secs(5)).await?;
        assert_eq!(connection.encrypted, ssl_mode != TlsMode::Disable);
        let rows = connection.query("SELECT 'hello', NULL, 123").await?;
        assert_eq!(
            rows.values,
            vec![vec![Some(b"hello".to_vec()), None, Some(b"123".to_vec())]]
        );
        let id = connection.connection_id;
        connection.close().await?;
        timeout(Duration::from_secs(3), async {
            loop {
                let rows = admin
                    .query(&format!(
                        "SELECT ID FROM information_schema.PROCESSLIST WHERE ID={id}"
                    ))
                    .await?;
                if rows.values.is_empty() {
                    return Result::<()>::Ok(());
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await??;
    }
    let mut verified = config.clone();
    verified.ssl_mode = TlsMode::Require;
    verified.tls_verify = ServerVerification::Chain;
    assert!(
        Connection::connect(&verified, 1024 * 1024, Duration::from_secs(5))
            .await
            .is_err()
    );
    verified.tls_ca_pem = Some(format!("{}\0", ca.certificate_pem()));
    let connection = Connection::connect(&verified, 1024 * 1024, Duration::from_secs(5)).await?;
    assert!(connection.encrypted);
    connection.close().await?;
    let wrong_ca = TestCa::valid_for_days("Drasi MySQL wrong CA", 0, 7);
    for mode in [TlsMode::Prefer, TlsMode::Require] {
        let mut configured = verified.clone();
        configured.ssl_mode = mode;
        configured.tls_ca_pem = Some(wrong_ca.certificate_pem());
        let error =
            match Connection::connect(&configured, 1024 * 1024, Duration::from_secs(5)).await {
                Ok(connection) => {
                    connection.close().await?;
                    anyhow::bail!("{mode:?} ignored the configured CA");
                }
                Err(error) => error,
            };
        assert!(
            error.downcast_ref::<rustls::Error>().is_some(),
            "wrong CA must fail TLS verification, not authentication: {error:#}"
        );
        configured.tls_ca_pem = verified.tls_ca_pem.clone();
        let connection =
            Connection::connect(&configured, 1024 * 1024, Duration::from_secs(5)).await?;
        assert!(connection.encrypted);
        connection.close().await?;
    }
    verified.tls_verify = ServerVerification::Full;
    assert!(
        Connection::connect(&verified, 1024 * 1024, Duration::from_secs(5))
            .await
            .is_err(),
        "localhost certificate must not validate for 127.0.0.1"
    );
    verified.host = "localhost".into();
    let connection = Connection::connect(&verified, 1024 * 1024, Duration::from_secs(5)).await?;
    assert!(connection.encrypted);
    connection.close().await?;
    let mut refused = config.clone();
    refused.password = "incorrect".into();
    let error = match Connection::connect(&refused, 1024 * 1024, Duration::from_secs(5)).await {
        Ok(connection) => {
            connection.close().await?;
            anyhow::bail!("invalid credentials accepted");
        }
        Err(error) => error,
    };
    assert_eq!(
        error
            .downcast_ref::<MySqlServerError>()
            .context("authentication refusal cause")?
            .code,
        1045
    );
    admin.close().await?;
    Ok(())
}

/// A replication connection whose peer is `peer`.
fn replicating(stream: tokio::io::DuplexStream) -> Connection {
    Connection {
        packets: Packets::new(Box::new(stream) as Socket, 256, Duration::from_secs(1)),
        version: (8, 4, 0),
        connection_id: 123,
        encrypted: false,
        session_marker: None,
        command_incomplete: false,
        replication: true,
    }
}

/// A server that shuts down ends a blocking binlog dump with an EOF packet:
/// the stream ended, which a reconnection cures. A malformed packet does not.
#[tokio::test(flavor = "current_thread")]
async fn an_ended_binlog_stream_is_transient_and_a_malformed_packet_is_not() -> Result<()> {
    let (stream, mut peer) = duplex(256);
    let mut connection = replicating(stream);
    peer.write_all(&[5, 0, 0, 0, 0xfe, 0, 0, 0x02, 0]).await?;
    let ended = connection.event().await.expect_err("the stream ended");
    assert!(ended.is::<super::super::errors::StreamEnded>(), "{ended:#}");
    assert!(super::super::errors::is_transient(&ended), "{ended:#}");

    let (stream, mut peer) = duplex(256);
    let mut connection = replicating(stream);
    peer.write_all(&[1, 0, 0, 0, 0x05]).await?;
    let malformed = connection.event().await.expect_err("an invalid packet");
    assert!(
        !super::super::errors::is_transient(&malformed),
        "{malformed:#}"
    );
    Ok(())
}
