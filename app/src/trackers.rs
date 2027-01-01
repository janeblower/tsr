//! Trackers asked about every torrent: the ones set, and a list kept at an address.

use std::rc::{Rc, Weak};
use std::time::Duration;

use tokio::task::{AbortHandle, spawn_local};
use tokio::time::sleep;
use tsr_engine::fetch::Fetched;
use tsr_wire::tracker::parse_list;

use crate::api::App;
use crate::outside;
use crate::settings::Settings;

const FRESH: Duration = Duration::from_secs(12 * 60 * 60);
const AGAIN: Duration = Duration::from_secs(10 * 60);

#[derive(Default)]
pub struct Listed {
    url: Option<String>,
    urls: Vec<String>,
    task: Option<AbortHandle>,
}

/// Gives the engine the trackers of these settings, and starts or stops fetching the list.
pub fn apply(app: &Rc<App>, settings: &Settings) {
    let mut listed = app.listed.borrow_mut();
    if listed.url != settings.trackers_url {
        if let Some(task) = listed.task.take() {
            task.abort();
        }
        listed.urls.clear();
        listed.url.clone_from(&settings.trackers_url);
        listed.task = listed.url.clone().map(|url| {
            let task = spawn_local(keep_fresh(Rc::downgrade(app), url));
            task.abort_handle()
        });
    }
    give(app, settings, &listed.urls);
}

fn give(app: &App, settings: &Settings, listed: &[String]) {
    let mut trackers = settings.trackers(app.config.allow_loopback);
    for url in listed {
        if !trackers.contains(url) {
            trackers.push(url.clone());
        }
    }
    app.library.engine.set_trackers(trackers);
}

/// A list that cannot be had leaves the one before.
async fn keep_fresh(app: Weak<App>, url: String) {
    loop {
        let Some(loopback) = app.upgrade().map(|app| app.config.allow_loopback) else {
            return;
        };
        let urls = match outside::get(&url, loopback, 256 << 10).await {
            Ok(Fetched::Body(body)) => Ok(parse_list(&String::from_utf8_lossy(&body))),
            Ok(Fetched::Magnet(_)) => Err("not a list".to_string()),
            Err(error) => Err(error.to_string()),
        };
        let pause = match urls {
            Ok(urls) if !urls.is_empty() => {
                let Some(app) = app.upgrade() else {
                    return;
                };
                tsr_engine::debug!("tracker list {url}: {} trackers", urls.len());
                give(&app, &app.config.settings(), &urls);
                app.listed.borrow_mut().urls = urls;
                FRESH
            }
            Ok(_) => {
                tsr_engine::warning!("tracker list {url}: no trackers in it");
                AGAIN
            }
            Err(error) => {
                tsr_engine::warning!("tracker list {url}: {error}");
                AGAIN
            }
        };
        sleep(pause).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stand::{Directory, Server, put, run, site};

    #[test]
    fn the_list_at_an_address_is_fetched_and_forgotten() {
        run(async {
            let url = site(b"udp://one:1\n\nnot a tracker\nudp://two:2\n".to_vec()).await;
            let server = Server::new(Directory::new(), None);
            let (head, _) = server
                .ask(put(&format!(r#"{{"trackers_url":"{url}"}}"#)))
                .await;
            assert!(head.starts_with("HTTP/1.1 200"), "{head}");
            while server.app.listed.borrow().urls.is_empty() {
                sleep(Duration::from_millis(10)).await;
            }
            assert_eq!(
                server.app.listed.borrow().urls,
                ["udp://one:1", "udp://two:2"]
            );
            server.ask(put(r#"{"trackers_url":null}"#)).await;
            assert!(server.app.listed.borrow().urls.is_empty());
        });
    }
}
