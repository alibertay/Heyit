//! TLS/mTLS configuration and post-handshake identity binding.
//!
//! No plaintext control channel exists and no custom cryptography is used.
//! Rustls validates the chain and validity window; this module additionally
//! enforces explicit certificate fingerprint allowlists/revocation lists and
//! binds a certificate to a role and node id. Private key bytes are never
//! logged or serialized.

use std::collections::{BTreeMap, BTreeSet};
use std::io::BufReader;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::net::TcpStream;
use tokio_rustls::client::TlsStream as ClientTlsStream;
use tokio_rustls::server::TlsStream as ServerTlsStream;
use tokio_rustls::{TlsAcceptor, TlsConnector};

use rustls::pki_types::{
    CertificateDer, PrivateKeyDer, PrivatePkcs1KeyDer, PrivatePkcs8KeyDer, PrivateSec1KeyDer,
    ServerName,
};
use rustls::server::WebPkiClientVerifier;
use rustls::{ClientConfig, RootCertStore, ServerConfig};

use crate::error::{DistError, DistResult};
use crate::protocol::Role;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TlsPaths {
    pub ca: PathBuf,
    pub cert: PathBuf,
    pub key: PathBuf,
}

impl TlsPaths {
    pub fn validate(&self) -> DistResult<()> {
        for (name, path) in [("ca", &self.ca), ("cert", &self.cert), ("key", &self.key)] {
            if !path.is_file() {
                return Err(DistError::config(format!("TLS {name} file does not exist")));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrustedClient {
    pub fingerprint: String,
    pub role: Role,
    #[serde(default)]
    pub node_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrustedServer {
    pub fingerprint: String,
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct TrustFile {
    #[serde(default)]
    pub clients: Vec<TrustedClient>,
    #[serde(default)]
    pub servers: Vec<TrustedServer>,
    #[serde(default)]
    pub revoked: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct TrustPolicy {
    clients: BTreeMap<String, TrustedClient>,
    servers: BTreeMap<String, TrustedServer>,
    revoked: BTreeSet<String>,
}

impl TrustPolicy {
    pub fn load(path: &Path) -> DistResult<Self> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| DistError::config(format!("cannot read trust file: {}", e.kind())))?;
        let file: TrustFile = serde_json::from_str(&text)
            .map_err(|e| DistError::config(format!("invalid trust file: {e}")))?;
        Self::from_trust_file(file)
    }

    pub fn from_trust_file(file: TrustFile) -> DistResult<Self> {
        if file.clients.is_empty() {
            return Err(DistError::security(
                "trust policy must contain at least one client certificate fingerprint",
            ));
        }
        let mut clients = BTreeMap::new();
        for client in file.clients {
            validate_fingerprint(&client.fingerprint)?;
            if let Some(node_id) = &client.node_id {
                if !is_safe_node_id(node_id) {
                    return Err(DistError::config("trusted client node id is invalid"));
                }
            }
            if clients.insert(client.fingerprint.clone(), client).is_some() {
                return Err(DistError::config(
                    "duplicate client certificate fingerprint in trust policy",
                ));
            }
        }
        let mut servers = BTreeMap::new();
        for server in file.servers {
            validate_fingerprint(&server.fingerprint)?;
            if servers.insert(server.fingerprint.clone(), server).is_some() {
                return Err(DistError::config(
                    "duplicate server certificate fingerprint in trust policy",
                ));
            }
        }
        let mut revoked = BTreeSet::new();
        for fingerprint in file.revoked {
            validate_fingerprint(&fingerprint)?;
            revoked.insert(fingerprint);
        }
        Ok(Self {
            clients,
            servers,
            revoked,
        })
    }

    pub fn client(&self, fingerprint: &str, role: Role) -> DistResult<&TrustedClient> {
        if self.revoked.contains(fingerprint) {
            return Err(DistError::security(
                "client certificate is revoked by local policy",
            ));
        }
        let client = self
            .clients
            .get(fingerprint)
            .ok_or_else(|| DistError::security("unknown client certificate fingerprint"))?;
        if client.role != role {
            return Err(DistError::security(
                "client certificate role does not match the requested role",
            ));
        }
        Ok(client)
    }

    pub fn server(&self, fingerprint: &str) -> DistResult<&TrustedServer> {
        if self.revoked.contains(fingerprint) {
            return Err(DistError::security(
                "server certificate is revoked by local policy",
            ));
        }
        self.servers
            .get(fingerprint)
            .ok_or_else(|| DistError::security("untrusted server certificate fingerprint"))
    }

    pub fn client_fingerprints(&self) -> Vec<String> {
        self.clients.keys().cloned().collect()
    }

    pub fn server_fingerprints(&self) -> Vec<String> {
        self.servers.keys().cloned().collect()
    }

    pub fn revoked_fingerprints(&self) -> Vec<String> {
        self.revoked.iter().cloned().collect()
    }
}

#[derive(Debug, Clone)]
pub struct ClientIdentity {
    pub fingerprint: String,
    pub role: Role,
    pub node_id: Option<String>,
}

pub struct ServerTls {
    acceptor: TlsAcceptor,
    trust: Arc<TrustPolicy>,
}

impl ServerTls {
    pub fn load(paths: &TlsPaths, trust: TrustPolicy) -> DistResult<Self> {
        paths.validate()?;
        install_crypto_provider();
        let chain = read_cert_chain(&paths.cert)?;
        let key = read_private_key(&paths.key)?;
        check_key_permissions(&paths.key)?;
        let roots = read_root_store(&paths.ca)?;
        let verifier = WebPkiClientVerifier::builder(Arc::new(roots))
            .build()
            .map_err(|e| DistError::tls(format!("TLS client verifier setup failed: {e}")))?;
        let mut config = ServerConfig::builder()
            .with_client_cert_verifier(verifier)
            .with_single_cert(chain, key)
            .map_err(|e| DistError::tls(format!("TLS server certificate setup failed: {e}")))?;
        config.send_tls13_tickets = 0;
        Ok(Self {
            acceptor: TlsAcceptor::from(Arc::new(config)),
            trust: Arc::new(trust),
        })
    }

    pub async fn accept(
        &self,
        stream: TcpStream,
    ) -> DistResult<(ServerTlsStream<TcpStream>, ClientIdentity)> {
        let stream = self
            .acceptor
            .accept(stream)
            .await
            .map_err(|e| DistError::tls(format!("TLS handshake failed: {e}")))?;
        let (_, session) = stream.get_ref();
        let chain = session
            .peer_certificates()
            .ok_or_else(|| DistError::tls("mTLS client did not present a certificate"))?;
        let leaf = chain
            .first()
            .ok_or_else(|| DistError::tls("client certificate chain is empty"))?;
        let fingerprint = certificate_fingerprint(leaf.as_ref());
        if self.trust.revoked.contains(&fingerprint) {
            return Err(DistError::security(
                "client certificate is revoked by local policy",
            ));
        }
        let client = self
            .trust
            .clients
            .get(&fingerprint)
            .ok_or_else(|| DistError::security("unknown client certificate fingerprint"))?;
        Ok((
            stream,
            ClientIdentity {
                fingerprint,
                role: client.role,
                node_id: client.node_id.clone(),
            },
        ))
    }

    pub fn trust(&self) -> &TrustPolicy {
        &self.trust
    }
}

pub struct ClientTls {
    connector: TlsConnector,
    expected_server_fingerprint: String,
}

impl ClientTls {
    pub fn load(paths: &TlsPaths, expected_server_fingerprint: &str) -> DistResult<Self> {
        paths.validate()?;
        validate_fingerprint(expected_server_fingerprint)?;
        install_crypto_provider();
        let chain = read_cert_chain(&paths.cert)?;
        let key = read_private_key(&paths.key)?;
        check_key_permissions(&paths.key)?;
        let roots = read_root_store(&paths.ca)?;
        let config = ClientConfig::builder()
            .with_root_certificates(roots)
            .with_client_auth_cert(chain, key)
            .map_err(|e| DistError::tls(format!("TLS client certificate setup failed: {e}")))?;
        Ok(Self {
            connector: TlsConnector::from(Arc::new(config)),
            expected_server_fingerprint: expected_server_fingerprint.to_string(),
        })
    }

    pub async fn connect(&self, address: &str) -> DistResult<ClientTlsStream<TcpStream>> {
        validate_connect_address(address)?;
        let stream = TcpStream::connect(address)
            .await
            .map_err(|e| DistError::io(format!("TCP connect failed: {}", e.kind())))?;
        self.connect_stream(stream, default_server_name(address))
            .await
    }

    pub async fn connect_stream(
        &self,
        stream: TcpStream,
        server_name: ServerName<'static>,
    ) -> DistResult<ClientTlsStream<TcpStream>> {
        let stream = self
            .connector
            .connect(server_name, stream)
            .await
            .map_err(|e| DistError::tls(format!("TLS client handshake failed: {e}")))?;
        let (_, session) = stream.get_ref();
        let chain = session
            .peer_certificates()
            .ok_or_else(|| DistError::tls("server did not present a certificate"))?;
        let leaf = chain
            .first()
            .ok_or_else(|| DistError::tls("server certificate chain is empty"))?;
        let fingerprint = certificate_fingerprint(leaf.as_ref());
        if fingerprint != self.expected_server_fingerprint {
            return Err(DistError::security(
                "server certificate fingerprint does not match the pinned trust entry",
            ));
        }
        Ok(stream)
    }

    pub fn expected_server_fingerprint(&self) -> &str {
        &self.expected_server_fingerprint
    }
}

pub fn certificate_fingerprint(der: &[u8]) -> String {
    let digest = Sha256::digest(der);
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

pub fn validate_fingerprint(fingerprint: &str) -> DistResult<()> {
    if fingerprint.len() != 64 || !fingerprint.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(DistError::config(
            "certificate fingerprint must be 64 lowercase hex characters",
        ));
    }
    if fingerprint.chars().any(|c| c.is_ascii_uppercase()) {
        return Err(DistError::config(
            "certificate fingerprint must be lowercase hex",
        ));
    }
    Ok(())
}

pub fn is_loopback_address(address: &str) -> DistResult<bool> {
    let addr: SocketAddr = address
        .parse()
        .map_err(|_| DistError::config("address must be a numeric host:port"))?;
    Ok(addr.ip().is_loopback())
}

pub fn validate_bind_address(address: &str) -> DistResult<SocketAddr> {
    let addr: SocketAddr = address
        .parse()
        .map_err(|_| DistError::config("bind address must be a numeric host:port"))?;
    if !addr.ip().is_loopback() && !non_loopback_explicitly_allowed() {
        return Err(DistError::security(
            "refusing non-loopback bind without QRTD_ALLOW_NON_LOOPBACK=1",
        ));
    }
    Ok(addr)
}

pub fn validate_connect_address(address: &str) -> DistResult<()> {
    let addr: SocketAddr = address
        .parse()
        .map_err(|_| DistError::config("coordinator address must be a numeric host:port"))?;
    if !addr.ip().is_loopback() && !non_loopback_explicitly_allowed() {
        return Err(DistError::security(
            "refusing non-loopback coordinator connect without QRTD_ALLOW_NON_LOOPBACK=1",
        ));
    }
    Ok(())
}

fn non_loopback_explicitly_allowed() -> bool {
    matches!(
        std::env::var("QRTD_ALLOW_NON_LOOPBACK").as_deref(),
        Ok("1") | Ok("true") | Ok("TRUE")
    )
}

fn default_server_name(address: &str) -> ServerName<'static> {
    let host = address.rsplit_once(':').map(|(h, _)| h).unwrap_or(address);
    ServerName::try_from(host.to_string()).unwrap_or_else(|_| {
        ServerName::try_from("localhost").expect("localhost is a valid DNS name")
    })
}

fn install_crypto_provider() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

fn read_cert_chain(path: &Path) -> DistResult<Vec<CertificateDer<'static>>> {
    let bytes = std::fs::read(path)
        .map_err(|e| DistError::config(format!("cannot read certificate file: {}", e.kind())))?;
    let mut reader = BufReader::new(bytes.as_slice());
    let certs = rustls_pemfile::certs(&mut reader)
        .map_err(|e| DistError::config(format!("invalid certificate PEM: {e}")))?;
    if certs.is_empty() {
        return Err(DistError::config(
            "certificate file contains no certificate",
        ));
    }
    Ok(certs.into_iter().map(CertificateDer::from).collect())
}

fn read_root_store(path: &Path) -> DistResult<RootCertStore> {
    let chain = read_cert_chain(path)?;
    let mut roots = RootCertStore::empty();
    for cert in chain {
        roots
            .add(cert)
            .map_err(|e| DistError::tls(format!("invalid CA certificate: {e}")))?;
    }
    if roots.is_empty() {
        return Err(DistError::tls("trust root store is empty"));
    }
    Ok(roots)
}

fn read_private_key(path: &Path) -> DistResult<PrivateKeyDer<'static>> {
    let bytes = std::fs::read(path)
        .map_err(|e| DistError::config(format!("cannot read private key: {}", e.kind())))?;
    let mut reader = BufReader::new(bytes.as_slice());
    loop {
        let item = rustls_pemfile::read_one(&mut reader)
            .map_err(|e| DistError::config(format!("invalid private key PEM: {e}")))?;
        match item {
            Some(rustls_pemfile::Item::PKCS8Key(key)) => {
                return Ok(PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key)));
            }
            Some(rustls_pemfile::Item::RSAKey(key)) => {
                return Ok(PrivateKeyDer::Pkcs1(PrivatePkcs1KeyDer::from(key)));
            }
            Some(rustls_pemfile::Item::ECKey(key)) => {
                return Ok(PrivateKeyDer::Sec1(PrivateSec1KeyDer::from(key)));
            }
            Some(_) => continue,
            None => {
                return Err(DistError::config(
                    "private key file contains no supported key",
                ))
            }
        }
    }
}

