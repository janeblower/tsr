//! The connection to a peer, whatever carries it.

use std::cell::RefCell;
use std::io::{self, ErrorKind, IoSlice, IoSliceMut};

use tokio::io::Interest;
use tokio::net::TcpStream;

use crate::keystream::Cipher;

pub enum Stream {
    Tcp(TcpStream),
    Utp(tsr_utp::Stream),
}

pub struct Transport {
    stream: Stream,
    /// RC4 over either, if the peer has chosen it.
    pub cipher: Option<Box<RefCell<Cipher>>>,
}

impl Transport {
    pub fn new(stream: Stream) -> Transport {
        let cipher = None;
        Transport { stream, cipher }
    }

    pub async fn readable(&self) -> io::Result<()> {
        match &self.stream {
            Stream::Tcp(stream) => stream.readable().await,
            Stream::Utp(stream) => stream.readable().await,
        }
    }

    pub async fn writable(&self) -> io::Result<()> {
        match &self.stream {
            Stream::Tcp(stream) => stream.writable().await,
            Stream::Utp(stream) => stream.writable().await,
        }
    }

    pub fn try_read_vectored(&self, parts: &mut [IoSliceMut<'_>]) -> io::Result<usize> {
        let count = match &self.stream {
            Stream::Tcp(stream) => {
                let room: usize = parts.iter().map(|part| part.len()).sum();
                let count = stream.try_read_vectored(parts)?;
                if (1..room).contains(&count) {
                    // Less than asked for is all there is: this has tokio wait for more without
                    // another read that would only say so.
                    let empty = || Err::<(), _>(ErrorKind::WouldBlock.into());
                    let _ = stream.try_io(Interest::READABLE, empty);
                }
                count
            }
            Stream::Utp(stream) => stream.try_read_vectored(parts)?,
        };
        if let Some(cipher) = &self.cipher {
            let mut cipher = cipher.borrow_mut();
            let mut left = count;
            for part in parts {
                let here = left.min(part.len());
                cipher.receive.apply(&mut part[..here]);
                left -= here;
            }
        }
        Ok(count)
    }

    /// Makes bytes ready for [`Transport::try_write`]. To be done once with each, in their order.
    pub fn seal(&self, bytes: &mut [u8]) {
        if let Some(cipher) = &self.cipher {
            cipher.borrow_mut().send.apply(bytes);
        }
    }

    pub fn try_write(&self, sealed: &[u8]) -> io::Result<usize> {
        self.try_write_vectored(&[IoSlice::new(sealed)])
    }

    pub fn try_write_vectored(&self, sealed: &[IoSlice<'_>]) -> io::Result<usize> {
        match &self.stream {
            Stream::Tcp(stream) => stream.try_write_vectored(sealed),
            Stream::Utp(stream) => stream.try_write_vectored(sealed),
        }
    }

    pub async fn write_all(&self, mut sealed: &[u8]) -> io::Result<()> {
        while !sealed.is_empty() {
            self.writable().await?;
            match self.try_write(sealed) {
                Ok(count) => sealed = &sealed[count..],
                Err(error) if error.kind() == ErrorKind::WouldBlock => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    /// Waits for more bytes and adds them to `input`, which is to be no longer than `most`.
    pub async fn read_more(&self, input: &mut Vec<u8>, most: usize) -> io::Result<()> {
        let kept = input.len();
        input.resize(most, 0);
        // The peer may hold back its next message until this one is acknowledged, for which the
        // system would wait 40 ms.
        #[cfg(target_os = "linux")]
        if let Stream::Tcp(stream) = &self.stream {
            stream.set_quickack(true)?;
        }
        loop {
            self.readable().await?;
            match self.try_read_vectored(&mut [IoSliceMut::new(&mut input[kept..])]) {
                Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
                Ok(count) => {
                    input.truncate(kept + count);
                    return Ok(());
                }
                Err(error) if error.kind() == ErrorKind::WouldBlock => {}
                Err(error) => return Err(error),
            }
        }
    }
}
