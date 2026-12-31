//! The start of the server and its end.

use std::io;
use std::path::Path;
use std::time::Duration;

use tokio::task::yield_now;
use tokio::time::sleep;

use crate::api::App;
use crate::config::{self, Config};

/// How long the trackers have to hear that we leave.
const FAREWELL: Duration = Duration::from_secs(2);

/// Serves until the system or a user asks it to stop.
pub async fn serve(directory: &Path, config: Config) -> Result<(), String> {
    let mut stop = signals().map_err(|error| format!("cannot wait for signals: {error}"))?;
    let app = App::open(directory, config)?;
    app.library.resume();
    if let Err(error) = config::try_to_write(&directory.join("new")) {
        let whose = whose(directory).unwrap_or_default();
        let directory = directory.display();
        tsr_engine::error!("nothing can be kept in {directory}: {error}{whose}");
    }
    stop().await;
    app.stopping.set(true);
    app.doors.take();
    tsr_engine::info!("stopping");
    tokio::select! {
        () = finish(&app) => {}
        // Whoever asks twice does not want to wait.
        () = stop() => {}
    }
    Ok(())
}

/// Whose the directory is and who we are: in a container that is most often the reason.
#[cfg(unix)]
fn whose(directory: &Path) -> io::Result<String> {
    use std::os::unix::fs::MetadataExt;
    let owner = std::fs::metadata(directory)?;
    let we = std::fs::metadata("/proc/self")?;
    Ok(format!(
        "; it belongs to {}:{}, and the server runs as {}:{}",
        owner.uid(),
        owner.gid(),
        we.uid(),
        we.gid()
    ))
}

#[cfg(not(unix))]
fn whose(_: &Path) -> io::Result<String> {
    Err(io::ErrorKind::Unsupported.into())
}

/// What waits for the next request to stop.
#[cfg(unix)]
fn signals() -> io::Result<impl AsyncFnMut()> {
    use tokio::signal::unix::{SignalKind, signal};
    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    Ok(async move || {
        tokio::select! {
            _ = terminate.recv() => {}
            _ = interrupt.recv() => {}
        }
    })
}

/// What waits for the next request to stop. Once its window is closed the program has five seconds.
#[cfg(windows)]
fn signals() -> io::Result<impl AsyncFnMut()> {
    use tokio::signal::windows::{ctrl_break, ctrl_c, ctrl_close};
    let (mut interrupt, mut terminate, mut close) = (ctrl_c()?, ctrl_break()?, ctrl_close()?);
    Ok(async move || {
        tokio::select! {
            _ = interrupt.recv() => {}
            _ = terminate.recv() => {}
            _ = close.recv() => {}
        }
    })
}

/// Ends all work in good order: what was to be saved is, and the trackers know that we are gone.
async fn finish(app: &App) {
    let announcer = app.announcer.take();
    if let Some(announcer) = announcer {
        announcer.stop().await;
    }
    let _settled = tokio::join!(app.library.settle(), app.config.settle());
    // Else those who ask for a torrent again and again would open it anew.
    app.connections.borrow_mut().close();
    yield_now().await;
    app.connections.borrow_mut().end_films();
    app.library.stop();
    let engine = &app.library.engine;
    let torrents = engine.list();
    for torrent in &torrents {
        engine.remove(&torrent.hash);
    }
    if torrents.iter().any(|torrent| torrent.open) {
        sleep(FAREWELL).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stand::{Client, Directory, Server, run};
    use tokio::net::TcpListener;

    #[test]
    fn the_end_is_told_to_trackers_and_clients() {
        run(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let tracker = format!("http://{}/a", listener.local_addr().unwrap());
            let (told, mut events) = tokio::sync::mpsc::unbounded_channel();
            tokio::task::spawn_local(async move {
                loop {
                    let mut client = Client::over(listener.accept().await.unwrap().0);
                    told.send(client.head().await).unwrap();
                    let answer = "d8:intervali1800e5:peers0:e";
                    client
                        .send(format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{answer}",
                            answer.len()
                        ))
                        .await;
                }
            });
            let server = Server::new(Directory::new(), None);
            let magnet = format!("magnet:?xt=urn:btih:{}&tr={tracker}", "0".repeat(40));
            let mut client = Client::new(server.address).await;
            client
                .send(format!(
                    "GET /stream?link={}&stat HTTP/1.1\r\n\r\n",
                    magnet.replace('&', "%26")
                ))
                .await;
            let first = events.recv().await.unwrap();
            assert!(first.contains("event=started"), "{first}");
            // The answer is on its way to the engine.
            sleep(Duration::from_millis(50)).await;
            finish(&server.app).await;
            let last = events.try_recv().unwrap();
            assert!(last.contains("event=stopped"), "{last}");
            assert!(client.is_closed().await);
            assert!(server.engine.list().is_empty());
        });
    }
}
