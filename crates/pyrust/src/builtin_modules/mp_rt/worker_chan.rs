//! Private parent <-> worker channel for process pools
//! (`multiprocessing.Pool` and `concurrent.futures.ProcessPoolExecutor`,
//! issue #3846).
//!
//! Pool workers are `pyrust -c <bootstrap>` subprocesses.  Their stdout and
//! stderr are inherited from the parent, as in CPython, so a worker's
//! `print()` output reaches the parent's stdout.  The frame protocol therefore
//! cannot travel over the worker's stdout: any stray write there
//! (`sys.__stdout__`, a C library, a grandchild process) used to be read by
//! the parent as a 4-byte frame length.  The parent then allocated up to 4 GiB
//! and blocked forever waiting for bytes that never came.
//!
//! Instead each worker gets its own authenticated loopback socket:
//!
//! 1. The parent binds a one-shot `127.0.0.1:0` listener and spawns the worker
//!    with a piped stdin.
//! 2. It writes one handshake frame (magic, 16-byte CSPRNG token, listener
//!    address) to that stdin and closes it, so the worker's stdin then reads
//!    as EOF (CPython workers read from `os.devnull`).
//! 3. The worker connects back and sends the token; the parent accepts only a
//!    connection that presents it.
//!
//! Every later frame (`[4-byte BE length][payload]`) travels over that socket.
//! Frames are read incrementally, so a corrupt length cannot reserve memory
//! up front.

use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use super::random_token_16;

const HANDSHAKE_MAGIC: &[u8; 8] = b"PYRUSTW1";
const TOKEN_LEN: usize = 16;
const MAX_HANDSHAKE_LEN: usize = 512;
/// Upper bound on the capacity reserved before a frame's bytes arrive.
const FRAME_RESERVE_CAP: usize = 1 << 20;
/// How long a freshly spawned worker may take to connect back.
const STARTUP_TIMEOUT: Duration = Duration::from_secs(120);
const ACCEPT_POLL: Duration = Duration::from_millis(1);
const TOKEN_READ_TIMEOUT: Duration = Duration::from_secs(10);

fn invalid_data(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.to_string())
}

/// Write one `[4-byte BE length][payload]` frame.
pub(crate) fn write_frame<W: Write>(w: &mut W, data: &[u8]) -> io::Result<()> {
    let len = u32::try_from(data.len()).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "frame larger than 4 GiB cannot be sent to a pool worker",
        )
    })?;
    let mut buf = Vec::with_capacity(4 + data.len());
    buf.extend_from_slice(&len.to_be_bytes());
    buf.extend_from_slice(data);
    w.write_all(&buf)?;
    w.flush()
}

/// Read one frame.  `Ok(None)` means the peer closed the channel cleanly at a
/// frame boundary; a partial header or payload is an `UnexpectedEof` error.
pub(crate) fn read_frame<R: Read>(r: &mut R) -> io::Result<Option<Vec<u8>>> {
    read_frame_limited(r, None)
}

fn read_frame_limited<R: Read>(r: &mut R, max_len: Option<usize>) -> io::Result<Option<Vec<u8>>> {
    let mut hdr = [0u8; 4];
    let mut got = 0;
    while got < hdr.len() {
        match r.read(&mut hdr[got..]) {
            Ok(0) if got == 0 => return Ok(None),
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "pool channel closed inside a frame header",
                ));
            }
            Ok(n) => got += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    let len = u32::from_be_bytes(hdr) as usize;
    if max_len.is_some_and(|max| len > max) {
        return Err(invalid_data("oversized pool worker handshake"));
    }
    let mut buf = Vec::with_capacity(len.min(FRAME_RESERVE_CAP));
    let read = r.by_ref().take(len as u64).read_to_end(&mut buf)?;
    if read != len {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "pool channel closed inside a frame",
        ));
    }
    Ok(Some(buf))
}

// ── Parent side ──────────────────────────────────────────────────────────────

/// A live worker subprocess and its private channel (parent side).
pub(crate) struct WorkerProcess {
    child: Child,
    stream: TcpStream,
}

/// Why a worker could not be started.
pub(crate) enum WorkerStartError {
    /// The OS refused to start the process or the loopback listener.
    Spawn(io::Error),
    /// The process started but exited or stopped responding before it
    /// connected back.
    Died,
    /// `should_abort` asked to stop (pool terminated) while waiting.
    Aborted,
}

