use std::io::{self, Read, Seek, SeekFrom, Write};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

pub(crate) const CANCELLED: &str = "Operation cancelled.";

#[derive(Clone, Debug, Default)]
pub(crate) struct Cancellation(Option<Arc<AtomicBool>>);

impl Cancellation {
    pub(crate) fn new() -> Self {
        Self(Some(Arc::new(AtomicBool::new(false))))
    }

    pub(crate) fn request(&self) {
        if let Some(flag) = &self.0 {
            flag.store(true, Ordering::Relaxed);
        }
    }

    pub(crate) fn is_requested(&self) -> bool {
        self.0
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::Relaxed))
    }

    pub(crate) fn is_enabled(&self) -> bool {
        self.0.is_some()
    }

    pub(crate) fn check(&self) -> io::Result<()> {
        if self.is_requested() {
            // Read and Write callers retry Interrupted errors automatically.
            Err(io::Error::other(CANCELLED))
        } else {
            Ok(())
        }
    }

    pub(crate) fn wrap<T>(&self, inner: T) -> CheckedIo<T> {
        CheckedIo {
            inner,
            cancel: self.clone(),
        }
    }

    pub(crate) fn command_output(&self, command: &mut Command) -> io::Result<Output> {
        if !self.is_enabled() {
            return command.output();
        }
        self.check()?;
        let mut stdout = tempfile::tempfile()?;
        let mut stderr = tempfile::tempfile()?;
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        let mut child = command
            .stdin(Stdio::null())
            .stdout(stdout.try_clone()?)
            .stderr(stderr.try_clone()?)
            .spawn()?;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if !self.is_requested() => std::thread::sleep(Duration::from_millis(30)),
                result => {
                    // Some tar implementations launch a separate decompressor in the same group.
                    #[cfg(unix)]
                    unsafe {
                        libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL);
                    }
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(result.err().unwrap_or_else(|| io::Error::other(CANCELLED)));
                }
            }
        };
        stdout.rewind()?;
        stderr.rewind()?;
        let mut output = Output {
            status,
            stdout: Vec::new(),
            stderr: Vec::new(),
        };
        self.wrap(stdout).read_to_end(&mut output.stdout)?;
        self.wrap(stderr).read_to_end(&mut output.stderr)?;
        Ok(output)
    }
}

pub(crate) struct CheckedIo<T> {
    inner: T,
    cancel: Cancellation,
}

impl<T: Read> Read for CheckedIo<T> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.cancel.check()?;
        self.inner.read(buffer)
    }
}

impl<T: Seek> Seek for CheckedIo<T> {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.cancel.check()?;
        self.inner.seek(pos)
    }
}

impl<T: Write> Write for CheckedIo<T> {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        self.cancel.check()?;
        self.inner.write(buffer)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.cancel.check()?;
        self.inner.flush()
    }
}
