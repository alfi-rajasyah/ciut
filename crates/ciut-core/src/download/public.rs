//! Keeps yt-dlp away from this computer and its network, for users who are somewhere else.
//!
//! An address can redirect, and a playlist can point anywhere, so a look at the address that the
//! user typed is not enough. Instead, yt-dlp and FFmpeg send everything through this small HTTP
//! proxy. It resolves each name once and connects only if the result is a public address.

use std::{
    io::{self, Read, Write},
    net::{
        IpAddr, Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs,
    },
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

const TIMEOUT: Duration = Duration::from_secs(30);
const MAX_HEAD_BYTES: usize = 64 * 1024;
/// yt-dlp would use other programs without a proxy for the other protocols, such as RTMP.
const FORMAT_FILTER: &str =
    "[protocol~='^(https?|m3u8(_native)?|http_dash_segments|ism|f4m|bunnycdn|soopvod)$']";

/// Tells if a connection to the first address is allowed. The second one is the own address of the
/// connection, once it exists.
type Policy = fn(IpAddr, Option<IpAddr>) -> bool;

/// Runs until it is dropped.
pub(super) struct PublicProxy {
    address: SocketAddr,
    shared: Arc<Shared>,
}

struct Shared {
    policy: Policy,
    refused: AtomicBool,
    stopped: AtomicBool,
}

impl PublicProxy {
    pub fn start() -> io::Result<Self> {
        Self::with_policy(|address, own| is_public(address) && own != Some(address))
    }

    fn with_policy(policy: Policy) -> io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let address = listener.local_addr()?;
        let shared = Arc::new(Shared {
            policy,
            refused: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
        });
        let accepting = Arc::clone(&shared);
        thread::Builder::new()
            .name("ciut-proxy".into())
            .spawn(move || {
                for client in listener.incoming() {
                    if accepting.stopped.load(Ordering::Relaxed) {
                        break;
                    }
                    let shared = Arc::clone(&accepting);
                    if let Ok(client) = client {
                        // Without a thread, the connection closes and yt-dlp reports an error.
                        let _ = thread::Builder::new().spawn(move || serve(client, &shared));
                    }
                }
            })?;
        Ok(Self { address, shared })
    }

    pub fn set_up(&self, command: &mut Command) {
        command.args(["--proxy", &format!("http://{}", self.address)]);
        // yt-dlp tells FFmpeg about the proxy, but FFmpeg also looks at these exceptions.
        command.env_remove("no_proxy").env_remove("NO_PROXY");
    }

    /// Whether yt-dlp wanted an address that is not public.
    pub fn has_refused(&self) -> bool {
        self.shared.refused.load(Ordering::Relaxed)
    }
}

impl Drop for PublicProxy {
    fn drop(&mut self) {
        self.shared.stopped.store(true, Ordering::Relaxed);
        // Wakes the thread that waits for connections.
        let _ = TcpStream::connect_timeout(&self.address, TIMEOUT);
    }
}

/// Limits a format selection to the protocols that use the proxy.
pub(super) fn limit_formats(selection: &str) -> String {
    format!("({selection}){FORMAT_FILTER}")
}

fn serve(mut client: TcpStream, shared: &Shared) -> Option<()> {
    client.set_read_timeout(Some(TIMEOUT)).ok()?;
    let (head, rest) = read_head(&mut client)?;
    let Some(request) = Request::parse(&head) else {
        return answer(&mut client, "400 Bad Request");
    };
    let mut site = match connect(&request.host, request.port, shared.policy) {
        Ok(site) => site,
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            shared.refused.store(true, Ordering::Relaxed);
            return answer(&mut client, "403 Forbidden");
        }
        Err(_) => return answer(&mut client, "502 Bad Gateway"),
    };
    match &request.head {
        Some(head) => site.write_all(head.as_bytes()).ok()?,
        None => client
            .write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
            .ok()?,
    }
    site.write_all(&rest).ok()?;

    // yt-dlp and FFmpeg have their own time limits.
    client.set_read_timeout(None).ok()?;
    let (mut from_client, mut to_site) = (client.try_clone().ok()?, site.try_clone().ok()?);
    let upload = thread::Builder::new()
        .spawn(move || {
            let _ = io::copy(&mut from_client, &mut to_site);
            // The client is gone, so nobody needs the rest of the answer.
            let _ = to_site.shutdown(Shutdown::Both);
        })
        .ok()?;
    let _ = io::copy(&mut site, &mut client);
    let _ = client.shutdown(Shutdown::Both);
    upload.join().ok()
}

fn answer(client: &mut TcpStream, status: &str) -> Option<()> {
    let head = format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    client.write_all(head.as_bytes()).ok()
}