impl WorkerProcess {
    /// Spawn `exe -c bootstrap` and wait for it to connect back.  The worker
    /// inherits the parent's stdout and stderr.  `should_abort` is polled
    /// while waiting so a pool shutdown never blocks on a slow start.
    pub(crate) fn spawn(
        exe: &Path,
        bootstrap: &str,
        should_abort: &dyn Fn() -> bool,
    ) -> Result<Self, WorkerStartError> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).map_err(WorkerStartError::Spawn)?;
        let addr = listener.local_addr().map_err(WorkerStartError::Spawn)?;
        listener
            .set_nonblocking(true)
            .map_err(WorkerStartError::Spawn)?;
        let token = random_token_16().map_err(WorkerStartError::Spawn)?;

        let mut child = Command::new(exe)
            .args(["-c", bootstrap])
            .stdin(Stdio::piped())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(WorkerStartError::Spawn)?;

        let mut handshake = Vec::with_capacity(HANDSHAKE_MAGIC.len() + TOKEN_LEN + 32);
        handshake.extend_from_slice(HANDSHAKE_MAGIC);
        handshake.extend_from_slice(&token);
        handshake.extend_from_slice(addr.to_string().as_bytes());
        // Dropping the pipe right after the handshake leaves the worker's
        // stdin at EOF.
        let sent = match child.stdin.take() {
            Some(mut stdin) => write_frame(&mut stdin, &handshake),
            None => Err(io::Error::other("worker stdin is not piped")),
        };
        if sent.is_err() {
            reap(&mut child);
            return Err(WorkerStartError::Died);
        }

        let deadline = Instant::now() + STARTUP_TIMEOUT;
        loop {
            match listener.accept() {
                Ok((stream, _)) => {
                    if let Ok(stream) = authenticate(stream, &token) {
                        return Ok(Self { child, stream });
                    }
                    // A connection without the token is not our worker.
                    continue;
                }
                Err(e)
                    if e.kind() == io::ErrorKind::WouldBlock
                        || e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => {
                    reap(&mut child);
                    return Err(WorkerStartError::Spawn(e));
                }
            }
            if matches!(child.try_wait(), Ok(Some(_))) {
                return Err(WorkerStartError::Died);
            }
            if should_abort() {
                reap(&mut child);
                return Err(WorkerStartError::Aborted);
            }
            if Instant::now() >= deadline {
                reap(&mut child);
                return Err(WorkerStartError::Died);
            }
            thread::sleep(ACCEPT_POLL);
        }
    }

    pub(crate) fn send(&mut self, data: &[u8]) -> io::Result<()> {
        write_frame(&mut self.stream, data)
    }

    pub(crate) fn recv(&mut self) -> io::Result<Option<Vec<u8>>> {
        read_frame(&mut self.stream)
    }

    /// A handle another thread can use to terminate this worker while the
    /// owning thread is blocked in [`recv`](Self::recv).
    pub(crate) fn killer(&self) -> io::Result<WorkerKiller> {
        Ok(WorkerKiller {
            #[cfg(windows)]
            process: {
                use std::os::windows::io::AsHandle;
                self.child.as_handle().try_clone_to_owned()?
            },
            #[cfg(unix)]
            pid: libc::pid_t::try_from(self.child.id())
                .map_err(|_| io::Error::other("worker pid out of range"))?,
            channel: self.stream.try_clone()?,
        })
    }

    /// Close the channel and wait for the worker to finish its current work
    /// and exit on its own (`Pool.close()` + `join()` semantics).
    pub(crate) fn close(mut self) {
        let _ = self.stream.shutdown(Shutdown::Write);
        drop(self.stream);
        let _ = self.child.wait();
    }

    /// Kill the worker immediately (`Pool.terminate()` semantics).
    pub(crate) fn kill(mut self) {
        let _ = self.stream.shutdown(Shutdown::Both);
        reap(&mut self.child);
    }
}

/// Terminates a worker from a thread other than the one that owns its
/// [`WorkerProcess`].
///
/// On Unix it holds the pid, which stays valid only until the owner reaps the
/// worker, so owners must drop their `WorkerKiller` (e.g. remove it from a
/// shared registry) before closing or killing the `WorkerProcess`.  On Windows
/// it holds a duplicated process handle.
pub(crate) struct WorkerKiller {
    #[cfg(windows)]
    process: std::os::windows::io::OwnedHandle,
    #[cfg(unix)]
    pid: libc::pid_t,
    channel: TcpStream,
}

impl WorkerKiller {
    /// Terminate the worker like CPython's `Process.terminate()`
    /// (`TerminateProcess` / `SIGTERM`).  The worker's end of the channel then
    /// closes, which wakes the owner blocked on it.  Shutting the channel down
    /// as well covers platforms where that alone wakes the reader.
    pub(crate) fn terminate(&self) {
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            // SAFETY: `process` is an owned, open process handle duplicated
            // from the worker's `Child`, with the same (full) access rights.
            unsafe {
                windows_sys::Win32::System::Threading::TerminateProcess(
                    self.process.as_raw_handle(),
                    1,
                );
            }
        }
        #[cfg(unix)]
        {
            // SAFETY: `kill(2)` has no memory-safety preconditions; the pid
            // is still ours because the owner has not reaped the worker yet
            // (see the type-level contract).
            unsafe {
                libc::kill(self.pid, libc::SIGTERM);
            }
        }
        let _ = self.channel.shutdown(Shutdown::Both);
    }
}

