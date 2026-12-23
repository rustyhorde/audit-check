// Copyright (c) 2023 audit-check developers
//
// Licensed under the Apache License, Version 2.0
// <LICENSE-APACHE or https://www.apache.org/licenses/LICENSE-2.0> or the MIT
// license <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. All files in the project carrying such notice may not be copied,
// modified, or distributed except according to those terms.

use crate::{
    audit::audit,
    check::{
        installed::check_audit,
        rustc::{MSRV, check_rustc_version},
    },
    config::Config,
    error::AuditCheckError,
    log::initialize,
    utils::handle_join_error,
};
use anyhow::Result;
use reqwest::{
    Client, Version,
    header::{HeaderMap, HeaderValue},
};
use rustc_version::version_meta;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    sync::mpsc::{Receiver, channel},
    thread::Builder,
};
use tokio::runtime::Runtime;
use tracing::{error, info, trace};

pub(crate) fn run() -> Result<()> {
    let config = Config::from_env()?;
    initialize(config.level)?;
    info!("Auditing repository: {}", config.owner_repo);
    if check_rustc_version(&version_meta()?)? {
        trace!("rustc version check successful");
        match check_audit("cargo audit --version") {
            Ok(success) => {
                if success {
                    trace!("cargo audit version check successful");

                    let command = format!("cargo audit -D{}", config.deny);
                    audit_and_report(config, &command, GITHUB_API)
                } else {
                    Err(AuditCheckError::AuditVersionCheck.into())
                }
            }
            Err(e) => Err(e.context("cargo audit check has failed")),
        }
    } else {
        Err(AuditCheckError::RustcVersionCheck { msrv: MSRV }.into())
    }
}

/// Run the audit `command` and, if it fails and `config.create_issue` is set,
/// open an issue through the GitHub API rooted at `api_base`.
fn audit_and_report(config: Config, command: &str, api_base: &str) -> Result<()> {
    // channels for thread comms
    let (tx_stdout, rx_stdout) = channel();
    let (tx_stderr, rx_stderr) = channel();
    let (tx_code, rx_code) = channel();

    // start the threads
    let command = command.to_string();
    let audit_handle =
        Builder::new().spawn(move || audit(&command, tx_stdout, tx_stderr, tx_code))?;
    let stdout_handle = Builder::new().spawn(move || receive_stdout(&rx_stdout))?;
    let stderr_handle = Builder::new().spawn(move || receive_stderr(&rx_stderr))?;
    let code_handle = Builder::new().spawn(move || receive_code(&rx_code))?;

    // wait for the thread to finish
    audit_handle.join().map_err(handle_join_error)??;
    let stdout_buf = stdout_handle.join().map_err(handle_join_error)?;
    let stderr_buf = stderr_handle.join().map_err(handle_join_error)?;
    let code = code_handle.join().map_err(handle_join_error)?;
    if code == 0 {
        Ok(())
    } else {
        if config.create_issue {
            // Create the runtime
            let rt = Runtime::new()?;
            rt.block_on(async move {
                match create_issue(config, api_base, stdout_buf, stderr_buf).await {
                    Ok(resp) => {
                        info!("Issue {} created", resp.id);
                    }
                    Err(e) => error!("{e}"),
                }
            });
        }
        Err(AuditCheckError::RustSec.into())
    }
}

fn receive_stdout(rx: &Receiver<String>) -> Vec<String> {
    let mut buf = vec![];
    while let Ok(message) = rx.recv() {
        info!("{message}");
        buf.push(message);
    }
    buf
}

fn receive_stderr(rx: &Receiver<String>) -> Vec<String> {
    let mut buf = vec![];
    while let Ok(message) = rx.recv() {
        info!("{message}");
        buf.push(message);
    }
    buf
}

fn receive_code(rx: &Receiver<i32>) -> i32 {
    rx.recv().unwrap_or(-1)
}

#[derive(Clone, Debug, Serialize)]
struct Issue {
    title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    body: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    milestone: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    labels: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    assignees: Option<Vec<String>>,
}

#[derive(Clone, Debug, Deserialize)]
struct Resp {
    id: usize,
}

static GITHUB_API: &str = "https://api.github.com";

static APP_USER_AGENT: &str = concat!(env!("CARGO_PKG_NAME"), "/", env!("CARGO_PKG_VERSION"),);

#[allow(
    dead_code,
    reason = "every advisory field is kept for `Debug`, but the issue only uses `id` and `url`"
)]
#[derive(Clone, Debug)]
struct Rustsec {
    id: String,
    url: String,
    krate: String,
    version: String,
    warning: String,
    title: String,
    date: String,
    solution: String,
}

