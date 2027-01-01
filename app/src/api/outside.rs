//! What the server asks of the internet for itself.

use std::io::{self, ErrorKind};
use std::time::Duration;

use tsr_engine::Rules;
use tsr_engine::fetch::{self, Fetched};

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
    rules: impl Fn(&str) -> Rules,
    most: u64,
    patience: Duration,
) -> io::Result<Fetched> {
    let rules = &rules;
    let only = |v4_only| {
        let rules = move |host: &str| Rules {
            v4_only,
            ..rules(host)
        };
        fetch::get(url, rules, most, patience)
    };
    match only(true).await {
        // It has no IPv4 address.
        Err(error) if error.kind() == ErrorKind::PermissionDenied => only(false).await,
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
