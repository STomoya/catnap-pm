use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, bail};

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};

use crate::cli::tls;
use crate::config::Config;

const TIMEOUT: Duration = Duration::from_secs(2);

pub fn run(cfg: &Config) -> anyhow::Result<()> {
    let bind: SocketAddr = cfg.server.bind.parse().context("parsing bind address")?;
    let addr = target(bind);
    // The Host allowlist covers /healthz too, so probe with a host the server accepts.
    let host = cfg
        .server
        .allowed_hosts
        .first()
        .map_or("localhost", String::as_str);
    let ok = if cfg.server.tls_cert.is_some() {
        probe_tls(addr, host)
    } else {
        probe(addr, host)
    };
    if ok {
        return Ok(());
    }
    bail!("GET /healthz on {addr} did not answer ok")
}

// A wildcard bind (the container case) is reached through loopback; otherwise use the bound address.
pub fn target(bind: SocketAddr) -> SocketAddr {
    let ip = match bind.ip() {
        IpAddr::V4(ip) if ip.is_unspecified() => IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(ip) if ip.is_unspecified() => IpAddr::V6(Ipv6Addr::LOCALHOST),
        ip => ip,
    };
    SocketAddr::new(ip, bind.port())
}

pub fn probe(addr: SocketAddr, host: &str) -> bool {
    connect(addr)
        .and_then(|mut s| exchange(&mut s, host))
        .is_ok_and(|r| healthy(&r))
}

/// Liveness probe over TLS to the loopback listener. The certificate chain is not verified: the probe
/// sends no secrets and only reads the status line, and the cert may be self-signed or name a VPN host.
pub fn probe_tls(addr: SocketAddr, host: &str) -> bool {
    tls_request(addr, host).is_ok_and(|r| healthy(&r))
}

fn healthy(resp: &str) -> bool {
    let ok_status = resp.starts_with("HTTP/1.1 200") || resp.starts_with("HTTP/1.0 200");
    ok_status
        && resp
            .split_once("\r\n\r\n")
            .is_some_and(|(_, body)| body == "ok")
}

fn connect(addr: SocketAddr) -> std::io::Result<TcpStream> {
    let stream = TcpStream::connect_timeout(&addr, TIMEOUT)?;
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    Ok(stream)
}

fn exchange(stream: &mut impl ReadWrite, host: &str) -> std::io::Result<String> {
    write!(stream, "GET /healthz HTTP/1.0\r\nHost: {host}\r\n\r\n")?;
    let mut buf = Vec::new();
    // A TLS peer may close without close_notify; what arrived before that still counts.
    if let Err(e) = stream.take(4096).read_to_end(&mut buf)
        && buf.is_empty()
    {
        return Err(e);
    }
    String::from_utf8(buf).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
}

trait ReadWrite: Read + Write {}
impl<T: Read + Write> ReadWrite for T {}

fn tls_request(addr: SocketAddr, host: &str) -> anyhow::Result<String> {
    let provider = tls::ring();
    let cfg = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AnyCert(provider)))
        .with_no_client_auth();
    let name = ServerName::try_from(host.to_string()).unwrap_or(ServerName::from(addr.ip()));
    let conn = rustls::ClientConnection::new(Arc::new(cfg), name)?;
    let mut stream = rustls::StreamOwned::new(conn, connect(addr)?);
    Ok(exchange(&mut stream, host)?)
}

#[derive(Debug)]
struct AnyCert(Arc<CryptoProvider>);

impl ServerCertVerifier for AnyCert {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}
