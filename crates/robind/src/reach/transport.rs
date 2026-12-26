//! The byte stream to the relay.
//!
//! A relay address is one of
//! - `tls://host:port#sha256=<hex>`: TLS, and the relay's certificate must have that SHA-256 fingerprint (no CA involved).
//!   Also accepted: `#sha256:<hex>`, any case for the scheme and the label, the pin in openssl's `AB:CD:…` form, and
//!   whitespace around the address.
//! - `tls://host:port`: TLS, checked against the Mozilla root set (`webpki-roots`) and the host name.
//! - `tcp://host:port` or a bare `host:port`: plain TCP, only to a loopback host.
//!
//! Nothing falls back: a pin mismatch, an untrusted certificate or plain TCP to another host is an error, never a plain connection.
use super::{ReachError, CONNECT_TIMEOUT};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::WebPkiSupportedAlgorithms;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;

pub type Reader = Box<dyn AsyncRead + Unpin + Send>;
pub type Writer = Box<dyn AsyncWrite + Unpin + Send>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Security {
    Plain,
    Roots,
    Pin([u8; 32]),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayAddr {
    pub host: String,
    pub port: u16,
    pub security: Security,
}

impl RelayAddr {
    pub fn parse(s: &str) -> Result<RelayAddr, ReachError> {
        let s = s.trim();
        let (scheme, rest) = s.split_once("://").unwrap_or(("tcp", s));
        let scheme = scheme.to_ascii_lowercase();
        let (hostport, pin) = match rest.split_once('#') {
            Some((h, f)) => {
                let label = f.get(..7).filter(|l| l.eq_ignore_ascii_case("sha256=") || l.eq_ignore_ascii_case("sha256:")).ok_or(ReachError::Address)?;
                (h, Some(&f[label.len()..]))
            }
            None => (rest, None),
        };
        let (host, port) = hostport.rsplit_once(':').ok_or(ReachError::Address)?;
        let host = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')).unwrap_or(host);
        let port: u16 = port.parse().map_err(|_| ReachError::Address)?;
        if host.is_empty() {
            return Err(ReachError::Address);
        }
        let security = match (scheme.as_str(), pin) {
            ("tcp", None) => Security::Plain,
            ("tls", None) => Security::Roots,
            ("tls", Some(p)) => Security::Pin(super::from_hex(&p.replace(':', "").to_ascii_lowercase()).ok_or(ReachError::Address)?),
            _ => return Err(ReachError::Address),
        };
        let loopback = host == "localhost" || host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback());
        if security == Security::Plain && !loopback {
            return Err(ReachError::Plain);
        }
        Ok(RelayAddr { host: host.to_string(), port, security })
    }
}

/// One address of several gets this long before the next is tried.
const ADDR_TIMEOUT: Duration = Duration::from_millis(1500);

