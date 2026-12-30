use std::{net::SocketAddr, sync::Arc};

use axum::{
    Router,
    body::{Body, Bytes},
    extract::Request,
    http::{HeaderValue, header},
    middleware::Next,
    response::Response,
};
use http_body::{Body as _, Frame, SizeHint};
use std::{
    pin::Pin,
    sync::atomic::{AtomicBool, Ordering},
    task::{Context, Poll},
};

#[derive(Clone)]
struct Peer(SocketAddr);

impl axum::extract::connect_info::Connected<Peer> for SocketAddr {
    fn connect_info(stream: Peer) -> Self {
        stream.0
    }
}

struct ObservedListener {
    socket: tokio::net::TcpListener,
    name: &'static str,
    failure: tokio::sync::mpsc::UnboundedSender<String>,
}

impl axum_server::Address for Peer {
    type Stream = tokio::net::TcpStream;
    type Listener = ObservedListener;
}

impl axum_server::AddrListener<tokio::net::TcpStream, Peer> for ObservedListener {
    async fn bind_to(_address: Peer) -> std::io::Result<Self> {
        Err(std::io::Error::other(
            "listeners must be bound before serving",
        ))
    }

    async fn accept_stream(&self) -> std::io::Result<(tokio::net::TcpStream, Peer)> {
        match self.socket.accept().await {
            Ok((stream, address)) => Ok((stream, Peer(address))),
            Err(error) => {
                let _ = self.failure.send(format!("{}: {error}", self.name));
                Err(error)
            }
        }
    }

    fn get_local_addr(&self) -> std::io::Result<Peer> {
        self.socket.local_addr().map(Peer)
    }
}

struct Watched {
    inner: Body,
    finished: Arc<AtomicBool>,
}

impl http_body::Body for Watched {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, axum::Error>>> {
        let polled = Pin::new(&mut self.inner).poll_frame(cx);
        let ended = match &polled {
            Poll::Ready(None | Some(Err(_))) => true,
            Poll::Ready(Some(Ok(_))) | Poll::Pending => false,
        };
        if ended || self.inner.is_end_stream() {
            self.finished.store(true, Ordering::Release);
        }
        polled
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.inner.size_hint()
    }
}

/// Tells the client to open a new connection when the answer was sent without the request's
/// body read: the server then closes the connection, and a client that reused it would meet
/// a connection closed under its next request.
async fn close_when_the_body_was_left_unread(request: Request, next: Next) -> Response {
    let (parts, body) = request.into_parts();
    let finished = Arc::new(AtomicBool::new(body.is_end_stream()));
    let watched = Watched {
        inner: body,
        finished: Arc::clone(&finished),
    };
    let mut response = next
        .run(Request::from_parts(parts, Body::new(watched)))
        .await;
    if !finished.load(Ordering::Acquire) {
        response
            .headers_mut()
            .insert(header::CONNECTION, HeaderValue::from_static("close"));
    }
    response
}

pub(crate) struct Bound {
    name: &'static str,
    address: SocketAddr,
    socket: std::net::TcpListener,
    tls: Option<Arc<rustls::ServerConfig>>,
}

impl Bound {
    pub(crate) fn setting(&self) -> String {
        if self.name == "FBX_LISTEN" {
            self.name.to_owned()
        } else {
            format!("FBX_{}_LISTEN", self.name)
        }
    }

    pub(crate) fn address(&self) -> SocketAddr {
        self.address
    }

    /// The same bound socket again, so a standby answers on it until the take and the writer
    /// then serves it with nothing refused in between.
    pub(crate) fn try_clone(&self) -> Result<Self, String> {
        Ok(Self {
            name: self.name,
            address: self.address,
            socket: self
                .socket
                .try_clone()
                .map_err(|error| format!("{}: {error}", self.setting()))?,
            tls: self.tls.clone(),
        })
    }
}

pub(crate) fn routers(
    public: Router,
    roles: impl IntoIterator<Item = &'static str>,
    custody: &Router,
    operator: &Router,
    verifier: &Router,
) -> Result<Vec<Router>, String> {
    let mut routers = vec![public];
    for role in roles {
        routers.push(match role {
            "CUSTODY" => custody.clone(),
            "OPERATOR" => operator.clone(),
            "VERIFIER" => verifier.clone(),
            name => return Err(format!("unknown listener role {name}")),
        });
    }
    Ok(routers)
}

