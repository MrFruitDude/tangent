//! Built-in HTTPS (SEC-21): serve the API, the sync socket and the pages over TLS (rustls with
//! ring, TLS 1.2 and 1.3, HTTP/1.1 and HTTP/2 by ALPN) from a certificate chain and private key
//! in PEM files: `TANGENT_TLS_CERT` and `TANGENT_TLS_KEY` (or `--tls-cert` / `--tls-key`).
//! Without them the server speaks plain HTTP, for running behind a TLS-terminating proxy.
//!
//! Renewed certificates are picked up without a restart ([`Reloading`]): the server re-reads
//! both files on `SIGHUP`, and checks them for changes every 30 seconds. New connections get the
//! new certificate; open ones keep the one they started with. A pair that fails to load (a
//! half-written file, a key that doesn't match) is logged and the previous pair stays in use.

use anyhow::Context;
use axum::Router;
use axum::extract::ConnectInfo;
use hyper_util::rt::{TokioExecutor, TokioIo};
use hyper_util::server::conn::auto::Builder;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, SystemTime};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;
use tokio_rustls::rustls::ServerConfig;
use tokio_rustls::rustls::pki_types::pem::PemObject;
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer};

/// A rustls server configuration from PEM files: the certificate chain (leaf first) and its
/// private key (PKCS#8, PKCS#1 or SEC1).
pub fn load_config(cert: &Path, key: &Path) -> anyhow::Result<Arc<ServerConfig>> {
    let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_file_iter(cert)
        .with_context(|| format!("reading the TLS certificate {}", cert.display()))?
        .collect::<Result<_, _>>()
        .with_context(|| format!("parsing the TLS certificate {}", cert.display()))?;
    anyhow::ensure!(!certs.is_empty(), "{} holds no certificate", cert.display());
    let key = PrivateKeyDer::from_pem_file(key).with_context(|| format!("reading the TLS private key {}", key.display()))?;
    // ring, like the rest of the server's TLS (reqwest, lettre): aws-lc-rs would add a C/CMake
    // build. rustls 0.23.48 marks ring's provider deprecated only for lacking post-quantum key
    // exchange; TLS 1.3 with X25519 is what it negotiates.
    #[allow(deprecated)]
    let provider = Arc::new(tokio_rustls::rustls::crypto::ring::default_provider());
    let mut config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .context("the TLS certificate and key don't match")?;
    config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    Ok(Arc::new(config))
}

/// What identifies one version of a file on disk: modification time and length.
type FileStamp = Option<(SystemTime, u64)>;

fn stamp(path: &Path) -> FileStamp {
    std::fs::metadata(path).ok().map(|m| (m.modified().unwrap_or(SystemTime::UNIX_EPOCH), m.len()))
}

/// A certificate and key read from disk that can be read again while the server runs.
pub struct Reloading {
    cert: std::path::PathBuf,
    key: std::path::PathBuf,
    current: RwLock<Arc<ServerConfig>>,
    seen: Mutex<(FileStamp, FileStamp)>,
}

impl Reloading {
    /// Read the pair now; an error here stops the server from starting.
    pub fn load(cert: &Path, key: &Path) -> anyhow::Result<Arc<Reloading>> {
        let seen = (stamp(cert), stamp(key));
        let config = load_config(cert, key)?;
        Ok(Arc::new(Reloading { cert: cert.to_path_buf(), key: key.to_path_buf(), current: RwLock::new(config), seen: Mutex::new(seen) }))
    }

