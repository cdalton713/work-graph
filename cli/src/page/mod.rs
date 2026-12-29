//! Hosted page commands. The caller supplies installation settings and the collaboration stores.
mod auth;
pub(crate) use auth::{page_source, read_page_source};
mod collaboration;
pub mod link;
pub use auth::page_credential;

use crate::{ConfigProvider, CredentialProvider};
use clap::{Parser, Subcommand};
pub use collaboration::{Collaboration, LocalEffort, LockedEffort, ProjectAccess};
use http::HeaderValue;
use reqwest::blocking::Client;
use serde_json::Value;
use std::{path::PathBuf, time::Duration};
use url::Url;

#[derive(Default, Debug)]
pub struct Output {
    pub stdout: String,
    pub stderr: String,
    pub status: u8,
}
impl Output {
    pub fn success(stdout: String) -> Self {
        Self {
            stdout,
            ..Self::default()
        }
    }
}
pub type Result<T> = std::result::Result<T, String>;

#[derive(Clone)]
pub struct Settings {
    pub page: Option<String>,
    pub human: String,
    pub token_directory: PathBuf,
    pub workspaces: Vec<(String, String, Option<String>)>,
}

impl Settings {
    /// Each page URL that the config names, without the slash at the end.
    fn pages(&self) -> impl Iterator<Item = &str> {
        self.workspaces
            .iter()
            .filter_map(|w| w.2.as_deref())
            .chain(self.page.as_deref())
            .map(|page| page.trim_end_matches('/'))
    }
}

#[derive(Parser)]
#[command(name = "wg", infer_long_args = true)]
struct Arguments {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    Login {
        page_url: Option<String>,
        #[arg(long)]
        workspace: Option<String>,
        #[arg(long)]
        token_stdin: bool,
    },
    Logout {
        page_url: Option<String>,
    },
    Join {
        page_url: Option<String>,
        #[arg(long)]
        project: Option<String>,
        #[arg(long, default_value = ".")]
        repo: PathBuf,
    },
    Leave {
        dir: PathBuf,
    },
    Share {
        dir: PathBuf,
    },
    Pull {
        dir: PathBuf,
        #[arg(long)]
        force: bool,
        #[arg(long)]
        accept_settings: bool,
    },
}

fn http_builder() -> Result<reqwest::ClientBuilder> {
    let mut builder = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none());
    if let Some(path) = std::env::var_os("SSL_CERT_FILE").filter(|p| !p.is_empty()) {
        let pem = std::fs::read(path).map_err(|_| "cannot read SSL_CERT_FILE")?;
        let roots =
            reqwest::Certificate::from_pem_bundle(&pem).map_err(|_| "invalid SSL_CERT_FILE")?;
        if roots.is_empty() {
            return Err("no certificates in SSL_CERT_FILE".into());
        }
        builder = builder.tls_built_in_root_certs(false);
        for root in roots {
            builder = builder.add_root_certificate(root);
        }
    }
    Ok(builder)
}

struct Page {
    url: Url,
    token: Option<HeaderValue>,
    http: Client,
}
impl Page {
    fn new(settings: &Settings, explicit: Option<&str>) -> Result<Self> {
        let raw = explicit
            .or(settings.page.as_deref())
            .ok_or("give the page URL")?
            .trim_end_matches('/');
        let url = auth::validated_url(raw, settings)?;
        let http = reqwest::blocking::ClientBuilder::from(http_builder()?)
            .timeout(Duration::from_secs(10))
            .build()
            .map_err(|_| "cannot initialize page transport")?;
        Ok(Self {
            url,
            http,
            token: None,
        })
    }
    fn request(&self, method: reqwest::Method, path: &str) -> reqwest::blocking::RequestBuilder {
        let mut req = self.http.request(
            method,
            format!("{}{path}", self.url.as_str().trim_end_matches('/')),
        );
        if let Some(token) = &self.token {
            req = req.header("Authorization", token);
        }
        req
    }
}

pub(crate) enum PageError {
    Unavailable(String),
    Failed(String),
}

impl From<String> for PageError {
    fn from(message: String) -> Self {
        Self::Failed(message)
    }
}

