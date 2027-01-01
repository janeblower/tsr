//! FFprobe of a torrent file, as TorrServer gives it to track analysers.

use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;
use tokio::sync::Semaphore;
use tokio::time::timeout;
use tsr_wire::json::{self, Value};
use tsr_wire::link::hex;
use tsr_wire::magnet::parse_hash;

use super::{App, error, raw};
use crate::http::{Connection, Head};

/// FFprobe processes at once.
pub const SLOTS: usize = 4;
/// How long a request may wait for one of them to end.
const PATIENCE: Duration = Duration::from_secs(10);
const TIMEOUT: Duration = Duration::from_secs(60);
/// One socket read, in microseconds: stock ffprobe waits forever on a silent one.
const RW_TIMEOUT: &str = "30000000";
/// Of what ffprobe prints: tags and chapters are as many as a file likes.
const MAX_OUTPUT: u64 = 1 << 20;
/// Media containers only: a torrent file is not to make ffprobe read anything else.
const INPUT_FORMATS: &str = "matroska,webm,mov,mp4,m4a,3gp,3g2,mj2,mpegts,mpeg,avi,asf,flv,ogg,wav,flac,ac3,eac3,dts,mp3,aac,aiff";

pub async fn answer(app: &App, to: &mut Connection, rest: &str) -> io::Result<()> {
    if rest == "/status" {
        let value = Value::Object(vec![(
            "available".to_string(),
            Value::Bool(binary().is_some()),
        )]);
        return super::json(to, 200, &value).await;
    }
    let rest = rest.trim_start_matches('/');
    let Some((hash, number)) = rest.split_once('/') else {
        return error(to, 404, "link should not be empty").await;
    };
    if hash.is_empty() || number.is_empty() || number.contains('/') {
        return error(to, 404, "link should not be empty").await;
    }
    let Ok(number) = number.parse::<usize>() else {
        return error(to, 400, "file \"index\" is wrong").await;
    };
    let Some(hash) = parse_hash(hash).filter(|hash| app.library.knows(hash)) else {
        return error(to, 404, "torrent not found").await;
    };
    let Some(binary) = binary() else {
        return error(to, 404, "ffprobe binary not found").await;
    };
    let Some(address) = app.doors.borrow().address(false) else {
        return error(to, 503, "HTTP listener is not open").await;
    };
    let ip = match address.ip() {
        IpAddr::V4(ip) if ip.is_unspecified() => IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(ip) if ip.is_unspecified() => IpAddr::V6(Ipv6Addr::LOCALHOST),
        ip => ip,
    };
    let url = format!(
        "http://{}/play/{}/{}",
        SocketAddr::new(ip, address.port()),
        hex(&hash),
        number
    );
    match to.wait(probe(&binary, &url, &app.probes)).await? {
        Ok(stdout) => {
            let text = String::from_utf8(stdout).ok();
            match text.filter(|text| json::parse(text.as_bytes()).is_ok()) {
                Some(text) => raw(to, Head::new(200), &text).await,
                None => error(to, 502, "ffprobe returned invalid JSON").await,
            }
        }
        Err(Failure::Timeout) => error(to, 504, "ffprobe timed out").await,
        Err(Failure::Busy) => {
            let head = Head::new(503).header("Retry-After", "5");
            super::fail(to, head, "ffprobe is busy").await
        }
        Err(Failure::Failed(why)) => error(to, 400, &format!("error getting data: {why}")).await,
    }
}

/// Finds ffprobe where TorrServer looks for it: in PATH, then next to this program.
fn binary() -> Option<PathBuf> {
    let name = if cfg!(windows) {
        "ffprobe.exe"
    } else {
        "ffprobe"
    };
    if let Some(path) = std::env::var_os("PATH") {
        let found = std::env::split_paths(&path)
            .map(|directory| directory.join(name))
            .find(|path| path.is_file());
        if found.is_some() {
            return found;
        }
    }
    let beside = std::env::current_exe().ok()?.with_file_name(name);
    beside.is_file().then_some(beside)
}

enum Failure {
    Timeout,
    Busy,
    Failed(io::Error),
}

/// Closes the pipe at the limit, which ends a process that would write more.
async fn read(pipe: Option<impl AsyncRead + Unpin>) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    if let Some(pipe) = pipe {
        pipe.take(MAX_OUTPUT).read_to_end(&mut out).await?;
    }
    Ok(out)
}

