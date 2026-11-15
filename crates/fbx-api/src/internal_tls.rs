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
            assert!(f.validate().is_err());
            f.roles[i].address = old;
            for j in i + 1..3 {
                let old = f.roles[j].address;
                f.roles[j].address = f.roles[i].address;
                assert!(f.validate().is_err());
                f.roles[j].address = old;
            }
        }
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