/// The first address that connects. A silently dropped address must not use up [`CONNECT_TIMEOUT`], so each but the
/// last gets [`ADDR_TIMEOUT`]. The last has whatever is left.
pub(crate) async fn first_ok<A, T, F>(addrs: Vec<A>, mut connect: impl FnMut(A) -> F) -> std::io::Result<T>
where
    F: std::future::Future<Output = std::io::Result<T>>,
{
    let mut last = std::io::Error::from(std::io::ErrorKind::NotFound);
    let n = addrs.len();
    for (i, a) in addrs.into_iter().enumerate() {
        let r = if i + 1 == n {
            connect(a).await
        } else {
            tokio::time::timeout(ADDR_TIMEOUT, connect(a)).await.unwrap_or_else(|_| Err(std::io::ErrorKind::TimedOut.into()))
        };
        match r {
            Ok(t) => return Ok(t),
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// Opens the connection described by `addr`.
pub async fn dial(addr: &str) -> Result<(Reader, Writer), ReachError> {
    let a = RelayAddr::parse(addr)?;
    let work = async {
        let addrs = tokio::net::lookup_host((a.host.as_str(), a.port)).await?.collect();
        let tcp = first_ok(addrs, TcpStream::connect::<std::net::SocketAddr>).await?;
        let _ = tcp.set_nodelay(true);
        keepalive(&tcp);
        let config = match &a.security {
            Security::Plain => {
                let (r, w) = tcp.into_split();
                return Ok((Box::new(r) as Reader, Box::new(w) as Writer));
            }
            Security::Roots => client_builder()?.with_root_certificates(rustls::RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned())),
            Security::Pin(pin) => {
                let algs = provider().signature_verification_algorithms;
                client_builder()?.dangerous().with_custom_certificate_verifier(Arc::new(Pinned { pin: *pin, algs }))
            }
        };
        let name = ServerName::try_from(a.host.clone()).map_err(|_| ReachError::Address)?;
        let connector = tokio_rustls::TlsConnector::from(Arc::new(config.with_no_client_auth()));
        let tls = connector.connect(name, tcp).await.map_err(|e| tls_error(&e))?;
        let (r, w) = tokio::io::split(tls);
        Ok((Box::new(r) as Reader, Box::new(w) as Writer))
    };
    tokio::time::timeout(CONNECT_TIMEOUT, work).await.map_err(|_| ReachError::Timeout)?
}

/// *ring*, not aws-lc-rs: it builds with only a C compiler, which keeps the Linux cross-build of `robin-relay` simple.
/// rustls marks it deprecated for lacking post-quantum key exchange. The frames inside are already sealed end to end
/// (X25519, ChaCha20-Poly1305), so TLS here hides room ids and traffic shape, not task text.
#[allow(deprecated)]
pub(crate) fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

pub(crate) fn client_builder() -> Result<rustls::ConfigBuilder<rustls::ClientConfig, rustls::WantsVerifier>, ReachError> {
    rustls::ClientConfig::builder_with_provider(provider()).with_safe_default_protocol_versions().map_err(|_| ReachError::Tls)
}

/// A failed handshake: the pinned verifier's mismatch is [`ReachError::TlsPin`], any other TLS failure [`ReachError::Tls`].
fn tls_error(e: &std::io::Error) -> ReachError {
    match e.get_ref().and_then(|i| i.downcast_ref::<rustls::Error>()) {
        Some(rustls::Error::InvalidCertificate(rustls::CertificateError::ApplicationVerificationFailure)) => ReachError::TlsPin,
        Some(_) => ReachError::Tls,
        None => ReachError::Io,
    }
}

/// TCP keepalive, so a connection whose network went away (Wi-Fi to VPN) errors within about 30 s instead of hanging.
/// On Linux (the relay host) also `TCP_USER_TIMEOUT`: data unacknowledged for 30 s ends the connection, which keepalive
/// misses while writes are outstanding.
pub fn keepalive(s: &TcpStream) {
    let k = socket2::TcpKeepalive::new().with_time(Duration::from_secs(15)).with_interval(Duration::from_secs(5)).with_retries(3);
    let sock = socket2::SockRef::from(s);
    let _ = sock.set_tcp_keepalive(&k);
    #[cfg(target_os = "linux")]
    let _ = sock.set_tcp_user_timeout(Some(Duration::from_secs(30)));
}

/// Lowercase hex SHA-256 of a DER certificate: the value after `#sha256=`.
pub fn fingerprint(der: &[u8]) -> String {
    use sha2::Digest;
    super::to_hex(&sha2::Sha256::digest(der))
}

/// Server side: the certificate chain and key (PEM). Also returns the leaf certificate's fingerprint.
pub fn server_config(cert: &Path, key: &Path) -> Result<(Arc<rustls::ServerConfig>, String), String> {
    use rustls::pki_types::pem::PemObject;
    use rustls::pki_types::PrivateKeyDer;
    let chain: Vec<CertificateDer<'static>> = CertificateDer::pem_file_iter(cert)
        .and_then(|i| i.collect())
        .map_err(|e| format!("cannot read the certificate {}: {e}", cert.display()))?;
    let leaf = chain.first().ok_or_else(|| format!("no certificate in {}", cert.display()))?;
    let fp = fingerprint(leaf.as_ref());
    if let Some(code) = key_warning(key) {
        eprintln!("robin-relay: warning {code}");
    }
    let key = PrivateKeyDer::from_pem_file(key).map_err(|e| format!("cannot read the key {}: {e}", key.display()))?;
    let config = rustls::ServerConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_no_client_auth()
        .with_single_cert(chain, key)
        .map_err(|e| format!("certificate and key do not fit: {e}"))?;
    Ok((Arc::new(config), fp))
}

/// `tls_key_readable` when the key file is readable by its group or by others (it should be 0600).
pub fn key_warning(key: &Path) -> Option<&'static str> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(key).ok().filter(|m| m.permissions().mode() & 0o077 != 0).map(|_| "tls_key_readable")
}

/// Writes a new self-signed `cert.pem` (mode 0644) and `key.pem` (mode 0600) into `dir` and returns the fingerprint.
/// Existing files are never overwritten.
pub fn generate_cert(dir: &Path) -> Result<String, String> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let ck = rcgen::generate_simple_self_signed(vec!["robin-relay".to_string()]).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let write = |name: &str, mode: u32, body: &str| {
        let p = dir.join(name);
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&p)
            .and_then(|mut f| f.write_all(body.as_bytes()))
            .map_err(|e| format!("cannot write {}: {e}", p.display()))
    };
    if dir.join("key.pem").exists() || dir.join("cert.pem").exists() {
        return Err(format!("{} already has cert.pem or key.pem", dir.display()));
    }
    write("key.pem", 0o600, &ck.signing_key.serialize_pem())?;
    write("cert.pem", 0o644, &ck.cert.pem())?;
    Ok(fingerprint(ck.cert.der()))
}