/// Returns the head of the request, and what came after it.
fn read_head(client: &mut TcpStream) -> Option<(String, Vec<u8>)> {
    let mut bytes = Vec::new();
    let mut buffer = [0; 4096];
    loop {
        if let Some(end) = bytes.windows(4).position(|part| part == b"\r\n\r\n") {
            let rest = bytes.split_off(end + 4);
            return Some((String::from_utf8(bytes).ok()?, rest));
        }
        let count = client.read(&mut buffer).ok()?;
        if count == 0 || bytes.len() > MAX_HEAD_BYTES {
            return None;
        }
        bytes.extend_from_slice(&buffer[..count]);
    }
}

struct Request {
    host: String,
    port: u16,
    /// What the site gets. `None` for a tunnel, which the client fills itself.
    head: Option<String>,
}

impl Request {
    fn parse(head: &str) -> Option<Self> {
        let (line, headers) = head.split_once("\r\n")?;
        let mut parts = line.split(' ');
        let (method, target, version) = (parts.next()?, parts.next()?, parts.next()?);
        let is_tunnel = method == "CONNECT";
        let url = if is_tunnel {
            url::Url::parse(&format!("https://{target}")).ok()?
        } else {
            url::Url::parse(target).ok()?
        };
        if !is_tunnel && url.scheme() != "http" {
            return None;
        }
        let host = match url.host()? {
            url::Host::Domain(name) => name.to_owned(),
            url::Host::Ipv4(address) => address.to_string(),
            url::Host::Ipv6(address) => address.to_string(),
        };
        let port = url.port_or_known_default()?;
        let head = (!is_tunnel).then(|| {
            let path = &url[url::Position::BeforePath..url::Position::AfterQuery];
            let mut head = format!("{method} {path} {version}\r\n");
            for header in headers.split("\r\n").filter(|header| !header.is_empty()) {
                let name = header.split(':').next().unwrap_or_default();
                let name = name.trim().to_ascii_lowercase();
                if name != "connection" && !name.starts_with("proxy-") {
                    head.push_str(header);
                    head.push_str("\r\n");
                }
            }
            // The next request can be for another site, so it needs a new connection.
            head.push_str("Connection: close\r\n\r\n");
            head
        });
        Some(Self { host, port, head })
    }
}

/// The error is `PermissionDenied` if the policy allows no address of this host.
fn connect(host: &str, port: u16, policy: Policy) -> io::Result<TcpStream> {
    let mut failure = io::Error::from(io::ErrorKind::NotFound);
    // Connects to the same addresses that it checks. A second look at the name could differ.
    for address in (host, port).to_socket_addrs()? {
        if !policy(address.ip(), None) {
            failure = io::ErrorKind::PermissionDenied.into();
            continue;
        }
        match TcpStream::connect_timeout(&address, TIMEOUT) {
            // Many servers have a public address of their own.
            Ok(site) if policy(address.ip(), Some(site.local_addr()?.ip())) => return Ok(site),
            Ok(_) => failure = io::ErrorKind::PermissionDenied.into(),
            Err(error) if failure.kind() != io::ErrorKind::PermissionDenied => failure = error,
            Err(_) => {}
        }
    }
    Err(failure)
}

/// Whether an address belongs to the internet, and not to this computer, its network, or a special
/// use. The lists are from IANA.
fn is_public(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(address) => is_public_v4(address),
        IpAddr::V6(address) => is_public_v6(address),
    }
}

fn is_public_v4(address: Ipv4Addr) -> bool {
    let [a, b, c, _] = address.octets();
    !(address.is_private()
        || address.is_loopback()
        || address.is_link_local()
        || address.is_documentation()
        || a == 0
        // Shared by the customers of a provider, and used by VPNs such as Tailscale.
        || (a == 100 && b & 0b1100_0000 == 64)
        || (a, b, c) == (192, 0, 0)
        || (a, b, c) == (192, 88, 99)
        || (a == 198 && b & 0b1111_1110 == 18)
        // Multicast, reserved, and broadcast.
        || a >= 224)
}

