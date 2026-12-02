//! HTTPS to the ArgonFetch server: https only, public host names and addresses only (checked again after every redirect), no
//! cookies, no tokens, nothing about the person. Every open connection is known, so `Net::close` ends them at once (`stop` must
//! not wait for a server that stalls).
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;
use url::{Host, Url};

const REDIRECTS: usize = 5;

/// An https address of a public host name: no user name or password, no IP literal, no local names.
pub fn public_https(u: &str) -> Option<Url> {
    let p = Url::parse(u).ok()?;
    if p.scheme() != "https" || !p.username().is_empty() || p.password().is_some() { return None; }
    let Host::Domain(d) = p.host()? else { return None };
    let h = d.trim_end_matches('.').to_ascii_lowercase();
    if !h.contains('.') || h.split('.').all(|l| l.chars().all(|c| c.is_ascii_digit())) { return None; }
    if [".local", ".internal", ".lan", ".localhost", ".corp", ".home"].iter().any(|s| h.ends_with(s)) { return None; }
    Some(p)
}

/// The server address from the settings, without a trailing slash; a path is fine (a reverse proxy), a query is not.
pub fn server(text: &str) -> Option<String> {
    let t = text.trim();
    if t.len() > 300 { return None; }
    let p = public_https(t)?;
    (p.query().is_none() && p.fragment().is_none()).then(|| p.as_str().trim_end_matches('/').to_string())
}

/// Not loopback, private, link-local, shared (CGNAT), multicast or reserved, also not inside an IPv6 address that embeds IPv4.
pub fn public_ip(ip: IpAddr) -> bool {
    fn v4(a: Ipv4Addr) -> bool {
        let o = a.octets();
        !(a.is_loopback() || a.is_private() || a.is_link_local() || a.is_multicast() || o[0] == 0 || o[0] >= 240
            || (o[0] == 100 && o[1] & 0xC0 == 64) || (o[0] == 198 && o[1] & 0xFE == 18))
    }
    match ip {
        IpAddr::V4(a) => v4(a),
        IpAddr::V6(a) => {
            if let Some(m) = a.to_ipv4_mapped() { return v4(m); }
            // Global unicast (2000::/3) only, without 6to4 (2002::/16) and Teredo (2001::/32), which can lead into private IPv4.
            // NAT64 (64:ff9b::/96) networks use it for every IPv4-only server: the embedded address is checked.
            let s = a.segments();
            if s[..6] == [0x64, 0xFF9B, 0, 0, 0, 0] { return v4(Ipv4Addr::new((s[6] >> 8) as u8, s[6] as u8, (s[7] >> 8) as u8, s[7] as u8)); }
            s[0] & 0xE000 == 0x2000 && s[0] != 0x2002 && !(s[0] == 0x2001 && s[1] == 0)
        }
    }
}

/// DNS: every address of the name must be public; these are the ones connected to.
fn resolve(netloc: &str) -> io::Result<Vec<SocketAddr>> {
    let v: Vec<SocketAddr> = netloc.to_socket_addrs()?.collect();
    if v.is_empty() || v.iter().any(|a| !public_ip(a.ip())) { return Err(io::Error::new(io::ErrorKind::PermissionDenied, "not a public address")); }
    Ok(v)
}

fn tls() -> Arc<rustls::ClientConfig> {
    static C: OnceLock<Arc<rustls::ClientConfig>> = OnceLock::new();
    C.get_or_init(|| {
        let mut roots = rustls::RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        // The system's store too, so a company network with a TLS-inspecting proxy works.
        roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
        Arc::new(rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions().expect("tls versions").with_root_certificates(roots).with_no_client_auth())
    }).clone()
}

#[derive(Default)]
struct Open { closed: AtomicBool, sockets: Mutex<Vec<TcpStream>> }

/// The rustls connector, remembering each connection's socket.
struct Connector(Weak<Open>);
impl ureq::TlsConnector for Connector {
    fn connect(&self, name: &str, io: Box<dyn ureq::ReadWrite>) -> Result<Box<dyn ureq::ReadWrite>, ureq::Error> {
        let open = self.0.upgrade().ok_or_else(|| io::Error::other("closed"))?;
        if let Some(s) = io.socket().and_then(|s| s.try_clone().ok()) { open.sockets.lock().unwrap_or_else(|e| e.into_inner()).push(s); }
        // Checked after the push: `close` either sees the socket or is seen here.
        if open.closed.load(Ordering::SeqCst) { return Err(io::Error::other("closed").into()); }
        ureq::TlsConnector::connect(&tls(), name, io)
    }
}

/// The connections of one piece of work (a resolve, a download).
pub struct Net { agent: ureq::Agent, open: Arc<Open> }