/// Reads the file through the server's own `/play`, as TorrServer does.
async fn probe(binary: &Path, url: &str, slots: &Semaphore) -> Result<Vec<u8>, Failure> {
    let Ok(Ok(_slot)) = timeout(PATIENCE, slots.acquire()).await else {
        return Err(Failure::Busy);
    };
    let work = async {
        let mut command = Command::new(binary);
        command
            .args(["-v", "error", "-max_alloc", "67108864"])
            .args(["-probesize", "8388608", "-analyzeduration", "8000000"])
            .args(["-protocol_whitelist", "http,tcp"])
            .args(["-format_whitelist", INPUT_FORMATS])
            // Else the file would count as watched.
            .args(["-headers", "X-TSR: 1\r\n"])
            .args([
                "-rw_timeout",
                RW_TIMEOUT,
                "-show_format",
                "-show_streams",
                "-show_chapters",
                "-of",
                "json",
            ])
            .arg(url)
            // A proxy would be asked even for this machine.
            .env_remove("http_proxy")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let mut child = command.spawn()?;
        let (stdout, stderr) =
            tokio::try_join!(read(child.stdout.take()), read(child.stderr.take()))?;
        if child.wait().await?.success() {
            return Ok(stdout);
        }
        let stderr = String::from_utf8_lossy(&stderr);
        let text = stderr.lines().last().unwrap_or("ffprobe failed");
        let text: String = text.trim().chars().take(200).collect();
        Err(io::Error::other(text))
    };
    match timeout(TIMEOUT, work).await {
        Ok(result) => result.map_err(Failure::Failed),
        Err(_) => Err(Failure::Timeout),
    }
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use super::*;
    use crate::stand::{Directory, Server, run};

    #[cfg(unix)]
    fn executable(directory: &Directory, name: &str, script: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = directory.0.join(name);
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[test]
    fn ffp_asks_for_a_password_and_a_known_torrent() {
        run(async {
            let server = Server::new(Directory::new(), Some("me:x"));
            let (head, _) = server.ask("GET /ffp/status HTTP/1.1\r\n\r\n").await;
            assert!(head.starts_with("HTTP/1.1 401"), "{head}");
            let auth = "Authorization: Basic bWU6eA==\r\n";
            let ask = |path: &str| format!("GET {path} HTTP/1.1\r\nHost: nas\r\n{auth}\r\n");
            let (head, _) = server.ask(ask("/ffp/status")).await;
            assert!(head.starts_with("HTTP/1.1 200"), "{head}");
            let unknown = format!("/ffp/{}/1", "0".repeat(40));
            let (head, body) = server.ask(ask(&unknown)).await;
            assert!(head.starts_with("HTTP/1.1 404"), "{head}");
            assert!(
                String::from_utf8(body)
                    .unwrap()
                    .contains("torrent not found")
            );
            let (head, _) = server.ask(ask("/ffp/")).await;
            assert!(head.starts_with("HTTP/1.1 404"), "{head}");
        });
    }

    #[cfg(unix)]
    #[test]
    fn a_probe_returns_what_ffprobe_prints() {
        run(async {
            let directory = Directory::new();
            let good = executable(&directory, "good", "#!/bin/sh\nprintf '{\"streams\":[]}'\n");
            let slots = Semaphore::new(1);
            let out = probe(&good, "http://127.0.0.1:1/play/x/1", &slots)
                .await
                .ok()
                .unwrap();
            assert_eq!(String::from_utf8(out).unwrap(), "{\"streams\":[]}");
            let bad = executable(
                &directory,
                "bad",
                "#!/bin/sh\necho 'no such stream' >&2\nexit 1\n",
            );
            let error = probe(&bad, "http://127.0.0.1:1/play/x/1", &slots).await;
            assert!(
                matches!(error, Err(Failure::Failed(why)) if why.to_string() == "no such stream")
            );
            for to in ["", " >&2"] {
                let script = format!("#!/bin/sh\nexec head -c 4000000 /dev/zero{to}\n");
                let wordy = executable(&directory, "wordy", &script);
                let error = probe(&wordy, "http://127.0.0.1:1/play/x/1", &slots).await;
                assert!(matches!(error, Err(Failure::Failed(_))));
            }
            tokio::time::pause();
            let error = probe(&good, "http://127.0.0.1:1/play/x/1", &Semaphore::new(0)).await;
            assert!(matches!(error, Err(Failure::Busy)));
        });
    }
}
