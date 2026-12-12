//! Google AI Pro and Ultra through Antigravity's own sign-in, as its language server signs in: PKCE in the browser,
//! a callback on a localhost port the system picks, then the Cloud Code project the subscription runs in, kept as
//! the credential's `account`.

use std::net::{Ipv4Addr, SocketAddr};
use std::sync::OnceLock;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::net::TcpListener;

use crate::llm::anthropic::oauth::{Started, base64url, sha256};
use crate::llm::credentials::Profile;
use crate::llm::openai::oauth::{encode, next_answer, random, respond};
use crate::llm::{Credential, OAuthError};

mod install;
mod models;
mod proto;
mod wire;

#[cfg(test)]
mod tests;

pub(crate) use models::Inventory;
pub(crate) use wire::PREFIX;
pub use wire::stream;

const CLIENT_ID: &str = "1071006060591-tmhssin2h21lcre235vtolojh4g403ep.apps.googleusercontent.com";
const CLIENT_SECRET: &str = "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";
const SCOPES: &str = "https://www.googleapis.com/auth/cloud-platform https://www.googleapis.com/auth/userinfo.email \
                      https://www.googleapis.com/auth/userinfo.profile https://www.googleapis.com/auth/cclog \
                      https://www.googleapis.com/auth/experimentsandconfigs https://www.googleapis.com/auth/aicode";
const CALLBACK_PATH: &str = "/auth/callback";
const AUTHORIZE_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";
/// The Cloud Code host Antigravity's own language server talks to.
pub(crate) const ENDPOINT: &str = "https://daily-cloudcode-pa.googleapis.com";
/// The project requests name when the account's own could not be found.
const FALLBACK_PROJECT: &str = "rising-fact-p41fc";
/// The shared project Google gives consumer plans (AI Pro and Ultra).
const CONSUMER_PROJECT: &str = "aicode-consumers";
const DEFAULT_EXPIRES_IN: i64 = 3600;
const DEFAULT_TIER: &str = "free-tier";
/// Setting a project up is a long-running operation polled this many times, this far apart.
const ONBOARD_POLLS: usize = 10;
const ONBOARD_WAIT: Duration = Duration::from_secs(5);
/// The largest Cloud Code answer read (the model list is the biggest).
const MAX_BODY: usize = 1024 * 1024;

/// What Go's HTTP client calls itself, as Antigravity's token and profile requests go out.
const GO_AGENT: &str = "Go-http-client/1.1";

/// Where Google answers each step; tests point these at a fake.
struct Endpoints {
    token: String,
    userinfo: String,
    cloudcode: String,
}

impl Endpoints {
    fn google() -> Self {
        Self {
            token: "https://oauth2.googleapis.com/token".into(),
            userinfo: "https://www.googleapis.com/oauth2/v2/userinfo".into(),
            cloudcode: ENDPOINT.into(),
        }
    }
}

/// What finishing a sign-in needs back from its start: the PKCE verifier and the port its callback comes to.
#[derive(Serialize, Deserialize)]
pub struct Pending {
    pub verifier: String,
    pub port: u16,
}

fn redirect_uri(port: u16) -> String {
    format!("http://localhost:{port}{CALLBACK_PATH}")
}

/// A free port the system picks, so no fixed one can be taken or reserved (Hyper-V and WSL reserve whole ranges).
fn callback_port() -> Result<u16, OAuthError> {
    std::net::TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
        .and_then(|listener| listener.local_addr())
        .map(|address| address.port())
        .map_err(|source| OAuthError::CallbackPort { port: 0, source })
}

