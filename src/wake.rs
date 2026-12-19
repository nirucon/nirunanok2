//! Wakes the service's `poll` loop from other threads.

use std::io::{Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::UnixStream;
use std::sync::Arc;

#[derive(Clone)]
pub struct Waker(Arc<UnixStream>);

pub struct WakeReceiver(UnixStream);

pub fn pair() -> std::io::Result<(Waker, WakeReceiver)> {
    let (a, b) = UnixStream::pair()?;
    a.set_nonblocking(true)?;
    b.set_nonblocking(true)?;
    Ok((Waker(Arc::new(a)), WakeReceiver(b)))
}

impl Waker {
    pub fn wake(&self) {
        // A full pipe already means "awake"; nothing else can go wrong here.
        let _ = (&*self.0).write(&[1]);
    }
}

impl WakeReceiver {
    pub fn fd(&self) -> RawFd {
        self.0.as_raw_fd()
    }

    pub fn drain(&mut self) {
        let mut buf = [0u8; 256];
        while matches!(self.0.read(&mut buf), Ok(n) if n > 0) {}
    }
}