    /// The configuration new connections use.
    pub fn config(&self) -> Arc<ServerConfig> {
        self.current.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Read both files again. On error the previous pair stays in use.
    pub fn reload(&self) -> anyhow::Result<()> {
        let seen = (stamp(&self.cert), stamp(&self.key));
        let config = load_config(&self.cert, &self.key)?;
        *self.current.write().unwrap_or_else(|e| e.into_inner()) = config;
        *self.seen.lock().unwrap_or_else(|e| e.into_inner()) = seen;
        tracing::info!("TLS certificate reloaded from {}", self.cert.display());
        Ok(())
    }

    /// Reload when either file changed since the last load. `Ok(true)` when it reloaded.
    pub fn reload_if_changed(&self) -> anyhow::Result<bool> {
        let now = (stamp(&self.cert), stamp(&self.key));
        if *self.seen.lock().unwrap_or_else(|e| e.into_inner()) == now {
            return Ok(false);
        }
        match self.reload() {
            Ok(()) => Ok(true),
            Err(e) => {
                // Don't retry the same broken files every tick; a later write changes the stamp.
                *self.seen.lock().unwrap_or_else(|e| e.into_inner()) = now;
                Err(e)
            }
        }
    }

    /// Reload on `SIGHUP` (Unix), and when the files change, checked every `every` (`None`:
    /// only on the signal).
    pub fn watch(self: &Arc<Self>, every: Option<Duration>) -> tokio::task::JoinHandle<()> {
        let me = self.clone();
        tokio::spawn(async move {
            #[cfg(unix)]
            let mut hup = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup()).ok();
            let mut tick = every.map(tokio::time::interval);
            loop {
                let hangup = async {
                    #[cfg(unix)]
                    if let Some(h) = hup.as_mut() {
                        return h.recv().await.is_some();
                    }
                    std::future::pending::<bool>().await
                };
                let timer = async {
                    match tick.as_mut() {
                        Some(t) => {
                            t.tick().await;
                        }
                        None => std::future::pending::<()>().await,
                    }
                };
                tokio::select! {
                    got = hangup => {
                        if !got {
                            return;
                        }
                        if let Err(e) = me.reload() {
                            tracing::warn!("SIGHUP: keeping the current TLS certificate: {e:#}");
                        }
                    }
                    _ = timer => {
                        if let Err(e) = me.reload_if_changed() {
                            tracing::warn!("keeping the current TLS certificate: {e:#}");
                        }
                    }
                }
            }
        })
    }
}

/// Accept TLS connections on `listener` and serve `app` on each (with the peer address for
/// the audit log and the IP allowlist, and WebSocket upgrades for sync). Runs until the
/// listener fails.
pub async fn serve(listener: TcpListener, app: Router, config: Arc<ServerConfig>) -> anyhow::Result<()> {
    serve_with(listener, app, move || config.clone()).await
}

/// `serve`, taking each new connection's certificate from `tls` (`Reloading::watch` keeps it
/// current).
pub async fn serve_reloading(listener: TcpListener, app: Router, tls: Arc<Reloading>) -> anyhow::Result<()> {
    serve_with(listener, app, move || tls.config()).await
}

async fn serve_with(listener: TcpListener, app: Router, config: impl Fn() -> Arc<ServerConfig>) -> anyhow::Result<()> {
    loop {
        let (tcp, peer) = match listener.accept().await {
            Ok(c) => c,
            Err(e) => {
                tracing::warn!("accept failed: {e}");
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                continue;
            }
        };
        let acceptor = TlsAcceptor::from(config());
        let app = app.clone();
        tokio::spawn(async move {
            let tls = match tokio::time::timeout(std::time::Duration::from_secs(15), acceptor.accept(tcp)).await {
                Ok(Ok(s)) => s,
                Ok(Err(e)) => {
                    tracing::debug!("TLS handshake with {peer} failed: {e}");
                    return;
                }
                Err(_) => return,
            };
            let service = hyper::service::service_fn(move |mut req: hyper::Request<hyper::body::Incoming>| {
                req.extensions_mut().insert(ConnectInfo::<SocketAddr>(peer));
                let app = app.clone();
                async move { tower_service_call(app, req).await }
            });
            if let Err(e) = Builder::new(TokioExecutor::new()).serve_connection_with_upgrades(TokioIo::new(tls), service).await {
                tracing::debug!("connection from {peer} ended: {e}");
            }
        });
    }
}

async fn tower_service_call(app: Router, req: hyper::Request<hyper::body::Incoming>) -> Result<axum::response::Response, std::convert::Infallible> {
    use tower_service::Service;
    let mut app = app;
    let req = req.map(axum::body::Body::new);
    app.call(req).await
}