#[derive(Debug)]
struct Pinned {
    pin: [u8; 32],
    algs: WebPkiSupportedAlgorithms,
}

impl ServerCertVerifier for Pinned {
    /// Only the leaf's fingerprint counts: no chain, name or expiry check, since the pin names exactly one certificate.
    fn verify_server_cert(&self, leaf: &CertificateDer<'_>, _: &[CertificateDer<'_>], _: &ServerName<'_>, _: &[u8], _: UnixTime) -> Result<ServerCertVerified, rustls::Error> {
        use sha2::Digest;
        if sha2::Sha256::digest(leaf.as_ref()).as_slice() == self.pin {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::InvalidCertificate(rustls::CertificateError::ApplicationVerificationFailure))
        }
    }
    fn verify_tls12_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(m, c, d, &self.algs)
    }
    fn verify_tls13_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(m, c, d, &self.algs)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algs.supported_schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reach::relay::Relay;
    use crate::reach::{join_frame, parse_wire, read_frame, write_frame, Role, Wire};
    use tokio::net::TcpListener;

    fn parse(s: &str) -> Result<RelayAddr, ReachError> {
        RelayAddr::parse(s)
    }

    #[tokio::test(start_paused = true)]
    async fn a_silent_first_address_does_not_hide_the_second() {
        let t0 = tokio::time::Instant::now();
        let r = tokio::time::timeout(CONNECT_TIMEOUT, first_ok(vec![1u8, 2], |a| async move {
            if a == 1 {
                std::future::pending::<()>().await;
            }
            Ok(a)
        }))
        .await;
        assert_eq!(r.expect("inside the limit").unwrap(), 2);
        assert_eq!(t0.elapsed(), ADDR_TIMEOUT);
    }

    #[test]
    fn plain_tcp_is_for_loopback_only() {
        for ok in ["127.0.0.1:7878", "tcp://127.0.0.1:7878", "tcp://localhost:1", "tcp://[::1]:9"] {
            assert_eq!(parse(ok).map(|a| a.security), Ok(Security::Plain), "{ok}");
        }
        assert_eq!(parse("tcp://[::1]:9").unwrap().host, "::1");
        for public in ["relay.example.com:7878", "tcp://203.0.113.7:7878", "tcp://0.0.0.0:7878", "tcp://localhost.example.com:1", "tcp://[2001:db8::1]:1"] {
            assert_eq!(parse(public), Err(ReachError::Plain), "{public}");
        }
    }

    #[test]
    fn tls_addresses_carry_their_pin() {
        let hex = "ab".repeat(32);
        assert_eq!(parse("tls://relay.example.com:443"), Ok(RelayAddr { host: "relay.example.com".into(), port: 443, security: Security::Roots }));
        assert_eq!(parse(&format!("tls://203.0.113.7:7878#sha256={hex}")).unwrap().security, Security::Pin([0xab; 32]));
        // the openssl form (upper case, colons) is the same pin
        let openssl = vec!["AB"; 32].join(":");
        assert_eq!(parse(&format!("tls://h:1#sha256={openssl}")).unwrap().security, Security::Pin([0xab; 32]));
        // the forms people paste: upper-case scheme or label, "sha256:", surrounding whitespace
        for form in [format!("TLS://h:1#SHA256={hex}"), format!("tls://h:1#sha256:{hex}"), format!("  tls://h:1#sha256={hex}\n"), format!("Tls://h:1#Sha256:{openssl}")] {
            assert_eq!(parse(&form).unwrap(), RelayAddr { host: "h".into(), port: 1, security: Security::Pin([0xab; 32]) }, "{form}");
        }
        assert_eq!(parse(" TCP://127.0.0.1:1 ").unwrap().security, Security::Plain);
        for bad in ["tls://h", "tls://h:99999", "tls://:1", "udp://h:1", "tls://h:1#sha256=abc", "tls://h:1#md5=00", "tcp://127.0.0.1:1#sha256=ab", ""] {
            assert_eq!(parse(bad), Err(ReachError::Address), "{bad}");
        }
    }

    async fn tls_relay(dir: &Path) -> (std::net::SocketAddr, String, Relay) {
        let fp = generate_cert(dir).unwrap();
        let (cfg, served) = server_config(&dir.join("cert.pem"), &dir.join("key.pem")).unwrap();
        assert_eq!(fp, served);
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let relay = Relay::new();
        let r2 = relay.clone();
        tokio::spawn(async move { r2.serve_tls(l, cfg).await });
        (addr, fp, relay)
    }

    async fn next(r: &mut Reader) -> Wire {
        let f = tokio::time::timeout(Duration::from_secs(2), read_frame(r)).await.expect("timeout").unwrap();
        parse_wire(f).unwrap()
    }

    #[tokio::test]
    async fn a_pinned_tls_connection_carries_frames_through_the_relay() {
        let d = tempfile::tempdir().unwrap();
        let (addr, fp, _) = tls_relay(d.path()).await;
        let url = format!("tls://{addr}#sha256={fp}");
        let room = [5u8; 16];
        let (mut mac_r, mut mac_w) = dial(&url).await.unwrap();
        write_frame(&mut mac_w, &join_frame(Role::Mac, &room)).await.unwrap();
        let (mut phone_r, mut phone_w) = dial(&url).await.unwrap();
        write_frame(&mut phone_w, &join_frame(Role::Phone, &room)).await.unwrap();
        assert_eq!(next(&mut mac_r).await, Wire::PeerJoined);
        assert_eq!(next(&mut phone_r).await, Wire::PeerJoined);
        write_frame(&mut phone_w, b"sealed-1").await.unwrap();
        assert_eq!(next(&mut mac_r).await, Wire::Data(b"sealed-1".to_vec()));
        write_frame(&mut mac_w, b"sealed-2").await.unwrap();
        assert_eq!(next(&mut phone_r).await, Wire::Data(b"sealed-2".to_vec()));
    }

    #[tokio::test]
    async fn a_wrong_pin_fails_closed_and_nothing_falls_back_to_plain() {
        let d = tempfile::tempdir().unwrap();
        let (addr, fp, relay) = tls_relay(d.path()).await;
        let wrong: String = fp.chars().rev().collect();
        assert_eq!(dial(&format!("tls://{addr}#sha256={wrong}")).await.err(), Some(ReachError::TlsPin));
        // without the pin a self-signed relay is not trusted
        assert_eq!(dial(&format!("tls://{addr}")).await.err(), Some(ReachError::Tls));
        // plain TCP to the TLS relay joins nothing
        let (mut r, mut w) = dial(&format!("tcp://{addr}")).await.unwrap();
        let _ = write_frame(&mut w, &join_frame(Role::Mac, &[6u8; 16])).await;
        assert!(tokio::time::timeout(Duration::from_secs(2), read_frame(&mut r)).await.unwrap().is_err());
        assert_eq!(relay.room_count(), 0);
        // and plain TCP to a host that is not this machine is refused before any packet goes out
        assert_eq!(dial("tcp://203.0.113.7:7878").await.err(), Some(ReachError::Plain));
    }

    #[test]
    fn a_key_others_can_read_is_reported() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        generate_cert(d.path()).unwrap();
        let key = d.path().join("key.pem");
        assert_eq!(key_warning(&key), None);
        for mode in [0o640, 0o604, 0o644] {
            std::fs::set_permissions(&key, std::fs::Permissions::from_mode(mode)).unwrap();
            assert_eq!(key_warning(&key), Some("tls_key_readable"), "{mode:o}");
        }
        // still served: the warning does not stop the relay
        assert!(server_config(&d.path().join("cert.pem"), &key).is_ok());
    }

    #[test]
    fn a_generated_key_is_private_and_never_overwritten() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let fp = generate_cert(d.path()).unwrap();
        assert_eq!(fp.len(), 64);
        assert_eq!(std::fs::metadata(d.path().join("key.pem")).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::metadata(d.path().join("cert.pem")).unwrap().permissions().mode() & 0o777, 0o644);
        let key = std::fs::read(d.path().join("key.pem")).unwrap();
        assert!(generate_cert(d.path()).is_err());
        assert_eq!(std::fs::read(d.path().join("key.pem")).unwrap(), key);
        assert_eq!(server_config(&d.path().join("cert.pem"), &d.path().join("key.pem")).unwrap().1, fp);
    }

    #[tokio::test]
    async fn connections_probe_a_network_that_went_away() {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let s = TcpStream::connect(l.local_addr().unwrap()).await.unwrap();
        keepalive(&s);
        assert!(socket2::SockRef::from(&s).keepalive().unwrap());
    }
}