async fn create_issue(
    config: Config,
    api_base: &str,
    stdout_buf: Vec<String>,
    _stderr_buf: Vec<String>,
) -> Result<Resp> {
    let token = config.token;
    let owner_repo = config.owner_repo;
    let stdout = stdout_buf.join("\n");
    let rustsec_map = parse(&stdout);
    let title = generate_title(&rustsec_map);
    let body = generate_body(&rustsec_map);

    let mut headers = HeaderMap::new();
    let _old = headers.insert(
        "Accept",
        HeaderValue::from_static("application/vnd.github+json"),
    );
    let _old = headers.insert(
        "X-GitHub-Api-Version",
        HeaderValue::from_static("2022-11-28"),
    );
    let client = Client::builder()
        .user_agent(APP_USER_AGENT)
        .default_headers(headers)
        .build()?;

    let url = format!("{api_base}/repos/{owner_repo}/issues");
    let issue = Issue {
        title,
        body: Some(body),
        milestone: None,
        labels: None,
        assignees: None,
    };
    let res = client
        .post(&url)
        .version(Version::HTTP_11)
        .bearer_auth(token)
        .json(&issue)
        .send()
        .await?;

    if res.status() == 201 {
        Ok(res.json::<Resp>().await?)
    } else {
        let body = res.bytes().await?;
        error!("{}", String::from_utf8_lossy(&body));
        Err(AuditCheckError::CreateIssue.into())
    }
}

fn parse(output: &str) -> BTreeMap<String, (String, Rustsec)> {
    output
        .split("\n\n")
        .filter(|s| !s.trim().is_empty())
        .map(|s| {
            let rustsec = parse_rustsec(s);
            (rustsec.id.clone(), (s.to_string(), rustsec))
        })
        .collect()
}

fn parse_rustsec(rustsec_str: &str) -> Rustsec {
    let krate = parse_field("Crate:", "", rustsec_str, "No Crate");
    let version = parse_field("Version:", "", rustsec_str, "No Version");
    let id_fallback = format!("{krate} {version}");
    let id = parse_field("ID:", "RUSTSEC", rustsec_str, &id_fallback);
    let url = parse_field("URL:", "https:", rustsec_str, "No URL");
    let warning = parse_field("Warning:", "", rustsec_str, "No Warning");
    let title = parse_field("Title:", "", rustsec_str, "No Title");
    let date = parse_field("Date:", "", rustsec_str, "No Date");
    let solution = parse_field("Solution:", "", rustsec_str, "No Solution");

    Rustsec {
        id,
        url,
        krate,
        version,
        warning,
        title,
        date,
        solution,
    }
}

/// The rest of the first line in `rustsec_str` that has `label`, at least one
/// space and a value starting with `prefix`, or `default` if there is none.
fn parse_field(label: &str, prefix: &str, rustsec_str: &str, default: &str) -> String {
    rustsec_str
        .split('\n')
        .flat_map(|line| {
            line.match_indices(label)
                .filter_map(|(idx, _)| line.get(idx..)?.strip_prefix(label)?.strip_prefix(' '))
        })
        .map(|rest| rest.trim_start_matches(' '))
        .find(|value| value.starts_with(prefix))
        .unwrap_or(default)
        .to_string()
}

fn generate_title(rustsec_map: &BTreeMap<String, (String, Rustsec)>) -> String {
    rustsec_map.keys().fold(String::new(), |acc, key| {
        if acc.is_empty() {
            acc + key
        } else {
            acc + ", " + key
        }
    })
}

fn generate_body(rustsec_map: &BTreeMap<String, (String, Rustsec)>) -> String {
    rustsec_map.iter().fold(String::new(), |acc, (k, v)| {
        acc + &format!("# ‼️ {} ‼️\n{}\n\n````\n{}\n````\n\n", k, v.1.url, v.0)
    })
}

