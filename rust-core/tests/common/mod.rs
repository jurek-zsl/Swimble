//! The Murmur servers the live tests use.
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

/// The port of the ordinary test server: `SWIMBLE_MURMUR_PORT`, or 64738.
/// Fails at once, saying what to do, when nothing answers there.
pub fn require_murmur() -> u16 {
    let port = std::env::var("SWIMBLE_MURMUR_PORT")
        .map(|p| p.parse().expect("SWIMBLE_MURMUR_PORT is a port"))
        .unwrap_or(64738);
    require(port, "Start one with scripts/murmur.sh start.");
    port
}

/// The disposable server that tests may change, on 64739.
#[allow(dead_code)]
pub fn require_admin_murmur() {
    require(64739, "Run scripts/test_acl.sh, which starts one.");
}

fn require(port: u16, remedy: &str) {
    let address = SocketAddr::from(([127, 0, 0, 1], port));
    if let Err(error) = TcpStream::connect_timeout(&address, Duration::from_secs(3)) {
        panic!("No Murmur test server on {address} ({error}). {remedy}");
    }
}