pub(crate) async fn bind(
    settings: Vec<(&'static str, SocketAddr, Option<Arc<rustls::ServerConfig>>)>,
) -> Result<Vec<Bound>, String> {
    let mut listeners = Vec::new();
    for (name, address, tls) in settings {
        let socket = tokio::net::TcpListener::bind(address)
            .await
            .map_err(|error| format!("{name} {address}: {error}"))?
            .into_std()
            .map_err(|error| format!("{name} {address}: {error}"))?;
        let address = socket
            .local_addr()
            .map_err(|error| format!("{name} {address}: {error}"))?;
        listeners.push(Bound {
            name,
            address,
            socket,
            tls,
        });
    }
    Ok(listeners)
}

pub(crate) async fn serve<F>(
    listeners: Vec<Bound>,
    routers: Vec<Router>,
    shutdown: F,
) -> Result<(), String>
where
    F: Future<Output = Result<(), String>>,
{
    if listeners.len() != routers.len() {
        return Err("listener and router counts differ".to_owned());
    }
    let (failure, mut failures) = tokio::sync::mpsc::unbounded_channel();
    let mut prepared = Vec::new();
    for (listener, router) in listeners.into_iter().zip(routers) {
        let name = listener.name;
        let socket = tokio::net::TcpListener::from_std(listener.socket)
            .map_err(|error| format!("{name}: {error}"))?;
        let observed = ObservedListener {
            socket,
            name,
            failure: failure.clone(),
        };
        prepared.push((observed, listener.tls, router));
    }
    let mut tasks = tokio::task::JoinSet::new();
    let mut handles = Vec::new();
    for (observed, tls, router) in prepared {
        let handle = axum_server::Handle::<Peer>::new();
        handles.push(handle.clone());
        let name = observed.name;
        tasks.spawn(async move {
            let service = router
                .layer(axum::middleware::from_fn(
                    close_when_the_body_was_left_unread,
                ))
                .into_make_service_with_connect_info::<SocketAddr>();
            let result = match tls {
                Some(config) => {
                    axum_server::Server::<Peer>::from_listener(observed)
                        .acceptor(axum_server::tls_rustls::RustlsAcceptor::new(
                            axum_server::tls_rustls::RustlsConfig::from_config(config),
                        ))
                        .handle(handle)
                        .serve(service)
                        .await
                }
                None => {
                    axum_server::Server::<Peer>::from_listener(observed)
                        .handle(handle)
                        .serve(service)
                        .await
                }
            };
            result.map_err(|error| format!("{name}: {error}"))?;
            Err::<(), String>(format!("{name} listener stopped"))
        });
    }
    let result = tokio::select! {
        result = shutdown => result,
        Some(error) = failures.recv() => Err(error),
        ended = tasks.join_next() => match ended {
            Some(Ok(result)) => result,
            Some(Err(error)) => Err(format!("listener task failed: {error}")),
            None => Err("no listeners configured".to_owned()),
        },
    };
    for handle in handles {
        handle.shutdown();
    }
    tasks.abort_all();
    while tasks.join_next().await.is_some() {}
    result
}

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

    async fn head_of(stream: &mut tokio::net::TcpStream) -> String {
        use tokio::io::AsyncReadExt;
        let mut seen = Vec::new();
        let mut byte = [0_u8; 1];
        while !seen.ends_with(b"\r\n\r\n") {
            assert_eq!(
                stream.read(&mut byte).await.unwrap(),
                1,
                "the head ended early"
            );
            seen.push(byte[0]);
        }
        String::from_utf8(seen).unwrap().to_ascii_lowercase()
    }

    async fn plain_server(
        router: Router,
    ) -> (
        SocketAddr,
        tokio::sync::oneshot::Sender<()>,
        tokio::task::JoinHandle<Result<(), String>>,
    ) {
        let bound = bind(vec![("public", address(), None)]).await.unwrap();
        let public = bound[0].socket.local_addr().unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let task = tokio::spawn(serve(bound, vec![router], async {
            let _ = stopped.await;
            Ok(())
        }));
        (public, stop, task)
    }

    #[tokio::test]
    async fn a_refusal_sent_before_the_request_body_arrives_closes_the_connection() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let refusing = fbx_api::unavailable::holding(fbx_api::unavailable::State::Standby);
        let (public, stop, task) = plain_server(refusing).await;
        let mut stream = tokio::net::TcpStream::connect(public).await.unwrap();
        stream
            .write_all(b"POST /v1/orders HTTP/1.1\r\nHost: localhost\r\nContent-Length: 5\r\n\r\n")
            .await
            .unwrap();
        let head = head_of(&mut stream).await;
        assert!(head.starts_with("http/1.1 503"), "{head}");
        assert!(head.contains("connection: close"), "{head}");
        let _ = stream.write_all(b"hello").await;
        let mut rest = Vec::new();
        stream.read_to_end(&mut rest).await.unwrap();
        stop.send(()).unwrap();
        task.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn unconfigured_internal_listeners_are_not_served() {
        let bound = bind(vec![("public", address(), None)]).await.unwrap();
        assert_eq!(bound.len(), 1);
        assert_eq!(bound[0].name, "public");
        let public = bound[0].socket.local_addr().unwrap();
        let marked = |path| {
            Router::new().route(
                path,
                axum::routing::get(|| async { StatusCode::NO_CONTENT }),
            )
        };
        let routers = routers(
            marked("/v1/markets"),
            std::iter::empty(),
            &marked("/internal/v1/lease"),
            &marked("/operator/v1/house_address"),
            &marked("/internal/v1/verified_run"),
        )
        .unwrap();
        assert_eq!(routers.len(), 1);
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let task = tokio::spawn(serve(bound, routers, async {
            let _ = stopped.await;
            Ok(())
        }));
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        for (path, expected) in [
            ("/v1/markets", StatusCode::NO_CONTENT),
            ("/internal/v1/lease", StatusCode::NOT_FOUND),
            ("/operator/v1/house_address", StatusCode::NOT_FOUND),
            ("/internal/v1/verified_run", StatusCode::NOT_FOUND),
        ] {
            let response = client
                .get(format!("http://{public}{path}"))
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), expected, "{path}");
        }
        stop.send(()).unwrap();
        task.await.unwrap().unwrap();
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
