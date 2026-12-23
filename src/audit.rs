// Copyright (c) 2023 audit-check developers
//
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or https://www.apache.org/licenses/LICENSE-2.0> or the MIT
// license <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. All files in the project carrying such notice may not be copied,
// modified, or distributed except according to those terms.

use anyhow::Result;
use std::{
    io::{BufRead, BufReader},
    process::{ChildStderr, ChildStdout, Command, ExitStatus, Stdio},
    sync::mpsc::Sender,
    thread::{Builder, sleep},
    time::Duration,
};
use tracing::trace;

use crate::{error::AuditCheckError, utils::handle_join_error};

pub(crate) fn audit(
    command: &str,
    tx_stdout: Sender<String>,
    tx_stderr: Sender<String>,
    tx_code: Sender<i32>,
) -> Result<()> {
    trace!("Running '{command}'");
    let mut cmd = Command::new("sh");
    let _ = cmd.arg("-c");
    let _ = cmd.arg(command);
    let _ = cmd.stdout(Stdio::piped());
    let _ = cmd.stderr(Stdio::piped());

    let mut child = cmd.spawn()?;

    let stdout = child.stdout.take().ok_or(AuditCheckError::Stdout)?;
    let stdout_handle = Builder::new().spawn(move || handle_stdout(stdout, &tx_stdout))?;

    let stderr = child.stderr.take().ok_or(AuditCheckError::Stderr)?;
    let stderr_handle = Builder::new().spawn(move || handle_stderr(stderr, &tx_stderr))?;

    loop {
        match child.try_wait() {
            Ok(Some(exit_status)) => {
                handle_status(exit_status, tx_code)?;
                break;
            }
            Ok(None) => sleep(Duration::from_millis(500)),
            Err(e) => return Err(e.into()),
        }
    }

    stdout_handle.join().map_err(handle_join_error)??;
    stderr_handle.join().map_err(handle_join_error)??;
    Ok(())
}

fn handle_stdout(stdout: ChildStdout, tx: &Sender<String>) -> Result<()> {
    let stdout_reader = BufReader::new(stdout);
    for line in stdout_reader.lines() {
        tx.send(line?)?;
    }
    Ok(())
}

fn handle_stderr(stderr: ChildStderr, tx: &Sender<String>) -> Result<()> {
    let stderr_reader = BufReader::new(stderr);
    for line in stderr_reader.lines() {
        tx.send(line?)?;
    }
    Ok(())
}

fn handle_status(exit_status: ExitStatus, tx: Sender<i32>) -> Result<()> {
    let code = exit_status.code().ok_or(AuditCheckError::Code)?;
    tx.send(code)?;
    drop(tx);
    Ok(())
}

#[cfg(test)]
mod test {
    use crate::{
        audit::{audit, handle_status, handle_stderr, handle_stdout},
        error::AuditCheckError,
    };
    use anyhow::Result;
    use std::{
        process::{Command, Stdio},
        sync::mpsc::channel,
    };

    #[test]
    fn audit_streams_output_and_code() -> Result<()> {
        let (tx_stdout, rx_stdout) = channel();
        let (tx_stderr, rx_stderr) = channel();
        let (tx_code, rx_code) = channel();
        // The sleep makes sure the wait loop polls at least once before exit.
        audit(
            "echo out1; echo out2; echo err >&2; sleep 0.1; exit 3",
            tx_stdout,
            tx_stderr,
            tx_code,
        )?;
        assert_eq!(rx_stdout.iter().collect::<Vec<_>>(), vec!["out1", "out2"]);
        assert_eq!(rx_stderr.iter().collect::<Vec<_>>(), vec!["err"]);
        assert_eq!(rx_code.recv()?, 3);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn audit_signal_exit_is_error() {
        let (tx_stdout, _rx_stdout) = channel();
        let (tx_stderr, _rx_stderr) = channel();
        let (tx_code, _rx_code) = channel();
        // A process killed by a signal has no exit code.
        let res = audit("kill -9 $$", tx_stdout, tx_stderr, tx_code);
        assert!(res.is_err());
    }

    #[test]
    fn audit_invalid_utf8_is_error() {
        let (tx_stdout, _rx_stdout) = channel();
        let (tx_stderr, _rx_stderr) = channel();
        let (tx_code, _rx_code) = channel();
        // Dropping the rest of the output could hide an advisory.
        let res = audit("printf '\\377\\n'", tx_stdout, tx_stderr, tx_code);
        assert!(res.is_err());
    }

    #[test]
    fn handle_stdout_works() -> Result<()> {
        let mut child = Command::new("echo")
            .arg("hello")
            .stdout(Stdio::piped())
            .spawn()?;
        let stdout = child.stdout.take().ok_or(AuditCheckError::Stdout)?;
        let (tx, rx) = channel();
        handle_stdout(stdout, &tx)?;
        drop(tx);
        drop(child.wait());
        assert_eq!(rx.recv()?, "hello");
        Ok(())
    }

    #[test]
    fn handle_stderr_works() -> Result<()> {
        let mut child = Command::new("sh")
            .args(["-c", "echo err >&2"])
            .stderr(Stdio::piped())
            .spawn()?;
        let stderr = child.stderr.take().ok_or(AuditCheckError::Stderr)?;
        let (tx, rx) = channel();
        handle_stderr(stderr, &tx)?;
        drop(tx);
        drop(child.wait());
        assert_eq!(rx.recv()?, "err");
        Ok(())
    }

    #[test]
    fn handle_status_success() -> Result<()> {
        let status = Command::new("true").status()?;
        let (tx, rx) = channel();
        handle_status(status, tx)?;
        assert_eq!(rx.recv()?, 0);
        Ok(())
    }

    #[test]
    fn handle_status_failure() -> Result<()> {
        let status = Command::new("false").status()?;
        let (tx, rx) = channel();
        handle_status(status, tx)?;
        assert_eq!(rx.recv()?, 1);
        Ok(())
    }
}
