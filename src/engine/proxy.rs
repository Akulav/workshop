//! The boxes' only way out: a small HTTP proxy, one Unix socket per box.
//!
//! A box has no network of its own. Its tools (Claude Code, git, npm, cargo,
//! pip, curl) use `HTTPS_PROXY`, which points at a relay in the box that ends
//! here. This proxy looks the name up itself and connects only if every
//! address is on the public internet, on port 443 or 80. Your server, its
//! websites, AutoNode's dashboard and your home network are refused.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::Path;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, UnixListener, UnixStream};
use tokio::task::JoinHandle;

const MAX_HEAD: usize = 32 * 1024;

/// Addresses a box may never reach.
pub fn forbidden(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => forbidden_v4(v4),
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return forbidden_v4(v4);
            }
            let s = v6.segments();
            // NAT64 (64:ff9b::/96) and 6to4 (2002::/16) carry an IPv4 address inside.
            if s[0] == 0x64 && s[1] == 0xff9b && s[2..6] == [0, 0, 0, 0] {
                return forbidden_v4(Ipv4Addr::new((s[6] >> 8) as u8, s[6] as u8, (s[7] >> 8) as u8, s[7] as u8));
            }
            if s[0] == 0x2002 {
                return forbidden_v4(Ipv4Addr::new((s[1] >> 8) as u8, s[1] as u8, (s[2] >> 8) as u8, s[2] as u8));
            }
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (s[0] & 0xfe00) == 0xfc00 // unique local
                || (s[0] & 0xffc0) == 0xfe80 // link-local
                || (s[0] & 0xffc0) == 0xfec0 // site-local (old)
                || v6 == Ipv6Addr::new(0, 0, 0, 0, 0, 0, 0, 1)
                || s[0] == 0x2001 && s[1] == 0x0db8 // documentation
                || s[0..6] == [0, 0, 0, 0, 0, 0] // IPv4-compatible (old)
        }
    }
}

fn forbidden_v4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    ip.is_unspecified()
        || ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_multicast()
        || ip.is_documentation()
        || o[0] == 0 // "this network"
        || (o[0] == 100 && (o[1] & 0xc0) == 64) // shared address space (CGNAT, Tailscale)
        || (o[0] == 192 && o[1] == 0 && o[2] == 0) // IETF protocol assignments
        || (o[0] == 198 && (o[1] & 0xfe) == 18) // benchmarking
        || o[0] >= 240 // reserved
}

/// Listen on `path` for this box until the returned task is aborted.
pub fn serve(path: &Path) -> std::io::Result<JoinHandle<()>> {
    let _ = std::fs::remove_file(path);
    let listener = UnixListener::bind(path)?;
    Ok(tokio::spawn(async move {
        while let Ok((conn, _)) = listener.accept().await {
            tokio::spawn(async move {
                let _ = tokio::time::timeout(Duration::from_secs(6 * 3600), handle(conn)).await;
            });
        }
    }))
}

async fn refuse(mut conn: UnixStream, code: &str, why: &str) {
    let body = format!("{why}\n");
    let msg = format!(
        "HTTP/1.1 {code}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = conn.write_all(msg.as_bytes()).await;
}

async fn handle(mut conn: UnixStream) {
    // Read the request head.
    let mut head = Vec::with_capacity(1024);
    let mut buf = [0u8; 4096];
    let end = loop {
        if let Some(i) = head.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
        if head.len() > MAX_HEAD {
            return refuse(conn, "431 Request Header Fields Too Large", "Request too large.").await;
        }
        match tokio::time::timeout(Duration::from_secs(30), conn.read(&mut buf)).await {
            Ok(Ok(0)) | Ok(Err(_)) | Err(_) => return,
            Ok(Ok(n)) => head.extend_from_slice(&buf[..n]),
        }
    };
    let rest = head.split_off(end);
    let Ok(text) = std::str::from_utf8(&head) else {
        return refuse(conn, "400 Bad Request", "Bad request.").await;
    };
    let mut lines = text.split("\r\n");
    let first = lines.next().unwrap_or("");
    let mut parts = first.split(' ');
    let (Some(method), Some(target), Some(version)) = (parts.next(), parts.next(), parts.next()) else {
        return refuse(conn, "400 Bad Request", "Bad request.").await;
    };

    let connect = method.eq_ignore_ascii_case("CONNECT");
    let (host, port, path) = if connect {
        match split_host_port(target, 443) {
            Some((h, p)) => (h, p, String::new()),
            None => return refuse(conn, "400 Bad Request", "Bad CONNECT target.").await,
        }
    } else {
        let Some(after) = target.strip_prefix("http://") else {
            return refuse(conn, "400 Bad Request", "Only http:// addresses or CONNECT go through this proxy.").await;
        };
        let (authority, path) = match after.find('/') {
            Some(i) => (&after[..i], after[i..].to_string()),
            None => (after, "/".to_string()),
        };
        match split_host_port(authority, 80) {
            Some((h, p)) => (h, p, path),
            None => return refuse(conn, "400 Bad Request", "Bad address.").await,
        }
    };
    if port != 443 && port != 80 {
        return refuse(conn, "403 Forbidden", "Workshop boxes may only use ports 443 and 80.").await;
    }

    let addr = match resolve(&host, port).await {
        Ok(a) => a,
        Err(why) => {
            eprintln!("proxy: refused {host}:{port}: {why}");
            return refuse(conn, "403 Forbidden", &why).await;
        }
    };
    let mut upstream = match tokio::time::timeout(Duration::from_secs(15), TcpStream::connect(addr)).await {
        Ok(Ok(s)) => s,
        _ => return refuse(conn, "502 Bad Gateway", &format!("Couldn't connect to {host}.")).await,
    };

    if connect {
        if conn.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n").await.is_err() {
            return;
        }
        if !rest.is_empty() && upstream.write_all(&rest).await.is_err() {
            return;
        }
    } else {
        // Plain http: send the request on with a normal path, one request per connection.
        let mut out = format!("{method} {path} {version}\r\n");
        for l in lines.filter(|l| !l.is_empty()) {
            let name = l.split(':').next().unwrap_or("").trim().to_ascii_lowercase();
            if matches!(name.as_str(), "proxy-connection" | "proxy-authorization" | "connection" | "keep-alive") {
                continue;
            }
            out.push_str(l);
            out.push_str("\r\n");
        }
        out.push_str("Connection: close\r\n\r\n");
        if upstream.write_all(out.as_bytes()).await.is_err() || upstream.write_all(&rest).await.is_err() {
            return;
        }
    }
    let _ = tokio::io::copy_bidirectional(&mut conn, &mut upstream).await;
}

