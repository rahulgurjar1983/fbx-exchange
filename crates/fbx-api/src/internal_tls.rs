use rustls_pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};
use std::io::Read;
use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt;

pub(crate) struct Listener {
    pub name: &'static str,
    pub address: SocketAddr,
    pub ca: String,
    pub leaf_keys: String,
}

fn private_file(name: &str, path: &str) -> Result<Vec<u8>, String> {
    let file = std::fs::File::open(path).map_err(|e| format!("{name} {path}: {e}"))?;
    let metadata = file.metadata().map_err(|e| format!("{name} {path}: {e}"))?;
    if !metadata.is_file() || metadata.permissions().mode() & 0o077 != 0 {
        return Err(format!("{name} {path} must be an owner-only file"));
    }
    if metadata.len() > 1024 * 1024 {
        return Err(format!("{name} {path} is too large"));
    }
    let mut bytes = Vec::new();
    file.take(1024 * 1024)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("{name} {path}: {e}"))?;
    Ok(bytes)
}

fn certificates(name: &str, bytes: &[u8]) -> Result<Vec<CertificateDer<'static>>, String> {
    const BEGIN: &str = "-----BEGIN CERTIFICATE-----";
    const END: &str = "-----END CERTIFICATE-----";
    let text = std::str::from_utf8(bytes).map_err(|_e| format!("{name}: invalid PEM"))?;
    let mut rest = text.trim();
    let mut certs = Vec::new();
    while !rest.is_empty() {
        if !rest.starts_with(BEGIN) {
            return Err(format!("{name}: invalid certificate bundle"));
        }
        let end = rest
            .find(END)
            .ok_or_else(|| format!("{name}: invalid certificate bundle"))?
            + END.len();
        let cert = CertificateDer::from_pem_slice(&rest.as_bytes()[..end])
            .map_err(|e| format!("{name}: {e}"))?;
        webpki::anchor_from_trusted_cert(&cert).map_err(|e| format!("{name}: {e}"))?;
        certs.push(cert);
        rest = rest[end..].trim();
    }
    if certs.is_empty() {
        return Err(format!("{name}: empty certificate bundle"));
    }
    Ok(certs)
}

pub(crate) fn validate(
    public: SocketAddr,
    roles: &[Listener],
    cert: Option<&str>,
    key: Option<&str>,
) -> Result<(), String> {
    if !public.ip().is_loopback() {
        return Err("FBX_LISTEN must be a loopback address".into());
    }
    let same = |a: SocketAddr, b: SocketAddr| a == b && a.port() != 0;
    for (i, role) in roles.iter().enumerate() {
        if same(role.address, public) {
            return Err(format!(
                "FBX_LISTEN and FBX_{}_LISTEN must be distinct",
                role.name
            ));
        }
        for other in &roles[..i] {
            if same(role.address, other.address) {
                return Err(format!(
                    "FBX_{}_LISTEN and FBX_{}_LISTEN must be distinct",
                    role.name, other.name
                ));
            }
        }
    }
    if roles.is_empty() {
        if cert.is_some() || key.is_some() {
            return Err(
                "FBX_INTERNAL_CERT and FBX_INTERNAL_KEY require an internal listener".into(),
            );
        }
        return Ok(());
    }
    let cert = cert.ok_or("FBX_INTERNAL_CERT must be set")?;
    let key = key.ok_or("FBX_INTERNAL_KEY must be set")?;
    let server_certs = certificates(
        "FBX_INTERNAL_CERT",
        &private_file("FBX_INTERNAL_CERT", cert)?,
    )?;
    let key_bytes = private_file("FBX_INTERNAL_KEY", key)?;
    let private_key =
        PrivateKeyDer::from_pem_slice(&key_bytes).map_err(|e| format!("FBX_INTERNAL_KEY: {e}"))?;
    let signing_key = rustls::crypto::aws_lc_rs::sign::any_supported_type(&private_key)
        .map_err(|e| format!("FBX_INTERNAL_KEY: {e}"))?;
    rustls::sign::CertifiedKey::new(server_certs, signing_key)
        .keys_match()
        .map_err(|e| format!("FBX_INTERNAL_CERT and FBX_INTERNAL_KEY: {e}"))?;
    let mut anchors: Vec<(&str, Vec<Vec<u8>>)> = Vec::new();
    for role in roles {
        let setting = format!("FBX_{}_CA", role.name);
        leaf_keys(role)?;
        let certs = certificates(&setting, &private_file(&setting, &role.ca)?)?;
        let keys: Vec<Vec<u8>> = certs
            .iter()
            .map(|cert| {
                webpki::anchor_from_trusted_cert(cert)
                    .expect("validated certificate")
                    .subject_public_key_info
                    .as_ref()
                    .to_vec()
            })
            .collect();
        for (other, other_keys) in &anchors {
            if keys.iter().any(|k| other_keys.contains(k)) {
                return Err(format!(
                    "FBX_{}_CA and FBX_{}_CA contain the same public key",
                    role.name, other
                ));
            }
        }
        anchors.push((role.name, keys));
    }
    Ok(())
}