/// The browser's sign-in address; `verifier` holds the [`Pending`] sign-in as JSON for the finish to read back.
pub fn start() -> Result<Started, OAuthError> {
    let port = callback_port()?;
    let verifier = base64url(&random(32));
    let challenge = base64url(&sha256(verifier.as_bytes()));
    let state = base64url(&random(32));
    let redirect = redirect_uri(port);
    // In Go's `AuthCodeURL` order, sorted by key, as Antigravity's own sign-in URL reads.
    let params = [
        ("access_type", "offline"),
        ("client_id", CLIENT_ID),
        ("code_challenge", &challenge),
        ("code_challenge_method", "S256"),
        ("prompt", "consent"),
        ("redirect_uri", redirect.as_str()),
        ("response_type", "code"),
        ("scope", SCOPES),
        ("state", &state),
    ];
    let query: Vec<String> = params
        .iter()
        .map(|(key, value)| format!("{key}={}", encode(value)))
        .collect();

    Ok(Started {
        url: format!("{AUTHORIZE_URL}?{}", query.join("&")),
        state,
        verifier: serde_json::to_string(&Pending { verifier, port }).expect("a sign-in serializes"),
    })
}

/// Serves the callback on `port` and returns the code once the browser lands with `expected_state`.
pub async fn wait_for_callback(port: u16, expected_state: &str) -> Result<String, OAuthError> {
    let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, port)))
        .await
        .map_err(|source| OAuthError::CallbackPort { port, source })?;

    let (mut socket, params) = next_answer(&listener, CALLBACK_PATH, expected_state).await?;
    match params.get("code") {
        Some(code) => {
            let text = "Drift is connected to your Google account. You can close this tab and go back to the app.";
            respond(&mut socket, 200, text).await;
            Ok(code.clone())
        }
        None => {
            respond(
                &mut socket,
                400,
                "Sign-in failed: the sign-in was declined or carried no code.",
            )
            .await;
            Err(OAuthError::CallbackState)
        }
    }
}

/// The client every Antigravity request goes out on: HTTP/1.1 only, header names in Go's case and gzip asked for, as
/// Antigravity's own does.
fn client() -> reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            let builder = crate::llm::http::builder()
                .http1_only()
                .http1_title_case_headers()
                .gzip(true);
            builder.build().unwrap_or_default()
        })
        .clone()
}

/// Trades the code for tokens, and finds who signed in and the project their subscription runs in.
pub async fn exchange(code: &str, pending: &Pending) -> Result<(Credential, Profile), OAuthError> {
    exchange_at(&client(), &Endpoints::google(), code, pending).await
}

async fn exchange_at(
    client: &reqwest::Client,
    at: &Endpoints,
    code: &str,
    pending: &Pending,
) -> Result<(Credential, Profile), OAuthError> {
    let redirect = redirect_uri(pending.port);
    // Sorted by key, as Go's `url.Values` encodes the form.
    let form = [
        ("client_id", CLIENT_ID),
        ("client_secret", CLIENT_SECRET),
        ("code", code),
        ("code_verifier", pending.verifier.as_str()),
        ("grant_type", "authorization_code"),
        ("redirect_uri", redirect.as_str()),
    ];
    let tokens = token(client, &at.token, &form).await?;
    let refresh = tokens
        .refresh
        .ok_or_else(|| OAuthError::MissingTokenField("refresh_token".into()))?;
    let email = email(client, &at.userinfo, &tokens.access).await;
    let project = project(&Caller::new(client, &at.cloudcode, &tokens.access)).await;

    let credential = Credential::OAuth {
        access: tokens.access,
        refresh,
        expires_at: tokens.expires_at,
        account: project,
    };
    let profile = Profile {
        identity: email.clone(),
        email,
    };

    Ok((credential, profile))
}

/// What the account's plan has left: groups of models sharing a 5-hour and a weekly limit.
pub async fn quota_summary(credential: &Credential) -> Option<Value> {
    ask(&client(), ENDPOINT, "retrieveUserQuotaSummary", credential).await
}

