use anyhow::Context;
use sha2::{Digest, Sha256};
use std::path::Path;

/// Compute device ShortID from certificate DER — first 8 bytes of SHA-256.
pub fn compute_device_id(cert_der: &[u8]) -> u64 {
    let hash = Sha256::digest(cert_der);
    let mut bytes = [0u8; 8];
    bytes.copy_from_slice(&hash[..8]);
    u64::from_be_bytes(bytes)
}

/// Generate a self-signed CA certificate and key pair.
pub fn generate_ca() -> anyhow::Result<(rcgen::Certificate, rcgen::KeyPair)> {
    let key = rcgen::KeyPair::generate().context("failed to generate CA key")?;
    let mut params = rcgen::CertificateParams::default();
    params
        .distinguished_name
        .push(rcgen::DnType::CommonName, "PolySync CA");
    params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    let cert = params
        .self_signed(&key)
        .context("failed to self-sign CA certificate")?;
    Ok((cert, key))
}

/// Generate a device certificate signed by the given CA.
/// Returns (cert_der, key_pem).
pub fn generate_device_cert(
    ca_cert: &rcgen::Certificate,
    ca_key: &rcgen::KeyPair,
    device_name: &str,
) -> anyhow::Result<(Vec<u8>, String)> {
    let device_key = rcgen::KeyPair::generate().context("failed to generate device key")?;
    let mut params = rcgen::CertificateParams::new(vec![device_name.to_string()])
        .context("failed to create device cert params")?;
    params
        .distinguished_name
        .push(rcgen::DnType::CommonName, device_name);

    let cert = params
        .signed_by(&device_key, ca_cert, ca_key)
        .context("failed to sign device certificate")?;
    Ok((cert.der().as_ref().to_vec(), device_key.serialize_pem()))
}

/// Load a certificate from a PEM file, returning DER bytes.
pub fn load_cert(path: impl AsRef<Path>) -> anyhow::Result<Vec<u8>> {
    let pem = std::fs::read(path.as_ref())
        .with_context(|| format!("failed to read cert: {}", path.as_ref().display()))?;
    let certs = rustls_pemfile::certs(&mut pem.as_slice())
        .collect::<Result<Vec<_>, _>>()
        .context("failed to parse PEM certs")?;
    certs
        .into_iter()
        .next()
        .map(|c| c.as_ref().to_vec())
        .ok_or_else(|| anyhow::anyhow!("no certificate found in PEM file"))
}

/// Load a private key from a PEM file.
pub fn load_key(path: impl AsRef<Path>) -> anyhow::Result<String> {
    let pem = std::fs::read_to_string(path.as_ref())
        .with_context(|| format!("failed to read key: {}", path.as_ref().display()))?;
    rcgen::KeyPair::from_pem(&pem).context("failed to parse PEM key")?;
    Ok(pem)
}

/// Write DER-encoded certificate to a PEM file.
pub fn write_cert_pem(path: impl AsRef<Path>, cert: &rcgen::Certificate) -> anyhow::Result<()> {
    let pem = cert.pem();
    std::fs::write(path.as_ref(), pem)
        .with_context(|| format!("failed to write cert: {}", path.as_ref().display()))
}

/// Write key PEM to a file.
pub fn write_key_pem(path: impl AsRef<Path>, pem: &str) -> anyhow::Result<()> {
    std::fs::write(path.as_ref(), pem)
        .with_context(|| format!("failed to write key: {}", path.as_ref().display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compute_device_id_is_deterministic() {
        let data = b"test certificate bytes";
        let id1 = compute_device_id(data);
        let id2 = compute_device_id(data);
        assert_eq!(id1, id2);
    }

    #[test]
    fn compute_device_id_differs_for_different_input() {
        let id1 = compute_device_id(b"cert-a");
        let id2 = compute_device_id(b"cert-b");
        assert_ne!(id1, id2);
    }

    #[test]
    fn generate_ca_produces_valid_output() {
        let (cert, key) = generate_ca().unwrap();
        assert!(!cert.der().as_ref().is_empty());
        assert!(!key.serialize_pem().is_empty());
    }

    #[test]
    fn generate_device_cert_produces_valid_output() {
        let (ca_cert, ca_key) = generate_ca().unwrap();
        let (cert_der, key_pem) = generate_device_cert(&ca_cert, &ca_key, "test-device").unwrap();
        assert!(!cert_der.is_empty());
        assert!(!key_pem.is_empty());
    }

    #[test]
    fn device_cert_has_unique_id() {
        let (ca_cert, ca_key) = generate_ca().unwrap();
        let (cert1, _) = generate_device_cert(&ca_cert, &ca_key, "device-1").unwrap();
        let (cert2, _) = generate_device_cert(&ca_cert, &ca_key, "device-2").unwrap();
        let id1 = compute_device_id(&cert1);
        let id2 = compute_device_id(&cert2);
        assert_ne!(id1, id2);
    }

    #[test]
    fn cert_roundtrip_via_file() {
        let dir = tempfile::tempdir().unwrap();
        let cert_path = dir.path().join("cert.pem");

        let (ca_cert, _) = generate_ca().unwrap();
        write_cert_pem(&cert_path, &ca_cert).unwrap();

        let loaded_cert = load_cert(&cert_path).unwrap();
        assert_eq!(loaded_cert, ca_cert.der().as_ref().to_vec());
    }

    #[test]
    fn key_roundtrip_via_file() {
        let dir = tempfile::tempdir().unwrap();
        let key_path = dir.path().join("key.pem");

        let (_, ca_key) = generate_ca().unwrap();
        let key_pem = ca_key.serialize_pem();
        write_key_pem(&key_path, &key_pem).unwrap();

        let loaded_key = load_key(&key_path).unwrap();
        assert_eq!(loaded_key.trim(), key_pem.trim());
    }

    #[test]
    fn load_cert_rejects_missing_file() {
        let result = load_cert("/nonexistent/cert.pem");
        assert!(result.is_err());
    }

    #[test]
    fn load_key_rejects_missing_file() {
        let result = load_key("/nonexistent/key.pem");
        assert!(result.is_err());
    }
}