#[cfg(test)]
mod test {
    use crate::{
        config::Config,
        error::AuditCheckError,
        runtime::{
            Resp, audit_and_report, create_issue, generate_body, generate_title, parse,
            parse_field, receive_code, receive_stderr, receive_stdout,
        },
        utils::handle_join_error,
    };
    use anyhow::{Error, Result, bail};
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::TcpListener,
        sync::mpsc,
        thread::{Builder, JoinHandle},
    };
    use tokio::runtime::Runtime;
    use tracing::Level;

    /// A one-shot HTTP server that answers the first request with `status`
    /// and `body`, and hands back the request line, headers and body it got.
    fn mock_github(
        status: &'static str,
        body: &'static str,
    ) -> Result<(String, JoinHandle<Result<String>>)> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let base = format!("http://{}", listener.local_addr()?);
        let handle = Builder::new().spawn(move || {
            let (stream, _) = listener.accept()?;
            let mut reader = BufReader::new(stream);
            let mut request = String::new();
            let mut content_length = 0;
            loop {
                let mut line = String::new();
                let _n = reader.read_line(&mut line)?;
                if let Some((name, value)) = line.split_once(':')
                    && name.eq_ignore_ascii_case("content-length")
                {
                    content_length = value.trim().parse()?;
                }
                request.push_str(&line);
                if line == "\r\n" {
                    break;
                }
            }
            let mut req_body = vec![0; content_length];
            reader.read_exact(&mut req_body)?;
            request.push_str(&String::from_utf8_lossy(&req_body));
            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            reader.get_mut().write_all(response.as_bytes())?;
            Ok(request)
        })?;
        Ok((base, handle))
    }

    /// The request the mock server got, once it has answered it.
    fn request(server: JoinHandle<Result<String>>) -> Result<String> {
        server.join().map_err(handle_join_error)?
    }

    /// The error in `res`, or an error if it succeeded.
    fn failure<T>(res: Result<T>) -> Result<Error> {
        match res {
            Ok(_) => bail!("expected an error"),
            Err(e) => Ok(e),
        }
    }

    fn config(create_issue: bool) -> Config {
        Config {
            token: "test-token".to_string(),
            deny: "warnings".to_string(),
            level: Level::INFO,
            owner_repo: "owner/repo".to_string(),
            create_issue,
        }
    }

    fn rustsec_lines() -> Vec<String> {
        TEST_RUSTSEC.lines().map(str::to_string).collect()
    }

    fn is_rustsec_error(err: &Error) -> bool {
        matches!(
            err.downcast_ref::<AuditCheckError>(),
            Some(AuditCheckError::RustSec)
        )
    }

    #[test]
    fn create_issue_created() -> Result<()> {
        let (base, server) = mock_github("201 Created", r#"{"id":42}"#)?;
        let rt = Runtime::new()?;
        let resp: Resp = rt.block_on(create_issue(config(true), &base, rustsec_lines(), vec![]))?;
        assert_eq!(resp.id, 42);
        let request = request(server)?;
        assert!(request.starts_with("POST /repos/owner/repo/issues HTTP/1.1\r\n"));
        assert!(request.contains("authorization: Bearer test-token\r\n"));
        assert!(request.contains("x-github-api-version: 2022-11-28\r\n"));
        assert!(request.contains("RUSTSEC-2018-0018, RUSTSEC-2020-0099"));
        Ok(())
    }

    #[test]
    fn create_issue_rejected() -> Result<()> {
        let (base, server) = mock_github("422 Unprocessable Entity", r#"{"message":"no"}"#)?;
        let rt = Runtime::new()?;
        let err = failure(rt.block_on(create_issue(config(true), &base, rustsec_lines(), vec![])))?;
        assert!(matches!(
            err.downcast_ref::<AuditCheckError>(),
            Some(AuditCheckError::CreateIssue)
        ));
        let _request = request(server)?;
        Ok(())
    }

    #[test]
    fn audit_and_report_clean() {
        assert!(audit_and_report(config(true), "echo clean", "http://unused.invalid").is_ok());
    }

    #[test]
    fn audit_and_report_failure_without_issue() -> Result<()> {
        let err = failure(audit_and_report(
            config(false),
            "exit 1",
            "http://unused.invalid",
        ))?;
        assert!(is_rustsec_error(&err));
        Ok(())
    }

    #[test]
    fn audit_and_report_failure_creates_issue() -> Result<()> {
        let (base, server) = mock_github("201 Created", r#"{"id":7}"#)?;
        let command = "printf 'Crate:     aovec\\nID:        RUSTSEC-2020-0099\\n'; exit 1";
        let err = failure(audit_and_report(config(true), command, &base))?;
        assert!(is_rustsec_error(&err));
        let request = request(server)?;
        assert!(request.contains("RUSTSEC-2020-0099"));
        Ok(())
    }

    #[test]
    fn audit_and_report_issue_failure_still_reports_rustsec() -> Result<()> {
        let (base, server) = mock_github("500 Internal Server Error", "{}")?;
        let err = failure(audit_and_report(config(true), "exit 1", &base))?;
        assert!(is_rustsec_error(&err));
        let _request = request(server)?;
        Ok(())
    }

    const TEST_RUSTSEC: &str = r"Crate:     aovec
Version:   1.1.0
Title:     Aovec<T> lacks bound on its Send and Sync traits allowing data races
Date:      2020-12-10
ID:        RUSTSEC-2020-0099
URL:       https://rustsec.org/advisories/RUSTSEC-2020-0099
Solution:  No fixed upgrade is available!
Dependency tree:
aovec 1.1.0
└── audit-check-test 0.1.0

Crate:     owning_ref
Version:   0.3.3
Title:     Multiple soundness issues in `owning_ref`
Date:      2022-01-26
ID:        RUSTSEC-2022-0040
URL:       https://rustsec.org/advisories/RUSTSEC-2022-0040
Solution:  No fixed upgrade is available!
Dependency tree:
owning_ref 0.3.3
└── parking_lot 0.4.8
    └── aovec 1.1.0
        └── audit-check-test 0.1.0

Crate:     anymap
Version:   0.12.1
Warning:   unmaintained
Title:     anymap is unmaintained.
Date:      2021-05-07
ID:        RUSTSEC-2021-0065
URL:       https://rustsec.org/advisories/RUSTSEC-2021-0065
Dependency tree:
anymap 0.12.1
└── audit-check-test 0.1.0

Crate:     smallvec
Version:   0.4.5
Warning:   unsound
Title:     smallvec creates uninitialized value of any type
Date:      2018-09-25
ID:        RUSTSEC-2018-0018
URL:       https://rustsec.org/advisories/RUSTSEC-2018-0018
Dependency tree:
smallvec 0.4.5
└── aovec 1.1.0
    └── audit-check-test 0.1.0
";

    #[test]
    fn parse_works() {
        assert_eq!(4, parse(TEST_RUSTSEC).len());
    }

    #[test]
    fn generate_title_works() {
        let rustsec_map = parse(TEST_RUSTSEC);
        assert_eq!(
            "RUSTSEC-2018-0018, RUSTSEC-2020-0099, RUSTSEC-2021-0065, RUSTSEC-2022-0040",
            generate_title(&rustsec_map)
        );
    }

    #[test]
    fn generate_body_works() {
        let rustsec_map = parse(TEST_RUSTSEC);
        let body = generate_body(&rustsec_map);
        assert!(body.contains("RUSTSEC-2018-0018"));
        assert!(body.contains("RUSTSEC-2020-0099"));
        assert!(body.contains("RUSTSEC-2021-0065"));
        assert!(body.contains("RUSTSEC-2022-0040"));
    }

    #[test]
    fn parse_field_works() {
        let field = |text| parse_field("ID:", "RUSTSEC", text, "none");
        assert_eq!(field("ID:   RUSTSEC-1"), "RUSTSEC-1");
        assert_eq!(
            field("Crate: a\nID: RUSTSEC-1 \nID: RUSTSEC-2"),
            "RUSTSEC-1 "
        );
        assert_eq!(
            field("ID: other ID: RUSTSEC-1 ID: RUSTSEC-2"),
            "RUSTSEC-1 ID: RUSTSEC-2"
        );
        assert_eq!(field("ID:RUSTSEC-1"), "none");
        assert_eq!(field("ID:\nRUSTSEC-1"), "none");
        assert_eq!(field(""), "none");
        assert_eq!(parse_field("Title:", "", "Title:  ", "none"), "");
    }

    const TEST_YANKED: &str = r"Crate:     bitflags
Version:   2.12.0
Warning:   yanked
Dependency tree:
bitflags 2.12.0
└── some-crate 1.0.0
";

    #[test]
    fn parse_yanked_works() {
        let map = parse(TEST_YANKED);
        assert_eq!(1, map.len());
        assert!(map.contains_key("bitflags 2.12.0"));
    }

    #[test]
    fn generate_title_yanked_works() {
        let map = parse(TEST_YANKED);
        assert_eq!("bitflags 2.12.0", generate_title(&map));
    }

    #[test]
    fn receive_stdout_works() -> Result<()> {
        let (tx, rx) = mpsc::channel();
        tx.send("line1".to_string())?;
        tx.send("line2".to_string())?;
        drop(tx);
        let result = receive_stdout(&rx);
        assert_eq!(result, vec!["line1", "line2"]);
        Ok(())
    }

    #[test]
    fn receive_stderr_works() -> Result<()> {
        let (tx, rx) = mpsc::channel();
        tx.send("error1".to_string())?;
        drop(tx);
        let result = receive_stderr(&rx);
        assert_eq!(result, vec!["error1"]);
        Ok(())
    }

    #[test]
    fn receive_code_works() -> Result<()> {
        let (tx, rx) = mpsc::channel();
        tx.send(42i32)?;
        let result = receive_code(&rx);
        assert_eq!(result, 42);
        Ok(())
    }

    #[test]
    fn receive_code_disconnected_returns_minus_one() {
        let (tx, rx) = mpsc::channel::<i32>();
        drop(tx);
        let result = receive_code(&rx);
        assert_eq!(result, -1);
    }
}
