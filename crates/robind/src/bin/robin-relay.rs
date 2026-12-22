//! The Robin relay: forwards opaque encrypted frames between a Mac and a phone. It never sees plaintext.
//!
//!   robin-relay [--bind ADDR] [--tls-cert CERT.pem --tls-key KEY.pem]
//!   robin-relay --gen-cert DIR
//!
//! The default bind is 127.0.0.1:7878. Plain TCP is for loopback only. A non-loopback bind needs `--tls-cert` and `--tls-key`.
//! `--gen-cert DIR` writes a self-signed `cert.pem` (mode 0644) and `key.pem` (mode 0600) and prints `sha256=<hex>`, the fingerprint
//! clients pin with `tls://host:port#sha256=<hex>`. With TLS the relay prints that fingerprint after the `listening` line.
//! Frames are end-to-end encrypted either way. TLS hides room ids and traffic from the network. The relay still cannot
//! authenticate a join (it never sees the pairing key), so it limits joins per room and rooms per IP.
use robind::eprintln;
use robind::reach::relay::Relay;
use robind::reach::transport::{generate_cert, server_config};
use std::net::SocketAddr;
use std::path::PathBuf;

const USAGE: &str = "usage: robin-relay [--bind ADDR] [--tls-cert CERT.pem --tls-key KEY.pem] | --gen-cert DIR\n  default bind 127.0.0.1:7878; a non-loopback bind needs TLS";

/// Plain TCP only on loopback. Anything reachable from another machine needs TLS.
fn check_bind(addr: SocketAddr, tls: bool) -> Result<(), String> {
    if addr.ip().is_loopback() || tls {
        Ok(())
    } else {
        Err(format!("{addr} is not a loopback address. A relay reachable from the network needs --tls-cert and --tls-key (make them with --gen-cert DIR)."))
    }
}

fn die(msg: &str, code: i32) -> ! {
    eprintln!("robin-relay: {msg}");
    std::process::exit(code)
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let mut bind = "127.0.0.1:7878".to_string();
    let (mut cert, mut key, mut gen): (Option<PathBuf>, Option<PathBuf>, Option<PathBuf>) = (None, None, None);
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let mut value = || args.next().unwrap_or_else(|| die(&format!("{a} needs a value"), 2));
        match a.as_str() {
            "--bind" => bind = value(),
            "--tls-cert" => cert = Some(value().into()),
            "--tls-key" => key = Some(value().into()),
            "--gen-cert" => gen = Some(value().into()),
            "--allow-public" => die("plain public relays were removed; use --tls-cert/--tls-key (see --gen-cert)", 2),
            "-h" | "--help" => {
                println!("{USAGE}");
                return;
            }
            other => die(&format!("unknown argument {other}\n{USAGE}"), 2),
        }
    }
    if let Some(dir) = gen {
        match generate_cert(&dir) {
            Ok(fp) => {
                println!("cert {}\nkey {}\nsha256={fp}", dir.join("cert.pem").display(), dir.join("key.pem").display());
                return;
            }
            Err(e) => die(&e, 1),
        }
    }
    let tls = match (cert, key) {
        (Some(c), Some(k)) => Some(server_config(&c, &k).unwrap_or_else(|e| die(&e, 2))),
        (None, None) => None,
        _ => die("--tls-cert and --tls-key go together", 2),
    };
    let addr: SocketAddr = bind.parse().unwrap_or_else(|_| die("bad --bind address", 2));
    check_bind(addr, tls.is_some()).unwrap_or_else(|e| die(&e, 2));
    let listener = tokio::net::TcpListener::bind(addr).await.unwrap_or_else(|e| die(&format!("cannot bind {addr}: {e}"), 1));
    println!("listening {}", listener.local_addr().expect("addr"));
    match tls {
        Some((config, fp)) => {
            println!("tls sha256={fp}");
            Relay::new().serve_tls(listener, config).await
        }
        None => Relay::new().serve(listener).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_public_bind_needs_tls() {
        let public: SocketAddr = "0.0.0.0:7878".parse().unwrap();
        let lan: SocketAddr = "192.168.1.5:7878".parse().unwrap();
        let local: SocketAddr = "127.0.0.1:7878".parse().unwrap();
        assert!(check_bind(public, false).unwrap_err().contains("--tls-cert"));
        assert!(check_bind(lan, false).is_err());
        assert!(check_bind(public, true).is_ok());
        assert!(check_bind(local, false).is_ok());
        assert!(check_bind(local, true).is_ok());
    }
}
