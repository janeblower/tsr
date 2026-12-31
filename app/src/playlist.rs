//! Playlists of torrents, as TorrServer writes them.

use std::fmt::Write as _;

use tsr_wire::authority;
use tsr_wire::head::Request;

use crate::files::Files;

/// Files of these types are items of a playlist.
const VIDEO: &[&str] = &[
    "3g2", "3gp", "aaf", "asf", "avchd", "avi", "drc", "dv", "flv", "iso", "m2ts", "m2v", "m4p",
    "m4v", "mkv", "mng", "mov", "mp2", "mp4", "mpe", "mpeg", "mpg", "mpv", "mts", "mxf", "nsv",
    "ogv", "qt", "rm", "rmvb", "roq", "svi", "ts", "vob", "webm", "wmv", "yuv",
];
const AUDIO: &[&str] = &[
    "aac", "ac3", "aiff", "ape", "au", "dff", "dsf", "flac", "gsm", "it", "m4a", "mid", "mod",
    "mp3", "mpa", "mpga", "oga", "ogg", "opus", "ra", "s3m", "sid", "spx", "wav", "weba", "wma",
    "wv", "wvc", "xm",
];
const LISTS: &[&str] = &["m3u", "pls"];
/// These only go with a video.
const TRACKS: &[&str] = &[
    "dts", "dtshd", "ec3", "eac3", "mka", "mlp", "mp2", "thd", "truehd", "ass", "idx", "mks",
    "smi", "srt", "ssa", "sub", "sup", "ttml", "vtt",
];

/// To find the tracks of every file all their paths are read as often as there are files, and
/// nothing else is done meanwhile. This many bytes take a tenth of a second.
const MAX_SEARCH: usize = 128 << 20;
/// In a playlist longer than this no more tracks are named: each may go with every file.
const MAX_TRACKED: usize = 16 << 20;
/// The longest name of a host, and a port. It is repeated with every file.
const MAX_HOST: usize = 253 + 6;

/// The scheme and the host a client reaches us by, through a proxy or not.
pub fn origin(request: &Request, https: bool) -> String {
    let header = |name| {
        let value = request.header(name)?;
        std::str::from_utf8(value)
            .ok()
            // Each proxy on the way may add its own: the first is the one the client asked.
            .map(|value| value.split(',').next().unwrap_or_default().trim())
            .filter(|value| (1..=MAX_HOST).contains(&value.len()))
    };
    let scheme = header("x-forwarded-proto")
        .filter(|scheme| ["http", "https"].contains(scheme))
        .unwrap_or(if https { "https" } else { "http" });
    let host = header("x-forwarded-host")
        .filter(|host| authority::split(host).is_ok() && !host.contains(['/', '\\', '?', '#', '@']))
        .or_else(|| header("host"));
    format!("{scheme}://{}", host.unwrap_or("localhost"))
}

/// The playlist of a torrent from the file with the number `from` on.
pub fn write(files: &Files, hash: &str, origin: &str, from: Option<usize>) -> String {
    let mut out = "#EXTM3U\n".to_string();
    let link = |out: &mut String, (number, path): (usize, &str)| {
        let _ = write!(out, "{origin}/stream/");
        escape(out, base(path));
        let _ = write!(out, "?link={hash}&index={number}&play");
    };
    let from = from.filter(|from| (1..=files.len()).contains(from));
    let mut tracks: Vec<(usize, &str)> = files
        .iter()
        .map(|(number, file)| (number, file.path.as_str()))
        .filter(|(_, path)| is(path, &[AUDIO, TRACKS]))
        .collect();
    let length: usize = tracks.iter().map(|(_, path)| path.len()).sum();
    if length.saturating_mul(files.len()) > MAX_SEARCH {
        tracks.clear();
    }
    for (number, file) in files.iter().skip(from.unwrap_or(1) - 1) {
        let path = file.path.as_str();
        if !is(path, &[VIDEO, AUDIO, LISTS]) {
            continue;
        }
        let _ = writeln!(out, "#EXTINF:0,{}", base(path));
        let name = base(path);
        let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
        let mut own = tracks
            .iter()
            .filter(|&&(other, path)| other != number && belongs(path, stem))
            .peekable();
        if own.peek().is_some() {
            out.push_str("#EXTVLCOPT:input-slave=");
            for &track in own {
                if out.len() > MAX_TRACKED {
                    break;
                }
                link(&mut out, track);
                out.push('#');
            }
            out.push('\n');
        }
        link(&mut out, (number, path));
        out.push('\n');
    }
    out
}

