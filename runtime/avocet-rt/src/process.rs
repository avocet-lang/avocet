//! Native subprocesses with bounded capture and joined cancellation.

use std::io;
use std::process::{ExitStatus, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::{ChildStdin, Command};
use tokio::sync::oneshot;

use crate::collections::{avocet_list_get, avocet_list_len, avocet_tagged_field};
use crate::net::{entry, invalid, runtime};
use crate::sys::{arg, result};
use crate::task::{avocet_task_current_cancelled, lend_network_worker};

struct Output {
    status: ExitStatus,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

async fn capture(
    mut pipe: impl AsyncRead + Unpin,
    limit: usize,
    name: &str,
) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut chunk = [0; 8192];
    loop {
        let size = pipe.read(&mut chunk).await?;
        if size == 0 {
            return Ok(bytes);
        }
        if size > limit - bytes.len() {
            return Err(io::Error::new(
                io::ErrorKind::FileTooLarge,
                format!("{name} exceeded its output limit"),
            ));
        }
        bytes.extend_from_slice(&chunk[..size]);
    }
}

async fn write_input(pipe: Option<ChildStdin>, input: &[u8]) -> io::Result<()> {
    if let Some(mut pipe) = pipe {
        pipe.write_all(input).await?;
    }
    Ok(())
}

async fn run_child(
    mut command: Command,
    input: Vec<u8>,
    deadline: Duration,
    limit: usize,
    mut cancel: oneshot::Receiver<()>,
) -> io::Result<Output> {
    if !matches!(cancel.try_recv(), Err(oneshot::error::TryRecvError::Empty)) {
        return Err(io::ErrorKind::Interrupted.into());
    }
    let mut child = command.spawn()?;
    let stdin = child.stdin.take();
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    let collect = async {
        let (status, stdout, stderr, ()) = tokio::try_join!(
            child.wait(),
            capture(stdout, limit, "stdout"),
            capture(stderr, limit, "stderr"),
            write_input(stdin, &input),
        )?;
        Ok(Output {
            status,
            stdout,
            stderr,
        })
    };
    let completed = tokio::select! {
        biased;
        _ = &mut cancel => Err(io::ErrorKind::Interrupted.into()),
        value = tokio::time::timeout(deadline, collect) => {
            value.unwrap_or_else(|_| Err(io::ErrorKind::TimedOut.into()))
        }
    };
    if completed.is_err() && child.try_wait()?.is_none() {
        // The collection future has released all pipes. Wait for the child even if the
        // original caller is already cancelled. The child may exit before the kill.
        if let Err(error) = child.start_kill()
            && child.try_wait()?.is_none()
        {
            return Err(error);
        }
        child.wait().await?;
    }
    completed
}

fn run(
    program: &str,
    args: &[String],
    input: Vec<u8>,
    deadline: Duration,
    limit: usize,
) -> io::Result<Output> {
    if avocet_task_current_cancelled() != 0 {
        return Err(io::ErrorKind::Interrupted.into());
    }
    if program.is_empty() || program.contains('\0') || args.iter().any(|arg| arg.contains('\0')) {
        return Err(invalid(
            "expected an executable and arguments without NUL bytes",
        ));
    }
    #[cfg(windows)]
    if program.ends_with(['.', ' '])
        || std::path::Path::new(program)
            .extension()
            .is_some_and(|ext| !ext.eq_ignore_ascii_case("exe"))
    {
        return Err(invalid(
            "expected a Windows executable with an optional .exe extension",
        ));
    }

    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(if input.is_empty() {
            Stdio::null()
        } else {
            Stdio::piped()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let (cancel, receiver) = oneshot::channel();
    let (send, receive) = mpsc::sync_channel(1);
    runtime()?.spawn(async move {
        let output = run_child(command, input, deadline, limit, receiver).await;
        let _ = send.send(output);
    });
    loop {
        match receive.recv_timeout(Duration::from_millis(2)) {
            Ok(output) => return output,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(io::Error::other("subprocess worker stopped"));
            }
            Err(mpsc::RecvTimeoutError::Timeout) if avocet_task_current_cancelled() != 0 => {
                let _ = cancel.send(());
                return receive
                    .recv()
                    .map_err(|_| io::Error::other("subprocess worker stopped"))?;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => lend_network_worker(),
        }
    }
}

fn record(output: Output) -> i64 {
    #[cfg(unix)]
    let signal = {
        use std::os::unix::process::ExitStatusExt;
        i64::from(output.status.signal().unwrap_or(0))
    };
    #[cfg(not(unix))]
    let signal = 0;
    let code = output.status.code().unwrap_or(0);
    let bytes = |data: Vec<u8>| {
        let words: Vec<_> = data.into_iter().map(i64::from).collect();
        crate::core::new_list(&words) as i64
    };
    let fields = [
        i64::from(code),
        signal,
        bytes(output.stdout),
        bytes(output.stderr),
    ];
    let ptr = crate::alloc::avocet_alloc(size_of_val(&fields), align_of::<i64>()).cast::<i64>();
    // SAFETY: the record has four word slots, in the order of `ProcessOutput`'s fields.
    unsafe { ptr.copy_from_nonoverlapping(fields.as_ptr(), fields.len()) };
    ptr as i64
}

entry!(avocet_process_run(program: *const u8, args: *const u8, input: *const u8, timeout_ms: i64, max_output_bytes: i64) {
    let invoke = || {
        if timeout_ms <= 0 || max_output_bytes <= 0 {
            return Err(invalid("timeout_ms and max_output_bytes must be positive"));
        }
        let limit = usize::try_from(max_output_bytes).map_err(|_| invalid("max_output_bytes is out of range"))?;
        let args: Vec<_> = (0..unsafe { avocet_list_len(args) }).map(|i| unsafe {
            arg(avocet_list_get(args, i) as *const u8).to_owned()
        }).collect();
        let bytes = if input.is_null() { Vec::new() } else {
            let list = unsafe { avocet_tagged_field(input, 0) } as *const u8;
            (0..unsafe { avocet_list_len(list) }).map(|i| unsafe { avocet_list_get(list, i) as u8 }).collect()
        };
        run(unsafe { arg(program) }, &args, bytes, Duration::from_millis(timeout_ms as u64), limit)
    };
    result("subprocess", invoke(), record) as i64
});
