//! The listening socket as the server sees it: a cap on how many connections
//! are open at once, and a limit on how long one may sit doing nothing.

use std::collections::HashMap;
use std::future::Future;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use axum::extract::connect_info::Connected;
use axum::serve::{IncomingStream, Listener};
use parking_lot::Mutex;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::{Instant, Sleep};

/// The most connections open at once.
pub const MOST_CONNECTIONS: usize = 64;
/// The most from one address that is not this machine.
pub const MOST_PER_ADDRESS: usize = 16;
/// How long a connection may go without sending or taking anything.
pub const IDLE: Duration = Duration::from_secs(60);

/// The two ends of a connection.
#[derive(Clone, Copy, Debug)]
pub struct Peer {
    pub remote: SocketAddr,
    /// The address of this machine the connection came in on.
    pub local: SocketAddr,
}

/// How many connections are open, in all and from each address.
#[derive(Default)]
pub struct Open {
    total: usize,
    each: HashMap<IpAddr, usize>,
}

/// One connection's place in the count, given back when it closes.
pub struct Slot {
    open: Arc<Mutex<Open>>,
    address: IpAddr,
}

impl Slot {
    /// Takes a place for a connection from `address`, if there is one.
    pub fn take(open: &Arc<Mutex<Open>>, address: IpAddr) -> Option<Self> {
        let mut counts = open.lock();
        if counts.total >= MOST_CONNECTIONS {
            return None;
        }
        let from_here = counts.each.get(&address).copied().unwrap_or(0);
        if !address.is_loopback() && from_here >= MOST_PER_ADDRESS {
            return None;
        }
        counts.total += 1;
        counts.each.insert(address, from_here + 1);
        Some(Self { open: open.clone(), address })
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut counts = self.open.lock();
        counts.total = counts.total.saturating_sub(1);
        match counts.each.get_mut(&self.address) {
            Some(n) if *n > 1 => *n -= 1,
            _ => {
                counts.each.remove(&self.address);
            }
        }
    }
}

/// A listener that closes a connection it has no place for.
pub struct Guarded {
    listener: TcpListener,
    open: Arc<Mutex<Open>>,
    idle: Duration,
}

impl Guarded {
    pub fn new(listener: TcpListener, open: Arc<Mutex<Open>>) -> Self {
        Self { listener, open, idle: IDLE }
    }
}

impl Listener for Guarded {
    type Io = Stream;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Stream, SocketAddr) {
        loop {
            match self.listener.accept().await {
                Ok((stream, remote)) => {
                    let address = remote.ip().to_canonical();
                    let (Some(slot), Ok(local)) =
                        (Slot::take(&self.open, address), stream.local_addr())
                    else {
                        continue;
                    };
                    let _ = stream.set_nodelay(true);
                    let idle = Box::pin(tokio::time::sleep(self.idle));
                    let allowed = self.idle;
                    return (Stream { stream, idle, allowed, local, _slot: slot }, remote);
                }
                // Out of file handles, most likely. Trying again at once would spin.
                Err(_) => tokio::time::sleep(Duration::from_millis(500)).await,
            }
        }
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }
}

impl Connected<IncomingStream<'_, Guarded>> for Peer {
    fn connect_info(stream: IncomingStream<'_, Guarded>) -> Self {
        Peer { remote: *stream.remote_addr(), local: stream.io().local }
    }
}

/// A connection that fails once it has been idle too long.
pub struct Stream {
    stream: TcpStream,
    idle: Pin<Box<Sleep>>,
    allowed: Duration,
    local: SocketAddr,
    _slot: Slot,
}

impl Stream {
    /// Passes a result on, counting anything that got done as activity and
    /// giving up on a wait that has gone on too long.
    fn seen<T>(&mut self, cx: &mut Context<'_>, result: Poll<io::Result<T>>) -> Poll<io::Result<T>> {
        match result {
            Poll::Ready(done) => {
                self.idle.as_mut().reset(Instant::now() + self.allowed);
                Poll::Ready(done)
            }
            Poll::Pending if self.idle.as_mut().poll(cx).is_ready() => {
                Poll::Ready(Err(io::ErrorKind::TimedOut.into()))
            }
            Poll::Pending => Poll::Pending,
        }
    }
}

impl AsyncRead for Stream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let result = Pin::new(&mut this.stream).poll_read(cx, buf);
        this.seen(cx, result)
    }
}

impl AsyncWrite for Stream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        let result = Pin::new(&mut this.stream).poll_write(cx, buf);
        this.seen(cx, result)
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        let result = Pin::new(&mut this.stream).poll_write_vectored(cx, bufs);
        this.seen(cx, result)
    }

    fn is_write_vectored(&self) -> bool {
        self.stream.is_write_vectored()
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().stream).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().stream).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connections_are_counted_in_all_and_by_address() {
        let open = Arc::new(Mutex::new(Open::default()));
        let far: IpAddr = "192.168.1.9".parse().unwrap();
        let near: IpAddr = "127.0.0.1".parse().unwrap();

        let mut held: Vec<Slot> =
            (0..MOST_PER_ADDRESS).map(|_| Slot::take(&open, far).unwrap()).collect();
        assert!(Slot::take(&open, far).is_none());
        // Another address still gets in, and this machine is not held to the
        // smaller number.
        assert!(Slot::take(&open, "192.168.1.10".parse().unwrap()).is_some());
        held.extend((0..MOST_CONNECTIONS - MOST_PER_ADDRESS).map(|_| Slot::take(&open, near).unwrap()));
        assert!(Slot::take(&open, near).is_none());

        held.pop();
        assert!(Slot::take(&open, near).is_some());
        drop(held);
        assert_eq!(open.lock().total, 0);
        assert!(open.lock().each.is_empty());
    }

    /// A connection that says nothing is closed, so it cannot hold a place.
    #[tokio::test]
    async fn a_silent_connection_is_closed() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let address = listener.local_addr().unwrap();
        let open = Arc::new(Mutex::new(Open::default()));
        let allowed = Duration::from_millis(300);
        let mut guarded = Guarded { idle: allowed, ..Guarded::new(listener, open.clone()) };
        let mut client = TcpStream::connect(address).await.unwrap();
        let (mut stream, _) = guarded.accept().await;
        assert_eq!(open.lock().total, 1);

        // Something arriving counts, and the wait starts again from there.
        tokio::time::sleep(allowed / 2).await;
        client.write_all(b"x").await.unwrap();
        let mut byte = [0u8; 1];
        stream.read_exact(&mut byte).await.unwrap();

        let waited = Instant::now();
        let read = stream.read(&mut byte).await;
        assert_eq!(read.unwrap_err().kind(), io::ErrorKind::TimedOut);
        assert!(waited.elapsed() >= allowed - Duration::from_millis(20));
        drop(stream);
        assert_eq!(open.lock().total, 0);
    }
}
