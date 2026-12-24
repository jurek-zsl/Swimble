use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, Error as RustlsError, SignatureScheme};
use std::sync::Arc;
use tokio::net::TcpStream;
use tokio_rustls::client::TlsStream;
use tokio_rustls::TlsConnector;

/// An explicit pin is scoped to the original host and port by the caller. A pin
/// replaces PKI validation for private servers, but never handshake signatures.
#[derive(Debug)]
pub struct ServerIdentityVerifier {
    platform: rustls_platform_verifier::Verifier,
    pin: Option<String>,
    failure: Arc<std::sync::Mutex<Option<crate::ServerIdentityChallenge>>>,
    host: String,
    port: u16,
}

pub fn certificate_fingerprint(cert: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(cert)
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(":")
}

impl ServerCertVerifier for ServerIdentityVerifier {
    fn verify_server_cert(
        &self,
        cert: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        name: &ServerName<'_>,
        ocsp: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, RustlsError> {
        let fingerprint = certificate_fingerprint(cert.as_ref());
        let result = if let Some(pin) = &self.pin {
            if pin == &fingerprint {
                Ok(ServerCertVerified::assertion())
            } else {
                Err(RustlsError::General(
                    "The server certificate has changed".into(),
                ))
            }
        } else {
            self.platform
                .verify_server_cert(cert, intermediates, name, ocsp, now)
        };
        if let Err(error) = &result {
            let chain: Vec<&[u8]> = std::iter::once(cert.as_ref())
                .chain(intermediates.iter().map(|c| c.as_ref()))
                .collect();
            *self.failure.lock().unwrap() = Some(crate::ServerIdentityChallenge {
                chain: crate::certinfo::parse_chain(&chain),
                host: self.host.clone(),
                port: self.port,
                fingerprint,
                previous_fingerprint: self.pin.clone(),
                reason: error.to_string(),
            });
        }
        result
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        self.platform.verify_tls12_signature(message, cert, dss)
    }
    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        self.platform.verify_tls13_signature(message, cert, dss)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.platform.supported_verify_schemes()
    }
}

pub fn create_tls_connector(
    client_cert_pem: Option<&str>,
    client_key_pem: Option<&str>,
    host: &str,
    port: u16,
    pin: Option<String>,
    failure: Arc<std::sync::Mutex<Option<crate::ServerIdentityChallenge>>>,
) -> std::io::Result<TlsConnector> {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();

    let builder = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|e| std::io::Error::other(format!("TLS protocol version error: {:?}", e)))?
    .dangerous()
    .with_custom_certificate_verifier(Arc::new(ServerIdentityVerifier {
        platform: rustls_platform_verifier::Verifier::new(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .map_err(std::io::Error::other)?,
        pin,
        failure,
        host: host.into(),
        port,
    }));

    let config = if let (Some(cert_pem), Some(key_pem)) = (client_cert_pem, client_key_pem) {
        if !cert_pem.trim().is_empty() && !key_pem.trim().is_empty() {
            let cert_chain: Vec<CertificateDer<'static>> =
                CertificateDer::pem_slice_iter(cert_pem.as_bytes())
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| {
                        std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            format!("Invalid client cert PEM: {:?}", e),
                        )
                    })?;
            let key_der: PrivateKeyDer<'static> = PrivateKeyDer::from_pem_slice(key_pem.as_bytes())
                .map_err(|e| {
                    std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        format!("Invalid client key PEM: {:?}", e),
                    )
                })?;
            builder
                .with_client_auth_cert(cert_chain, key_der)
                .map_err(|e| {
                    std::io::Error::other(format!(
                        "Failed to configure client certificate auth: {:?}",
                        e
                    ))
                })?
        } else {
            builder.with_no_client_auth()
        }
    } else {
        builder.with_no_client_auth()
    };

    Ok(TlsConnector::from(Arc::new(config)))
}

/// How the TCP connection reaches the server.
#[derive(uniffi::Enum, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ProxyKind {
    #[default]
    None,
    /// HTTP `CONNECT`.
    Http,
    Socks5,
}

/// The proxy resolves the server's name, and voice is tunneled through TCP
/// (as in Mumble): neither kind carries the encrypted UDP stream.
#[derive(uniffi::Record, Clone, Default, PartialEq)]
pub struct ProxyConfig {
    pub kind: ProxyKind,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: String,
}

