//! What only the whole program shows: how it starts, how it ends, and what outlives it.

use std::fs;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// A directory of its own for each test, gone after it.
struct Directory(PathBuf);

impl Directory {
    fn new(name: &str) -> Directory {
        let name = format!("tsr-process-{name}-{}", std::process::id());
        let path = std::env::temp_dir().join(name);
        fs::create_dir(&path).unwrap();
        Directory(path)
    }

    fn write(&self, name: &str, text: &str) -> String {
        let path = self.0.join(name);
        fs::write(&path, text).unwrap();
        path.display().to_string()
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn tsr(directory: &Path, arguments: &[&str], variables: &[(&str, &str)]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_tsr"));
    // Whoever runs the tests may have settings of their own.
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("TSR_") {
            command.env_remove(name);
        }
    }
    command.envs(variables.iter().copied());
    command.args(["--allow-loopback", "--dir"]).arg(directory);
    command.args(arguments).stdin(Stdio::null());
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    command
}

#[test]
fn the_code_tells_mistakes_from_misfortunes() {
    let directory = Directory::new("codes");
    let busy = TcpListener::bind("127.0.0.1:0").unwrap();
    let busy = busy.local_addr().unwrap().to_string();
    let wrong = directory.write("wrong.json", r#"{"cahce":1}"#);
    let open = directory.write("open.json", r#"{"no_auth":true}"#);
    let none = "@/nowhere/accounts";
    for (arguments, variables, code, text) in [
        (&["--version"][..], &[][..], 0, ""),
        (&["--cache", "1"], &[], 2, "--cache"),
        (&[], &[("TSR_CACHE", "1")], 2, "TSR_CACHE"),
        (&["--config", &wrong], &[], 2, "cahce"),
        (
            &["--config", &open, "--auth", "a:b", "--no-auth"],
            &[],
            2,
            "no_auth",
        ),
        (&["--listen", &busy], &[], 1, "cannot listen on"),
        (
            &["--listen", "127.0.0.1:0", "--auth", none],
            &[],
            1,
            "/nowhere/accounts",
        ),
        (
            &[
                "--listen",
                "127.0.0.1:0",
                "--listen-tls",
                "127.0.0.1:0",
                "--cert",
                &open,
                "--key",
                &open,
            ],
            &[],
            1,
            "open.json",
        ),
    ] {
        let ended = tsr(&directory.0, arguments, variables).output().unwrap();
        let said = String::from_utf8(ended.stderr).unwrap();
        assert_eq!(ended.status.code(), Some(code), "{arguments:?}: {said}");
        assert!(said.contains(text), "{arguments:?}: {said}");
        assert_eq!(said.contains("Try 'tsr --help'."), code == 2, "{said}");
        let version = match code {
            0 => concat!("tsr ", env!("CARGO_PKG_VERSION"), "\n"),
            _ => "",
        };
        assert_eq!(String::from_utf8(ended.stdout).unwrap(), version);
    }
    #[cfg(target_os = "linux")]
    {
        // There is no room for the log.
        let full = fs::File::options().write(true).open("/dev/full").unwrap();
        let mut wrong = tsr(&directory.0, &["--nope"], &[]);
        assert_eq!(wrong.stderr(full).status().unwrap().code(), Some(2));
    }
}

#[test]
fn it_says_what_is_amiss() {
    let directory = Directory::new("amiss");
    let variables = [
        ("TSR_CAHCE", "1"),
        ("TSR_CONFIG", "/no/config"),
        ("TSR_LISTEN", "127.0.0.1:0"),
        ("TSR_LISTEN_TLS", "127.0.0.1:0"),
        ("TSR_CERT", "/no/cert"),
        ("TSR_KEY", "/no/key"),
    ];
    let ended = tsr(&directory.0, &[], &variables).output().unwrap();
    assert_eq!(ended.status.code(), Some(1));
    let said = String::from_utf8(ended.stderr).unwrap();
    for part in [
        "TSR_CAHCE is not a setting",
        "/no/config is not there",
        "cert: /no/cert: ",
    ] {
        assert!(said.contains(part), "{part}: {said}");
    }
}

/// Only here can a test ask it to stop.
#[cfg(unix)]
mod running {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{IpAddr, SocketAddr, TcpStream, UdpSocket};
    use std::process::Child;
    use std::sync::atomic::{AtomicU8, Ordering};
    use std::time::{Duration, Instant};

    /// An IP of its own each time, else another test may be given the same port. Asked over UDP: a
    /// listener would live on in a program that another test is starting, and take connections.
    fn free() -> SocketAddr {
        static NEXT: AtomicU8 = AtomicU8::new(2);
        let ip = [127, 0, 0, NEXT.fetch_add(1, Ordering::Relaxed)];
        let free = UdpSocket::bind((IpAddr::from(ip), 0)).unwrap();
        free.local_addr().unwrap()
    }

    /// Killed if a test ends before it does.
    struct Running(Child, BufReader<std::process::ChildStderr>);

    impl Running {
        fn start(directory: &Path, arguments: &[&str], variables: &[(&str, &str)]) -> Running {
            let mut child = tsr(directory, arguments, variables).spawn().unwrap();
            let said = BufReader::new(child.stderr.take().unwrap());
            Running(child, said)
        }

        fn says(&mut self, text: &str) {
            let mut line = String::new();
            self.1.read_line(&mut line).unwrap();
            // The time and the level come first.
            assert!(
                line.ends_with(&format!(" {text}\n")),
                "{line} is not {text}"
            );
        }

        fn signal(&self, name: &str) {
            let id = self.0.id().to_string();
            let sent = Command::new("kill").args(["-s", name, &id]).status();
            assert!(sent.unwrap().success());
        }
    }

    impl Drop for Running {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn ask(address: SocketAddr, request: &str, body: &str) -> String {
        let mut stream = TcpStream::connect(address).unwrap();
        let length = body.len();
        let head = "HTTP/1.1\r\nConnection: close\r\nContent-Type: application/json";
        write!(
            stream,
            "{request} {head}\r\nContent-Length: {length}\r\n\r\n{body}"
        )
        .unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).unwrap();
        answer
    }

    #[test]
    fn it_starts_changes_and_ends() {
        let directory = Directory::new("life");
        let link = "abababababababababababababababababababab.torrent";
        let samples = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/0.4.0");
        fs::copy(Path::new(samples).join(link), directory.0.join(link)).unwrap();
        let (first, second) = (free(), free());
        let listen = first.to_string();
        let variables = [("TSR_LISTEN", listen.as_str())];
        let mut server = Running::start(&directory.0, &[], &variables);
        let version = env!("CARGO_PKG_VERSION");
        server.says(&format!("tsr {version} serves http://{first}"));
        let body = format!(r#"{{"listen":"{second}","connections":60}}"#);
        let answer = ask(first, "PUT /api/settings", &body);
        assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
        server.says("settings changed: listen until a restart, connections");
        server.says(&format!("tsr {version} serves http://{second}"));
        assert!(ask(second, "GET /echo", "").contains("MatriX"));
        assert!(TcpStream::connect(first).is_err());
        // It goes on with what it was at before.
        let list = || ask(second, "POST /torrents", r#"{"action":"list"}"#);
        let start = Instant::now();
        while !list().contains("\"stat\":1,") {
            assert!(start.elapsed() < Duration::from_secs(5), "{}", list());
            std::thread::sleep(Duration::from_millis(10));
        }
        server.signal("TERM");
        server.says("stopping");
        assert_eq!(server.0.wait().unwrap().code(), Some(0));

        // The address was for a time, the number of peers is for good. No tracker is to be told of
        // the end this time.
        fs::remove_file(directory.0.join(link)).unwrap();
        let mut server = Running::start(&directory.0, &[], &variables);
        server.says(&format!("tsr {version} serves http://{first}"));
        let answer = ask(first, "GET /api/settings", "");
        assert!(answer.contains(r#""connections":{"value":60,"#), "{answer}");
        server.signal("INT");
        let asked = Instant::now();
        assert_eq!(server.0.wait().unwrap().code(), Some(0));
        assert!(asked.elapsed() < Duration::from_secs(2), "nothing is open");
    }

    #[test]
    fn the_log_tells_as_much_as_it_is_asked_to() {
        let directory = Directory::new("log");
        let (address, nobody) = (free(), free());
        let listen = address.to_string();
        let variables = [("TSR_LISTEN", listen.as_str()), ("TSR_LOG", "warn")];
        let mut server = Running::start(&directory.0, &[], &variables);
        let start = Instant::now();
        while TcpStream::connect(address).is_err() {
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(10));
        }
        let level = |level: &str| {
            let body = format!(r#"{{"log":"{level}"}}"#);
            ask(address, "PUT /api/settings", &body)
        };
        let answer = level("all");
        assert!(answer.starts_with("HTTP/1.1 400"), "{answer}");
        assert!(answer.contains(r#""key":"log""#), "{answer}");
        assert!(level("debug").starts_with("HTTP/1.1 200"));
        let hash = "ab".repeat(20);
        let link = format!("magnet:?xt=urn:btih:{hash}&tr=http://{nobody}/announce");
        let body = format!(r#"{{"action":"add","link":"{link}"}}"#);
        ask(address, "POST /torrents", &body);
        let mut line = String::new();
        server.1.read_line(&mut line).unwrap();
        // The first line of all: that it serves was not for this log.
        assert!(
            line.contains(&format!(" debug tracker {}: ", nobody.ip())),
            "{line}"
        );
    }

    #[test]
    fn a_probe_is_no_viewer_and_ends_with_its_client() {
        use std::os::unix::fs::PermissionsExt;
        let directory = Directory::new("probe");
        let hash = "ab".repeat(20);
        let samples = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/0.4.0");
        let torrent = format!("{hash}.torrent");
        fs::copy(samples.join(&torrent), directory.0.join(&torrent)).unwrap();
        let address = free();
        let (listen, path) = (address.to_string(), directory.0.display().to_string());
        let variables = [("TSR_LISTEN", listen.as_str()), ("PATH", &path)];
        let mut server = Running::start(&directory.0, &[], &variables);
        let version = env!("CARGO_PKG_VERSION");
        server.says(&format!("tsr {version} serves http://{address}"));
        let status = || ask(address, "GET /ffp/status", "");
        assert!(status().ends_with(r#"{"available":false}"#), "{}", status());

        let script = "#!/bin/sh\necho $$ \"$@\" > \"$PATH/asked\"\nexec /bin/sleep 20\n";
        let program = directory.write("ffprobe", script);
        fs::set_permissions(program, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(status().ends_with(r#"{"available":true}"#), "{}", status());
        let mut client = TcpStream::connect(address).unwrap();
        write!(client, "GET /ffp/{hash}/1 HTTP/1.1\r\n\r\n").unwrap();
        let asked = || fs::read_to_string(directory.0.join("asked")).unwrap_or_default();
        let wait = |done: &dyn Fn() -> bool| {
            let start = Instant::now();
            while !done() {
                assert!(start.elapsed() < Duration::from_secs(5), "{}", asked());
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        wait(&|| asked().ends_with(&format!(" http://{address}/play/{hash}/1\n")));
        assert!(asked().contains(" -headers X-TSR: 1\r\n"), "{}", asked());
        drop(client);
        let asked = asked();
        let (id, _) = asked.split_once(' ').unwrap();
        wait(&|| {
            let mut kill = Command::new("kill");
            let found = kill.args(["-0", id]).stderr(Stdio::null()).status();
            !found.unwrap().success()
        });
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_directory_that_nothing_can_be_kept_in_is_named() {
        let arguments = ["--listen", "127.0.0.1:0"];
        let mut server = Running::start(Path::new("/proc/self"), &arguments, &[]);
        let mut said = String::new();
        server.1.read_line(&mut said).unwrap();
        // Told to stop, it closes the log: the test then ends without the line, too.
        server.signal("TERM");
        server.1.read_to_string(&mut said).unwrap();
        assert!(said.contains("nothing can be kept in /proc/self"), "{said}");
        assert!(said.contains("the server runs as"), "{said}");
    }
}