/// The model list, after the calls Antigravity makes before it asks for one; only the list's answer is read.
async fn available_models_at(client: &reqwest::Client, base: &str, credential: &Credential) -> Option<Value> {
    let Credential::OAuth { access, account, .. } = credential else {
        return None;
    };
    let caller = Caller::new(client, base, access);
    let project = account.as_deref().unwrap_or(FALLBACK_PROJECT);
    caller
        .call("loadCodeAssist", &json!({ "metadata": { "ideType": "ANTIGRAVITY" } }))
        .await;
    caller.call("fetchUserInfo", &json!({ "project": project })).await;
    let channel = json!({ "project": project, "metadata": { "updateChannel": "stable" } });
    caller.call("listExperiments", &channel).await;

    ask(client, base, "fetchAvailableModels", credential).await
}

/// Asks a Cloud Code method about the sign-in's project.
async fn ask(client: &reqwest::Client, base: &str, method: &str, credential: &Credential) -> Option<Value> {
    let Credential::OAuth { access, account, .. } = credential else {
        return None;
    };
    let project = account.as_deref().unwrap_or(FALLBACK_PROJECT);
    let body = json!({ "project": project });
    let caller = Caller::new(client, base, access);
    // Antigravity names a consumer account's track when it asks about quota.
    match (method, project) {
        ("retrieveUserQuotaSummary", CONSUMER_PROJECT) => caller.call_tracked(method, &body, "consumer").await,
        _ => caller.call(method, &body).await,
    }
}

/// A new access token; the refresh token and project stay unless Google names new ones, and a sign-in
/// whose project was not found tries again.
pub async fn refresh(refresh_token: &str, project: Option<&str>) -> Result<Credential, OAuthError> {
    refresh_at(&client(), &Endpoints::google(), refresh_token, project).await
}

async fn refresh_at(
    client: &reqwest::Client,
    at: &Endpoints,
    refresh_token: &str,
    project: Option<&str>,
) -> Result<Credential, OAuthError> {
    let form = [
        ("client_id", CLIENT_ID),
        ("client_secret", CLIENT_SECRET),
        ("grant_type", "refresh_token"),
        ("refresh_token", refresh_token),
    ];
    let tokens = token(client, &at.token, &form).await?;
    let account = match project {
        Some(project) => Some(project.to_string()),
        None => self::project(&Caller::new(client, &at.cloudcode, &tokens.access)).await,
    };

    Ok(Credential::OAuth {
        access: tokens.access,
        refresh: tokens.refresh.unwrap_or_else(|| refresh_token.to_string()),
        expires_at: tokens.expires_at,
        account,
    })
}

struct Tokens {
    access: String,
    refresh: Option<String>,
    expires_at: i64,
}

async fn token(client: &reqwest::Client, url: &str, form: &[(&str, &str)]) -> Result<Tokens, OAuthError> {
    let encoded: Vec<String> = form
        .iter()
        .map(|(key, value)| format!("{key}={}", encode(value)))
        .collect();
    let timeouts = crate::llm::http::Timeouts::default();
    let request = client
        .post(url)
        .header("user-agent", GO_AGENT)
        .header("content-type", "application/x-www-form-urlencoded")
        .body(encoded.join("&"));

    let response = crate::llm::http::send(request, &timeouts).await?;
    let status = response.status();
    let text = crate::llm::http::bounded_body(response, &timeouts).await;
    if !status.is_success() {
        return Err(OAuthError::TokenResponse { status, text });
    }

    let json: Value = serde_json::from_str(&text)?;
    let access = json["access_token"]
        .as_str()
        .ok_or_else(|| OAuthError::MissingTokenField("access_token".into()))?;

    Ok(Tokens {
        access: access.to_string(),
        refresh: json["refresh_token"].as_str().map(str::to_string),
        expires_at: crate::id::now_ms() + json["expires_in"].as_i64().unwrap_or(DEFAULT_EXPIRES_IN) * 1000,
    })
}

async fn email(client: &reqwest::Client, url: &str, access: &str) -> Option<String> {
    let response = client
        .get(url)
        .header("user-agent", GO_AGENT)
        .bearer_auth(access)
        .send()
        .await
        .ok()?;
    let user = read_json(response).await?;

    user["email"].as_str().map(str::to_string)
}