impl From<&str> for PageError {
    fn from(message: &str) -> Self {
        Self::Failed(message.into())
    }
}

impl From<PageError> for String {
    fn from(error: PageError) -> Self {
        match error {
            PageError::Unavailable(message) | PageError::Failed(message) => message,
        }
    }
}

type PageResult<T> = std::result::Result<T, PageError>;

fn response(req: reqwest::blocking::RequestBuilder) -> PageResult<(u16, Vec<u8>)> {
    let res = req
        .send()
        .map_err(|_| PageError::Unavailable("the page did not answer".into()))?;
    let status = res.status().as_u16();
    let bytes = res.bytes().map_err(|_| "cannot read the page response")?;
    Ok((status, bytes.to_vec()))
}
fn retry_delay(headers: &http::HeaderMap) -> Duration {
    let delay = headers
        .get("Retry-After")
        .and_then(|s| s.to_str().ok())
        .and_then(|s| {
            s.parse::<i64>().ok().map(|n| n.max(0) as u64).or_else(|| {
                httpdate::parse_http_date(s).ok().map(|date| {
                    date.duration_since(std::time::SystemTime::now())
                        .unwrap_or_default()
                        .as_secs()
                })
            })
        })
        .unwrap_or(1);
    Duration::from_secs(delay.min(5))
}
fn token_response(page: &Page, path: &str) -> Result<(u16, Vec<u8>)> {
    for attempt in 0..4 {
        let r = page
            .request(reqwest::Method::GET, path)
            .send()
            .map_err(|_| "the page did not answer")?;
        if attempt < 3 && r.status().as_u16() == 503 {
            let pause = retry_delay(r.headers());
            drop(r);
            std::thread::sleep(pause);
            continue;
        }
        return Ok((
            r.status().as_u16(),
            r.bytes().map_err(|_| "cannot read page response")?.to_vec(),
        ));
    }
    unreachable!()
}
fn token_json(page: &Page, path: &str) -> Result<Value> {
    let (status, bytes) = token_response(page, path)?;
    check(status)?;
    serde_json::from_slice(&bytes).map_err(|_| "invalid token check response".into())
}
fn check(status: u16) -> PageResult<()> {
    match status {
        200..=299 => Ok(()),
        401 | 403 => Err(format!("the page refused the token (HTTP {status})").into()),
        412 => Err("plan version conflict (HTTP 412)".into()),
        429 | 500..=599 => Err(PageError::Unavailable(format!(
            "the page answered HTTP {status}"
        ))),
        _ => Err(format!("the page answered HTTP {status}").into()),
    }
}
fn json_response(req: reqwest::blocking::RequestBuilder) -> Result<Value> {
    let (status, bytes) = response(req)?;
    check(status)?;
    serde_json::from_slice(&bytes).map_err(|_| "the page returned invalid JSON".into())
}

/// Is this URL an invitation? Its path holds a token, so no message shows it.
fn is_join_link(url: &str) -> bool {
    let path = url.split(['?', '#']).next().unwrap_or("");
    percent_encoding::percent_decode_str(path)
        .decode_utf8_lossy()
        .to_lowercase()
        .contains("/join/")
}

/// Parse the same arguments as the executable. An empty workspace selects the configured default.
/// Credential service "page" refers only to the resolved workspace page.
pub fn run<C, K>(
    args: &[String],
    config: &C,
    credentials: &K,
    stores: &dyn Collaboration,
) -> Result<Output>
where
    C: ConfigProvider<Settings = Settings, Error = String>,
    K: CredentialProvider<Error = String>,
{
    let verb = args.first().map_or("", String::as_str);
    if matches!(verb, "join" | "leave" | "logout")
        && args.iter().skip(1).any(|arg| {
            is_join_link(if arg.starts_with("--") {
                arg.split_once('=').map_or(arg.as_str(), |(_, v)| v)
            } else {
                arg
            })
        })
    {
        return Err(if verb == "logout" {
            "This is a collab link. Give wg logout the page URL."
        } else {
            "Open the collab link in a browser. Give wg join the page URL."
        }
        .into());
    }
    let cmd = match Arguments::try_parse_from(
        std::iter::once("wg").chain(args.iter().map(String::as_str)),
    ) {
        Ok(parsed) => parsed.command,
        Err(e) if e.kind() == clap::error::ErrorKind::DisplayHelp => {
            return Ok(Output::success(e.to_string()));
        }
        Err(e) => return Err(e.to_string()),
    };
    let workspace = match &cmd {
        Command::Login { workspace, .. } => workspace.as_deref().unwrap_or(""),
        _ => "",
    };
    let settings = config.resolve(workspace)?;
    match cmd {
        Command::Login {
            page_url,
            token_stdin,
            ..
        } => auth::login(&settings, page_url.as_deref(), token_stdin).map(Output::success),
        Command::Logout { page_url } => {
            auth::logout(&settings, page_url.as_deref()).map(Output::success)
        }
        command => collaboration::run(command, config, credentials, stores),
    }
}