use rustls::client::danger::HandshakeSignatureValid;
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{DigitallySignedStruct, DistinguishedName, Error, SignatureScheme};
use rustls_pki_types::UnixTime;
use sha2::{Digest, Sha256};
use std::sync::Arc;

#[derive(Debug)]
struct LeafVerifier {
    inner: Arc<dyn ClientCertVerifier>,
    keys: Vec<[u8; 32]>,
}

impl ClientCertVerifier for LeafVerifier {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        self.inner.root_hint_subjects()
    }

    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        now: UnixTime,
    ) -> Result<ClientCertVerified, Error> {
        if !intermediates.is_empty() {
            return Err(Error::InvalidCertificate(
                rustls::CertificateError::UnknownIssuer,
            ));
        }
        let verified = self
            .inner
            .verify_client_cert(end_entity, intermediates, now)?;
        let cert = webpki::EndEntityCert::try_from(end_entity)
            .map_err(|_e| Error::InvalidCertificate(rustls::CertificateError::BadEncoding))?;
        let digest: [u8; 32] = Sha256::digest(cert.subject_public_key_info().as_ref()).into();
        if !self.keys.contains(&digest) {
            return Err(Error::InvalidCertificate(
                rustls::CertificateError::ApplicationVerificationFailure,
            ));
        }
        Ok(verified)
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.inner.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.inner.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.inner.supported_verify_schemes()
    }
}

fn leaf_keys(role: &Listener) -> Result<Vec<[u8; 32]>, String> {
    role.leaf_keys
        .split(',')
        .map(|entry| {
            let mut key = [0; 32];
            if entry.len() != 64 || hex::decode_to_slice(entry, &mut key).is_err() {
                return Err(format!(
                    "FBX_{}_LEAF_KEYS must contain comma-separated SHA-256 hex keys",
                    role.name
                ));
            }
            Ok(key)
        })
        .collect()
}

