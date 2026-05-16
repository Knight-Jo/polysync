use anyhow::Context;
use rustls::pki_types::{CertificateDer, ServerName};
use std::sync::Arc;
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

/// Build a TLS client config with the given device certificate, key, and CA certificate.
pub fn build_tls_config(
    cert_der: &[u8],
    key_pem: &str,
    ca_cert_der: &[u8],
) -> anyhow::Result<rustls::ClientConfig> {
    let cert = CertificateDer::from(cert_der.to_vec());

    let key = rustls_pemfile::private_key(&mut key_pem.as_bytes())
        .context("failed to parse private key PEM")?
        .context("no private key found in PEM")?;

    let mut root_store = rustls::RootCertStore::empty();
    root_store
        .add(CertificateDer::from(ca_cert_der.to_vec()))
        .context("failed to add CA cert to root store")?;

    let config = rustls::ClientConfig::builder()
        .with_root_certificates(root_store)
        .with_client_auth_cert(vec![cert], key)
        .context("failed to build client TLS config")?;

    Ok(config)
}

/// Connect to the server with TLS.
pub async fn connect_to_server(
    addr: &str,
    config: rustls::ClientConfig,
) -> anyhow::Result<tokio_rustls::client::TlsStream<TcpStream>> {
    let tcp = TcpStream::connect(addr)
        .await
        .context("failed to connect TCP")?;

    let host = addr.split(':').next().unwrap_or(addr);
    let domain = match host.parse::<std::net::IpAddr>() {
        Ok(ip) => ServerName::IpAddress(ip.into()),
        Err(_) => {
            let leaked: &'static str = Box::leak(host.to_owned().into_boxed_str());
            ServerName::try_from(leaked)
                .map_err(|e| anyhow::anyhow!("invalid server name '{host}': {e}"))?
        }
    };

    let connector = TlsConnector::from(Arc::new(config));
    let stream = connector
        .connect(domain, tcp)
        .await
        .context("TLS handshake failed")?;

    Ok(stream)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustls::pki_types::PrivateKeyDer;
    use std::sync::Once;
    use tokio::net::TcpListener;
    use tokio_rustls::TlsAcceptor;

    static INIT: Once = Once::new();

    fn ensure_crypto() {
        INIT.call_once(|| {
            rustls::crypto::ring::default_provider()
                .install_default()
                .unwrap();
        });
    }

    fn generate_test_ca() -> (Vec<u8>, String, rcgen::Certificate, rcgen::KeyPair) {
        let ca_key = rcgen::KeyPair::generate().unwrap();
        let mut ca_params = rcgen::CertificateParams::default();
        ca_params
            .distinguished_name
            .push(rcgen::DnType::CommonName, "Test CA");
        ca_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        let ca_cert = ca_params.self_signed(&ca_key).unwrap();
        (
            ca_cert.der().as_ref().to_vec(),
            ca_key.serialize_pem(),
            ca_cert,
            ca_key,
        )
    }

    fn generate_test_device(
        ca_cert: &rcgen::Certificate,
        ca_key: &rcgen::KeyPair,
    ) -> (Vec<u8>, String) {
        let key = rcgen::KeyPair::generate().unwrap();
        let mut params = rcgen::CertificateParams::new(vec!["localhost".into()]).unwrap();
        params
            .distinguished_name
            .push(rcgen::DnType::CommonName, "test-device");
        let cert = params.signed_by(&key, ca_cert, ca_key).unwrap();
        (cert.der().as_ref().to_vec(), key.serialize_pem())
    }

    #[test]
    fn build_tls_config_succeeds() {
        ensure_crypto();
        let (ca_der, _ca_key_pem, ca_cert, ca_key) = generate_test_ca();
        let (cert_der, key_pem) = generate_test_device(&ca_cert, &ca_key);
        let config = build_tls_config(&cert_der, &key_pem, &ca_der).unwrap();
        assert!(config.max_fragment_size.is_none());
    }

    #[test]
    fn build_tls_config_rejects_invalid_key() {
        ensure_crypto();
        let (ca_der, _ca_key_pem, ca_cert, ca_key) = generate_test_ca();
        let (cert_der, _key_pem) = generate_test_device(&ca_cert, &ca_key);
        let result = build_tls_config(&cert_der, "not-a-valid-key", &ca_der);
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn connect_to_server_tls_handshake() {
        ensure_crypto();
        let (ca_der, _ca_key_pem, ca_cert, ca_key) = generate_test_ca();
        let (client_cert_der, client_key_pem) = generate_test_device(&ca_cert, &ca_key);

        // Build server-side config
        let server_key = rcgen::KeyPair::generate().unwrap();
        let mut server_params = rcgen::CertificateParams::new(vec!["localhost".into()]).unwrap();
        server_params
            .distinguished_name
            .push(rcgen::DnType::CommonName, "localhost");
        let server_cert = server_params
            .signed_by(&server_key, &ca_cert, &ca_key)
            .unwrap();

        let server_cert_der = CertificateDer::from(server_cert.der().as_ref().to_vec());
        let server_key_der = PrivateKeyDer::Pkcs8(rustls::pki_types::PrivatePkcs8KeyDer::from(
            server_key.serialize_der(),
        ));

        let server_config = rustls::ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert_with_ocsp(vec![server_cert_der.clone()], server_key_der, vec![])
            .unwrap();

        let acceptor = TlsAcceptor::from(Arc::new(server_config));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server_port = listener.local_addr().unwrap().port();

        let server_handle = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let _ = acceptor.accept(tcp).await.unwrap();
        });

        let client_config = build_tls_config(&client_cert_der, &client_key_pem, &ca_der).unwrap();
        let addr = format!("localhost:{server_port}");
        let stream = connect_to_server(&addr, client_config).await.unwrap();

        drop(stream);
        server_handle.await.unwrap();
    }
}
