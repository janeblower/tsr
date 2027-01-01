//! Names on Android. The libc of our static binaries asks the servers of `/etc/resolv.conf`, and
//! Android has no such file: its own libc asks the daemon `netd`, and so do we.

use std::io::{self, BufReader, ErrorKind, Read, Write};
use std::net::{IpAddr, SocketAddr};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

const SOCKET: &str = "/dev/socket/dnsproxyd";
/// It asks several servers, each more than once.
const PATIENCE: Duration = Duration::from_secs(30);
/// Of an address or a name in an answer.
const MAX_LENGTH: u32 = 1024;
/// `SOCK_STREAM`: else each address comes once for every kind of socket.
const STREAM: u32 = 1;
const INET: u16 = 2;
const INET6: u16 = 10;

/// Gives `None` if this is not Android, or if somebody has made the file there.
pub fn connect() -> Option<UnixStream> {
    if Path::new("/etc/resolv.conf").exists() {
        return None;
    }
    // Without root one may use the socket, but not look whether it is there.
    UnixStream::connect(SOCKET).ok()
}

/// Asks as `android_getaddrinfo_proxy` of Android's libc does.
pub fn lookup(mut netd: UnixStream, host: &str, port: u16) -> io::Result<Vec<SocketAddr>> {
    // These would be read as the next argument or as more than a name.
    if host.is_empty() || host.bytes().any(|it| it <= b' ' || b"^'\"\\".contains(&it)) {
        return Err(io::Error::new(ErrorKind::InvalidInput, "not a name"));
    }
    netd.set_read_timeout(Some(PATIENCE))?;
    netd.write_all(format!("getaddrinfo {host} ^ 0 0 {STREAM} 0 0\0").as_bytes())?;
    let found = read(BufReader::new(netd))?;
    Ok(found.into_iter().map(|ip| (ip, port).into()).collect())
}

/// Reads the answer that Android gives since version 6.
fn read(mut answer: impl Read) -> io::Result<Vec<IpAddr>> {
    let mut code = [0; 4];
    answer.read_exact(&mut code)?;
    if code != *b"222\0" {
        let code = code[..3].escape_ascii();
        return Err(io::Error::other(format!("netd found nothing, code {code}")));
    }
    let mut found = Vec::new();
    loop {
        match number(&mut answer)? {
            0 => return Ok(found),
            1 => {}
            // Older ones send their structures as they are in memory.
            _ => return Err(io::Error::new(ErrorKind::Unsupported, "netd is too old")),
        }
        // Flags, family, type and protocol.
        for _ in 0..4 {
            number(&mut answer)?;
        }
        found.extend(ip(&bytes(&mut answer)?));
        // The canonical name.
        bytes(&mut answer)?;
    }
}

/// Takes the address out of a `sockaddr`.
fn ip(address: &[u8]) -> Option<IpAddr> {
    let (family, rest) = address.split_first_chunk()?;
    match u16::from_ne_bytes(*family) {
        INET => rest.get(2..)?.first_chunk::<4>().map(|&ip| ip.into()),
        INET6 => rest.get(6..)?.first_chunk::<16>().map(|&ip| ip.into()),
        _ => None,
    }
}

fn number(answer: &mut impl Read) -> io::Result<u32> {
    let mut number = [0; 4];
    answer.read_exact(&mut number)?;
    Ok(u32::from_be_bytes(number))
}

fn bytes(answer: &mut impl Read) -> io::Result<Vec<u8>> {
    let length = number(answer)?;
    if length > MAX_LENGTH {
        return Err(ErrorKind::InvalidData.into());
    }
    let mut bytes = vec![0; length as usize];
    answer.read_exact(&mut bytes)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    /// One entry of an answer: that there is one, four numbers, the address and no name.
    fn entry(address: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        for number in [1, 0, 0, STREAM, 6, address.len() as u32] {
            out.extend(number.to_be_bytes());
        }
        out.extend(address);
        out.extend([0; 4]);
        out
    }

    fn sockaddr(family: u16, rest: &[u8]) -> Vec<u8> {
        [&family.to_ne_bytes(), rest].concat()
    }

    #[test]
    fn netd_is_asked_as_android_does() {
        let (ours, mut netd) = UnixStream::pair().unwrap();
        let v6 = "2001:db8::1".parse::<std::net::Ipv6Addr>().unwrap();
        let answer = [
            b"222\0".to_vec(),
            entry(&sockaddr(
                INET,
                &[0, 0, 192, 0, 2, 1, 0, 0, 0, 0, 0, 0, 0, 0],
            )),
            entry(&sockaddr(
                INET6,
                &[&[0; 6], &v6.octets()[..], &[0; 4]].concat(),
            )),
            entry(&sockaddr(1, b"not of the internet")),
            vec![0; 4],
        ];
        let server = thread::spawn(move || {
            let mut asked = [0; 40];
            netd.read_exact(&mut asked).unwrap();
            netd.write_all(&answer.concat()).unwrap();
            asked
        });
        let found = lookup(ours, "tracker.example", 80).unwrap();
        let expected = ["192.0.2.1:80", "[2001:db8::1]:80"];
        assert_eq!(found, expected.map(|it| it.parse().unwrap()));
        assert_eq!(
            server.join().unwrap().escape_ascii().to_string(),
            r"getaddrinfo tracker.example ^ 0 0 1 0 0\x00"
        );
    }

    #[test]
    fn what_is_no_answer_is_an_error() {
        let error = |answer: &[u8]| read(answer).unwrap_err();
        assert!(
            error(b"401\0\0\0\0\x04\0\0\0\x07")
                .to_string()
                .ends_with("code 401")
        );
        // Android 5: the length of a structure, not that there is one.
        assert_eq!(error(b"222\0\0\0\0\x20").kind(), ErrorKind::Unsupported);
        assert_eq!(error(b"222\0\0\0\0\x01").kind(), ErrorKind::UnexpectedEof);
        let long = [&b"222\0\0\0\0\x01"[..], &[0; 16], &[0xff; 4]].concat();
        assert_eq!(error(&long).kind(), ErrorKind::InvalidData);
    }

    #[test]
    fn only_names_are_asked_for() {
        for host in ["", "a b", "a\0", "^", "a\"b"] {
            let (ours, _netd) = UnixStream::pair().unwrap();
            let error = lookup(ours, host, 80).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::InvalidInput, "{host:?}");
        }
    }
}
