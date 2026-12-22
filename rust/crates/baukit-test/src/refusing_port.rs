use std::{
    io,
    net::{Ipv4Addr, SocketAddr},
};

use tokio::net::{TcpListener, TcpSocket};

/// A loopback port that refuses connections for as long as this value lives.
///
/// The socket is bound and never listens, so the kernel refuses every connection and gives the port
/// to nobody else. A listener that a test binds and drops frees its port, and a server that another
/// test starts at that moment can answer on it.
///
/// ```
/// # tokio::runtime::Builder::new_current_thread().enable_all().build()?.block_on(async {
/// use baukit_test::RefusingPort;
/// use tokio::net::TcpStream;
///
/// let down = RefusingPort::new()?;
/// assert!(TcpStream::connect(down.address()).await.is_err());
///
/// let address = down.address();
/// let _server = down.listen()?;
/// assert!(TcpStream::connect(address).await.is_ok());
/// # Ok::<(), std::io::Error>(())
/// # })?;
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Debug)]
pub struct RefusingPort {
    socket: TcpSocket,
    address: SocketAddr,
}

impl RefusingPort {
    /// Takes a free port on `127.0.0.1`.
    ///
    /// # Errors
    ///
    /// Returns the operating system's error when it has no free port or socket.
    pub fn new() -> io::Result<Self> {
        let socket = TcpSocket::new_v4()?;
        socket.bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))?;
        let address = socket.local_addr()?;
        Ok(Self { socket, address })
    }

    /// The loopback address that refuses connections.
    #[must_use]
    pub const fn address(&self) -> SocketAddr {
        self.address
    }

    /// The port of [`address`](Self::address).
    #[must_use]
    pub const fn port(&self) -> u16 {
        self.address.port()
    }

    /// Starts to accept connections on the same port, as a dependency that comes up late does.
    ///
    /// # Errors
    ///
    /// Returns the operating system's error when the socket cannot listen.
    pub fn listen(self) -> io::Result<TcpListener> {
        self.socket.listen(BACKLOG)
    }
}

const BACKLOG: u32 = 1024;

#[cfg(test)]
mod tests {
    use std::{
        io::ErrorKind,
        net::{TcpListener as StdListener, TcpStream},
        sync::atomic::{AtomicBool, AtomicUsize, Ordering},
        thread,
    };

    use super::*;

    const TAKERS: usize = 4;
    const CONNECTIONS: usize = 2_000;

    #[test]
    fn a_port_refuses_connections_while_other_threads_take_free_ports() {
        let down = RefusingPort::new().expect("a free port");
        let done = AtomicBool::new(false);
        let attempts = AtomicUsize::new(0);
        thread::scope(|scope| {
            for _ in 0..TAKERS {
                scope.spawn(|| {
                    while !done.load(Ordering::Relaxed) {
                        let other = StdListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind");
                        assert_ne!(other.local_addr().expect("address"), down.address());
                        let taken = StdListener::bind(down.address()).expect_err("in use");
                        assert_eq!(taken.kind(), ErrorKind::AddrInUse);
                        attempts.fetch_add(1, Ordering::Relaxed);
                    }
                });
            }
            while attempts.load(Ordering::Relaxed) < TAKERS {
                thread::yield_now();
            }
            let accepted = (0..CONNECTIONS)
                .filter(|_| TcpStream::connect(down.address()).is_ok())
                .count();
            done.store(true, Ordering::Relaxed);
            assert_eq!(accepted, 0);
        });
        StdListener::bind(down.address()).expect_err("still reserved");
    }
}