pub enum Error { /// The address, or one it redirects to, is not allowed.
    Refused, /// No connection, or it was cut.
    Offline, /// The server answered with this status and text.
    Status(u16, Vec<u8>) }

impl Net {
    pub fn new(read_timeout: Duration) -> Net {
        let open = Arc::new(Open::default());
        let agent = ureq::AgentBuilder::new().tls_connector(Arc::new(Connector(Arc::downgrade(&open)))).timeout_connect(Duration::from_secs(8)).timeout_read(read_timeout)
            .redirects(0).resolver(resolve).max_idle_connections(0).https_only(true).user_agent("Webox Advanced Player").build();
        Net { agent, open }
    }
    /// Ends every connection now and refuses new ones.
    pub fn close(&self) {
        self.open.closed.store(true, Ordering::SeqCst);
        for s in self.open.sockets.lock().unwrap_or_else(|e| e.into_inner()).drain(..) { let _ = s.shutdown(std::net::Shutdown::Both); }
    }
    /// GET, following redirects by hand with every hop checked.
    pub fn get(&self, url: &str) -> Result<ureq::Response, Error> {
        let mut at = public_https(url).ok_or(Error::Refused)?;
        for _ in 0..=REDIRECTS {
            let r = match self.agent.request_url("GET", &at).call() {
                Ok(r) => r,
                Err(ureq::Error::Status(s, r)) => return Err(Error::Status(s, read(r, 64 * 1024))),
                Err(_) => return Err(Error::Offline),
            };
            if !(300..400).contains(&r.status()) { return Ok(r); }
            at = r.header("Location").and_then(|l| hop(&at, l)).ok_or(Error::Refused)?;
        }
        Err(Error::Refused)
    }
}

/// Where a redirect leads, when that is allowed.
pub fn hop(from: &Url, location: &str) -> Option<Url> { public_https(from.join(location).ok()?.as_str()) }

/// At most `cap` bytes of a body (what came, when the connection breaks).
pub fn read(r: ureq::Response, cap: u64) -> Vec<u8> {
    use std::io::Read;
    let mut b = vec![];
    let _ = r.into_reader().take(cap).read_to_end(&mut b);
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_https_to_public_hosts() {
        assert_eq!(server(" https://app.argonfetch.dev/ ").as_deref(), Some("https://app.argonfetch.dev"));
        assert_eq!(server("https://media.example.com/argon").as_deref(), Some("https://media.example.com/argon"));
        for no in ["", "app.argonfetch.dev", "http://app.argonfetch.dev", "https://localhost:8080", "https://192.168.1.5", "https://[::1]", "https://nas.local", "https://nas", "https://0x7f.1",
            "https://u:p@example.com", "https://example.com/?a=b", "https://example.com/#x", "ftp://example.com"] { assert_eq!(server(no), None, "{no}"); }
    }

    #[test]
    fn only_public_addresses() {
        let ip = |s: &str| public_ip(s.parse().unwrap());
        for ok in ["1.1.1.1", "2606:4700:4700::1111", "::ffff:8.8.8.8", "64:ff9b::808:808"] { assert!(ip(ok), "{ok}"); }
        for no in ["127.0.0.1", "10.0.0.1", "172.16.0.1", "192.168.0.1", "169.254.169.254", "100.64.0.1", "0.0.0.0", "224.0.0.1", "255.255.255.255", "198.18.0.1",
            "::1", "::", "fe80::1", "fc00::1", "ff02::1", "::ffff:127.0.0.1", "64:ff9b::a00:1", "2002:a00:1::", "2001::1"] { assert!(!ip(no), "{no}"); }
        assert!(resolve("127.0.0.1:443").is_err() && resolve("[::1]:443").is_err());
    }

    #[test]
    fn redirects_stay_https_and_public() {
        let from = public_https("https://app.example.com/a/b").unwrap();
        assert_eq!(hop(&from, "/c").unwrap().as_str(), "https://app.example.com/c");
        assert!(hop(&from, "https://cdn.example.net/x").is_some());
        for no in ["http://app.example.com/c", "//10.0.0.1/", "https://localhost/", "file:///etc/passwd"] { assert!(hop(&from, no).is_none(), "{no}"); }
        assert!(matches!(Net::new(Duration::from_secs(1)).get("http://example.com/"), Err(Error::Refused)));
    }

    #[test]
    fn a_closed_net_refuses() {
        let n = Net::new(Duration::from_secs(1));
        n.close();
        assert!(n.open.closed.load(Ordering::SeqCst));
        assert!(n.open.sockets.lock().unwrap().is_empty());
    }
}
