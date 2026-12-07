use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream};
use std::time::Duration;

use anyhow::{Context, bail};

use crate::config::Config;

const TIMEOUT: Duration = Duration::from_secs(2);

pub fn run(cfg: &Config) -> anyhow::Result<()> {
    let bind: SocketAddr = cfg.server.bind.parse().context("parsing bind address")?;
    let addr = target(bind);
    if probe(addr) {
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

pub fn probe(addr: SocketAddr) -> bool {
    request(addr).is_ok_and(|resp| {
        let ok_status = resp.starts_with("HTTP/1.1 200") || resp.starts_with("HTTP/1.0 200");
        ok_status
            && resp
                .split_once("\r\n\r\n")
                .is_some_and(|(_, body)| body == "ok")
    })
}

fn request(addr: SocketAddr) -> std::io::Result<String> {
    let mut stream = TcpStream::connect_timeout(&addr, TIMEOUT)?;
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    stream.write_all(b"GET /healthz HTTP/1.0\r\nHost: localhost\r\n\r\n")?;
    let mut resp = String::new();
    stream.take(4096).read_to_string(&mut resp)?;
    Ok(resp)
}
