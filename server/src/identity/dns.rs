//! DNS TXT lookups for domain claiming (identity/domains.rs).
//!
//! The server asks one recursive resolver directly over UDP (TCP when the answer is
//! truncated): `TANGENT_DNS_SERVER` (`1.1.1.1` or `10.0.0.2:53`), else the first `nameserver` in
//! `/etc/resolv.conf`. Tests and the evidence scripts give `AuthConfig::dns` a stub instead.

use std::collections::HashMap;
use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Mutex;
use std::time::Duration;

pub type Lookup<'a> = Pin<Box<dyn Future<Output = Result<Vec<String>, String>> + Send + 'a>>;

/// Something that answers TXT queries: each record's strings joined.
pub trait Resolver: Send + Sync {
    fn txt<'a>(&'a self, name: &'a str) -> Lookup<'a>;
}

/// Fixed answers, for tests.
#[derive(Default)]
pub struct Static {
    records: Mutex<HashMap<String, Vec<String>>>,
}

impl Static {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set(&self, name: &str, values: &[&str]) {
        self.records.lock().unwrap_or_else(|e| e.into_inner()).insert(name.to_ascii_lowercase(), values.iter().map(|v| v.to_string()).collect());
    }
}

impl Resolver for Static {
    fn txt<'a>(&'a self, name: &'a str) -> Lookup<'a> {
        let found = self.records.lock().unwrap_or_else(|e| e.into_inner()).get(&name.to_ascii_lowercase()).cloned().unwrap_or_default();
        Box::pin(async move { Ok(found) })
    }
}

/// A recursive resolver reached over UDP/TCP port 53.
pub struct Udp {
    pub server: SocketAddr,
}

impl Udp {
    pub fn from_env() -> Result<Self, String> {
        let parse = |s: &str| -> Option<SocketAddr> { s.parse::<SocketAddr>().ok().or_else(|| s.parse::<std::net::IpAddr>().ok().map(|ip| SocketAddr::new(ip, 53))) };
        if let Ok(v) = std::env::var("TANGENT_DNS_SERVER") {
            return parse(v.trim()).map(|server| Udp { server }).ok_or_else(|| format!("TANGENT_DNS_SERVER `{v}` is not an address"));
        }
        let conf = std::fs::read_to_string("/etc/resolv.conf").unwrap_or_default();
        conf.lines()
            .filter_map(|l| l.trim().strip_prefix("nameserver"))
            .find_map(|s| parse(s.trim().split('%').next().unwrap_or("")))
            .map(|server| Udp { server })
            .ok_or_else(|| "no DNS server is configured; set TANGENT_DNS_SERVER".into())
    }
}

impl Resolver for Udp {
    fn txt<'a>(&'a self, name: &'a str) -> Lookup<'a> {
        Box::pin(async move { lookup(self.server, name).await })
    }
}

/// A TXT query for `name` with transaction id `id`.
pub fn query(name: &str, id: u16) -> Vec<u8> {
    let mut q = Vec::with_capacity(32 + name.len());
    q.extend_from_slice(&id.to_be_bytes());
    q.extend_from_slice(&[0x01, 0x00, 0, 1, 0, 0, 0, 0, 0, 0]); // RD; one question
    for label in name.trim_end_matches('.').split('.') {
        q.push(label.len().min(63) as u8);
        q.extend_from_slice(&label.as_bytes()[..label.len().min(63)]);
    }
    q.extend_from_slice(&[0, 0, 16, 0, 1]); // root, TXT, IN
    q
}

fn skip_name(p: &[u8], mut i: usize) -> Result<usize, String> {
    loop {
        let len = *p.get(i).ok_or("short DNS answer")? as usize;
        if len == 0 {
            return Ok(i + 1);
        }
        if len & 0xC0 == 0xC0 {
            return Ok(i + 2);
        }
        i += 1 + len;
    }
}

