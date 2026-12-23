// Copyright (c) 2023 audit-check developers
//
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or https://www.apache.org/licenses/LICENSE-2.0> or the MIT
// license <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. All files in the project carrying such notice may not be copied,
// modified, or distributed except according to those terms.

use anyhow::Result;
use std::{
    ffi::OsStr,
    process::{Command, Stdio},
};

pub(crate) fn check_audit<S>(command: S) -> Result<bool>
where
    S: AsRef<OsStr>,
{
    let mut cmd = Command::new("sh");
    let _ = cmd.arg("-c");
    let _ = cmd.arg(command);
    let _ = cmd.stdout(Stdio::piped());
    let _ = cmd.stderr(Stdio::piped());

    let out = cmd.output()?;
    Ok(out.status.success())
}

#[cfg(test)]
mod test {
    use crate::check::installed::check_audit;
    use anyhow::Result;

    #[test]
    fn check_audit_fails() -> Result<()> {
        assert!(!check_audit("blah -V")?);
        Ok(())
    }

    #[test]
    fn check_audit_succeeds() -> Result<()> {
        assert!(check_audit("rustc -Vv")?);
        Ok(())
    }
}
