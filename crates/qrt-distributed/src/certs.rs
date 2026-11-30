//! Development/test PKI generation. Certificates and private keys are written
//! only to the caller-supplied directory (tests use temporary directories).
//! Production deployments should use their own PKI; the trust model is pinned
//! certificate fingerprints plus a private CA, not a test generator.

use std::path::{Path, PathBuf};

use rcgen::{
    date_time_ymd, BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa,
    Issuer, KeyPair, KeyUsagePurpose,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{DistError, DistResult};
use crate::protocol::Role;
use crate::tls::{TrustFile, TrustedClient, TrustedServer};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IdentitySummary {
    pub name: String,
    pub cert: PathBuf,
    pub key: PathBuf,
    pub fingerprint: String,
    #[serde(default)]
    pub node_id: Option<String>,
    #[serde(default)]
    pub role: Option<Role>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PkiSummary {
    pub directory: PathBuf,
    pub ca_cert: PathBuf,
    pub coordinator: IdentitySummary,
    pub workers: Vec<IdentitySummary>,
    pub client: IdentitySummary,
    pub expired_worker: IdentitySummary,
    pub rogue_worker: IdentitySummary,
    pub trust_file: PathBuf,
    pub trust_revoked_file: PathBuf,
    pub fingerprints_file: PathBuf,
    pub server_fingerprint: String,
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn write_private(path: &Path, contents: &str) -> DistResult<()> {
    std::fs::write(path, contents)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(path)?.permissions();
        perms.set_mode(0o600);
        std::fs::set_permissions(path, perms)?;
    }
    Ok(())
}

fn ca_params(common_name: &str) -> CertificateParams {
    let mut params = CertificateParams::new(Vec::<String>::new()).expect("empty SAN list");
    params
        .distinguished_name
        .push(DnType::CommonName, common_name);
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    params
}

fn server_params(common_name: &str) -> DistResult<CertificateParams> {
    let mut params =
        CertificateParams::new(vec!["127.0.0.1".to_string(), "localhost".to_string()])?;
    params
        .distinguished_name
        .push(DnType::CommonName, common_name);
    params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    Ok(params)
}

fn client_params(common_name: &str) -> DistResult<CertificateParams> {
    let mut params = CertificateParams::new(Vec::<String>::new())?;
    params
        .distinguished_name
        .push(DnType::CommonName, common_name);
    params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ClientAuth];
    Ok(params)
}

fn expired_params(common_name: &str) -> DistResult<CertificateParams> {
    let mut params = client_params(common_name)?;
    params.not_before = date_time_ymd(2019, 1, 1);
    params.not_after = date_time_ymd(2020, 1, 1);
    Ok(params)
}

fn sign_leaf(
    dir: &Path,
    name: &str,
    params: CertificateParams,
    issuer: &Issuer<'_, &KeyPair>,
) -> DistResult<IdentitySummary> {
    let key = KeyPair::generate()?;
    let cert = params.signed_by(&key, issuer)?;
    let cert_pem = cert.pem();
    let fingerprint = sha256_hex(cert.der().as_ref());
    let cert_path = dir.join(format!("{name}.pem"));
    let key_path = dir.join(format!("{name}.key"));
    std::fs::write(&cert_path, &cert_pem)?;
    write_private(&key_path, &key.serialize_pem())?;
    Ok(IdentitySummary {
        name: name.to_string(),
        cert: cert_path,
        key: key_path,
        fingerprint,
        node_id: None,
        role: None,
    })
}

pub fn generate_dev_pki(dir: &Path, workers: usize) -> DistResult<PkiSummary> {
    if workers == 0 || workers > 32 {
        return Err(DistError::config("worker certificate count must be 1..=32"));
    }
    std::fs::create_dir_all(dir)?;
    let ca_key = KeyPair::generate()?;
    let ca = ca_params("QRT Distributed Test CA");
    let ca_cert = ca.self_signed(&ca_key)?;
    let ca_pem = ca_cert.pem();
    let ca_path = dir.join("ca.pem");
    std::fs::write(&ca_path, &ca_pem)?;
    write_private(&dir.join("ca.key"), &ca_key.serialize_pem())?;
    let issuer = Issuer::new(ca.clone(), &ca_key);

    let coordinator_params = server_params("qrtd-coordinator")?;
    let coordinator = sign_leaf(dir, "coordinator", coordinator_params, &issuer)?;
    let server_fingerprint = coordinator.fingerprint.clone();

    let mut worker_summaries = Vec::new();
    for index in 0..workers {
        let name = format!("worker-{index}");
        let params = client_params(&name)?;
        let mut summary = sign_leaf(dir, &name, params, &issuer)?;
        summary.node_id = Some(name.clone());
        summary.role = Some(Role::Worker);
        worker_summaries.push(summary);
    }

    let client_cert_params = client_params("qrtd-client")?;
    let mut client = sign_leaf(dir, "client", client_cert_params, &issuer)?;
    client.node_id = Some("control-client".to_string());
    client.role = Some(Role::Client);

    let expired = expired_params("expired-worker")?;
    let mut expired_worker = sign_leaf(dir, "expired-worker", expired, &issuer)?;
    expired_worker.node_id = Some("expired-worker".to_string());
    expired_worker.role = Some(Role::Worker);

    let rogue_ca_key = KeyPair::generate()?;
    let rogue_ca = ca_params("QRT Rogue Test CA");
    let rogue_ca_cert = rogue_ca.self_signed(&rogue_ca_key)?;
    std::fs::write(dir.join("rogue-ca.pem"), rogue_ca_cert.pem())?;
    write_private(&dir.join("rogue-ca.key"), &rogue_ca_key.serialize_pem())?;
    let rogue_issuer = Issuer::new(rogue_ca, &rogue_ca_key);
    let rogue_params = client_params("rogue-worker")?;
    let mut rogue_worker = sign_leaf(dir, "rogue-worker", rogue_params, &rogue_issuer)?;
    rogue_worker.node_id = Some("rogue-worker".to_string());
    rogue_worker.role = Some(Role::Worker);

    let mut trust = TrustFile::default();
    for worker in &worker_summaries {
        trust.clients.push(TrustedClient {
            fingerprint: worker.fingerprint.clone(),
            role: Role::Worker,
            node_id: worker.node_id.clone(),
        });
    }
    trust.clients.push(TrustedClient {
        fingerprint: client.fingerprint.clone(),
        role: Role::Client,
        node_id: client.node_id.clone(),
    });
    trust.servers.push(TrustedServer {
        fingerprint: server_fingerprint.clone(),
        name: Some("qrtd-coordinator".to_string()),
    });
    let trust_file = dir.join("trust.json");
    std::fs::write(&trust_file, serde_json::to_string_pretty(&trust)?)?;

    let mut revoked = trust.clone();
    revoked
        .revoked
        .push(worker_summaries[0].fingerprint.clone());
    let trust_revoked_file = dir.join("trust-revoked.json");
    std::fs::write(&trust_revoked_file, serde_json::to_string_pretty(&revoked)?)?;

    let summary = PkiSummary {
        directory: dir.to_path_buf(),
        ca_cert: ca_path,
        coordinator,
        workers: worker_summaries,
        client,
        expired_worker,
        rogue_worker,
        trust_file,
        trust_revoked_file,
        fingerprints_file: dir.join("fingerprints.json"),
        server_fingerprint,
    };
    std::fs::write(
        &summary.fingerprints_file,
        serde_json::to_string_pretty(&summary)?,
    )?;
    Ok(summary)
}

pub fn load_summary(path: &Path) -> DistResult<PkiSummary> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| DistError::config(format!("cannot read PKI summary: {}", e.kind())))?;
    serde_json::from_str(&text).map_err(|e| DistError::config(format!("invalid PKI summary: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_dev_pki_has_valid_pinned_fingerprints() {
        let dir = tempfile::tempdir().unwrap();
        let pki = generate_dev_pki(dir.path(), 2).unwrap();
        assert_eq!(pki.workers.len(), 2);
        assert_ne!(pki.workers[0].fingerprint, pki.workers[1].fingerprint);
        assert_eq!(pki.server_fingerprint, pki.coordinator.fingerprint);
        let trust = TrustFile {
            clients: pki
                .workers
                .iter()
                .map(|w| TrustedClient {
                    fingerprint: w.fingerprint.clone(),
                    role: Role::Worker,
                    node_id: w.node_id.clone(),
                })
                .collect(),
            servers: vec![TrustedServer {
                fingerprint: pki.server_fingerprint.clone(),
                name: None,
            }],
            revoked: vec![],
        };
        let policy = crate::tls::TrustPolicy::from_trust_file(trust).unwrap();
        policy
            .client(&pki.workers[0].fingerprint, Role::Worker)
            .unwrap();
        assert!(pki.expired_worker.fingerprint != pki.workers[0].fingerprint);
        assert!(pki.rogue_worker.fingerprint != pki.workers[0].fingerprint);
    }
}
