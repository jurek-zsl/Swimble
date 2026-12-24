use crate::{MumbleError, ServerPingInfo};
use std::net::SocketAddr;
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::net::{TcpStream, UdpSocket};
use tokio::runtime::Runtime;
use tokio::time::timeout;

/// Bounded-memory running mean/variance (exponential once 32 samples are in).
#[derive(Default, Clone, Copy, Debug)]
pub struct RollingStat {
    n: u32,
    mean: f32,
    var: f32,
}

impl RollingStat {
    pub fn push(&mut self, x: f32) {
        if !x.is_finite() {
            return;
        }
        self.n = (self.n + 1).min(32);
        let a = 1.0 / self.n as f32;
        let d = x - self.mean;
        self.mean += a * d;
        self.var = (1.0 - a) * (self.var + a * d * d);
    }
    pub fn mean(&self) -> f32 {
        self.mean
    }
    pub fn variance(&self) -> f32 {
        self.var
    }
    pub fn samples(&self) -> u32 {
        self.n
    }
}

/// TCP and UDP latency are independent measurements; neither erases the other.
#[derive(Default, Debug)]
pub struct PingStats {
    pub tcp: RollingStat,
    pub udp: RollingStat,
}

pub fn get_tokio_runtime() -> &'static Runtime {
    static RUNTIME: OnceLock<Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .thread_name("swimble-ping-worker")
            .build()
            .expect("Failed to initialize Tokio runtime for Swimble ping")
    })
}

#[uniffi::export]
pub async fn ping_mumble_server(
    host: String,
    port: u16,
    timeout_ms: u64,
) -> Result<ServerPingInfo, MumbleError> {
    let rt = get_tokio_runtime();
    let handle = rt.spawn(async move { ping_mumble_server_impl(host, port, timeout_ms).await });
    match handle.await {
        Ok(res) => res,
        Err(e) => Err(MumbleError::NetworkError(format!(
            "Ping task failed: {}",
            e
        ))),
    }
}

