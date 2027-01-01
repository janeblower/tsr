//! The socket of a client, with TLS or without.

use std::future::poll_fn;
use std::io::{self, ErrorKind, IoSlice, Write};
use std::net::SocketAddr;
use std::pin::Pin;
use std::task::{Context, Poll, ready};

use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, Interest, ReadBuf};
use tokio::net::TcpStream;
use tokio_rustls::server::TlsStream;
use tsr_wire::head::MAX_HEAD;

/// What is encrypted ahead of a slow client.
const AHEAD: usize = 64 << 10;

enum Stream {
    Plain(TcpStream),
    Secret(Box<TlsStream<TcpStream>>),
}

pub struct Socket {
    stream: Stream,
    /// What was read and not used yet.
    pub buffer: Vec<u8>,
}

impl Socket {
    pub fn plain(stream: TcpStream) -> Socket {
        Socket {
            stream: Stream::Plain(stream),
            buffer: Vec::new(),
        }
    }

    pub fn secret(mut stream: TlsStream<TcpStream>) -> Socket {
        stream.get_mut().1.set_buffer_limit(Some(AHEAD));
        Socket {
            stream: Stream::Secret(Box::new(stream)),
            buffer: Vec::new(),
        }
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        match &self.stream {
            Stream::Plain(stream) => stream.local_addr(),
            Stream::Secret(stream) => stream.get_ref().0.local_addr(),
        }
    }

    pub fn is_secret(&self) -> bool {
        matches!(self.stream, Stream::Secret(_))
    }

    /// Reads more into the buffer. 0 is the end.
    pub async fn read(&mut self) -> io::Result<usize> {
        poll_fn(|cx| self.poll_read(cx)).await
    }

    fn poll_read(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<usize>> {
        let mut part = [0; 4096];
        let mut part = ReadBuf::new(&mut part);
        ready!(match &mut self.stream {
            Stream::Plain(stream) => Pin::new(stream).poll_read(cx, &mut part),
            Stream::Secret(stream) => Pin::new(stream).poll_read(cx, &mut part),
        })?;
        self.buffer.extend_from_slice(part.filled());
        Poll::Ready(Ok(part.filled().len()))
    }

    pub async fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        match &mut self.stream {
            Stream::Plain(stream) => stream.write_all(bytes).await,
            Stream::Secret(stream) => {
                stream.write_all(bytes).await?;
                stream.flush().await
            }
        }
    }

    /// Says that nothing more will come.
    pub async fn finish(&mut self) -> io::Result<()> {
        match &mut self.stream {
            Stream::Plain(stream) => stream.shutdown().await,
            Stream::Secret(stream) => stream.shutdown().await,
        }
    }

    /// Waits until the client is gone. What it sends meanwhile is kept: its next requests.
    pub async fn gone(&mut self) -> io::Error {
        poll_fn(|cx| self.poll_gone(cx)).await
    }

    fn poll_gone(&mut self, cx: &mut Context<'_>) -> Poll<io::Error> {
        // What was encrypted ahead goes out while there is nothing more to give.
        if let Stream::Secret(stream) = &mut self.stream
            && let Poll::Ready(Err(error)) = Pin::new(stream).poll_flush(cx)
        {
            return Poll::Ready(error);
        }
        while self.buffer.len() < MAX_HEAD {
            match ready!(self.poll_read(cx)) {
                Ok(0) => return Poll::Ready(ErrorKind::ConnectionAborted.into()),
                Ok(_) => {}
                Err(error) => return Poll::Ready(error),
            }
        }
        // Nobody sends so much ahead, and past it the end of the client would not be seen.
        Poll::Ready(ErrorKind::InvalidData.into())
    }

    /// Waits until the client takes more, or is gone.
    pub async fn room(&mut self) -> io::Result<()> {
        poll_fn(|cx| {
            if let Poll::Ready(error) = self.poll_gone(cx) {
                return Poll::Ready(Err(error));
            }
            match &mut self.stream {
                Stream::Plain(stream) => stream.poll_write_ready(cx),
                Stream::Secret(stream) => stream.get_ref().0.poll_write_ready(cx),
            }
        })
        .await
    }

    /// Hands over as much as the client takes now, and says how much that was.
    pub fn give(&mut self, parts: &[IoSlice<'_>]) -> io::Result<usize> {
        match &mut self.stream {
            Stream::Plain(stream) => send(stream, parts),
            // The records are made straight from the parts, and only when those before them are
            // gone: that bounds what a slow client costs.
            Stream::Secret(stream) => {
                let (stream, session) = stream.get_mut();
                while session.wants_write() {
                    session.write_tls(&mut Raw(stream))?;
                }
                let count = session.writer().write_vectored(parts)?;
                if count == 0 {
                    return Err(ErrorKind::WriteZero.into());
                }
                while session.wants_write() {
                    match session.write_tls(&mut Raw(stream)) {
                        // The parts are taken all the same.
                        Err(error) if error.kind() == ErrorKind::WouldBlock => break,
                        sent => sent?,
                    };
                }
                Ok(count)
            }
        }
    }

    /// Sends what [`Socket::give`] has left behind.
    pub async fn flush(&mut self) -> io::Result<()> {
        match &mut self.stream {
            Stream::Plain(_) => Ok(()),
            Stream::Secret(stream) => stream.flush().await,
        }
    }
}

/// Writes without waiting.
struct Raw<'a>(&'a TcpStream);

impl Write for Raw<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        send(self.0, &[IoSlice::new(bytes)])
    }

    fn write_vectored(&mut self, parts: &[IoSlice<'_>]) -> io::Result<usize> {
        send(self.0, parts)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn send(stream: &TcpStream, parts: &[IoSlice<'_>]) -> io::Result<usize> {
    let count = stream.try_write_vectored(parts)?;
    if count < parts.iter().map(|part| part.len()).sum() {
        // The socket is full: this has tokio wait without another write to be told so.
        let full = || Err::<(), _>(ErrorKind::WouldBlock.into());
        let _ = stream.try_io(Interest::WRITABLE, full);
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use rustls::pki_types::ServerName;
    use tokio::io::AsyncReadExt;
    use tokio::net::TcpListener;
    use tokio::time::timeout;

    use super::*;
    use crate::listen::acceptor;
    use crate::stand::{PEM, connector, run};

    /// Peers may give nothing for a while, and a player needs all there is until then.
    #[test]
    fn nothing_is_held_back_while_there_is_no_more() {
        run(async {
            let connector = connector();
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let client = TcpStream::connect(listener.local_addr().unwrap()).await;
            let (server, _) = listener.accept().await.unwrap();
            let name = ServerName::try_from("localhost").unwrap();
            let acceptor = acceptor(PEM.as_ref(), PEM.as_ref()).unwrap();
            let (server, client) = tokio::join!(
                acceptor.accept(server),
                connector.connect(name, client.unwrap())
            );
            let (mut server, mut client) = (Socket::secret(server.unwrap()), client.unwrap());
            let part = vec![1; 64 << 10];
            let mut given = 0;
            while let Ok(count) = server.give(&[IoSlice::new(&part)]) {
                given += count;
            }
            let mut got = vec![0; given];
            let read = timeout(Duration::from_secs(5), client.read_exact(&mut got));
            tokio::select! {
                error = server.gone() => panic!("{error}"),
                read = read => read.expect("the rest is held back").unwrap(),
            };
        });
    }
}
