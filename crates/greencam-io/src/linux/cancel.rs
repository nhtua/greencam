//! Non-blocking eventfd cancellation handle for V4L2 capture loops.

use std::os::fd::{AsFd, BorrowedFd};
use std::time::{Duration, Instant};

use greencam_core::HostError;
use nix::errno::Errno;
use nix::poll::{poll, PollFd, PollFlags, PollTimeout};
use nix::sys::eventfd::{EfdFlags, EventFd};

use super::errno_to_host_error;

/// Result of waiting for a capture file descriptor or cancellation signal.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WaitOutcome {
    Ready,
    Cancelled,
    Timeout,
}

/// Safe `eventfd`-backed cancellation handle that wakes `wait_readable` immediately.
#[derive(Debug)]
pub struct CancelHandle {
    efd: EventFd,
}

impl CancelHandle {
    /// Creates a new non-blocking, close-on-exec `eventfd` cancellation handle.
    pub fn new() -> Result<Self, HostError> {
        let efd = EventFd::from_value_and_flags(0, EfdFlags::EFD_NONBLOCK | EfdFlags::EFD_CLOEXEC)
            .map_err(|err| errno_to_host_error(err as i32))?;
        Ok(Self { efd })
    }

    /// Signals cancellation, waking any thread blocked in `wait_readable`.
    pub fn trigger(&self) {
        match self.efd.write(1) {
            Ok(_) | Err(Errno::EAGAIN) => {}
            Err(_) => {}
        }
    }

    /// Clears any pending cancellation signal so the handle can be reused.
    pub fn reset(&self) {
        while self.efd.read().is_ok() {}
    }

    /// Polls `fd` and the internal cancellation `eventfd` until readable, cancelled, or timed out.
    pub fn wait_readable(
        &self,
        fd: BorrowedFd<'_>,
        timeout_ms: i32,
    ) -> Result<WaitOutcome, HostError> {
        let deadline =
            (timeout_ms >= 0).then(|| Instant::now() + Duration::from_millis(timeout_ms as u64));

        loop {
            let poll_timeout = match deadline {
                None => PollTimeout::NONE,
                Some(dl) => {
                    let remaining_ms = dl
                        .saturating_duration_since(Instant::now())
                        .as_millis()
                        .min(u16::MAX as u128) as u16;
                    PollTimeout::from(remaining_ms)
                }
            };

            let mut fds = [
                PollFd::new(fd, PollFlags::POLLIN),
                PollFd::new(self.efd.as_fd(), PollFlags::POLLIN),
            ];

            match poll(&mut fds, poll_timeout) {
                Ok(0) => return Ok(WaitOutcome::Timeout),
                Ok(_) => {
                    if let Some(cancel_revents) = fds[1].revents() {
                        if cancel_revents.contains(PollFlags::POLLIN) {
                            return Ok(WaitOutcome::Cancelled);
                        }
                    }
                    if let Some(fd_revents) = fds[0].revents() {
                        if fd_revents.contains(PollFlags::POLLIN) {
                            return Ok(WaitOutcome::Ready);
                        }
                        if fd_revents.intersects(
                            PollFlags::POLLERR | PollFlags::POLLHUP | PollFlags::POLLNVAL,
                        ) {
                            return Err(HostError::DeviceLost);
                        }
                    }
                    return Ok(WaitOutcome::Timeout);
                }
                Err(Errno::EINTR) => {
                    if let Some(dl) = deadline {
                        if Instant::now() >= dl {
                            return Ok(WaitOutcome::Timeout);
                        }
                    }
                    continue;
                }
                Err(err) => return Err(errno_to_host_error(err as i32)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::fd::AsFd;
    use std::sync::Arc;
    use std::thread;
    use std::time::{Duration, Instant};

    use super::*;

    #[test]
    fn trigger_wakes_wait_readable_immediately_across_threads() {
        let cancel = Arc::new(CancelHandle::new().expect("eventfd should succeed"));
        // Idle EventFd represents a capture fd that never becomes readable during this test.
        let idle_fd =
            EventFd::from_value_and_flags(0, EfdFlags::EFD_NONBLOCK | EfdFlags::EFD_CLOEXEC)
                .expect("idle eventfd should succeed");

        let cancel_bg = Arc::clone(&cancel);
        let start = Instant::now();
        let handle = thread::spawn(move || {
            thread::sleep(Duration::from_millis(20));
            cancel_bg.trigger();
        });

        let outcome = cancel
            .wait_readable(idle_fd.as_fd(), 5_000)
            .expect("wait_readable should not error");
        let elapsed = start.elapsed();

        handle.join().expect("trigger thread should join");
        assert_eq!(outcome, WaitOutcome::Cancelled);
        assert!(
            elapsed < Duration::from_secs(1),
            "cancel wakeup took too long: {elapsed:?}"
        );

        cancel.reset();
        assert_eq!(
            cancel.wait_readable(idle_fd.as_fd(), 0),
            Ok(WaitOutcome::Timeout)
        );
    }

    #[test]
    fn ready_fd_returns_ready_when_not_cancelled() {
        let cancel = CancelHandle::new().expect("eventfd should succeed");
        let ready_fd =
            EventFd::from_value_and_flags(1, EfdFlags::EFD_NONBLOCK | EfdFlags::EFD_CLOEXEC)
                .expect("ready eventfd should succeed");

        assert_eq!(
            cancel.wait_readable(ready_fd.as_fd(), 100),
            Ok(WaitOutcome::Ready)
        );
    }
}
