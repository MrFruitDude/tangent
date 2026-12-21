//! The built-in SMTP listener for intake email (ISS-04, ISS-05): `TANGENT_SMTP_LISTEN`
//! (e.g. `0.0.0.0:2525`). Point the intake domain's MX record (or a relay) at it, and mail to a
//! team or template address becomes an issue with no mail provider in between.
//!
//! It only receives: it accepts a recipient only when it is an intake address (so it is never
//! an open relay), refuses messages over 25 MB (`552`), and never sends anything back to the
//! sender. A message is filed exactly like a provider webhook delivery (`email_intake::file`),
//! with the envelope recipients tried first.
//!
//! It speaks plain SMTP (RFC 5321: HELO/EHLO, MAIL, RCPT, DATA, RSET, NOOP, QUIT) without
//! STARTTLS or AUTH, which a receive-only MX doesn't need. Operators should still put it behind
//! their own MTA (which adds TLS, spam filtering and its own limits) or at least a firewall. On
//! its own it bounds what one peer can cost (`Limits`): a command line is read up to
//! `MAX_LINE` bytes and a message line up to `MAX_DATA_LINE` (longer: refused and the connection
//! closed, so nothing longer is ever buffered); a message is refused (`552`) and the connection
//! closed as soon as it passes the size limit; each connection has an idle timeout per line
//! and an overall time limit; and each IP address gets a few connections at a time and per
//! minute (`421` beyond that). The same protocol code also runs `CaptureSink`, a local SMTP
//! server that keeps what it receives, for tests and development (outbound mail without a real
//! mail server).

use crate::store::Store;
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

/// One received message.
#[derive(Clone, Debug, Default)]
pub struct Envelope {
    pub from: String,
    pub recipients: Vec<String>,
    pub data: Vec<u8>,
}

/// What a listener does with recipients and messages.
pub trait Handler: Send + Sync + 'static {
    /// Whether this server takes mail for `recipient` (`RCPT TO`).
    fn accepts(&self, recipient: &str) -> bool;
    /// Take one message. `Ok` is the text after `250`; `Err` is an SMTP code and text.
    fn deliver(&self, envelope: Envelope) -> Result<String, (u16, String)>;
    /// The largest message accepted, in bytes.
    fn max_bytes(&self) -> usize {
        crate::intake_addresses::MAX_EMAIL_BYTES
    }
}

const MAX_RECIPIENTS: usize = 50;
/// The longest command line read (RFC 5321 allows 512; extensions make some longer).
pub const MAX_LINE: usize = 4096;
/// The longest line of a message read in DATA (RFC 5322 allows 998).
pub const MAX_DATA_LINE: usize = 64 * 1024;

/// What one peer may cost the listener.
#[derive(Clone, Debug)]
pub struct Limits {
    /// How long a connection may wait for its next line.
    pub idle: Duration,
    /// How long a connection may stay open in all.
    pub session: Duration,
    /// Connections one IP address may have open at once.
    pub per_ip_open: usize,
    /// Connections one IP address may open per minute.
    pub per_ip_per_minute: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits { idle: Duration::from_secs(300), session: Duration::from_secs(600), per_ip_open: 10, per_ip_per_minute: 60 }
    }
}

/// Connections per IP address: open now, and opened in the current minute.
#[derive(Default)]
struct Peers {
    by_ip: HashMap<IpAddr, (usize, Instant, usize)>,
}

impl Peers {
    /// Count a new connection from `ip`, or refuse it.
    fn admit(&mut self, ip: IpAddr, limits: &Limits, now: Instant) -> bool {
        // Forget addresses that have been quiet for a minute and have nothing open.
        if self.by_ip.len() > 10_000 {
            self.by_ip.retain(|_, (open, since, _)| *open > 0 || now.duration_since(*since) < Duration::from_secs(60));
        }
        let e = self.by_ip.entry(ip).or_insert((0, now, 0));
        if now.duration_since(e.1) >= Duration::from_secs(60) {
            e.1 = now;
            e.2 = 0;
        }
        if e.0 >= limits.per_ip_open || e.2 >= limits.per_ip_per_minute {
            return false;
        }
        e.0 += 1;
        e.2 += 1;
        true
    }

    fn leave(&mut self, ip: IpAddr) {
        if let Some(e) = self.by_ip.get_mut(&ip) {
            e.0 = e.0.saturating_sub(1);
        }
    }
}

