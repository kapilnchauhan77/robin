//! The Robin relay: forwards opaque encrypted frames between a Mac and a phone. It never sees plaintext.
//!
//! `robin-relay [--bind ADDR]`. The default is 127.0.0.1:7878. A non-loopback address is refused unless `--allow-public` is given.
//! Frames are end-to-end encrypted, but the connection to the relay is plain TCP and the relay cannot authenticate a join (it never
//! sees the pairing key). It limits joins per room and rooms per IP. The client does not support TLS, so a TLS reverse proxy
//! in front is not usable yet. Run it on a network you trust, and only when you want phone access.
use robind::reach::relay::Relay;
use std::net::SocketAddr;

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let mut bind = "127.0.0.1:7878".to_string();
    let mut public = false;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--bind" => bind = args.next().unwrap_or_default(),
            "--allow-public" => public = true,
            "-h" | "--help" => {
                println!("usage: robin-relay [--bind ADDR] [--allow-public]\n  default bind 127.0.0.1:7878; non-loopback needs --allow-public");
                return;
            }
            other => {
                eprintln!("robin-relay: unknown argument {other}");
                std::process::exit(2);
            }
        }
    }
    let addr: SocketAddr = match bind.parse() {
        Ok(a) => a,
        Err(_) => {
            eprintln!("robin-relay: bad --bind address");
            std::process::exit(2);
        }
    };
    if !addr.ip().is_loopback() && !public {
        eprintln!("robin-relay: {addr} is not a loopback address. Pass --allow-public to listen beyond this machine.");
        std::process::exit(2);
    }
    let listener = match tokio::net::TcpListener::bind(addr).await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("robin-relay: cannot bind {addr}: {e}");
            std::process::exit(1);
        }
    };
    println!("listening {}", listener.local_addr().expect("addr"));
    Relay::new().serve(listener).await;
}