/// What a resolver answered: the TXT records, `Ok(None)` when truncated (ask over TCP).
pub fn parse_txt(p: &[u8], id: u16) -> Result<Option<Vec<String>>, String> {
    if p.len() < 12 || u16::from_be_bytes([p[0], p[1]]) != id || p[2] & 0x80 == 0 {
        return Err("the DNS server sent an unexpected answer".into());
    }
    if p[2] & 0x02 != 0 {
        return Ok(None);
    }
    match p[3] & 0x0F {
        0 => {}
        3 => return Ok(Some(vec![])), // NXDOMAIN
        rcode => return Err(format!("the DNS server answered with error {rcode}")),
    }
    let qd = u16::from_be_bytes([p[4], p[5]]) as usize;
    let an = u16::from_be_bytes([p[6], p[7]]) as usize;
    let mut i = 12;
    for _ in 0..qd {
        i = skip_name(p, i)? + 4;
    }
    let mut out = vec![];
    for _ in 0..an {
        i = skip_name(p, i)?;
        let h = p.get(i..i + 10).ok_or("short DNS answer")?;
        let (kind, len) = (u16::from_be_bytes([h[0], h[1]]), u16::from_be_bytes([h[8], h[9]]) as usize);
        i += 10;
        let data = p.get(i..i + len).ok_or("short DNS answer")?;
        i += len;
        if kind != 16 {
            continue;
        }
        let (mut j, mut s) = (0, Vec::new());
        while j < data.len() {
            let n = data[j] as usize;
            s.extend_from_slice(data.get(j + 1..j + 1 + n).ok_or("short TXT record")?);
            j += 1 + n;
        }
        out.push(String::from_utf8_lossy(&s).into_owned());
    }
    Ok(Some(out))
}

async fn lookup(server: SocketAddr, name: &str) -> Result<Vec<String>, String> {
    let id: u16 = rand_id();
    let q = query(name, id);
    let bind: SocketAddr = if server.is_ipv4() { "0.0.0.0:0".parse().unwrap_or(server) } else { "[::]:0".parse().unwrap_or(server) };
    let sock = tokio::net::UdpSocket::bind(bind).await.map_err(|e| e.to_string())?;
    let mut buf = vec![0u8; 4096];
    for _ in 0..2 {
        sock.send_to(&q, server).await.map_err(|e| format!("could not reach the DNS server: {e}"))?;
        let Ok(got) = tokio::time::timeout(Duration::from_secs(4), sock.recv_from(&mut buf)).await else { continue };
        let (n, from) = got.map_err(|e| e.to_string())?;
        if from != server {
            continue;
        }
        if let Some(found) = parse_txt(&buf[..n], id)? {
            return Ok(found);
        }
        return lookup_tcp(server, &q, id).await;
    }
    Err("the DNS server didn't answer".into())
}

async fn lookup_tcp(server: SocketAddr, q: &[u8], id: u16) -> Result<Vec<String>, String> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let work = async {
        let mut s = tokio::net::TcpStream::connect(server).await.map_err(|e| e.to_string())?;
        let mut msg = (q.len() as u16).to_be_bytes().to_vec();
        msg.extend_from_slice(q);
        s.write_all(&msg).await.map_err(|e| e.to_string())?;
        let mut len = [0u8; 2];
        s.read_exact(&mut len).await.map_err(|e| e.to_string())?;
        let mut buf = vec![0u8; u16::from_be_bytes(len) as usize];
        s.read_exact(&mut buf).await.map_err(|e| e.to_string())?;
        parse_txt(&buf, id)?.ok_or_else(|| "the DNS answer was truncated".to_string())
    };
    tokio::time::timeout(Duration::from_secs(6), work).await.map_err(|_| "the DNS server didn't answer".to_string())?
}

fn rand_id() -> u16 {
    let b = uuid::Uuid::new_v4();
    let b = b.as_bytes();
    u16::from_be_bytes([b[0], b[1]])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_queries_and_reads_txt_answers() {
        let q = query("example.com", 0xBEEF);
        assert_eq!(&q[..4], &[0xBE, 0xEF, 0x01, 0x00]);
        assert_eq!(&q[12..], b"\x07example\x03com\x00\x00\x10\x00\x01");
        // An answer with the question echoed, a compressed name and a two-string TXT record.
        let mut a = vec![0xBE, 0xEF, 0x81, 0x80, 0, 1, 0, 2, 0, 0, 0, 0];
        a.extend_from_slice(b"\x07example\x03com\x00\x00\x10\x00\x01");
        a.extend_from_slice(&[0xC0, 12, 0, 16, 0, 1, 0, 0, 0, 60, 0, 12, 5]);
        a.extend_from_slice(b"hello\x05world");
        a.extend_from_slice(&[0xC0, 12, 0, 16, 0, 1, 0, 0, 0, 60, 0, 4, 3]);
        a.extend_from_slice(b"v=1");
        assert_eq!(parse_txt(&a, 0xBEEF).unwrap(), Some(vec!["helloworld".to_string(), "v=1".to_string()]));
        assert!(parse_txt(&a, 0x1234).is_err());
        a[3] = 0x83;
        assert_eq!(parse_txt(&a, 0xBEEF).unwrap(), Some(vec![]));
        a[2] = 0x83;
        assert_eq!(parse_txt(&a, 0xBEEF).unwrap(), None);
    }
}