pub fn preview(args: &[String]) -> Result<Output> {
    let config = crate::linear::Installation::load()?;
    let settings = crate::providers::PageSettings(&config);
    run(args, &settings, &config, &config)
}

pub(crate) use collaboration::project_claims;
pub(crate) use collaboration::publish_load;
pub(crate) use collaboration::save_run_keymap;
pub(crate) use collaboration::{ClaimSession, update_claim};

pub(crate) use collaboration::{acquire_claim, refresh_admitted, refresh_workflow, shell_quote};

/// Read-only probes use the same URL policy, credential scope and TLS roots as login.
pub(crate) struct DiagnosticPage(Page);
pub(crate) const DEFAULT_PAGE: &str = "http://127.0.0.1:4747";

impl DiagnosticPage {
    pub(crate) fn new(
        install: &crate::linear::Installation,
        scope: &str,
        url: &str,
        shared: bool,
    ) -> Result<Self> {
        let mut settings = crate::providers::PageSettings(install).resolve(scope)?;
        settings.page.get_or_insert_with(|| DEFAULT_PAGE.into());
        let mut page = Page::new(&settings, Some(url))?;
        page.token =
            page_credential(&settings, url, scope, shared, install)?.map(|c| c.into_header());
        Ok(Self(page))
    }

    pub(crate) fn top_level(install: &crate::linear::Installation, url: &str) -> Result<Self> {
        let mut settings = crate::providers::PageSettings(install).resolve("")?;
        let configured = install.config.settings()["page_url"]
            .as_str()
            .unwrap_or(DEFAULT_PAGE)
            .trim_end_matches('/');
        settings.page = Some(configured.into());
        let mut page = Page::new(&settings, Some(url))?;
        let source = if configured == url {
            crate::providers::page_key(
                std::path::Path::new(&std::env::var_os("HOME").ok_or("missing home directory")?),
                &serde_json::json!({"id":"default"}),
            )?
        } else {
            crate::PageCredential::Missing
        };
        let token = match source {
            crate::PageCredential::Missing => {
                read_page_source(&auth::token_path(&settings, url)?)?.into_token()
            }
            source => source.into_token(),
        };
        page.token = token.map(|c| c.into_header());
        Ok(Self(page))
    }
    pub(crate) fn safe_field(&self, field: &Value) -> String {
        let mut value = field
            .as_str()
            .unwrap_or("None")
            .lines()
            .collect::<Vec<_>>()
            .join(" ");
        if let Some(secret) = self
            .0
            .token
            .as_ref()
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.strip_prefix("Bearer "))
            .filter(|s| !s.is_empty())
        {
            value = value.replace(secret, "[redacted]");
        }
        value
            .chars()
            .filter(|c| !c.is_control())
            .take(120)
            .collect()
    }
    pub(crate) fn read(&self, path: &str, scope: Option<&str>) -> Result<Value> {
        let mut request = self.0.request(reqwest::Method::GET, path);
        if let Some(scope) = scope {
            request = request.header("x-workspace", scope);
        }
        json_response(request)
    }

    pub(crate) fn verified_account(&mut self) -> Result<Option<Value>> {
        if self.0.token.is_none() {
            return Ok(None);
        }
        auth::verify_token(&mut self.0).map(Some)
    }
    pub(crate) fn authenticated(&self) -> bool {
        self.0.token.is_some()
    }
}