impl ProxyConfig {
    pub fn is_active(&self) -> bool {
        self.kind != ProxyKind::None
    }
}

// Never prints the credentials.
impl std::fmt::Debug for ProxyConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "ProxyConfig({:?}, {}:{})",
            self.kind, self.host, self.port
        )
    }
}

/// Head start of each address before the next one is tried in parallel
/// (RFC 8305).
const ADDRESS_STAGGER: std::time::Duration = std::time::Duration::from_millis(250);

/// Alternate address families, starting with the family of the first entry.
fn interleave_families(addrs: Vec<std::net::SocketAddr>) -> Vec<std::net::SocketAddr> {
    let first_v6 = addrs.first().is_some_and(|a| a.is_ipv6());
    let (mut a, mut b): (std::collections::VecDeque<_>, std::collections::VecDeque<_>) =
        addrs.into_iter().partition(|x| x.is_ipv6() == first_v6);
    let mut out = Vec::new();
    while !a.is_empty() || !b.is_empty() {
        out.extend(a.pop_front());
        out.extend(b.pop_front());
    }
    out
}

/// Connect to whichever address answers first; a dead address or family
/// delays the connection only by the stagger.
pub async fn race_connect(addrs: Vec<std::net::SocketAddr>) -> std::io::Result<TcpStream> {
    let mut queue = interleave_families(addrs).into_iter();
    let mut attempts = tokio::task::JoinSet::new();
    let mut last_error =
        std::io::Error::new(std::io::ErrorKind::NotFound, "no address for this host");
    let mut exhausted = false;
    loop {
        if !exhausted {
            match queue.next() {
                Some(addr) => {
                    attempts.spawn(TcpStream::connect(addr));
                }
                None => exhausted = true,
            }
        }
        if attempts.is_empty() {
            if exhausted {
                return Err(last_error);
            }
            continue;
        }
        let stagger = async {
            if exhausted {
                std::future::pending::<()>().await;
            } else {
                tokio::time::sleep(ADDRESS_STAGGER).await;
            }
        };
        tokio::select! {
            result = attempts.join_next() => match result {
                // Dropping the set cancels the other attempts.
                Some(Ok(Ok(stream))) => return Ok(stream),
                Some(Ok(Err(e))) => last_error = e,
                Some(Err(e)) => last_error = std::io::Error::other(e),
                None => {}
            },
            _ = stagger => {}
        }
    }
}

/// Ask macOS and the network to deliver this socket's packets before others,
/// as phone calls are. A network that ignores it treats them as usual.
pub(crate) fn prioritize(socket: &impl std::os::fd::AsRawFd, ipv6: bool) {
    /// DSCP 46, "expedited forwarding".
    const VOICE: libc::c_int = 46 << 2;
    let set = |level, option, value: libc::c_int| unsafe {
        libc::setsockopt(
            socket.as_raw_fd(),
            level,
            option,
            std::ptr::from_ref(&value).cast(),
            size_of::<libc::c_int>() as libc::socklen_t,
        )
    };
    let marked = if ipv6 {
        set(libc::IPPROTO_IPV6, libc::IPV6_TCLASS, VOICE)
    } else {
        set(libc::IPPROTO_IP, libc::IP_TOS, VOICE)
    };
    #[cfg(target_vendor = "apple")]
    {
        const SO_NET_SERVICE_TYPE: libc::c_int = 0x1116;
        const NET_SERVICE_TYPE_VO: libc::c_int = 4;
        set(libc::SOL_SOCKET, SO_NET_SERVICE_TYPE, NET_SERVICE_TYPE_VO);
    }
    if marked != 0 {
        let e = std::io::Error::last_os_error();
        crate::log!("[network] voice can't be prioritized: {e}");
    }
}

async fn connect_direct(host: &str, port: u16) -> std::io::Result<TcpStream> {
    let addrs = tokio::net::lookup_host((host, port)).await?.collect();
    race_connect(addrs).await
}

fn proxy_error(message: impl Into<String>) -> std::io::Error {
    std::io::Error::other(format!("Proxy: {}", message.into()))
}

