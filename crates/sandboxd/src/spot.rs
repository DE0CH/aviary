//! AWS EC2 Spot interruption notice check (`IMDSv2`): `PUT /latest/api/token` followed by
//! `GET /latest/meta-data/spot/instance-action`. Runs on burst hosts from the background loop with fixed stack
//! buffers (no heap allocations after startup, docs/MEMORY.md).

use core::fmt::Write as _;
use std::io::{Read as _, Write as _};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpStream};
use std::time::Duration;

use crate::fixed::Str;

/// Default EC2 IMDSv2 endpoint (`169.254.169.254:80`).
pub const DEFAULT_IMDS_ADDR: SocketAddr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::new(169, 254, 169, 254), 80));

const CONNECT_TIMEOUT: Duration = Duration::from_millis(500);
const IO_TIMEOUT: Duration = Duration::from_secs(1);

/// Parse an HTTP/1.x status code from the start of a response (`HTTP/1.1 200 OK\r\n...`).
pub fn status_code(resp: &[u8]) -> Option<u16> {
    let line_end = resp.windows(2).position(|w| w == b"\r\n").unwrap_or(resp.len());
    let line = core::str::from_utf8(&resp[..line_end]).ok()?;
    let mut parts = line.split_ascii_whitespace();
    let proto = parts.next()?;
    if !proto.starts_with("HTTP/1.") {
        return None;
    }
    parts.next()?.parse().ok()
}

/// Extract the body of an HTTP/1.x response after `\r\n\r\n`.
fn body(resp: &[u8]) -> Option<&[u8]> {
    let pos = resp.windows(4).position(|w| w == b"\r\n\r\n")?;
    Some(&resp[pos + 4..])
}

/// Extract an IMDSv2 session token from a `PUT /latest/api/token` HTTP response.
pub fn parse_imds_token(resp: &[u8]) -> Option<&str> {
    if status_code(resp) != Some(200) {
        return None;
    }
    let tok = core::str::from_utf8(body(resp)?).ok()?.trim();
    if tok.is_empty() || tok.len() > 256 || tok.bytes().any(|b| b == b'\r' || b == b'\n') {
        return None;
    }
    Some(tok)
}

/// Whether an IMDSv2 `GET /latest/meta-data/spot/instance-action` response signals an active interruption notice.
/// IMDS returns 404 when no interruption is scheduled and 200 with a JSON action body once the 2-minute notice fires.
pub fn is_spot_interrupted_response(resp: &[u8]) -> bool {
    status_code(resp) == Some(200)
}

fn exchange(addr: SocketAddr, req: &[u8], buf: &mut [u8]) -> Option<usize> {
    let mut s = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT).ok()?;
    let _ = s.set_read_timeout(Some(IO_TIMEOUT));
    let _ = s.set_write_timeout(Some(IO_TIMEOUT));
    s.write_all(req).ok()?;
    let mut n = 0;
    while n < buf.len() {
        match s.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(_) => break,
        }
    }
    (n > 0).then_some(n)
}

/// EC2 Spot signals read from IMDSv2.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SpotSignal {
    /// True once `/latest/meta-data/spot/instance-action` returns HTTP 200 (2-minute termination warning).
    pub interrupted: bool,
    /// True once `/latest/meta-data/events/recommendations/rebalance` returns HTTP 200 (early rebalance signal).
    pub rebalance: bool,
}

fn check_imds_path(addr: SocketAddr, token: &str, path: &str) -> bool {
    let mut req: Str<512> = Str::new();
    if write!(
        req,
        "GET {path} HTTP/1.1\r\nHost: 169.254.169.254\r\nX-aws-ec2-metadata-token: {token}\r\nConnection: close\r\n\r\n"
    )
    .is_err()
    {
        return false;
    }
    let mut resp_buf = [0u8; 1024];
    let Some(rn) = exchange(addr, req.as_bytes(), &mut resp_buf) else {
        return false;
    };
    is_spot_interrupted_response(&resp_buf[..rn])
}

