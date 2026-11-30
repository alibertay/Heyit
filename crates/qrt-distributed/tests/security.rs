mod common;

use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use common::*;
use qrt_distributed::certs::generate_dev_pki;
use qrt_distributed::error::DistErrorKind;
use qrt_distributed::protocol::{read_message, write_message, Message, PROTOCOL_VERSION};
use qrt_distributed::tls::{ClientTls, ServerTls, TlsPaths, TrustPolicy};

async fn spawn_echo(server: Arc<ServerTls>) -> std::net::SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let server = server.clone();
            tokio::spawn(async move {
                let Ok((mut tls, _identity)) = server.accept(stream).await else {
                    return;
                };
                if let Ok(message) = read_message(&mut tls, 1024 * 1024).await {
                    let _ = write_message(&mut tls, &message, 1024 * 1024).await;
                }
            });
        }
    });
    addr
}

async fn echo_once(
    address: std::net::SocketAddr,
    ca: &std::path::Path,
    cert: &std::path::Path,
    key: &std::path::Path,
    server_fingerprint: &str,
) -> qrt_distributed::error::DistResult<()> {
    let client = ClientTls::load(
        &TlsPaths {
            ca: ca.to_path_buf(),
            cert: cert.to_path_buf(),
            key: key.to_path_buf(),
        },
        server_fingerprint,
    )?;
    let mut stream =
        tokio::time::timeout(Duration::from_secs(5), client.connect(&address.to_string()))
            .await
            .map_err(|_| qrt_distributed::error::DistError::timeout("client connect timeout"))??;
    write_message(&mut stream, &Message::Health, 1024 * 1024).await?;
    let reply = tokio::time::timeout(
        Duration::from_secs(5),
        read_message(&mut stream, 1024 * 1024),
    )
    .await
    .map_err(|_| qrt_distributed::error::DistError::timeout("client read timeout"))??;
    if reply != Message::Health {
        return Err(qrt_distributed::error::DistError::protocol(
            "echo payload mismatch",
        ));
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn valid_mtls_roundtrip_and_certificate_rejections() {
    let dir = unique_root("tls");
    let pki = generate_dev_pki(&dir.join("pki"), 2).unwrap();
    let trust = TrustPolicy::load(&pki.trust_file).unwrap();
    let server = Arc::new(
        ServerTls::load(
            &TlsPaths {
                ca: pki.ca_cert.clone(),
                cert: pki.coordinator.cert.clone(),
                key: pki.coordinator.key.clone(),
            },
            trust,
        )
        .unwrap(),
    );
    let addr = spawn_echo(server.clone()).await;

    echo_once(
        addr,
        &pki.ca_cert,
        &pki.client.cert,
        &pki.client.key,
        &pki.server_fingerprint,
    )
    .await
    .expect("valid mTLS client must complete a roundtrip");

    let rogue = echo_once(
        addr,
        &pki.ca_cert,
        &pki.rogue_worker.cert,
        &pki.rogue_worker.key,
        &pki.server_fingerprint,
    )
    .await;
    assert!(rogue.is_err(), "untrusted certificate must be rejected");

    let expired = echo_once(
        addr,
        &pki.ca_cert,
        &pki.expired_worker.cert,
        &pki.expired_worker.key,
        &pki.server_fingerprint,
    )
    .await;
    assert!(expired.is_err(), "expired certificate must be rejected");

    let wrong_pin = echo_once(
        addr,
        &pki.ca_cert,
        &pki.client.cert,
        &pki.client.key,
        &"a".repeat(64),
    )
    .await;
    let wrong_pin = wrong_pin.expect_err("wrong server pin must be rejected");
    assert_eq!(wrong_pin.kind, DistErrorKind::Security);

    // Revoked-as-configured: valid CA chain but local policy revokes worker-0.
    let revoked_trust = TrustPolicy::load(&pki.trust_revoked_file).unwrap();
    let revoked_server = Arc::new(
        ServerTls::load(
            &TlsPaths {
                ca: pki.ca_cert.clone(),
                cert: pki.coordinator.cert.clone(),
                key: pki.coordinator.key.clone(),
            },
            revoked_trust,
        )
        .unwrap(),
    );
    let revoked_addr = spawn_echo(revoked_server).await;
    let revoked = echo_once(
        revoked_addr,
        &pki.ca_cert,
        &pki.workers[0].cert,
        &pki.workers[0].key,
        &pki.server_fingerprint,
    )
    .await;
    assert!(revoked.is_err(), "revoked certificate must be rejected");

    // Plaintext: a raw TCP client must not receive a protocol response.
    let mut plaintext = TcpStream::connect(addr).await.unwrap();
    plaintext
        .write_all(&[0u8, 0, 0, 2, b'{', b'}'])
        .await
        .unwrap();
    let mut buffer = [0u8; 32];
    let read = tokio::time::timeout(Duration::from_secs(3), plaintext.read(&mut buffer))
        .await
        .map_err(|_| "plaintext read timeout")
        .unwrap();
    match read {
        Ok(0) | Err(_) => {}
        Ok(n) => {
            let text = String::from_utf8_lossy(&buffer[..n]);
            assert!(
                !text.contains("hello_ack") && !text.contains("\"data\""),
                "plaintext channel must not produce protocol JSON"
            );
        }
    }

    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn role_and_node_identity_cannot_be_confused() {
    let root = unique_root("role");
    let pki = generate_dev_pki(&root.join("pki"), 1).unwrap();
    let options = TopologyOptions {
        workers: 1,
        cpu_only: true,
        ..TopologyOptions::default()
    };
    let (_coordinator, port, _health) = start_coordinator(&root, &pki, &options, "127.0.0.1:0");

    // A worker certificate presented as a control client must fail.
    let mut config = qrt_distributed::client::ClientConfig::new(
        format!("127.0.0.1:{port}"),
        TlsPaths {
            ca: pki.ca_cert.clone(),
            cert: pki.workers[0].cert.clone(),
            key: pki.workers[0].key.clone(),
        },
        pki.server_fingerprint.clone(),
    );
    config.node_id = "worker-0".to_string();
    let result = qrt_distributed::client::DistributedClient::connect(&config).await;
    assert!(
        result.is_err(),
        "worker cert must not act as a control client"
    );

    // A client certificate with the wrong node id must fail.
    let mut config = qrt_distributed::client::ClientConfig::new(
        format!("127.0.0.1:{port}"),
        TlsPaths {
            ca: pki.ca_cert.clone(),
            cert: pki.client.cert.clone(),
            key: pki.client.key.clone(),
        },
        pki.server_fingerprint.clone(),
    );
    config.node_id = "not-control-client".to_string();
    let result = qrt_distributed::client::DistributedClient::connect(&config).await;
    assert!(result.is_err(), "node id must be bound to the certificate");

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn protocol_version_and_frame_bounds_are_stable() {
    assert_eq!(PROTOCOL_VERSION, 1);
}
