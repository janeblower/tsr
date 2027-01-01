//! What the server asks of the internet for itself.

use std::io::{self, ErrorKind};
use std::time::Duration;

use tsr_engine::Rules;
use tsr_engine::fetch::{self, Fetched};
use tsr_wire::url::Url;

const PATIENCE: Duration = Duration::from_secs(10);

/// Nothing of the home network is to answer for a server that is outside; `loopback` is for tests.
pub async fn get(url: &str, loopback: bool, most: u64) -> io::Result<Fetched> {
    let rules = Rules {
        private: false,
        loopback,
        v4_only: false,
    };
    ask(url, |_| rules, most, PATIENCE).await
}

/// IPv4 first: where IPv6 is there but goes nowhere, trying each of its addresses takes all the
/// patience before the turn of the others comes.
pub async fn ask(
    url: &str,
    rules: impl Fn(&Url) -> Rules,
    most: u64,
    patience: Duration,
) -> io::Result<Fetched> {
    let rules = &rules;
    let only = |v4_only| {
        let rules = move |url: &Url| Rules {
            v4_only,
            ..rules(url)
        };
        fetch::get(url, rules, most, patience)
    };
    match only(true).await {
        Err(error) if is_beyond_ipv4(error.kind()) => only(false).await,
        answer => answer,
    }
}

/// A value of `query` as `encodeURIComponent` leaves one, so that it adds nothing to an address.
pub fn value<'a>(query: &'a str, name: &str) -> Option<&'a str> {
    let mut pairs = query.split('&').filter_map(|pair| pair.split_once('='));
    let (_, text) = pairs.find(|(known, _)| *known == name)?;
    let safe = |byte: u8| byte.is_ascii_alphanumeric() || b"-_.!~*'()%".contains(&byte);
    (!text.is_empty() && text.bytes().all(safe)).then_some(text)
}

/// The host has no IPv4 address, or this machine has no way to one.
fn is_beyond_ipv4(kind: ErrorKind) -> bool {
    use ErrorKind::{HostUnreachable, NetworkUnreachable, PermissionDenied};
    matches!(
        kind,
        PermissionDenied | NetworkUnreachable | HostUnreachable
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ipv6_is_tried_where_ipv4_leads_nowhere() {
        assert!(is_beyond_ipv4(ErrorKind::PermissionDenied));
        assert!(is_beyond_ipv4(ErrorKind::NetworkUnreachable));
        // Somebody was asked, or all the time is gone.
        assert!(!is_beyond_ipv4(ErrorKind::InvalidData));
        assert!(!is_beyond_ipv4(ErrorKind::TimedOut));
    }
}