fn reap(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

fn authenticate(mut stream: TcpStream, token: &[u8; TOKEN_LEN]) -> io::Result<TcpStream> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(TOKEN_READ_TIMEOUT))?;
    let mut presented = [0u8; TOKEN_LEN];
    stream.read_exact(&mut presented)?;
    let mismatch = presented
        .iter()
        .zip(token.iter())
        .fold(0u8, |acc, (a, b)| acc | (a ^ b));
    if mismatch != 0 {
        return Err(invalid_data("pool worker presented a wrong token"));
    }
    stream.set_read_timeout(None)?;
    let _ = stream.set_nodelay(true);
    Ok(stream)
}

// ── Worker side ──────────────────────────────────────────────────────────────

struct WorkerSide {
    reader: Mutex<TcpStream>,
    writer: Mutex<TcpStream>,
}

static WORKER_SIDE: Mutex<Option<Arc<WorkerSide>>> = Mutex::new(None);

/// Read the handshake from stdin and connect back to the parent (once).
fn worker_side() -> io::Result<Arc<WorkerSide>> {
    let mut slot = WORKER_SIDE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(side) = slot.as_ref() {
        return Ok(Arc::clone(side));
    }
    let handshake = {
        let stdin = io::stdin();
        let mut lock = stdin.lock();
        read_frame_limited(&mut lock, Some(MAX_HANDSHAKE_LEN))?
            .ok_or_else(|| invalid_data("no pool worker handshake on stdin"))?
    };
    let rest = handshake
        .strip_prefix(HANDSHAKE_MAGIC.as_slice())
        .ok_or_else(|| invalid_data("bad pool worker handshake"))?;
    if rest.len() <= TOKEN_LEN {
        return Err(invalid_data("truncated pool worker handshake"));
    }
    let (token, addr) = rest.split_at(TOKEN_LEN);
    let addr = std::str::from_utf8(addr).map_err(|_| invalid_data("bad pool worker address"))?;
    let mut stream = TcpStream::connect(addr)?;
    let _ = stream.set_nodelay(true);
    stream.write_all(token)?;
    stream.flush()?;
    let writer = stream.try_clone()?;
    let side = Arc::new(WorkerSide {
        reader: Mutex::new(stream),
        writer: Mutex::new(writer),
    });
    *slot = Some(Arc::clone(&side));
    Ok(side)
}

/// Worker side: receive the next frame from the parent (`None` once the
/// parent closed the channel).
pub(crate) fn worker_recv() -> io::Result<Option<Vec<u8>>> {
    let side = worker_side()?;
    let mut reader = side
        .reader
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    read_frame(&mut *reader)
}

/// Worker side: send one frame to the parent.
pub(crate) fn worker_send(data: &[u8]) -> io::Result<()> {
    let side = worker_side()?;
    let mut writer = side
        .writer
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    write_frame(&mut *writer, data)
}

#[cfg(test)]
mod tests {
    use super::{read_frame, read_frame_limited, write_frame};

    #[test]
    fn frames_round_trip_and_report_clean_eof() {
        let mut wire = Vec::new();
        write_frame(&mut wire, b"abc").unwrap();
        write_frame(&mut wire, b"").unwrap();
        let mut r = wire.as_slice();
        assert_eq!(read_frame(&mut r).unwrap(), Some(b"abc".to_vec()));
        assert_eq!(read_frame(&mut r).unwrap(), Some(Vec::new()));
        assert_eq!(read_frame(&mut r).unwrap(), None);
    }

    #[test]
    fn garbage_length_errors_without_reserving_it() {
        // Text that used to be misread as a ~1.7 GB frame length (#3846).
        let mut r: &[u8] = b"dunder 1\n";
        let err = read_frame(&mut r).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::UnexpectedEof);
    }

    #[test]
    fn truncated_header_is_an_error_and_oversized_handshake_is_rejected() {
        let mut r: &[u8] = &[0, 0];
        assert!(read_frame(&mut r).is_err());
        let mut wire = Vec::new();
        write_frame(&mut wire, &[7u8; 600]).unwrap();
        let mut r = wire.as_slice();
        assert_eq!(
            read_frame_limited(&mut r, Some(512)).unwrap_err().kind(),
            std::io::ErrorKind::InvalidData
        );
    }
}
