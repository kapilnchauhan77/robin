//! Mac-side pairing: `robin-pair <relay> [--out FILE] [--timeout SECS]`.
//!
//! Prints the pairing QR payload (`robin://pair?...`) for the phone, waits for the phone to pair through the relay and
//! writes `~/Robin/reach.json` (`{"relay", "peer"}`, mode 0600, written whole). It refuses to replace an existing file.
//! The relay address is `tls://host:port#sha256=<hex>`, `tls://host:port` or loopback `tcp://` (`reach::transport`).
//! Restart Robin afterwards so robind dials the relay.
use robind::eprintln;
use robind::reach::endpoint::mac_pair;
use robind::reach::MacPairing;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

fn die(msg: &str) -> ! {
    eprintln!("robin-pair: {msg}");
    std::process::exit(2)
}

fn flag<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter().position(|a| a == name).map(|i| args.get(i + 1).map(String::as_str).unwrap_or_else(|| die(&format!("{name} needs a value"))))
}

/// The file robind reads, written to a private temp file in the same folder and renamed into place.
fn write_pairing(path: &Path, relay: &str, peer_json: &str) -> std::io::Result<()> {
    let peer: serde_json::Value = serde_json::from_str(peer_json).map_err(std::io::Error::other)?;
    let body = serde_json::json!({ "relay": relay, "peer": peer }).to_string();
    let dir = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(".reach.json.{}", std::process::id()));
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
    f.write_all(body.as_bytes())?;
    f.sync_all()?;
    std::fs::rename(&tmp, path)
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let relay = args.first().filter(|a| !a.starts_with("--")).unwrap_or_else(|| die("usage: robin-pair <relay> [--out FILE] [--timeout SECS]"));
    let out = flag(&args, "--out").map(PathBuf::from).unwrap_or_else(robind::remote::default_pairing_path);
    let secs: u64 = flag(&args, "--timeout").map(|s| s.parse().unwrap_or_else(|_| die("--timeout needs seconds"))).unwrap_or(300);
    if out.exists() {
        die(&format!("{} exists; move it away to pair again", out.display()));
    }
    let mut pairing = MacPairing::new(relay);
    println!("{}", pairing.offer().to_qr());
    let _ = std::io::stdout().flush();
    match mac_pair(&mut pairing, Duration::from_secs(secs)).await {
        Ok(peer) => match write_pairing(&out, relay, &peer.to_json()) {
            Ok(()) => println!("paired: wrote {} (restart Robin to link)", out.display()),
            Err(e) => die(&format!("could not write {}: {e}", out.display())),
        },
        Err(e) => die(&format!("pairing failed: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pairing_file_is_private_and_parses_for_robind() {
        let d = std::env::temp_dir().join(format!("robin-pair-test-{}", std::process::id()));
        let p = d.join("reach.json");
        let peer = r#"{"role":"mac","room":"00112233445566778899aabbccddeeff","root":"0000000000000000000000000000000000000000000000000000000000000000"}"#;
        write_pairing(&p, "tls://100.1.2.3:7878#sha256=00", peer).unwrap();
        let mode = std::fs::metadata(&p).unwrap().permissions();
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&mode) & 0o777, 0o600);
        let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(v["peer"]["role"], "mac");
        assert_eq!(v["relay"], "tls://100.1.2.3:7878#sha256=00");
        std::fs::remove_dir_all(&d).unwrap();
    }
}