async fn ping_mumble_server_impl(
    host: String,
    port: u16,
    timeout_ms: u64,
) -> Result<ServerPingInfo, MumbleError> {
    let trimmed = host.trim();
    let no_prefix = trimmed
        .strip_prefix("mumble://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .or_else(|| trimmed.strip_prefix("https://"))
        .unwrap_or(trimmed);

    // If host has :port embedded (e.g. "127.0.0.1:64738" or "server.com:64738")
    let (target_host, target_port) = if let Some((h, p_str)) = no_prefix.rsplit_once(':') {
        if !h.contains(':') || (h.starts_with('[') && h.ends_with(']')) {
            let clean_h = h.trim_matches('[').trim_matches(']');
            if let Ok(parsed_p) = p_str.parse::<u16>() {
                (clean_h, parsed_p)
            } else {
                (clean_h, port)
            }
        } else {
            (no_prefix, port)
        }
    } else {
        (no_prefix, port)
    };

    // First resolve endpoints (via DNS SRV `_mumble._tcp.<host>` if applicable, or direct)
    let endpoints = crate::dns::resolve_mumble_endpoints(target_host, target_port).await;

    // Resolve address list via Tokio DNS lookup for all resolved candidate endpoints
    let mut addrs: Vec<SocketAddr> = Vec::new();
    for ep in &endpoints {
        if let Ok(iter) = tokio::net::lookup_host((ep.host.as_str(), ep.port)).await {
            addrs.extend(iter);
        }
    }

    if addrs.is_empty() {
        return Err(MumbleError::NetworkError(format!(
            "No IP addresses resolved for {}:{}",
            target_host, target_port
        )));
    }

    let probe_timeout = timeout_ms.max(1500);
    if addrs.len() == 1 {
        return probe_address(addrs[0], probe_timeout).await;
    }

    let mut set = tokio::task::JoinSet::new();
    for &addr in &addrs {
        set.spawn(async move { probe_address(addr, probe_timeout).await });
    }

    let mut last_err = MumbleError::NetworkError(format!(
        "Server {}:{} is unreachable",
        target_host, target_port
    ));

    while let Some(res) = set.join_next().await {
        match res {
            Ok(Ok(info)) => {
                set.abort_all();
                return Ok(info);
            }
            Ok(Err(e)) => {
                last_err = e;
            }
            Err(e) => {
                last_err = MumbleError::NetworkError(format!("Probe task error: {}", e));
            }
        }
    }

    Err(last_err)
}

async fn probe_address(addr: SocketAddr, timeout_ms: u64) -> Result<ServerPingInfo, MumbleError> {
    let udp_timeout = Duration::from_millis(timeout_ms.clamp(400, 1000));
    let tcp_timeout = Duration::from_millis(timeout_ms.max(1500));

    let udp_fut = ping_udp_target(addr, udp_timeout);
    let tcp_fut = ping_tcp_target(addr, tcp_timeout);
    tokio::pin!(udp_fut);
    tokio::pin!(tcp_fut);

    tokio::select! {
        udp_res = &mut udp_fut => {
            if let Ok(info) = udp_res {
                return Ok(info);
            }
            // UDP failed (e.g. dropped/firewalled), wait for TCP
            tcp_fut.await
        }
        tcp_res = &mut tcp_fut => {
            if let Ok(tcp_info) = tcp_res {
                // TCP succeeded fast! Give UDP up to 350ms to finish so we might get full stats
                let extra_udp_wait = tokio::time::timeout(Duration::from_millis(350), &mut udp_fut);
                if let Ok(Ok(udp_info)) = extra_udp_wait.await {
                    return Ok(udp_info);
                }
                return Ok(tcp_info);
            }
            // TCP failed, wait for UDP
            udp_fut.await
        }
    }
}

async fn ping_udp_target(
    addr: SocketAddr,
    timeout_dur: Duration,
) -> Result<ServerPingInfo, MumbleError> {
    let bind_addr = if addr.is_ipv6() {
        "[::]:0"
    } else {
        "0.0.0.0:0"
    };
    let socket = UdpSocket::bind(bind_addr)
        .await
        .map_err(|e| MumbleError::NetworkError(format!("Failed to bind UDP socket: {}", e)))?;

    socket.connect(addr).await.map_err(|e| {
        MumbleError::NetworkError(format!("Failed to connect UDP socket to {}: {}", addr, e))
    })?;

    // 12-byte Mumble ping probe: 0u32 + 8-byte timestamp
    let sent_ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;

    let mut probe = [0u8; 12];
    probe[0..4].copy_from_slice(&0u32.to_be_bytes());
    probe[4..12].copy_from_slice(&sent_ts.to_be_bytes());

    let start_instant = Instant::now();
    socket
        .send(&probe)
        .await
        .map_err(|e| MumbleError::NetworkError(format!("Failed to send UDP ping: {}", e)))?;

    let mut buf = [0u8; 128];
    let n = timeout(timeout_dur, socket.recv(&mut buf))
        .await
        .map_err(|_| MumbleError::NetworkError("UDP ping timed out".into()))?
        .map_err(|e| MumbleError::NetworkError(format!("Failed to recv UDP ping reply: {}", e)))?;

    if n < 24 {
        return Err(MumbleError::ProtocolError(format!(
            "UDP ping reply too short: {} bytes (expected 24)",
            n
        )));
    }

    let latency_ms = start_instant.elapsed().as_secs_f32() * 1000.0;

    let version_raw = u32::from_be_bytes(buf[0..4].try_into().unwrap());
    let _ident = u64::from_be_bytes(buf[4..12].try_into().unwrap());
    let current_users = u32::from_be_bytes(buf[12..16].try_into().unwrap());
    let max_users = u32::from_be_bytes(buf[16..20].try_into().unwrap());
    let _bandwidth = u32::from_be_bytes(buf[20..24].try_into().unwrap());

    let major = (version_raw >> 16) & 0xFFFF;
    let minor = (version_raw >> 8) & 0xFF;
    let patch = version_raw & 0xFF;
    let version = format!("{}.{}.{}", major, minor, patch);

    Ok(ServerPingInfo {
        latency_ms,
        current_users,
        max_users,
        version,
    })
}

async fn ping_tcp_target(
    addr: SocketAddr,
    timeout_dur: Duration,
) -> Result<ServerPingInfo, MumbleError> {
    let start_instant = Instant::now();
    let stream = timeout(timeout_dur, TcpStream::connect(addr))
        .await
        .map_err(|_| MumbleError::NetworkError(format!("TCP connection to {} timed out", addr)))?
        .map_err(|e| {
            MumbleError::NetworkError(format!("Failed to connect TCP to {}: {}", addr, e))
        })?;

    let latency_ms = start_instant.elapsed().as_secs_f32() * 1000.0;
    drop(stream);

    Ok(ServerPingInfo {
        latency_ms,
        current_users: 0,
        max_users: 0,
        version: "Online (TCP)".to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Answers one ping the way Murmur does: version, the sender's
    /// timestamp, users, limit, bandwidth.
    fn answer_one_ping() -> u16 {
        let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let port = socket.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let mut probe = [0u8; 64];
            let (n, from) = socket.recv_from(&mut probe).unwrap();
            assert_eq!((n, &probe[..4]), (12, &[0u8; 4][..]));
            let mut reply = vec![0, 1, 5, 9];
            reply.extend_from_slice(&probe[4..12]);
            for value in [7u32, 100, 72_000] {
                reply.extend_from_slice(&value.to_be_bytes());
            }
            socket.send_to(&reply, from).unwrap();
        });
        port
    }

    #[test]
    fn test_ping_outside_tokio_context() {
        let port = answer_one_ping();
        let handle = std::thread::spawn(move || {
            // OS thread without any ambient Tokio reactor
            let fut = ping_mumble_server("127.0.0.1".into(), port, 3000);
            let rt = tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap();
            rt.block_on(fut)
        });
        let res = handle.join().expect("Thread panicked!");
        assert!(
            res.is_ok(),
            "Ping outside tokio context failed: {:?}",
            res.err()
        );
        let info = res.unwrap();
        assert!(info.latency_ms > 0.0);
        assert_eq!((info.current_users, info.max_users), (7, 100));
        assert_eq!(info.version, "1.5.9");
    }
}

#[cfg(test)]
mod stat_tests {
    use super::*;
    #[test]
    fn tcp_and_udp_measurements_are_independent() {
        let mut p = PingStats::default();
        p.tcp.push(20.0);
        p.udp.push(40.0);
        p.udp.push(40.0);
        assert_eq!(p.tcp.mean(), 20.0);
        assert_eq!(p.udp.mean(), 40.0);
        assert_eq!(p.udp.variance(), 0.0);
        assert_eq!(p.tcp.samples(), 1);
    }
    #[test]
    fn rolling_stat_ignores_non_finite_and_stays_bounded() {
        let mut r = RollingStat::default();
        r.push(f32::NAN);
        assert_eq!(r.samples(), 0);
        for i in 0..1000 {
            r.push(10.0 + (i % 2) as f32);
        }
        assert_eq!(r.samples(), 32);
        assert!((r.mean() - 10.5).abs() < 0.2);
        assert!(r.variance() > 0.0 && r.variance() < 1.0);
    }
}