/// Adds a torrent to the playlist of all, as a playlist of its own.
pub fn write_torrent(out: &mut String, hash: &str, title: &str, poster: &str, origin: &str) {
    // Anybody may have named it, and a line of it must not pass for one of ours.
    let title = title.replace(char::is_control, " ");
    let title = if title.is_empty() { hash } else { &title };
    out.push_str("#EXTINF:0");
    if !poster.is_empty() {
        let poster = poster.replace(|c: char| c == '"' || c.is_control(), "");
        let _ = write!(out, " tvg-logo=\"{poster}\"");
    }
    let _ = write!(out, " type=\"playlist\",{title}\n{origin}/stream/");
    escape(out, title);
    // ForkPlayer wants the type at the end.
    let _ = writeln!(out, ".m3u?link={hash}&m3u&fn=file.m3u");
}

fn base(path: &str) -> &str {
    path.rsplit_once('/').map_or(path, |(_, name)| name)
}

fn is(path: &str, types: &[&[&str]]) -> bool {
    let extension = base(path).rsplit_once('.').map(|(_, extension)| extension);
    let extension = extension.unwrap_or_default().to_ascii_lowercase();
    types
        .iter()
        .any(|types| types.contains(&extension.as_str()))
}

/// Whether the path has the name of a video in it as whole words: `S01E1` is not in `S01E10`.
fn belongs(path: &str, stem: &str) -> bool {
    path.match_indices(stem).any(|(at, _)| {
        let next = path[at + stem.len()..].chars().next();
        next.is_none_or(|next| !next.is_alphanumeric())
    })
}

/// Writes one segment of the path of a URL.
fn escape(out: &mut String, segment: &str) {
    for byte in segment.bytes() {
        match byte.is_ascii_alphanumeric() || b"-_.~$&+:=@".contains(&byte) {
            true => out.push(char::from(byte)),
            false => {
                let _ = write!(out, "%{byte:02X}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use tsr_wire::torrent::{File, Info};

    use super::*;

    #[test]
    fn tracks_go_with_their_video() {
        for (path, stem, expected) in [
            ("Show S01E1.rus.mka", "Show S01E1", true),
            ("sound/Show S01E1.mka", "Show S01E1", true),
            ("Show S01E1", "Show S01E1", true),
            ("Show S01E10.mka", "Show S01E1", false),
            ("Show S01E1я.mka", "Show S01E1", false),
            ("Show S01E10/Show S01E1.mka", "Show S01E1", true),
            ("other.mka", "Show S01E1", false),
        ] {
            assert_eq!(belongs(path, stem), expected, "{path}");
        }
    }

    #[test]
    fn many_files_do_not_take_long() {
        let playlist = |count: usize, name: fn(usize) -> [String; 2]| {
            let files = (0..count).flat_map(name).map(|path| File {
                path,
                length: 0,
                offset: 0,
            });
            let info = Info {
                name: String::new(),
                length: 0,
                piece_length: 1,
                pieces: Vec::new().into(),
                files: files.collect(),
                private: false,
            };
            write(&Files::new(Rc::new(info)), "", "", None)
        };
        let pair = |at| [format!("{at}.mkv"), format!("{at}.mka")];
        assert_eq!(playlist(500, pair).matches("input-slave").count(), 500);
        let many = playlist(20_000, pair);
        assert_eq!(many.matches("#EXTINF").count(), 20_000);
        assert!(!many.contains("input-slave"));
        // Every track goes with every video.
        let same = |at| [format!("{at}/a.mkv"), format!("a.{at}.mka")];
        assert!(playlist(1500, same).len() < 2 * MAX_TRACKED);
    }

    #[test]
    fn a_proxy_tells_the_host_and_nothing_more() {
        for (forwarded, expected) in [
            ("tv.example:81", "http://tv.example:81"),
            ("[::1]:81, inner", "http://[::1]:81"),
            ("evil.example/x#", "http://nas"),
            ("me@evil.example", "http://nas"),
        ] {
            let head =
                format!("GET / HTTP/1.1\r\nHost: nas\r\nX-Forwarded-Host: {forwarded}\r\n\r\n");
            let request = Request::parse(head.as_bytes(), &mut 0).unwrap().unwrap().0;
            assert_eq!(origin(&request, false), expected);
        }
    }

    #[test]
    fn names_are_escaped_as_a_segment() {
        let mut out = String::new();
        escape(&mut out, "a b?c#d%/ё;,&=.mkv");
        assert_eq!(out, "a%20b%3Fc%23d%25%2F%D1%91%3B%2C&=.mkv");
    }
}
