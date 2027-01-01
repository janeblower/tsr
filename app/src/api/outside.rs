//! What the server asks of the internet for itself.

use std::io::{self, ErrorKind};
use std::time::Duration;

use tsr_engine::Rules;
use tsr_engine::fetch::{self, Fetched};

const PATIENCE: Duration = Duration::from_secs(10);

/// Nothing of the home network is to answer for a server that is outside; `loopback` is for tests.
/// IPv4 first: where IPv6 is there but goes nowhere, trying each of its addresses takes all the
/// patience before the turn of the others comes.
pub async fn get(url: &str, loopback: bool, most: u64) -> io::Result<Fetched> {
    let only = |v4_only| {
        let rules = Rules {
            private: false,
            loopback,
            v4_only,
        };
        fetch::get(url, move |_| rules, most, PATIENCE)
    };
    match only(true).await {
        // It has no IPv4 address.
        Err(error) if error.kind() == ErrorKind::PermissionDenied => only(false).await,
        answer => answer,
    }
}
