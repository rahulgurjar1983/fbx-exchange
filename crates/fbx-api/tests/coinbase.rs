#![doc = "Fetching Coinbase's level-1 book over verified TLS (spec 1 rule 3): a server the client trusts is read; one it does not trust (by the system roots or by the roots it was given), one whose certificate names another host, a plain-HTTP address, an error status and a body that is not a book are refused."]

use std::net::SocketAddr;

use axum::Router;
use axum::http::StatusCode;
use axum::routing::get;
use axum_server::tls_rustls::RustlsConfig;
use fbx_api::{Coinbase, parse_book};

const BOOK: &[u8] = include_bytes!("coinbase_book.json");

struct Server {
    addr: SocketAddr,
    ca: String,
}

async fn serve(status: StatusCode, body: &'static [u8]) -> Server {
    serve_owned(status, body.to_vec()).await
}

async fn serve_owned(status: StatusCode, body: Vec<u8>) -> Server {
    serve_as("localhost", status, body).await
}

async fn serve_as(host: &str, status: StatusCode, body: Vec<u8>) -> Server {
    let ca = rcgen::generate_simple_self_signed(vec![host.to_owned()]).expect("a certificate");
    let cert = ca.cert.pem();
    let key = ca.signing_key.serialize_pem();
    let config = RustlsConfig::from_pem(cert.clone().into_bytes(), key.into_bytes())
        .await
        .expect("a TLS config");
    let app = Router::new().route(
        "/products/BTC-USDT/book",
        get(move || {
            let body = body.clone();
            async move { (status, body) }
        }),
    );
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
    listener
        .set_nonblocking(true)
        .expect("tokio takes a non-blocking listener");
    let addr = listener.local_addr().expect("an address");
    let server = axum_server::from_tcp_rustls(listener, config).expect("a server");
    tokio::spawn(async move { server.serve(app.into_make_service()).await });
    Server { addr, ca: cert }
}

fn url(s: &Server) -> String {
    format!(
        "https://localhost:{}/products/BTC-USDT/book?level=1",
        s.addr.port()
    )
}

#[tokio::test]
async fn a_trusted_server_is_read() {
    let s = serve(StatusCode::OK, BOOK).await;
    let coinbase = Coinbase::with_roots(&url(&s), s.ca.as_bytes()).expect("a client");
    assert_eq!(
        coinbase.fetch().await.expect("read"),
        parse_book(BOOK).expect("the fixture parses")
    );
}

#[tokio::test]
async fn a_server_the_client_does_not_trust_is_refused() {
    let s = serve(StatusCode::OK, BOOK).await;
    let coinbase = Coinbase::new(&url(&s)).expect("a client");
    coinbase
        .fetch()
        .await
        .expect_err("a certificate no system authority signed");
}

#[tokio::test]
async fn a_plain_http_address_is_refused() {
    Coinbase::new("http://api.exchange.coinbase.com/products/BTC-USDT/book?level=1")
        .expect_err("plain HTTP");
}

#[tokio::test]
async fn an_error_status_or_a_body_that_is_not_a_book_is_refused() {
    let s = serve(StatusCode::TOO_MANY_REQUESTS, BOOK).await;
    let coinbase = Coinbase::with_roots(&url(&s), s.ca.as_bytes()).expect("a client");
    coinbase.fetch().await.expect_err("status 429");
    let s = serve(StatusCode::OK, b"{\"message\":\"NotFound\"}").await;
    let coinbase = Coinbase::with_roots(&url(&s), s.ca.as_bytes()).expect("a client");
    coinbase.fetch().await.expect_err("not a book");
}

#[tokio::test]
async fn a_book_in_an_auction_is_read_as_no_quote() {
    let auction = br#"{"bids":[["1.00","1",1]],"asks":[["1.01","1",1]],"auction_mode":true,"time":"2026-11-05T00:00:00Z"}"#;
    let s = serve(StatusCode::OK, auction).await;
    let coinbase = Coinbase::with_roots(&url(&s), s.ca.as_bytes()).expect("a client");
    assert_eq!(coinbase.fetch().await, Ok(None));
}

#[tokio::test]
async fn a_body_over_64_kib_is_refused() {
    let s = serve_owned(StatusCode::OK, vec![b' '; 64 * 1024 + 1]).await;
    let coinbase = Coinbase::with_roots(&url(&s), s.ca.as_bytes()).expect("a client");
    let e = coinbase.fetch().await.expect_err("too large for a book");
    assert!(e.to_string().contains("64 KiB"), "{e}");
}

#[tokio::test]
async fn a_server_signed_by_a_root_outside_the_given_bundle_is_refused() {
    let s = serve(StatusCode::OK, BOOK).await;
    let other = serve(StatusCode::OK, BOOK).await;
    let coinbase = Coinbase::with_roots(&url(&s), other.ca.as_bytes()).expect("a client");
    coinbase
        .fetch()
        .await
        .expect_err("the bundle holds another server's certificate, not this one's");
}

#[tokio::test]
async fn a_certificate_for_another_host_is_refused() {
    let s = serve_as("example.com", StatusCode::OK, BOOK.to_vec()).await;
    let coinbase = Coinbase::with_roots(&url(&s), s.ca.as_bytes()).expect("a client");
    coinbase
        .fetch()
        .await
        .expect_err("a trusted certificate that names example.com, not localhost");
}