fn split_host_port(s: &str, default: u16) -> Option<(String, u16)> {
    let (host, port) = if let Some(v6) = s.strip_prefix('[') {
        let (h, rest) = v6.split_once(']')?;
        let port = match rest.strip_prefix(':') {
            Some(p) => p.parse().ok()?,
            None if rest.is_empty() => default,
            None => return None,
        };
        (h.to_string(), port)
    } else {
        match s.rsplit_once(':') {
            Some((h, p)) => (h.to_string(), p.parse().ok()?),
            None => (s.to_string(), default),
        }
    };
    let ok = !host.is_empty()
        && host.len() <= 253
        && host.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-' || b == b':' || b == b'_');
    ok.then_some((host.to_ascii_lowercase(), port))
}

/// Look the name up once and pick an address. If any address is forbidden
/// the name is refused, so DNS tricks can't slip a private address through.
async fn resolve(host: &str, port: u16) -> Result<SocketAddr, String> {
    let blocked = || format!("Workshop blocks {host}: boxes may only reach the internet, not your server or network.");
    if let Ok(ip) = host.parse::<IpAddr>() {
        return if forbidden(ip) { Err(blocked()) } else { Ok(SocketAddr::new(ip, port)) };
    }
    if host == "localhost" || host.ends_with(".localhost") || host.ends_with(".local") || host.ends_with(".internal") {
        return Err(blocked());
    }
    let addrs: Vec<SocketAddr> = tokio::time::timeout(Duration::from_secs(10), tokio::net::lookup_host((host, port)))
        .await
        .map_err(|_| format!("Looking up {host} took too long."))?
        .map_err(|_| format!("Couldn't find {host}."))?
        .collect();
    if addrs.is_empty() {
        return Err(format!("Couldn't find {host}."));
    }
    if addrs.iter().any(|a| forbidden(a.ip())) {
        return Err(blocked());
    }
    // Prefer IPv4: many home connections have no working IPv6.
    Ok(addrs.iter().find(|a| a.is_ipv4()).copied().unwrap_or(addrs[0]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(s: &str) -> bool {
        forbidden(s.parse().unwrap())
    }

    #[test]
    fn blocks_private_and_local() {
        for ip in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "192.168.1.1",
            "100.100.1.1",
            "169.254.1.1",
            "0.0.0.0",
            "224.0.0.1",
            "255.255.255.255",
            "::1",
            "fd00::1",
            "fe80::1",
            "::ffff:192.168.1.1",
            "64:ff9b::c0a8:0101",
            "2002:c0a8:0101::1",
        ] {
            assert!(f(ip), "{ip} should be blocked");
        }
    }

    #[test]
    fn allows_public() {
        for ip in ["140.82.112.3", "1.1.1.1", "160.79.104.10", "2606:4700::1111"] {
            assert!(!f(ip), "{ip} should be allowed");
        }
    }

    #[test]
    fn host_ports() {
        assert_eq!(split_host_port("github.com:443", 80), Some(("github.com".into(), 443)));
        assert_eq!(split_host_port("Example.org", 80), Some(("example.org".into(), 80)));
        assert_eq!(split_host_port("[::1]:443", 80), Some(("::1".into(), 443)));
        assert_eq!(split_host_port("a b:1", 80), None);
    }

    #[tokio::test]
    async fn refuses_localhost_names() {
        assert!(resolve("localhost", 443).await.is_err());
        assert!(resolve("127.0.0.1", 443).await.is_err());
        assert!(resolve("printer.local", 80).await.is_err());
    }
}
