//! Whole-file locks between Avocet processes. The operating system releases them when the
//! process ends, however it ends.

use std::fs::{self, OpenOptions};
use std::io::{self, ErrorKind};
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LockMode {
    Shared,
    Exclusive,
}

/// A held lock, released on drop.
#[derive(Debug)]
pub(crate) struct FileLock {
    file: fs::File,
}

impl FileLock {
    /// Creates the file if needed and waits for an exclusive lock as long as it takes.
    pub(crate) fn wait_exclusive(path: &Path) -> io::Result<Self> {
        let file = create(path)?;
        lock(&file, LockMode::Exclusive, true)?;
        Ok(Self { file })
    }

    /// Creates the file if needed. `None` when another process keeps the lock longer than `limit`.
    pub(crate) fn create_within(
        path: &Path,
        mode: LockMode,
        limit: Duration,
    ) -> io::Result<Option<Self>> {
        Self::within(create(path)?, mode, limit)
    }

    /// Like [`Self::create_within`] for a file that must already exist, without writing anything.
    pub(crate) fn open_within(
        path: &Path,
        mode: LockMode,
        limit: Duration,
    ) -> io::Result<Option<Self>> {
        Self::within(fs::File::open(path)?, mode, limit)
    }

    fn within(file: fs::File, mode: LockMode, limit: Duration) -> io::Result<Option<Self>> {
        let started = Instant::now();
        loop {
            match lock(&file, mode, false) {
                Ok(()) => return Ok(Some(Self { file })),
                Err(error) if error.kind() == ErrorKind::WouldBlock => {}
                Err(error) => return Err(error),
            }
            if started.elapsed() >= limit {
                return Ok(None);
            }
            thread::sleep(Duration::from_millis(20));
        }
    }
}

fn create(path: &Path) -> io::Result<fs::File> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
}

impl Drop for FileLock {
    fn drop(&mut self) {
        unlock(&self.file);
    }
}

#[cfg(unix)]
#[allow(unsafe_code)]
unsafe extern "C" {
    fn flock(fd: i32, operation: i32) -> i32;
}

#[cfg(unix)]
#[allow(unsafe_code)]
fn lock(file: &fs::File, mode: LockMode, wait: bool) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    const LOCK_SH: i32 = 1;
    const LOCK_EX: i32 = 2;
    const LOCK_NB: i32 = 4;
    let mode = match mode {
        LockMode::Shared => LOCK_SH,
        LockMode::Exclusive => LOCK_EX,
    };
    let operation = if wait { mode } else { mode | LOCK_NB };
    loop {
        // SAFETY: `file` owns a valid descriptor for this call, and flock does not retain it.
        if unsafe { flock(file.as_raw_fd(), operation) } == 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        if error.kind() != ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

#[cfg(unix)]
#[allow(unsafe_code)]
fn unlock(file: &fs::File) {
    use std::os::fd::AsRawFd;
    const LOCK_UN: i32 = 8;
    // SAFETY: `file` owns a valid descriptor for this call.
    let _ = unsafe { flock(file.as_raw_fd(), LOCK_UN) };
}

#[cfg(windows)]
#[repr(C)]
struct Overlapped {
    internal: usize,
    internal_high: usize,
    offset: u32,
    offset_high: u32,
    event: *mut std::ffi::c_void,
}

#[cfg(windows)]
#[link(name = "Kernel32")]
#[allow(unsafe_code)]
unsafe extern "system" {
    fn LockFileEx(
        file: *mut std::ffi::c_void,
        flags: u32,
        reserved: u32,
        count_low: u32,
        count_high: u32,
        overlapped: *mut Overlapped,
    ) -> i32;
    fn UnlockFile(
        file: *mut std::ffi::c_void,
        offset_low: u32,
        offset_high: u32,
        count_low: u32,
        count_high: u32,
    ) -> i32;
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn lock(file: &fs::File, mode: LockMode, wait: bool) -> io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    const LOCKFILE_FAIL_IMMEDIATELY: u32 = 1;
    const LOCKFILE_EXCLUSIVE_LOCK: u32 = 2;
    const ERROR_LOCK_VIOLATION: i32 = 33;
    let mut flags = 0;
    if mode == LockMode::Exclusive {
        flags |= LOCKFILE_EXCLUSIVE_LOCK;
    }
    if !wait {
        flags |= LOCKFILE_FAIL_IMMEDIATELY;
    }
    let mut overlapped = Overlapped {
        internal: 0,
        internal_high: 0,
        offset: 0,
        offset_high: 0,
        event: std::ptr::null_mut(),
    };
    // SAFETY: the handle belongs to the live `File`. It was opened for synchronous I/O, so the
    // call has finished with `overlapped` when it returns.
    let locked = unsafe {
        LockFileEx(
            file.as_raw_handle().cast(),
            flags,
            0,
            u32::MAX,
            u32::MAX,
            &raw mut overlapped,
        )
    };
    if locked != 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() == Some(ERROR_LOCK_VIOLATION) {
        return Err(ErrorKind::WouldBlock.into());
    }
    Err(error)
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn unlock(file: &fs::File) {
    use std::os::windows::io::AsRawHandle;
    // SAFETY: the handle belongs to the live `File`, and the range is the one `lock` takes.
    let _ = unsafe { UnlockFile(file.as_raw_handle().cast(), 0, 0, u32::MAX, u32::MAX) };
}

#[cfg(not(any(unix, windows)))]
fn lock(_file: &fs::File, _mode: LockMode, _wait: bool) -> io::Result<()> {
    Err(io::Error::new(
        ErrorKind::Unsupported,
        "process-safe file locks are unsupported on this platform",
    ))
}

#[cfg(not(any(unix, windows)))]
fn unlock(_file: &fs::File) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_locks_coexist_and_exclude_an_exclusive_lock() {
        let dir = std::env::temp_dir().join(format!("avocet_file_lock_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("nested").join("x.lock");
        let short = Duration::from_millis(60);
        assert!(FileLock::open_within(&path, LockMode::Shared, short).is_err());
        let first = FileLock::create_within(&path, LockMode::Shared, short)
            .unwrap()
            .unwrap();
        let second = FileLock::open_within(&path, LockMode::Shared, short)
            .unwrap()
            .unwrap();
        let exclusive = || FileLock::create_within(&path, LockMode::Exclusive, short).unwrap();
        assert!(exclusive().is_none());
        drop(first);
        assert!(exclusive().is_none());
        drop(second);
        let held = exclusive().unwrap();
        assert!(
            FileLock::open_within(&path, LockMode::Shared, short)
                .unwrap()
                .is_none()
        );
        drop(held);
        assert!(exclusive().is_some());
        let _ = fs::remove_dir_all(dir);
    }
}