/// The account's Cloud Code project: the one it has, else one set up for its default tier.
async fn project(caller: &Caller<'_>) -> Option<String> {
    let body = json!({ "metadata": { "ideType": "ANTIGRAVITY" } });
    let loaded = caller.call("loadCodeAssist", &body).await?;
    if let Some(project) = project_id(&loaded["cloudaicompanionProject"]) {
        return Some(project);
    }

    onboard(caller, &default_tier(&loaded)).await
}

/// The default tier the account may use, else its first, else the one it is on, else the free tier.
fn default_tier(loaded: &Value) -> String {
    let tiers = loaded["allowedTiers"].as_array().map(Vec::as_slice).unwrap_or_default();
    let id = |tier: &Value| tier["id"].as_str().filter(|id| !id.is_empty()).map(str::to_string);

    tiers
        .iter()
        .filter(|tier| tier["isDefault"] == true)
        .find_map(id)
        .or_else(|| tiers.first().and_then(id))
        .or_else(|| id(&loaded["currentTier"]))
        .unwrap_or_else(|| DEFAULT_TIER.into())
}

async fn onboard(caller: &Caller<'_>, tier: &str) -> Option<String> {
    let body = json!({
        "tier_id": tier,
        "metadata": { "ide_type": "ANTIGRAVITY", "ide_version": install::current().await.release, "ide_name": "antigravity" },
    });

    for poll in 0..ONBOARD_POLLS {
        let answer = caller.call("onboardUser", &body).await?;
        if answer["done"] == true {
            return project_id(&answer["response"]["cloudaicompanionProject"]);
        }
        if poll + 1 < ONBOARD_POLLS {
            tokio::time::sleep(ONBOARD_WAIT).await;
        }
    }

    None
}

/// A project named as a string or as `{ id }`.
fn project_id(value: &Value) -> Option<String> {
    let id = value.as_str().or_else(|| value["id"].as_str())?.trim();

    (!id.is_empty()).then(|| id.to_string())
}

/// A signed-in caller of Cloud Code at `base`.
struct Caller<'a> {
    client: &'a reqwest::Client,
    base: &'a str,
    access: &'a str,
}

impl<'a> Caller<'a> {
    fn new(client: &'a reqwest::Client, base: &'a str, access: &'a str) -> Self {
        Self { client, base, access }
    }

    /// Posts to a Cloud Code method as Antigravity's language server does.
    async fn call(&self, method: &str, body: &Value) -> Option<Value> {
        read_json(self.post(method, body).await.send().await.ok()?).await
    }

    /// `call`, naming the account's track as Antigravity does for quota.
    async fn call_tracked(&self, method: &str, body: &Value, track: &str) -> Option<Value> {
        let request = self.post(method, body).await.header("x-aicode-account-track", track);
        read_json(request.send().await.ok()?).await
    }

    async fn post(&self, method: &str, body: &Value) -> reqwest::RequestBuilder {
        self.client
            .post(format!("{}/v1internal:{method}", self.base))
            .header("user-agent", user_agent().await)
            .bearer_auth(self.access)
            .timeout(Duration::from_secs(30))
            .json(body)
    }
}

async fn read_json(mut response: reqwest::Response) -> Option<Value> {
    if !response.status().is_success() {
        return None;
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if body.len() + chunk.len() > MAX_BODY {
            return None;
        }
        body.extend_from_slice(&chunk);
    }

    serde_json::from_slice(&body).ok()
}

/// What Antigravity's language server calls itself, with this machine's OS and architecture in Go's names.
/// Antigravity's own user agent, naming the newest release and build `install` knows.
pub(super) async fn user_agent() -> String {
    user_agent_for(install::current().await)
}

fn user_agent_for(version: &install::Version) -> String {
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        os => os,
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        arch => arch,
    };

    let install::Version { release, build } = version;
    format!("antigravity/hub/{release} (aidev_client; os_type={os}; arch={arch}; cl={build})")
}