/// Open a tunnel to `host:port` through `proxy`. The host name is sent to the
/// proxy, never resolved locally.
async fn connect_via_proxy(
    proxy: &ProxyConfig,
    host: &str,
    port: u16,
) -> std::io::Result<TcpStream> {
    let mut stream = connect_direct(proxy.host.trim(), proxy.port)
        .await
        .map_err(|e| {
            proxy_error(format!(
                "could not reach {}:{}: {e}",
                proxy.host, proxy.port
            ))
        })?;
    match proxy.kind {
        ProxyKind::None => {}
        ProxyKind::Http => http_connect(&mut stream, proxy, host, port).await?,
        ProxyKind::Socks5 => socks5_connect(&mut stream, proxy, host, port).await?,
    }
    Ok(stream)
}

async fn http_connect(
    stream: &mut TcpStream,
    proxy: &ProxyConfig,
    host: &str,
    port: u16,
) -> std::io::Result<()> {
    use base64::Engine;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    if host.contains(|c: char| c.is_control() || c.is_whitespace()) {
        return Err(proxy_error("invalid server name"));
    }
    let authority = if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    };
    let mut request = format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n");
    if !proxy.username.is_empty() {
        let credentials = base64::engine::general_purpose::STANDARD
            .encode(format!("{}:{}", proxy.username, proxy.password));
        request.push_str(&format!("Proxy-Authorization: Basic {credentials}\r\n"));
    }
    request.push_str("\r\n");
    stream.write_all(request.as_bytes()).await?;
    // Byte by byte: anything after the header already belongs to TLS.
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() > 16 * 1024 {
            return Err(proxy_error("oversized reply"));
        }
        head.push(stream.read_u8().await?);
    }
    let status = String::from_utf8_lossy(&head);
    let status = status.lines().next().unwrap_or_default();
    match status.split_whitespace().nth(1) {
        Some(code) if code.len() == 3 && code.starts_with('2') => Ok(()),
        Some("407") => Err(proxy_error("the user name or password was not accepted")),
        _ => Err(proxy_error(format!(
            "refused the connection ({})",
            status
                .chars()
                .filter(|c| !c.is_control())
                .take(120)
                .collect::<String>()
        ))),
    }
}

async fn socks5_connect(
    stream: &mut TcpStream,
    proxy: &ProxyConfig,
    host: &str,
    port: u16,
) -> std::io::Result<()> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let login = !proxy.username.is_empty();
    stream
        .write_all(if login { &[5, 2, 0, 2] } else { &[5, 1, 0] })
        .await?;
    let mut reply = [0u8; 2];
    stream.read_exact(&mut reply).await?;
    match reply {
        [5, 0] => {}
        [5, 2] if login => {
            let (user, pass) = (proxy.username.as_bytes(), proxy.password.as_bytes());
            if user.len() > 255 || pass.len() > 255 {
                return Err(proxy_error("the user name or password is too long"));
            }
            let mut request = vec![1, user.len() as u8];
            request.extend_from_slice(user);
            request.push(pass.len() as u8);
            request.extend_from_slice(pass);
            stream.write_all(&request).await?;
            stream.read_exact(&mut reply).await?;
            if reply[1] != 0 {
                return Err(proxy_error("the user name or password was not accepted"));
            }
        }
        [5, _] => return Err(proxy_error("requires a login")),
        _ => return Err(proxy_error("is not a SOCKS5 proxy")),
    }
    let mut request = vec![5, 1, 0];
    match host.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(ip)) => {
            request.push(1);
            request.extend_from_slice(&ip.octets());
        }
        Ok(std::net::IpAddr::V6(ip)) => {
            request.push(4);
            request.extend_from_slice(&ip.octets());
        }
        Err(_) if (1..=255).contains(&host.len()) => {
            request.push(3);
            request.push(host.len() as u8);
            request.extend_from_slice(host.as_bytes());
        }
        Err(_) => return Err(proxy_error("invalid server name")),
    }
    request.extend_from_slice(&port.to_be_bytes());
    stream.write_all(&request).await?;
    let mut head = [0u8; 4];
    stream.read_exact(&mut head).await?;
    if head[0] != 5 || head[1] != 0 {
        let reason = match head[1] {
            2 => "the connection is not allowed",
            3 => "network unreachable",
            4 => "host unreachable",
            5 => "connection refused",
            6 => "timed out",
            _ => "could not connect to the server",
        };
        return Err(proxy_error(reason));
    }
    // The bound address, which is not needed.
    let length = match head[3] {
        1 => 4,
        4 => 16,
        3 => stream.read_u8().await? as usize,
        _ => return Err(proxy_error("sent an invalid reply")),
    };
    let mut rest = vec![0u8; length + 2];
    stream.read_exact(&mut rest).await?;
    Ok(())
}