/// Poll IMDSv2 once for both EC2 Spot interruption notice and early rebalance recommendation (stack buffers only).
pub fn check_imds_status(addr: SocketAddr) -> SpotSignal {
    const TOKEN_REQ: &[u8] = b"PUT /latest/api/token HTTP/1.1\r\nHost: 169.254.169.254\r\nX-aws-ec2-metadata-token-ttl-seconds: 60\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    let mut tok_buf = [0u8; 1024];
    let Some(tn) = exchange(addr, TOKEN_REQ, &mut tok_buf) else {
        return SpotSignal::default();
    };
    let Some(token) = parse_imds_token(&tok_buf[..tn]) else {
        return SpotSignal::default();
    };
    SpotSignal {
        interrupted: check_imds_path(addr, token, "/latest/meta-data/spot/instance-action"),
        rebalance: check_imds_path(addr, token, "/latest/meta-data/events/recommendations/rebalance"),
    }
}

/// Poll IMDSv2 once for an EC2 Spot interruption notice using stack buffers only.
pub fn check_imds(addr: SocketAddr) -> bool {
    const TOKEN_REQ: &[u8] = b"PUT /latest/api/token HTTP/1.1\r\nHost: 169.254.169.254\r\nX-aws-ec2-metadata-token-ttl-seconds: 60\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    let mut tok_buf = [0u8; 1024];
    let Some(tn) = exchange(addr, TOKEN_REQ, &mut tok_buf) else {
        return false;
    };
    let Some(token) = parse_imds_token(&tok_buf[..tn]) else {
        return false;
    };
    check_imds_path(addr, token, "/latest/meta-data/spot/instance-action")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn parses_imds_token_and_spot_action_responses() {
        let ok_tok = b"HTTP/1.1 200 OK\r\nContent-Length: 7\r\n\r\ntok-123";
        assert_eq!(parse_imds_token(ok_tok), Some("tok-123"));
        assert_eq!(parse_imds_token(b"HTTP/1.1 403 Forbidden\r\n\r\n"), None);
        assert_eq!(parse_imds_token(b"HTTP/1.1 200 OK\r\n\r\n"), None);
        assert_eq!(parse_imds_token(b"HTTP/1.1 200 OK\r\n\r\nbad\r\nheader"), None);

        assert!(is_spot_interrupted_response(
            b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n{\"action\":\"terminate\",\"time\":\"2026-12-01T00:00:00Z\"}"
        ));
        assert!(!is_spot_interrupted_response(b"HTTP/1.1 404 Not Found\r\n\r\n"));
        assert!(!is_spot_interrupted_response(b"HTTP/1.1 500 Internal Server Error\r\n\r\n"));
        assert!(!is_spot_interrupted_response(b"garbage"));
    }

    fn run_fake_imds(action_status: &'static str) -> (SocketAddr, std::thread::JoinHandle<()>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let h = std::thread::spawn(move || {
            for _ in 0..2 {
                let Ok((mut s, _)) = l.accept() else { break };
                let mut buf = [0u8; 1024];
                let n = s.read(&mut buf).unwrap_or(0);
                let text = core::str::from_utf8(&buf[..n]).unwrap_or("");
                let reply = if text.starts_with("PUT /latest/api/token ") {
                    "HTTP/1.1 200 OK\r\nContent-Length: 9\r\nConnection: close\r\n\r\nimds-tok1"
                } else if text.starts_with("GET /latest/meta-data/spot/instance-action ")
                    && text.contains("X-aws-ec2-metadata-token: imds-tok1\r\n")
                {
                    action_status
                } else {
                    "HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\n"
                };
                let _ = s.write_all(reply.as_bytes());
            }
        });
        (addr, h)
    }

    #[test]
    fn check_imds_detects_404_and_200_spot_notice() {
        let (addr404, h1) = run_fake_imds("HTTP/1.1 404 Not Found\r\nConnection: close\r\n\r\n");
        assert!(!check_imds(addr404));
        h1.join().unwrap();

        let (addr200, h2) = run_fake_imds(
            "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{\"action\":\"terminate\",\"time\":\"2026-12-01T00:00:00Z\"}",
        );
        assert!(check_imds(addr200));
        h2.join().unwrap();
    }
}