/// Serve SMTP on `listener` until the task is dropped.
pub async fn serve(listener: TcpListener, handler: Arc<dyn Handler>) {
    serve_with(listener, handler, Limits::default()).await
}

/// [`serve`] with explicit limits.
pub async fn serve_with(listener: TcpListener, handler: Arc<dyn Handler>, limits: Limits) {
    let peers = Arc::new(Mutex::new(Peers::default()));
    loop {
        let Ok((mut stream, addr)) = listener.accept().await else { continue };
        let ip = addr.ip();
        let admitted = peers.lock().unwrap_or_else(|e| e.into_inner()).admit(ip, &limits, Instant::now());
        if !admitted {
            tokio::spawn(async move {
                let _ = tokio::time::timeout(Duration::from_secs(5), stream.write_all(b"421 4.7.0 too many connections from your address, try again later\r\n")).await;
            });
            continue;
        }
        let (h, limits, peers) = (handler.clone(), limits.clone(), peers.clone());
        tokio::spawn(async move {
            let session_max = limits.session;
            let (rd, mut wr) = stream.into_split();
            let outcome = tokio::time::timeout(session_max, session(rd, &mut wr, h, &limits)).await;
            if outcome.is_err() {
                let _ = tokio::time::timeout(Duration::from_secs(5), wr.write_all(b"421 4.4.2 connection open too long, closing\r\n")).await;
            }
            peers.lock().unwrap_or_else(|e| e.into_inner()).leave(ip);
        });
    }
}

/// One line read with a bound.
enum Line {
    Eof,
    /// A whole line (with its line ending) is in the buffer.
    Ok,
    /// The line runs past the limit; what was read of it is dropped.
    TooLong,
}

/// Read one line into `buf`, at most `limit` bytes of it plus the line ending: a longer line is
/// never buffered whole.
async fn read_line<R: tokio::io::AsyncRead + Unpin>(r: &mut BufReader<R>, buf: &mut Vec<u8>, limit: usize, idle: Duration) -> std::io::Result<Line> {
    buf.clear();
    let read = async {
        loop {
            let chunk = r.fill_buf().await?;
            if chunk.is_empty() {
                return Ok(if buf.is_empty() { Line::Eof } else { Line::Ok });
            }
            let room = limit + 2 - buf.len();
            match chunk.iter().take(room).position(|b| *b == b'\n') {
                Some(i) => {
                    buf.extend_from_slice(&chunk[..=i]);
                    r.consume(i + 1);
                    return Ok(Line::Ok);
                }
                None => {
                    let n = chunk.len().min(room);
                    buf.extend_from_slice(&chunk[..n]);
                    r.consume(n);
                    if buf.len() >= limit + 2 {
                        buf.clear();
                        return Ok(Line::TooLong);
                    }
                }
            }
        }
    };
    match tokio::time::timeout(idle, read).await {
        Ok(res) => res,
        Err(_) => Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "idle")),
    }
}

/// Send a final reply and end the connection. What the peer is still sending is read and
/// dropped for a moment first (at most a second and a few megabytes), so closing with unread
/// data doesn't reset the connection before the peer reads the reply.
async fn refuse_and_close<R: tokio::io::AsyncRead + Unpin>(rd: &mut BufReader<R>, wr: &mut tokio::net::tcp::OwnedWriteHalf, reply: &str) -> std::io::Result<()> {
    wr.write_all(format!("{reply}\r\n").as_bytes()).await?;
    let _ = wr.shutdown().await;
    let drain = async {
        let mut left: usize = 4 << 20;
        let mut buf = [0u8; 16 * 1024];
        while left > 0 {
            match tokio::io::AsyncReadExt::read(rd, &mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => left = left.saturating_sub(n),
            }
        }
    };
    let _ = tokio::time::timeout(Duration::from_secs(1), drain).await;
    Ok(())
}

/// `<addr>` (with optional parameters after it) from a MAIL FROM / RCPT TO argument.
fn path_of(arg: &str) -> (String, String) {
    let arg = arg.trim();
    match (arg.find('<'), arg.find('>')) {
        (Some(a), Some(b)) if b > a => (arg[a + 1..b].trim().to_ascii_lowercase(), arg[b + 1..].trim().to_string()),
        _ => {
            let mut parts = arg.splitn(2, ' ');
            (parts.next().unwrap_or("").to_ascii_lowercase(), parts.next().unwrap_or("").to_string())
        }
    }
}