fn check_key_permissions(path: &Path) -> DistResult<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let meta = std::fs::metadata(path)
            .map_err(|e| DistError::config(format!("cannot stat private key: {}", e.kind())))?;
        let mode = meta.permissions().mode() & 0o777;
        if mode & 0o077 != 0 {
            return Err(DistError::security(
                "private key file is readable by group or others; refusing to load",
            ));
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

fn is_safe_node_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= crate::placement::MAX_NODE_ID_LEN
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
        && value != "."
        && value != ".."
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprints_and_address_validation_fail_closed() {
        assert!(validate_fingerprint(&"a".repeat(64)).is_ok());
        assert!(validate_fingerprint(&"A".repeat(64)).is_err());
        assert!(validate_fingerprint("abc").is_err());
        assert!(is_loopback_address("127.0.0.1:9000").unwrap());
        assert!(!is_loopback_address("192.0.2.1:9000").unwrap());
        assert!(validate_bind_address("127.0.0.1:0").is_ok());
    }

    #[test]
    fn trust_policy_rejects_unknown_and_revoked_clients() {
        let file = TrustFile {
            clients: vec![TrustedClient {
                fingerprint: "b".repeat(64),
                role: Role::Worker,
                node_id: Some("worker-0".to_string()),
            }],
            servers: vec![TrustedServer {
                fingerprint: "c".repeat(64),
                name: None,
            }],
            revoked: vec!["d".repeat(64)],
        };
        let policy = TrustPolicy::from_trust_file(file).unwrap();
        assert!(policy.client(&"b".repeat(64), Role::Worker).is_ok());
        assert!(policy.client(&"b".repeat(64), Role::Client).is_err());
        assert!(policy.client(&"a".repeat(64), Role::Worker).is_err());
        assert!(policy.server(&"c".repeat(64)).is_ok());
        assert!(policy.client(&"d".repeat(64), Role::Worker).is_err());
    }
}