pub(crate) fn server_config(
    role: &Listener,
    cert: &str,
    key: &str,
) -> Result<Arc<rustls::ServerConfig>, String> {
    let setting = format!("FBX_{}_CA", role.name);
    let mut roots = rustls::RootCertStore::empty();
    for ca in certificates(&setting, &private_file(&setting, &role.ca)?)? {
        roots.add(ca).map_err(|e| format!("{setting}: {e}"))?;
    }
    let inner = rustls::server::WebPkiClientVerifier::builder(Arc::new(roots))
        .build()
        .map_err(|e| format!("{setting}: {e}"))?;
    let verifier = LeafVerifier {
        inner,
        keys: leaf_keys(role)?,
    };
    let certs = certificates(
        "FBX_INTERNAL_CERT",
        &private_file("FBX_INTERNAL_CERT", cert)?,
    )?;
    let key = PrivateKeyDer::from_pem_slice(&private_file("FBX_INTERNAL_KEY", key)?)
        .map_err(|e| format!("FBX_INTERNAL_KEY: {e}"))?;
    let config = rustls::ServerConfig::builder()
        .with_client_cert_verifier(Arc::new(verifier))
        .with_single_cert(certs, key)
        .map_err(|e| format!("internal TLS: {e}"))?;
    Ok(Arc::new(config))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture {
        dir: tempfile::TempDir,
        public: SocketAddr,
        roles: Vec<Listener>,
        cert: String,
        key: String,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let mut roles = Vec::new();
            for (i, name) in ["CUSTODY", "OPERATOR", "VERIFIER"].iter().enumerate() {
                let pair = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
                let path = dir.path().join(name);
                std::fs::write(&path, pair.cert.pem()).unwrap();
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
                roles.push(Listener {
                    name,
                    address: format!("127.0.0.1:{}", 9001 + i).parse().unwrap(),
                    ca: path.to_string_lossy().into_owned(),
                    leaf_keys: "11".repeat(32),
                });
            }
            let pair = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
            let cert = dir.path().join("cert");
            let key = dir.path().join("key");
            std::fs::write(&cert, pair.cert.pem()).unwrap();
            std::fs::write(&key, pair.signing_key.serialize_pem()).unwrap();
            for path in [&cert, &key] {
                std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
            }
            Self {
                dir,
                public: "127.0.0.1:9000".parse().unwrap(),
                roles,
                cert: cert.to_string_lossy().into_owned(),
                key: key.to_string_lossy().into_owned(),
            }
        }
        fn validate(&self) -> Result<(), String> {
            validate(self.public, &self.roles, Some(&self.cert), Some(&self.key))
        }
    }

    #[test]
    fn incomplete_or_insecure_listener_settings_stop_startup() {
        let mut f = Fixture::new();
        assert!(validate(f.public, &f.roles, None, Some(&f.key)).is_err());
        assert!(validate(f.public, &f.roles, Some(&f.cert), None).is_err());
        std::fs::set_permissions(&f.key, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(f.validate().is_err());
        std::fs::set_permissions(&f.key, std::fs::Permissions::from_mode(0o600)).unwrap();
        let key = std::fs::read(&f.key).unwrap();
        std::fs::write(&f.key, "invalid").unwrap();
        assert!(f.validate().is_err());
        std::fs::write(&f.key, key).unwrap();
        let ca = std::mem::take(&mut f.roles[0].ca);
        assert!(f.validate().is_err());
        f.roles[0].ca = ca;
        std::fs::set_permissions(&f.cert, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(f.validate().is_err());
        std::fs::set_permissions(&f.cert, std::fs::Permissions::from_mode(0o600)).unwrap();
        f.roles[0].leaf_keys.clear();
        assert!(f.validate().is_err());
        f.roles[0].leaf_keys = "zz".repeat(32);
        assert!(f.validate().is_err());
        f.roles[0].leaf_keys = "11".repeat(32);
        std::fs::set_permissions(&f.roles[0].ca, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(f.validate().is_err());
        std::fs::set_permissions(&f.roles[0].ca, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::fs::write(&f.roles[0].ca, "not a certificate").unwrap();
        assert!(f.validate().is_err());
        std::fs::write(&f.roles[0].ca, "").unwrap();
        assert!(f.validate().is_err());
        assert!(validate("0.0.0.0:9000".parse().unwrap(), &[], None, None).is_err());
    }

    #[test]
    fn all_listener_addresses_must_be_distinct() {
        let mut f = Fixture::new();
        for i in 0..3 {
            let old = f.roles[i].address;
            f.roles[i].address = f.public;
            let refused = f.validate().unwrap_err();
            assert!(refused.contains("must be distinct"), "{refused}");
            f.roles[i].address = old;
            for j in i + 1..3 {
                let old = f.roles[j].address;
                f.roles[j].address = f.roles[i].address;
                let refused = f.validate().unwrap_err();
                assert!(refused.contains("must be distinct"), "{refused}");
                f.roles[j].address = old;
            }
        }
        let any_port: SocketAddr = "127.0.0.1:0".parse().unwrap();
        f.public = any_port;
        f.roles[0].address = any_port;
        assert_eq!(f.validate(), Ok(()), "public and a role on port 0");
        for role in &mut f.roles {
            role.address = any_port;
        }
        assert_eq!(f.validate(), Ok(()), "every listener on port 0");
    }

    #[test]
    fn overlapping_ca_keys_are_rejected_across_all_roles() {
        for i in 0..3 {
            for j in i + 1..3 {
                let mut f = Fixture::new();
                let original = f.roles[j].ca.clone();
                f.roles[j].ca = f.roles[i].ca.clone();
                let error = f.validate().unwrap_err();
                assert!(error.contains(f.roles[i].name) && error.contains(f.roles[j].name));
                f.roles[j].ca = original.clone();
                let first = std::fs::read(&f.roles[i].ca).unwrap();
                let second = std::fs::read(&original).unwrap();
                std::fs::write(&original, &first).unwrap();
                assert!(f.validate().is_err());
                std::fs::write(&original, [second, first].concat()).unwrap();
                assert!(f.validate().is_err());
                let key = rcgen::KeyPair::generate().unwrap();
                let a = rcgen::CertificateParams::new(vec!["a".into()])
                    .unwrap()
                    .self_signed(&key)
                    .unwrap();
                let b = rcgen::CertificateParams::new(vec!["b".into()])
                    .unwrap()
                    .self_signed(&key)
                    .unwrap();
                std::fs::write(&f.roles[i].ca, a.pem()).unwrap();
                std::fs::write(&original, b.pem()).unwrap();
                assert!(f.validate().is_err());
            }
        }
    }

    #[test]
    fn distinct_ca_bundles_and_complete_settings_are_accepted() {
        let f = Fixture::new();
        assert!(f.dir.path().exists());
        let extra = rcgen::generate_simple_self_signed(vec!["extra".into()]).unwrap();
        let mut bundle = std::fs::read(&f.roles[0].ca).unwrap();
        bundle.extend_from_slice(extra.cert.pem().as_bytes());
        std::fs::write(&f.roles[0].ca, bundle).unwrap();
        assert_eq!(f.validate(), Ok(()));
        assert_eq!(validate(f.public, &[], None, None), Ok(()));
    }
}

#[cfg(test)]
mod transport_tests {
    use super::*;
    use rcgen::PublicKeyData;
    use std::io::Write;

    fn ca() -> (rcgen::Certificate, rcgen::Issuer<'static, rcgen::KeyPair>) {
        let mut params = rcgen::CertificateParams::new(Vec::new()).unwrap();
        params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        params.key_usages.push(rcgen::KeyUsagePurpose::KeyCertSign);
        let key = rcgen::KeyPair::generate().unwrap();
        let cert = params.self_signed(&key).unwrap();
        (cert, rcgen::Issuer::new(params, key))
    }

    fn leaf(issuer: &rcgen::Issuer<'_, rcgen::KeyPair>) -> (rcgen::Certificate, rcgen::KeyPair) {
        let key = rcgen::KeyPair::generate().unwrap();
        let mut params = rcgen::CertificateParams::new(vec!["localhost".into()]).unwrap();
        params
            .extended_key_usages
            .push(rcgen::ExtendedKeyUsagePurpose::ClientAuth);
        (params.signed_by(&key, issuer).unwrap(), key)
    }

    fn fingerprint(key: &rcgen::KeyPair) -> String {
        hex::encode(Sha256::digest(key.subject_public_key_info()))
    }

    fn file(dir: &tempfile::TempDir, name: &str, data: &str) -> String {
        let path = dir.path().join(name);
        std::fs::write(&path, data).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        path.to_string_lossy().into_owned()
    }

    fn connect(
        role: &Listener,
        server_cert: &str,
        server_key: &str,
        server_der: CertificateDer<'static>,
        client: Option<(&rcgen::Certificate, &rcgen::KeyPair)>,
        extra: Vec<CertificateDer<'static>>,
        plain: bool,
    ) -> bool {
        let config = server_config(role, server_cert, server_key).unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let thread = std::thread::spawn(move || {
            let (socket, _) = listener.accept().unwrap();
            let mut tls =
                rustls::StreamOwned::new(rustls::ServerConnection::new(config).unwrap(), socket);
            let mut request = [0; 1024];
            if tls.read(&mut request).is_ok() {
                tls.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
                    .is_ok()
            } else {
                false
            }
        });
        let socket = std::net::TcpStream::connect(address).unwrap();
        let result = if plain {
            let mut socket = socket;
            socket
                .write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n")
                .unwrap();
            let mut response = Vec::new();
            let _ = socket.read_to_end(&mut response);
            response.starts_with(b"HTTP/")
        } else {
            let mut roots = rustls::RootCertStore::empty();
            roots.add(server_der).unwrap();
            let builder = rustls::ClientConfig::builder().with_root_certificates(roots);
            let config = if let Some((cert, key)) = client {
                let mut chain = vec![cert.der().clone()];
                chain.extend(extra);
                builder
                    .with_client_auth_cert(
                        chain,
                        PrivateKeyDer::try_from(key.serialize_der()).unwrap(),
                    )
                    .unwrap()
            } else {
                builder.with_no_client_auth()
            };
            let conn =
                rustls::ClientConnection::new(Arc::new(config), "localhost".try_into().unwrap())
                    .unwrap();
            let mut tls = rustls::StreamOwned::new(conn, socket);
            let mut response = [0; 40];
            tls.write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n")
                .is_ok()
                && tls.read_exact(&mut response).is_ok()
                && response.ends_with(b"ok")
        };
        let reached = thread.join().unwrap_or(false);
        result && reached
    }

    fn run_cases(case: usize) {
        let dir = tempfile::tempdir().unwrap();
        let server = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        let cert = file(&dir, "server", &server.cert.pem());
        let key = file(&dir, "key", &server.signing_key.serialize_pem());
        let (_, other_issuer) = ca();
        let (wrong, wrong_key) = leaf(&other_issuer);
        for name in ["CUSTODY", "OPERATOR", "VERIFIER"] {
            let (root, issuer) = ca();
            let (first, first_key) = leaf(&issuer);
            let (second, second_key) = leaf(&issuer);
            let mut role = Listener {
                name,
                address: "127.0.0.1:0".parse().unwrap(),
                ca: file(&dir, name, &root.pem()),
                leaf_keys: fingerprint(&first_key),
            };
            let call = |role: &Listener, client, extra, plain| {
                connect(
                    role,
                    &cert,
                    &key,
                    server.cert.der().clone(),
                    client,
                    extra,
                    plain,
                )
            };
            match case {
                0 => {
                    assert!(
                        call(&role, Some((&first, &first_key)), vec![], false),
                        "{name}"
                    );
                    assert!(!call(&role, None, vec![], false), "{name}");
                    role.leaf_keys = fingerprint(&server.signing_key);
                    assert!(
                        !call(
                            &role,
                            Some((&server.cert, &server.signing_key)),
                            vec![],
                            false
                        ),
                        "{name}"
                    );
                    role.leaf_keys = fingerprint(&wrong_key);
                    assert!(
                        !call(&role, Some((&wrong, &wrong_key)), vec![], false),
                        "{name}"
                    );
                    let mut params = rcgen::CertificateParams::new(Vec::new()).unwrap();
                    params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
                    params.key_usages.push(rcgen::KeyUsagePurpose::KeyCertSign);
                    let shared_key = rcgen::KeyPair::generate().unwrap();
                    let intermediate = params.signed_by(&shared_key, &issuer).unwrap();
                    let _cross_signed = params.signed_by(&shared_key, &other_issuer).unwrap();
                    let shared = rcgen::Issuer::new(params, shared_key);
                    let (indirect, indirect_key) = leaf(&shared);
                    role.leaf_keys = fingerprint(&indirect_key);
                    assert!(
                        !call(
                            &role,
                            Some((&indirect, &indirect_key)),
                            vec![intermediate.der().clone()],
                            false
                        ),
                        "{name}"
                    );
                }
                1 => assert!(
                    !call(&role, Some((&second, &second_key)), vec![], false),
                    "{name}"
                ),
                2 => {
                    assert!(
                        call(&role, Some((&first, &first_key)), vec![], false),
                        "{name}"
                    );
                    role.leaf_keys = fingerprint(&second_key);
                    assert!(
                        call(&role, Some((&second, &second_key)), vec![], false),
                        "{name}"
                    );
                    assert!(
                        !call(&role, Some((&first, &first_key)), vec![], false),
                        "{name}"
                    );
                }
                _ => assert!(!call(&role, None, vec![], true), "{name}"),
            }
        }
    }

    #[test]
    fn only_a_direct_leaf_of_the_listeners_ca_can_connect() {
        run_cases(0);
    }
    #[test]
    fn a_ca_signed_leaf_outside_the_allowlist_cannot_connect() {
        run_cases(1);
    }
    #[test]
    fn replacing_an_allowlisted_key_accepts_the_new_leaf_and_refuses_the_old() {
        run_cases(2);
    }
    #[test]
    fn plain_http_never_reaches_an_internal_router() {
        run_cases(3);
    }
}