async fn session(rd: tokio::net::tcp::OwnedReadHalf, wr: &mut tokio::net::tcp::OwnedWriteHalf, handler: Arc<dyn Handler>, limits: &Limits) -> std::io::Result<()> {
    let mut rd = BufReader::new(rd);
    let max = handler.max_bytes();
    wr.write_all(b"220 tangent ESMTP intake ready\r\n").await?;
    let mut line = Vec::new();
    let mut from: Option<String> = None;
    let mut rcpts: Vec<String> = vec![];
    loop {
        match read_line(&mut rd, &mut line, MAX_LINE, limits.idle).await? {
            Line::Eof => return Ok(()),
            Line::TooLong => {
                // The rest of the line can't be told from the next command: close.
                return refuse_and_close(&mut rd, wr, "500 5.5.2 line too long, closing").await;
            }
            Line::Ok => {}
        }
        let text = String::from_utf8_lossy(&line).trim_end_matches(['\r', '\n']).to_string();
        let (verb, arg) = match text.split_once(' ') {
            Some((v, a)) => (v.to_ascii_uppercase(), a.to_string()),
            None => (text.to_ascii_uppercase(), String::new()),
        };
        let reply: String = match verb.as_str() {
            "EHLO" => format!("250-tangent\r\n250-SIZE {max}\r\n250 8BITMIME\r\n"),
            "HELO" => "250 tangent\r\n".into(),
            "MAIL" => {
                let Some(rest) = arg.get(..5).filter(|p| p.eq_ignore_ascii_case("FROM:")).map(|_| &arg[5..]) else {
                    wr.write_all(b"501 5.5.4 use MAIL FROM:<address>\r\n").await?;
                    continue;
                };
                let (addr, params) = path_of(rest);
                let size = params.split_whitespace().find_map(|p| p.to_ascii_uppercase().strip_prefix("SIZE=").and_then(|n| n.parse::<usize>().ok()));
                if size.is_some_and(|n| n > max) {
                    format!("552 5.3.4 messages to this server can be at most {max} bytes\r\n")
                } else {
                    from = Some(addr);
                    rcpts.clear();
                    "250 2.1.0 ok\r\n".into()
                }
            }
            "RCPT" => {
                let Some(rest) = arg.get(..3).filter(|p| p.eq_ignore_ascii_case("TO:")).map(|_| &arg[3..]) else {
                    wr.write_all(b"501 5.5.4 use RCPT TO:<address>\r\n").await?;
                    continue;
                };
                let (addr, _) = path_of(rest);
                if from.is_none() {
                    "503 5.5.1 MAIL first\r\n".into()
                } else if rcpts.len() >= MAX_RECIPIENTS {
                    "452 4.5.3 too many recipients\r\n".into()
                } else if handler.accepts(&addr) {
                    rcpts.push(addr);
                    "250 2.1.5 ok\r\n".into()
                } else {
                    "550 5.1.1 no such intake address here\r\n".into()
                }
            }
            "DATA" => {
                if from.is_none() || rcpts.is_empty() {
                    wr.write_all(b"503 5.5.1 MAIL and RCPT first\r\n").await?;
                    continue;
                }
                wr.write_all(b"354 end with <CRLF>.<CRLF>\r\n").await?;
                let mut data: Vec<u8> = Vec::new();
                loop {
                    match read_line(&mut rd, &mut line, MAX_DATA_LINE, limits.idle).await? {
                        Line::Eof => return Ok(()),
                        Line::TooLong => {
                            return refuse_and_close(&mut rd, wr, "500 5.5.2 line too long, closing").await;
                        }
                        Line::Ok => {}
                    }
                    let l = line.strip_suffix(b"\r\n").or_else(|| line.strip_suffix(b"\n")).unwrap_or(&line);
                    if l == b"." {
                        break;
                    }
                    let l = l.strip_prefix(b".").unwrap_or(l); // dot-unstuffing
                    if data.len() + l.len() + 2 > max {
                        // Refuse now rather than read the rest: the peer may never stop.
                        return refuse_and_close(&mut rd, wr, &format!("552 5.3.4 messages to this server can be at most {max} bytes, closing")).await;
                    }
                    data.extend_from_slice(l);
                    data.extend_from_slice(b"\r\n");
                }
                let envelope = Envelope { from: from.take().unwrap_or_default(), recipients: std::mem::take(&mut rcpts), data };
                {
                    let h = handler.clone();
                    match tokio::task::spawn_blocking(move || h.deliver(envelope)).await {
                        Ok(Ok(msg)) => format!("250 2.0.0 {msg}\r\n"),
                        Ok(Err((code, msg))) => format!("{code} {msg}\r\n"),
                        Err(_) => "451 4.3.0 could not take the message, try again later\r\n".into(),
                    }
                }
            }
            "RSET" => {
                from = None;
                rcpts.clear();
                "250 2.0.0 ok\r\n".into()
            }
            "NOOP" => "250 2.0.0 ok\r\n".into(),
            "VRFY" => "252 2.1.5 send some mail and see\r\n".into(),
            "QUIT" => {
                wr.write_all(b"221 2.0.0 bye\r\n").await?;
                return Ok(());
            }
            _ => "502 5.5.1 command not implemented\r\n".into(),
        };
        wr.write_all(reply.as_bytes()).await?;
    }
}

