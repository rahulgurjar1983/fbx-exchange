#![doc = "A test's own loopback address (fbx-exchange issue #479): a fixed port on a loopback address no other process uses, below the range the kernel hands out, so nothing takes it between the test choosing it and the binary binding it."]

use std::io::ErrorKind;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};

fn ephemeral_range() -> (u16, u16) {
    let range = std::fs::read_to_string("/proc/sys/net/ipv4/ip_local_port_range")
        .expect("the kernel's ephemeral port range");
    let mut ends = range
        .split_whitespace()
        .map(|end| end.parse::<u16>().expect("a port"));
    let low = ends.next().expect("a low end");
    let high = ends.next().expect("a high end");
    (low, high)
}

#[test]
fn an_own_address_is_on_a_port_the_kernel_never_hands_out() {
    let (low, high) = ephemeral_range();
    for _ in 0..3 {
        let own = fbx_test_db::own_loopback();
        assert!(own.ip().is_loopback(), "{own}");
        assert!(
            !(low..=high).contains(&own.port()),
            "{own}: outside the ephemeral range {low}-{high}, so no bind to port 0 and no outgoing connection is given its port"
        );
        assert!(own.port() >= 1024, "{own}: not a privileged port");
    }
}

#[test]
fn an_own_address_is_not_the_shared_loopback_and_carries_the_process_id() {
    let own = fbx_test_db::own_loopback();
    let IpAddr::V4(ip) = own.ip() else {
        panic!("{own} is IPv4");
    };
    assert_ne!(ip, Ipv4Addr::LOCALHOST, "{own}");
    let [first, a, b, c] = ip.octets();
    assert_eq!(first, 127, "{own}");
    assert!(
        a >= 64,
        "{own}: away from 127.0.0.0/16, where other programs bind"
    );
    let pid = std::process::id();
    let from_address = (u32::from(a - 64) << 16) | (u32::from(b) << 8) | u32::from(c);
    assert_eq!(from_address, pid, "{own}: one address per live process");
}

#[test]
fn a_port_taken_on_the_shared_loopback_between_choice_and_bind_does_not_stop_the_bind() {
    let own = fbx_test_db::own_loopback();
    let intruder = TcpListener::bind(SocketAddr::new(Ipv4Addr::LOCALHOST.into(), own.port()))
        .expect("another process takes the same port number on 127.0.0.1");
    let server = TcpListener::bind(own).expect("the own address still binds");
    assert_eq!(server.local_addr().expect("an address"), own);
    drop(intruder);
}

#[test]
fn every_own_address_binds_while_the_ones_before_it_are_held() {
    let held: Vec<TcpListener> = (0..8)
        .map(|_| {
            let own = fbx_test_db::own_loopback();
            TcpListener::bind(own).unwrap_or_else(|e| panic!("{own}: {e}"))
        })
        .collect();
    assert_eq!(held.len(), 8);
}

#[test]
fn a_connection_to_an_unbound_own_address_is_refused() {
    let own = fbx_test_db::own_loopback();
    let refused = TcpStream::connect(own).expect_err("nothing listens there");
    assert_eq!(
        refused.kind(),
        ErrorKind::ConnectionRefused,
        "{own}: {refused}"
    );
}