/// Whether this device still has the address: only then can a socket use it.
pub fn is_local(address: std::net::SocketAddr) -> bool {
    let mut any_port = address;
    any_port.set_port(0);
    !matches!(std::net::UdpSocket::bind(any_port),
        Err(e) if e.kind() == std::io::ErrorKind::AddrNotAvailable)
}

/// Connect to `host:port` (through `proxy`) and start TLS. The certificate is
/// always checked for `identity_host`, the server the user asked for.
#[allow(clippy::too_many_arguments)]
pub async fn connect_tls(
    host: &str,
    port: u16,
    client_cert_pem: Option<&str>,
    client_key_pem: Option<&str>,
    identity_host: &str,
    identity_port: u16,
    pin: Option<String>,
    failure: Arc<std::sync::Mutex<Option<crate::ServerIdentityChallenge>>>,
    proxy: &ProxyConfig,
) -> std::io::Result<TlsStream<TcpStream>> {
    let connector = create_tls_connector(
        client_cert_pem,
        client_key_pem,
        identity_host,
        identity_port,
        pin,
        failure,
    )?;
    let tcp_stream = if proxy.is_active() {
        connect_via_proxy(proxy, host, port).await?
    } else {
        connect_direct(host, port).await?
    };
    // Pings, commands and tunneled voice are small: never wait to batch them.
    let _ = tcp_stream.set_nodelay(true);
    let server_name =
        ServerName::try_from(identity_host.to_string()).map_err(std::io::Error::other)?;
    connector.connect(server_name, tcp_stream).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_its_own_addresses() {
        assert!(is_local("127.0.0.1:64738".parse().unwrap()));
        assert!(is_local("[::1]:64738".parse().unwrap()));
        // Reserved for documentation: no device has them.
        assert!(!is_local("192.0.2.1:64738".parse().unwrap()));
        assert!(!is_local("[2001:db8::1]:64738".parse().unwrap()));
    }

    #[test]
    fn voice_packets_are_marked() {
        use std::os::fd::AsRawFd;
        for (address, ipv6, level, option) in [
            ("127.0.0.1:0", false, libc::IPPROTO_IP, libc::IP_TOS),
            ("[::1]:0", true, libc::IPPROTO_IPV6, libc::IPV6_TCLASS),
        ] {
            let socket = std::net::UdpSocket::bind(address).unwrap();
            prioritize(&socket, ipv6);
            let mut value: libc::c_int = 0;
            let mut size = size_of::<libc::c_int>() as libc::socklen_t;
            let result = unsafe {
                libc::getsockopt(
                    socket.as_raw_fd(),
                    level,
                    option,
                    std::ptr::from_mut(&mut value).cast(),
                    &mut size,
                )
            };
            assert_eq!((result, value), (0, 0xB8), "{address}");
            // It still sends.
            let to = socket.local_addr().unwrap();
            assert_eq!(socket.send_to(b"x", to).unwrap(), 1);
        }
    }
    use std::net::SocketAddr;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn addr(s: &str) -> SocketAddr {
        s.parse().unwrap()
    }

    #[test]
    fn families_alternate() {
        let got = interleave_families(vec![
            addr("[::1]:1"),
            addr("[::2]:1"),
            addr("[::3]:1"),
            addr("1.1.1.1:1"),
        ]);
        assert_eq!(
            got,
            vec![
                addr("[::1]:1"),
                addr("1.1.1.1:1"),
                addr("[::2]:1"),
                addr("[::3]:1")
            ]
        );
    }

    #[tokio::test]
    async fn a_dead_address_does_not_block_the_next_one() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let good = listener.local_addr().unwrap();
        // A refused port and a blackhole (TEST-NET-1).
        let refused = {
            let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
            l.local_addr().unwrap()
        };
        let start = std::time::Instant::now();
        let stream = race_connect(vec![addr("192.0.2.1:9"), refused, good])
            .await
            .unwrap();
        assert_eq!(stream.peer_addr().unwrap(), good);
        assert!(start.elapsed() < std::time::Duration::from_secs(3));
        assert!(race_connect(vec![refused]).await.is_err());
        assert!(race_connect(vec![]).await.is_err());
    }

    fn proxy(kind: ProxyKind, at: SocketAddr, user: &str) -> ProxyConfig {
        ProxyConfig {
            kind,
            host: at.ip().to_string(),
            port: at.port(),
            username: user.into(),
            password: if user.is_empty() { "" } else { "secret" }.into(),
        }
    }

    #[tokio::test]
    async fn http_proxy_gets_the_name_and_credentials() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut buf = vec![0; 1024];
            let n = s.read(&mut buf).await.unwrap();
            // The tunnel's first bytes arrive together with the reply.
            s.write_all(b"HTTP/1.1 200 OK\r\nX: y\r\n\r\nhello")
                .await
                .unwrap();
            String::from_utf8(buf[..n].to_vec()).unwrap()
        });
        let mut s = connect_via_proxy(&proxy(ProxyKind::Http, at, "ann"), "voice.example", 64738)
            .await
            .unwrap();
        let mut hello = [0u8; 5];
        s.read_exact(&mut hello).await.unwrap();
        assert_eq!(&hello, b"hello");
        let request = server.await.unwrap();
        assert!(request.starts_with("CONNECT voice.example:64738 HTTP/1.1\r\n"));
        assert!(request.contains("Proxy-Authorization: Basic YW5uOnNlY3JldA==\r\n"));
    }

    #[tokio::test]
    async fn http_proxy_refusal_is_reported() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut buf = vec![0; 1024];
            let _ = s.read(&mut buf).await.unwrap();
            s.write_all(b"HTTP/1.1 407 Auth\r\n\r\n").await.unwrap();
        });
        let e = connect_via_proxy(&proxy(ProxyKind::Http, at, ""), "x", 1)
            .await
            .unwrap_err();
        assert!(e.to_string().contains("not accepted"), "{e}");
    }

    #[tokio::test]
    async fn socks5_with_login_sends_the_name() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut greeting = [0u8; 4];
            s.read_exact(&mut greeting).await.unwrap();
            assert_eq!(greeting, [5, 2, 0, 2]);
            s.write_all(&[5, 2]).await.unwrap();
            let mut login = [0u8; 12];
            s.read_exact(&mut login).await.unwrap();
            assert_eq!(&login, b"\x01\x03ann\x06secret");
            s.write_all(&[1, 0]).await.unwrap();
            let mut request = [0u8; 20];
            s.read_exact(&mut request).await.unwrap();
            assert_eq!(&request[..5], &[5, 1, 0, 3, 13]);
            assert_eq!(&request[5..18], b"voice.example");
            assert_eq!(request[18..], 64738u16.to_be_bytes());
            // Bound address as a domain name, then tunnel data.
            s.write_all(b"\x05\x00\x00\x03\x02ab\x00\x01hello")
                .await
                .unwrap();
        });
        let mut s = connect_via_proxy(&proxy(ProxyKind::Socks5, at, "ann"), "voice.example", 64738)
            .await
            .unwrap();
        let mut hello = [0u8; 5];
        s.read_exact(&mut hello).await.unwrap();
        assert_eq!(&hello, b"hello");
        server.await.unwrap();
    }

    #[tokio::test]
    async fn socks5_errors_are_explained() {
        for (reply, expected) in [
            (&[5u8, 0xFF][..], "requires a login"),
            (&[4u8, 0][..], "not a SOCKS5"),
            (&[5u8, 0, 5, 5, 0, 1][..], "connection refused"),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let at = listener.local_addr().unwrap();
            tokio::spawn(async move {
                let (mut s, _) = listener.accept().await.unwrap();
                s.write_all(reply).await.unwrap();
                let mut sink = Vec::new();
                let _ = s.read_to_end(&mut sink).await;
            });
            let e = connect_via_proxy(&proxy(ProxyKind::Socks5, at, ""), "x", 1)
                .await
                .unwrap_err();
            assert!(e.to_string().contains(expected), "{e}");
        }
    }

    #[test]
    fn credentials_are_not_printed() {
        let p = proxy(ProxyKind::Http, addr("1.1.1.1:1"), "ann");
        assert!(!format!("{p:?}").contains("secret"));
    }
}