/// Intake: recipients must be team or template addresses (or other inbound addresses with an
/// email alias); each message files an issue (or is recognised as a duplicate or a reply).
pub struct Intake {
    pub store: Arc<Store>,
    pub config: Arc<crate::compat::Config>,
}

impl Handler for Intake {
    fn accepts(&self, recipient: &str) -> bool {
        crate::email_intake::target_for(&self.store, &self.config, &[recipient.to_string()]).is_some() || crate::ask_email::accepts(&self.store, &self.config, recipient)
    }

    fn max_bytes(&self) -> usize {
        crate::intake_addresses::MAX_EMAIL_BYTES.max(self.store.max_upload())
    }

    fn deliver(&self, envelope: Envelope) -> Result<String, (u16, String)> {
        let mut email = crate::email_intake::from_message(&crate::mime::parse_message(&envelope.data));
        // The envelope says where the mail was delivered; try those addresses first.
        for (i, r) in envelope.recipients.iter().enumerate() {
            email.recipients.insert(i, r.clone());
        }
        match crate::email_intake::file(&self.store, &self.config, email) {
            Ok((_, body)) => Ok(match (body["identifier"].as_str(), body["skipped"].as_str()) {
                (_, Some(skip)) => format!("ok, {skip}"),
                (Some(id), _) => format!("ok, filed as {id}"),
                _ => "ok".into(),
            }),
            Err((status, msg)) if status.is_server_error() => Err((451, format!("4.3.0 {msg}"))),
            Err((_, msg)) => Err((550, format!("5.7.1 {msg}"))),
        }
    }
}

/// Start the intake listener on `addr` in the background.
pub async fn spawn(addr: &str, store: Arc<Store>, config: Arc<crate::compat::Config>) -> std::io::Result<std::net::SocketAddr> {
    let listener = TcpListener::bind(addr).await?;
    let local = listener.local_addr()?;
    tokio::spawn(serve(listener, Arc::new(Intake { store, config })));
    Ok(local)
}

/// A local SMTP server that keeps every message it gets: outbound mail in tests and
/// development, so nothing reaches a real mail server.
#[derive(Clone, Default)]
pub struct CaptureSink {
    pub received: Arc<Mutex<Vec<Envelope>>>,
}

impl Handler for CaptureSink {
    fn accepts(&self, _recipient: &str) -> bool {
        true
    }
    fn deliver(&self, envelope: Envelope) -> Result<String, (u16, String)> {
        self.received.lock().unwrap_or_else(|e| e.into_inner()).push(envelope);
        Ok("captured".into())
    }
}

impl CaptureSink {
    /// Listen on a free local port; returns the sink and its `smtp://` URL.
    pub async fn start() -> std::io::Result<(CaptureSink, String)> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("smtp://{}", listener.local_addr()?);
        let sink = CaptureSink::default();
        tokio::spawn(serve(listener, Arc::new(sink.clone())));
        Ok((sink, url))
    }

    pub fn messages(&self) -> Vec<Envelope> {
        self.received.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn paths_and_parameters_are_read() {
        assert_eq!(super::path_of("<Bugs@Intake.Example.com> SIZE=100"), ("bugs@intake.example.com".into(), "SIZE=100".into()));
        assert_eq!(super::path_of(" a@b.c"), ("a@b.c".into(), "".into()));
    }
}
