// Copyright (c) 2023 audit-check developers
//
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or https://www.apache.org/licenses/LICENSE-2.0> or the MIT
// license <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. All files in the project carrying such notice may not be copied,
// modified, or distributed except according to those terms.

use anyhow::Result;
use std::{env, str::FromStr};
use tracing::Level;

#[derive(Clone, Debug)]
pub(crate) struct Config {
    pub(crate) token: String,
    pub(crate) deny: String,
    pub(crate) level: Level,
    pub(crate) owner_repo: String,
    pub(crate) create_issue: bool,
}

impl Config {
    pub(crate) fn from_env() -> Result<Self> {
        // Error here as this is required, the others have defaults.
        let token = env::var("INPUT_TOKEN")?;
        let owner_repo = env::var("GITHUB_REPOSITORY")?;
        let deny = input_deny();
        let level = Level::from_str(&input_level())?;
        let create_issue = str::parse::<bool>(&input_create_issue())?;

        Ok(Self {
            token,
            deny,
            level,
            owner_repo,
            create_issue,
        })
    }
}

fn input_level() -> String {
    env::var("INPUT_LEVEL").unwrap_or_else(|_| "INFO".to_string())
}

fn input_deny() -> String {
    env::var("INPUT_DENY").unwrap_or_else(|_| "warnings".to_string())
}

fn input_create_issue() -> String {
    env::var("INPUT_CREATE_ISSUE").unwrap_or_else(|_| "false".to_string())
}

#[cfg(test)]
mod test {
    use crate::config::Config;
    use anyhow::Result;
    use std::{
        env::{remove_var, set_var},
        sync::{Mutex, PoisonError},
    };
    use tracing::Level;

    static ENV_MUTEX: Mutex<()> = Mutex::new(());

    const NAMES: [&str; 5] = [
        "INPUT_TOKEN",
        "GITHUB_REPOSITORY",
        "INPUT_LEVEL",
        "INPUT_DENY",
        "INPUT_CREATE_ISSUE",
    ];

    /// Read a `Config` with only `vars` set out of the variables it looks at,
    /// and clear them all again afterwards.
    #[allow(
        unsafe_code,
        reason = "setting environment variables is unsafe; `ENV_MUTEX` serializes the tests that do"
    )]
    fn config_from(vars: &[(&str, &str)]) -> Result<Config> {
        let _lock = ENV_MUTEX.lock().unwrap_or_else(PoisonError::into_inner);
        let clear = || {
            for name in NAMES {
                // SAFETY: only these tests touch these variables, and they hold the lock.
                unsafe { remove_var(name) };
            }
        };
        clear();
        for (name, value) in vars {
            // SAFETY: as above.
            unsafe { set_var(name, value) };
        }
        let config = Config::from_env();
        clear();
        config
    }

    #[test]
    fn config_defaults() -> Result<()> {
        let config = config_from(&[("INPUT_TOKEN", "tok"), ("GITHUB_REPOSITORY", "owner/repo")])?;
        assert_eq!(config.token, "tok");
        assert_eq!(config.owner_repo, "owner/repo");
        assert_eq!(config.deny, "warnings");
        assert_eq!(config.level, Level::INFO);
        assert!(!config.create_issue);
        Ok(())
    }

    #[test]
    fn config_all_vars() -> Result<()> {
        let config = config_from(&[
            ("INPUT_TOKEN", "mytoken"),
            ("GITHUB_REPOSITORY", "org/project"),
            ("INPUT_LEVEL", "DEBUG"),
            ("INPUT_DENY", "unsound"),
            ("INPUT_CREATE_ISSUE", "true"),
        ])?;
        assert_eq!(config.token, "mytoken");
        assert_eq!(config.owner_repo, "org/project");
        assert_eq!(config.deny, "unsound");
        assert_eq!(config.level, Level::DEBUG);
        assert!(config.create_issue);
        Ok(())
    }

    #[test]
    fn config_missing_token_fails() {
        assert!(config_from(&[("GITHUB_REPOSITORY", "owner/repo")]).is_err());
    }

    #[test]
    fn config_missing_repo_fails() {
        assert!(config_from(&[("INPUT_TOKEN", "tok")]).is_err());
    }

    #[test]
    fn config_invalid_level_fails() {
        let vars = [
            ("INPUT_TOKEN", "tok"),
            ("GITHUB_REPOSITORY", "owner/repo"),
            ("INPUT_LEVEL", "INVALID"),
        ];
        assert!(config_from(&vars).is_err());
    }

    #[test]
    fn config_invalid_create_issue_fails() {
        let vars = [
            ("INPUT_TOKEN", "tok"),
            ("GITHUB_REPOSITORY", "owner/repo"),
            ("INPUT_CREATE_ISSUE", "yes"),
        ];
        assert!(config_from(&vars).is_err());
    }
}
