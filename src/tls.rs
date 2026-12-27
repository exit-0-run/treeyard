//! TLS for the server and its clients, on rustls with the ring provider (no OpenSSL, so the
//! static musl build stays as it is).
//!
//! Server: `treeyard serve --tls-cert PEM --tls-key PEM` serves the API, MCP, the event stream and
//! git smart HTTP over HTTPS on the one port. Clients: `TREEYARD_CA_FILE=/path/ca.pem` makes the
//! CLI, the MCP bridge and the workspace commands trust exactly the certificates in that file
//! (a private CA, or the server's self-signed certificate) instead of the public roots. There is
//! no switch that turns certificate verification off.

use anyhow::{Context, Result, bail};
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsAcceptor;
use tokio_rustls::server::TlsStream;

/// The environment variable that names the client's CA file.
pub const CA_FILE_ENV: &str = "TREEYARD_CA_FILE";
/// Seconds a client has for the TLS handshake before the connection is dropped.
const HANDSHAKE_S: u64 = 10;

fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

fn certs(path: &Path) -> Result<Vec<rustls::pki_types::CertificateDer<'static>>> {
    let pem = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let out: Vec<_> = rustls_pemfile::certs(&mut &pem[..])
        .collect::<std::io::Result<_>>()
        .with_context(|| format!("{} is not PEM", path.display()))?;
    if out.is_empty() {
        bail!("{} holds no certificate (expected PEM, -----BEGIN CERTIFICATE-----)", path.display());
    }
    Ok(out)
}

/// The server's TLS settings from a certificate chain and its private key (both PEM).
pub fn server_config(cert: &Path, key: &Path) -> Result<Arc<rustls::ServerConfig>> {
    let chain = certs(cert)?;
    let pem = std::fs::read(key).with_context(|| format!("reading {}", key.display()))?;
    let key_der = rustls_pemfile::private_key(&mut &pem[..])
        .with_context(|| format!("{} is not PEM", key.display()))?
        .with_context(|| format!("{} holds no private key (PKCS#8, PKCS#1 or SEC1 PEM)", key.display()))?;
    let mut cfg = rustls::ServerConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(chain, key_der)
        .with_context(|| format!("{} and {} do not make a usable certificate", cert.display(), key.display()))?;
    cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Arc::new(cfg))
}

/// Client settings that trust exactly the certificates in `ca_file`.
pub fn client_config(ca_file: &Path) -> Result<Arc<rustls::ClientConfig>> {
    let mut roots = rustls::RootCertStore::empty();
    for c in certs(ca_file)? {
        roots.add(c).with_context(|| format!("a certificate in {} cannot be a trust root", ca_file.display()))?;
    }
    let cfg = rustls::ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(Arc::new(cfg))
}

/// A ureq agent builder for TreeYard's own clients: with `TREEYARD_CA_FILE` set, HTTPS trusts
/// that file only; a file that cannot be read is an error, never a fallback to the public roots.
pub fn agent_builder() -> Result<ureq::AgentBuilder> {
    let b = ureq::AgentBuilder::new();
    match std::env::var_os(CA_FILE_ENV).filter(|v| !v.is_empty()) {
        Some(f) => {
            let cfg = client_config(Path::new(&f)).context(CA_FILE_ENV)?;
            Ok(b.tls_config(cfg))
        }
        None => Ok(b),
    }
}

/// A TCP listener whose connections come out after their TLS handshake. Handshakes run on
/// their own tasks with a time limit, so a client that stalls one does not hold up the others.
pub struct TlsListener {
    rx: tokio::sync::mpsc::Receiver<(TlsStream<TcpStream>, SocketAddr)>,
    local: SocketAddr,
}

impl TlsListener {
    pub fn new(tcp: TcpListener, cfg: Arc<rustls::ServerConfig>) -> Result<TlsListener> {
        let local = tcp.local_addr()?;
        let acceptor = TlsAcceptor::from(cfg);
        let (tx, rx) = tokio::sync::mpsc::channel(64);
        tokio::spawn(async move {
            loop {
                let (stream, peer) = match tcp.accept().await {
                    Ok(x) => x,
                    Err(_) => {
                        // Out of file descriptors or similar: wait, as axum's own listener does.
                        tokio::time::sleep(Duration::from_millis(100)).await;
                        continue;
                    }
                };
                if tx.is_closed() {
                    break;
                }
                let (acceptor, tx) = (acceptor.clone(), tx.clone());
                tokio::spawn(async move {
                    let hs = tokio::time::timeout(Duration::from_secs(HANDSHAKE_S), acceptor.accept(stream)).await;
                    if let Ok(Ok(tls)) = hs {
                        let _ = tx.send((tls, peer)).await;
                    }
                });
            }
        });
        Ok(TlsListener { rx, local })
    }
}

impl axum::serve::Listener for TlsListener {
    type Io = TlsStream<TcpStream>;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        match self.rx.recv().await {
            Some(x) => x,
            // The accept task is gone (the runtime is shutting down): nothing more will come.
            None => std::future::pending().await,
        }
    }

    fn local_addr(&self) -> std::io::Result<Self::Addr> {
        Ok(self.local)
    }
}
