use async_io::Async;
use mio::{Events, Interest, Poll, Token, unix::SourceFd};
use std::{
    io,
    os::fd::{AsRawFd, BorrowedFd},
    time::Duration,
};

/// Observe one side of a pipe or socket without reading or writing its data.
pub(crate) async fn wait_closed(fd: BorrowedFd<'_>, interest: Interest) -> io::Result<()> {
    let mut poll = Poll::new()?;
    poll.registry()
        .register(&mut SourceFd(&fd.as_raw_fd()), Token(0), interest)?;
    let ready = Async::new_nonblocking(poll.registry().try_clone()?)?;
    let mut events = Events::with_capacity(1);
    loop {
        match poll.poll(&mut events, Some(Duration::ZERO)) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            result => result?,
        }
        if events.iter().any(|event| {
            event.is_error()
                || (interest.is_readable() && event.is_read_closed())
                || (interest.is_writable() && event.is_write_closed())
        }) {
            return Ok(());
        }
        ready.readable().await?;
    }
}