fn is_public_v6(address: Ipv6Addr) -> bool {
    if let Some(address) = address.to_ipv4_mapped() {
        return is_public_v4(address);
    }
    let parts = address.segments();
    // A network with only IPv6 reaches the IPv4 internet with these addresses.
    if parts[..6] == [0x64, 0xff9b, 0, 0, 0, 0] {
        let [.., a, b, c, d] = address.octets();
        return is_public_v4(Ipv4Addr::new(a, b, c, d));
    }
    parts[0] & 0xe000 == 0x2000
        && !(parts[0] == 0x2001 && parts[1] < 0x200)
        && !(parts[0] == 0x2001 && parts[1] == 0xdb8)
        // Contains an IPv4 address, which can be a private one.
        && parts[0] != 0x2002
        && !(parts[0] == 0x3fff && parts[1] < 0x1000)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_public_addresses() {
        for text in [
            "8.8.8.8",
            "100.128.0.1",
            "172.32.0.1",
            "2606:4700::1111",
            "64:ff9b::808:808",
        ] {
            assert!(is_public(text.parse().unwrap()), "{text}");
        }
        for text in [
            "0.0.0.0",
            "10.1.2.3",
            "100.64.0.1",
            "127.0.0.1",
            "169.254.169.254",
            "172.16.0.1",
            "192.168.1.1",
            "198.18.0.1",
            "224.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "::127.0.0.1",
            "::ffff:192.168.1.1",
            "64:ff9b::a00:1",
            "2001::1",
            "2001:db8::1",
            "2002:7f00:1::",
            "fc00::1",
            "fe80::1",
            "ff02::1",
        ] {
            assert!(!is_public(text.parse().unwrap()), "{text}");
        }
    }

    /// Sends one request through the proxy.
    fn ask(proxy: &PublicProxy, request: &str) -> String {
        let mut stream = TcpStream::connect(proxy.address).unwrap();
        stream.write_all(request.as_bytes()).unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).unwrap();
        answer
    }

    /// Answers one connection with the head that it got.
    fn echo_site() -> SocketAddr {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let (head, _) = read_head(&mut stream).unwrap();
            write!(stream, "HTTP/1.1 200 OK\r\n\r\n{head}").unwrap();
        });
        address
    }

    #[test]
    fn refuses_this_computer() {
        let proxy = PublicProxy::start().unwrap();
        let port = proxy.address.port();
        assert!(!proxy.has_refused());
        for request in [
            format!("GET http://127.0.0.1:{port}/ HTTP/1.1\r\n\r\n"),
            format!("GET http://localhost:{port}/ HTTP/1.1\r\n\r\n"),
            // Other ways to write 127.0.0.1.
            format!("GET http://2130706433:{port}/ HTTP/1.1\r\n\r\n"),
            format!("CONNECT 127.0.0.1:{port} HTTP/1.1\r\n\r\n"),
            format!("CONNECT [::ffff:127.0.0.1]:{port} HTTP/1.1\r\n\r\n"),
        ] {
            assert!(
                ask(&proxy, &request).starts_with("HTTP/1.1 403 "),
                "{request}"
            );
        }
        assert!(proxy.has_refused());
        let answer = ask(&proxy, "GET ftp://example.com/ HTTP/1.1\r\n\r\n");
        assert!(answer.starts_with("HTTP/1.1 400 "));
    }

    #[test]
    fn checks_the_address_of_the_connection_too() {
        let site = echo_site();
        let proxy = PublicProxy::with_policy(|address, own| own != Some(address)).unwrap();
        let answer = ask(&proxy, &format!("GET http://{site}/ HTTP/1.1\r\n\r\n"));
        assert!(answer.starts_with("HTTP/1.1 403 "));
    }

    #[test]
    fn forwards_requests_and_tunnels() {
        let proxy = PublicProxy::with_policy(|_, _| true).unwrap();
        let site = echo_site();
        let answer = ask(
            &proxy,
            &format!(
                "GET http://{site}/a?b=1#c HTTP/1.1\r\nHost: {site}\r\nConnection: keep-alive\r\n\
                 Proxy-Connection: keep-alive\r\n\r\n"
            ),
        );
        let (_, received) = answer.split_once("\r\n\r\n").unwrap();
        assert_eq!(
            received,
            format!("GET /a?b=1 HTTP/1.1\r\nHost: {site}\r\nConnection: close\r\n\r\n")
        );

        let site = echo_site();
        let answer = ask(
            &proxy,
            &format!("CONNECT {site} HTTP/1.1\r\n\r\nGET /inside HTTP/1.1\r\n\r\n"),
        );
        assert!(answer.starts_with("HTTP/1.1 200 "));
        assert!(answer.ends_with("GET /inside HTTP/1.1\r\n\r\n"));
        assert!(!proxy.has_refused());
    }

    #[test]
    fn stops_when_dropped() {
        let proxy = PublicProxy::start().unwrap();
        let address = proxy.address;
        drop(proxy);
        let is_closed = || TcpStream::connect(address).is_err();
        assert!((0..100).any(|_| {
            thread::sleep(Duration::from_millis(20));
            is_closed()
        }));
    }
}
