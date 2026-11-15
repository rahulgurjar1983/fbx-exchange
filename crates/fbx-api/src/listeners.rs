#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        body::Body,
        http::{Request, StatusCode},
    };
    use tower::ServiceExt;

    fn address() -> SocketAddr {
        "127.0.0.1:0".parse().unwrap()
    }

    #[tokio::test]
    async fn public_custody_operator_and_verifier_serve_only_their_routes() {
        let paths = [
            "/v1/markets",
            "/internal/v1/lease",
            "/operator/v1/house_address",
            "/internal/v1/verified_run",
        ];
        let marked = |path| {
            Router::new().route(
                path,
                axum::routing::get(|| async { StatusCode::NO_CONTENT }),
            )
        };
        let wired = routers(
            marked(paths[0]),
            ["CUSTODY", "OPERATOR", "VERIFIER"],
            &marked(paths[1]),
            &marked(paths[2]),
            &marked(paths[3]),
        )
        .unwrap();
        for (index, router) in wired.into_iter().enumerate() {
            for (other, path) in paths.iter().enumerate() {
                let response = router
                    .clone()
                    .oneshot(Request::builder().uri(*path).body(Body::empty()).unwrap())
                    .await
                    .unwrap();
                assert_eq!(
                    response.status(),
                    if index == other {
                        StatusCode::NO_CONTENT
                    } else {
                        StatusCode::NOT_FOUND
                    },
                    "{index}: {path}"
                );
            }
        }
        let routers = [
            fbx_api::internal::custody(()),
            fbx_api::internal::operator(()),
            fbx_api::internal::verifier(()),
        ];
        for (index, router) in routers.into_iter().enumerate() {
            for path in [
                "/v1/markets",
                "/internal/v1/lease",
                "/operator/v1/house_address",
                "/internal/v1/verified_run",
                "/operator/v1/lease",
                "/v1/verified_run",
            ] {
                let response = router
                    .clone()
                    .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
                    .await
                    .unwrap();
                assert_eq!(response.status(), StatusCode::NOT_FOUND, "{index}: {path}");
            }
        }
    }

    async fn wrong_clients_fail(
        clients: &[reqwest::Client],
        addresses: &[SocketAddr],
        paths: &[&str],
    ) {
        for (index, client) in clients.iter().enumerate() {
            for (other, target) in addresses.iter().enumerate() {
                if index != other {
                    let url = format!("https://localhost:{}{}", target.port(), paths[other]);
                    client.get(url).send().await.unwrap_err();
                }
            }
        }
    }

    #[tokio::test]
    async fn tls_listeners_dispatch_only_their_own_routes() {
        use rcgen::PublicKeyData;
        use sha2::{Digest, Sha256};
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str, data: &str| {
            let path = dir.path().join(name);
            std::fs::write(&path, data).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
            path.to_string_lossy().into_owned()
        };
        let server = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        let cert_path = file("server", &server.cert.pem());
        let key_path = file("server-key", &server.signing_key.serialize_pem());
        let mut settings = Vec::new();
        let mut clients = Vec::new();
        for name in ["CUSTODY", "OPERATOR", "VERIFIER"] {
            let mut params = rcgen::CertificateParams::new(Vec::new()).unwrap();
            params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
            params.key_usages.push(rcgen::KeyUsagePurpose::KeyCertSign);
            let ca_key = rcgen::KeyPair::generate().unwrap();
            let ca = params.self_signed(&ca_key).unwrap();
            let issuer = rcgen::Issuer::new(params, ca_key);
            let client_key = rcgen::KeyPair::generate().unwrap();
            let mut client_params =
                rcgen::CertificateParams::new(vec!["localhost".into()]).unwrap();
            client_params
                .extended_key_usages
                .push(rcgen::ExtendedKeyUsagePurpose::ClientAuth);
            let client_cert = client_params.signed_by(&client_key, &issuer).unwrap();
            let role = crate::internal_tls::Listener {
                name,
                address: address(),
                ca: file(name, &ca.pem()),
                leaf_keys: hex::encode(Sha256::digest(client_key.subject_public_key_info())),
            };
            let tls = crate::internal_tls::server_config(&role, &cert_path, &key_path).unwrap();
            settings.push((name, address(), Some(tls)));
            let identity = format!("{}{}", client_cert.pem(), client_key.serialize_pem());
            clients.push(
                reqwest::Client::builder()
                    .no_proxy()
                    .add_root_certificate(
                        reqwest::Certificate::from_pem(server.cert.pem().as_bytes()).unwrap(),
                    )
                    .identity(reqwest::Identity::from_pem(identity.as_bytes()).unwrap())
                    .build()
                    .unwrap(),
            );
        }
        let bound = bind(settings).await.unwrap();
        let addresses: Vec<_> = bound
            .iter()
            .map(|listener| listener.socket.local_addr().unwrap())
            .collect();
        let paths = [
            "/internal/v1/lease",
            "/operator/v1/house_address",
            "/internal/v1/verified_run",
        ];
        let marked = |path| {
            Router::new().route(
                path,
                axum::routing::get(|| async { StatusCode::NO_CONTENT }),
            )
        };
        let mut routers = routers(
            Router::new(),
            ["CUSTODY", "OPERATOR", "VERIFIER"],
            &marked(paths[0]),
            &marked(paths[1]),
            &marked(paths[2]),
        )
        .unwrap();
        let _ = routers.remove(0);
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let task = tokio::spawn(serve(bound, routers, async {
            let _ = stopped.await;
            Ok(())
        }));
        for (index, client) in clients.iter().enumerate() {
            for (other, path) in paths.iter().enumerate() {
                let url = format!("https://localhost:{}{path}", addresses[index].port());
                let response = client.get(url).send().await.unwrap();
                assert_eq!(
                    response.status(),
                    if index == other {
                        StatusCode::NO_CONTENT
                    } else {
                        StatusCode::NOT_FOUND
                    }
                );
            }
        }
        wrong_clients_fail(&clients, &addresses, &paths).await;
        stop.send(()).unwrap();
        task.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn unconfigured_internal_listeners_are_not_served() {
        let bound = bind(vec![("public", address(), None)]).await.unwrap();
        assert_eq!(bound.len(), 1);
        assert_eq!(bound[0].name, "public");
    }

    #[tokio::test]
    async fn a_bind_failure_fails_the_server_start() {
        let occupied = tokio::net::TcpListener::bind(address()).await.unwrap();
        let probe = tokio::net::TcpListener::bind(address()).await.unwrap();
        let public_address = probe.local_addr().unwrap();
        drop(probe);
        let error = bind(vec![
            ("public", public_address, None),
            ("custody", occupied.local_addr().unwrap(), None),
        ])
        .await
        .err()
        .unwrap();
        assert!(error.contains("custody"));
        tokio::net::TcpListener::bind(public_address).await.unwrap();
    }

    #[tokio::test]
    async fn shutdown_stops_all_configured_listeners() {
        let bound = bind(vec![
            ("public", address(), None),
            ("custody", address(), None),
            ("operator", address(), None),
            ("verifier", address(), None),
        ])
        .await
        .unwrap();
        let addresses: Vec<_> = bound
            .iter()
            .map(|listener| listener.socket.local_addr().unwrap())
            .collect();
        let routers = (0..4)
            .map(|_| {
                Router::new().route("/", axum::routing::get(|| async { StatusCode::NO_CONTENT }))
            })
            .collect();
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let task = tokio::spawn(serve(bound, routers, async {
            let _ = stopped.await;
            Ok(())
        }));
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        for address in &addresses {
            assert_eq!(
                client
                    .get(format!("http://{address}/"))
                    .send()
                    .await
                    .unwrap()
                    .status(),
                StatusCode::NO_CONTENT
            );
        }
        stop.send(()).unwrap();
        task.await.unwrap().unwrap();
        for address in addresses {
            tokio::net::TcpStream::connect(address).await.unwrap_err();
        }
    }
}
