use drift_engine::llm::credentials::Account;
use serde::Serialize;
use serde_json::Value;
use std::sync::OnceLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const DAY_MINUTES: u64 = 24 * 60;
const WEEK_MINUTES: u64 = 7 * DAY_MINUTES;

#[derive(Serialize, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum WindowKind {
    Session,
    Weekly,
    Monthly,
    Period,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct UsageWindow {
    kind: WindowKind,
    label: Option<String>,
    used_percent: f64,
    resets_at: Option<i64>,
}

#[derive(Serialize, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum UsageStatus {
    Ok,
    Expired,
    Unsubscribed,
}

#[derive(Serialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProviderUsage {
    status: UsageStatus,
    plan: Option<String>,
    windows: Vec<UsageWindow>,
}

/// One account's plan usage; `usage` is `None` when its request failed, so the UI keeps what it last showed.
#[derive(Serialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AccountUsage {
    key: String,
    label: Option<String>,
    usage: Option<ProviderUsage>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Source {
    Anthropic,
    Codex,
    Zai(&'static str),
    OpenCodeGo,
    Grok,
    Kimi(&'static str),
    MiniMax(&'static str),
    Copilot,
    Antigravity,
}

#[derive(Debug, PartialEq)]
enum Credential {
    OAuth {
        access: String,
        expires: i64,
        account_id: Option<String>,
        enterprise: bool,
    },
    Api {
        key: String,
    },
}

#[derive(Debug, PartialEq)]
struct Request {
    url: &'static str,
    headers: Vec<(&'static str, String)>,
}

/// How one account's usage is found.
#[derive(Debug, PartialEq)]
enum Lookup {
    Fetch(Request),
    /// Antigravity's model list, asked as Antigravity asks it.
    Antigravity(drift_engine::llm::Credential),
    /// Its sign-in could not be renewed.
    Expired,
}

fn source(provider: &str) -> Option<Source> {
    Some(match provider {
        "anthropic" => Source::Anthropic,
        "openai" => Source::Codex,
        "zai-coding-plan" => Source::Zai("https://api.z.ai/api/monitor/usage/quota/limit"),
        "zhipuai-coding-plan" => Source::Zai("https://open.bigmodel.cn/api/monitor/usage/quota/limit"),
        "opencode-go" => Source::OpenCodeGo,
        "xai" => Source::Grok,
        "kimi-code-plan-global" => Source::Kimi("https://api.kimi.ai/coding/v1/usages"),
        "kimi-for-coding" | "kimi-code-plan-cn" => Source::Kimi("https://api.kimi.com/coding/v1/usages"),
        "minimax-coding-plan" => Source::MiniMax("https://api.minimax.io/v1/token_plan/remains"),
        "minimax-cn-coding-plan" => Source::MiniMax("https://api.minimaxi.com/v1/token_plan/remains"),
        "github-copilot" => Source::Copilot,
        "google" => Source::Antigravity,
        _ => return None,
    })
}

/// The engine's credential as the usage requests need it; a cloud route's own credentials have no plan.
fn from_engine(credential: drift_engine::llm::Credential) -> Option<Credential> {
    match credential {
        drift_engine::llm::Credential::OAuth {
            access,
            expires_at,
            account,
            ..
        } => Some(Credential::OAuth {
            access,
            expires: expires_at,
            account_id: account,
            enterprise: false,
        }),
        drift_engine::llm::Credential::ApiKey { key } => Some(Credential::Api { key }),
        drift_engine::llm::Credential::Ambient { .. } => None,
    }
}

/// An account with no credential left is expired; `None` when its sign-in has no plan to report.
fn lookup(source: Source, credential: Option<drift_engine::llm::Credential>) -> Option<Lookup> {
    let Some(credential) = credential else {
        return Some(Lookup::Expired);
    };
    if source == Source::Antigravity {
        let signed_in = matches!(credential, drift_engine::llm::Credential::OAuth { .. });
        return signed_in.then_some(Lookup::Antigravity(credential));
    }

    let credential = from_engine(credential)?;
    request(source, &credential).map(Lookup::Fetch)
}

/// Subscription windows exist only for subscription sign-ins; plain API keys have none to report.
fn request(source: Source, credential: &Credential) -> Option<Request> {
    let json = ("Accept", "application/json".to_owned());

    match (source, credential) {
        (Source::Anthropic, Credential::OAuth { access, .. }) => Some(Request {
            url: "https://api.anthropic.com/api/oauth/usage",
            headers: vec![json, bearer(access), ("anthropic-beta", "oauth-2025-04-20".into())],
        }),
        (Source::Codex, Credential::OAuth { access, account_id, .. }) => {
            let mut headers = vec![json, bearer(access)];
            headers.extend(account_id.clone().map(|id| ("ChatGPT-Account-Id", id)));
            Some(Request {
                url: "https://chatgpt.com/backend-api/wham/usage",
                headers,
            })
        }
        (Source::Grok, Credential::OAuth { access, .. }) => Some(Request {
            url: "https://cli-chat-proxy.grok.com/v1/billing?format=credits",
            headers: vec![json, bearer(access), ("x-xai-token-auth", "xai-grok-cli".into())],
        }),
        (
            Source::Copilot,
            Credential::OAuth {
                access,
                enterprise: false,
                ..
            },
        ) => Some(Request {
            url: "https://api.github.com/copilot_internal/user",
            headers: vec![
                json,
                ("Authorization", format!("token {access}")),
                ("X-Github-Api-Version", "2025-04-01".into()),
            ],
        }),
        (Source::Zai(url) | Source::Kimi(url) | Source::MiniMax(url), Credential::Api { key }) => Some(Request {
            url,
            headers: vec![json, bearer(key)],
        }),
        (Source::OpenCodeGo, Credential::Api { key }) => Some(Request {
            url: "https://opencode.ai/zen/go/v1/usage",
            headers: vec![json, bearer(key)],
        }),
        _ => None,
    }
}

fn bearer(token: &str) -> (&'static str, String) {
    ("Authorization", format!("Bearer {token}"))
}

fn parse(source: Source, body: &Value, now: i64) -> ProviderUsage {
    let (plan, windows) = match source {
        Source::Anthropic => (None, anthropic(body)),
        Source::Codex => (text(body, "plan_type"), codex(body)),
        Source::Zai(_) => (text(&body["data"], "level"), zai(&body["data"])),
        Source::OpenCodeGo => (None, opencode_go(&body["usage"], now)),
        Source::Grok => (text(&body["config"], "subscriptionTier"), grok(&body["config"])),
        Source::Kimi(_) => (None, kimi(body)),
        Source::MiniMax(_) => return minimax(body, now),
        Source::Copilot => (text(body, "copilot_plan"), copilot(body)),
        Source::Antigravity => (None, antigravity(body)),
    };

    ProviderUsage {
        status: UsageStatus::Ok,
        plan,
        windows,
    }
}

fn text(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

fn window(kind: WindowKind, label: Option<String>, used: f64, resets_at: Option<i64>) -> UsageWindow {
    UsageWindow {
        kind,
        label,
        used_percent: used.clamp(0.0, 100.0),
        resets_at,
    }
}

fn kind_for_minutes(minutes: u64) -> WindowKind {
    match minutes {
        0..=DAY_MINUTES => WindowKind::Session,
        minutes if minutes <= WEEK_MINUTES + DAY_MINUTES => WindowKind::Weekly,
        _ => WindowKind::Monthly,
    }
}

/// Epoch milliseconds from ISO 8601, a bare date, epoch seconds, or epoch milliseconds.
fn timestamp(value: &Value) -> Option<i64> {
    if let Some(number) = value.as_f64() {
        return Some(if number > 1e12 {
            number as i64
        } else {
            (number * 1000.0) as i64
        });
    }

    let text = value.as_str()?;
    let full = if text.len() == 10 {
        format!("{text}T00:00:00Z")
    } else {
        text.to_owned()
    };

    let parsed = OffsetDateTime::parse(&full, &Rfc3339).ok()?;
    Some((parsed.unix_timestamp_nanos() / 1_000_000) as i64)
}

fn anthropic(body: &Value) -> Vec<UsageWindow> {
    let limits: Vec<UsageWindow> = body["limits"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(anthropic_limit)
        .collect();
    if !limits.is_empty() {
        return limits;
    }

    [("five_hour", WindowKind::Session), ("seven_day", WindowKind::Weekly)]
        .into_iter()
        .filter_map(|(key, kind)| {
            let entry = body.get(key)?;
            Some(window(
                kind,
                None,
                entry["utilization"].as_f64()?,
                timestamp(&entry["resets_at"]),
            ))
        })
        .collect()
}

/// Model-scoped weekly caps only matter once they are in use, so idle ones are left out.
fn anthropic_limit(limit: &Value) -> Option<UsageWindow> {
    let percent = limit["percent"].as_f64()?;
    let resets_at = timestamp(&limit["resets_at"]);

    match limit["kind"].as_str()? {
        "session" => Some(window(WindowKind::Session, None, percent, resets_at)),
        "weekly_all" => Some(window(WindowKind::Weekly, None, percent, resets_at)),
        "weekly_scoped" if percent > 0.0 => Some(window(
            WindowKind::Weekly,
            text(&limit["scope"]["model"], "display_name"),
            percent,
            resets_at,
        )),
        _ => None,
    }
}

fn codex(body: &Value) -> Vec<UsageWindow> {
    ["primary_window", "secondary_window"]
        .into_iter()
        .filter_map(|key| {
            let entry = body["rate_limit"].get(key).filter(|entry| entry.is_object())?;
            let minutes = entry["limit_window_seconds"].as_u64().unwrap_or(0) / 60;
            Some(window(
                kind_for_minutes(minutes),
                None,
                entry["used_percent"].as_f64()?,
                timestamp(&entry["reset_at"]),
            ))
        })
        .collect()
}

/// z.ai `unit` codes: 1 day, 3 hour, 5 minute, 6 week. TIME_LIMIT is the MCP tool quota, not coding usage.
fn zai(data: &Value) -> Vec<UsageWindow> {
    data["limits"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|limit| matches!(limit["type"].as_str(), Some("TOKENS_LIMIT" | "CREDIT_LIMIT")))
        .filter_map(|limit| {
            let unit = match limit["unit"].as_u64()? {
                1 => DAY_MINUTES,
                3 => 60,
                5 => 1,
                6 => WEEK_MINUTES,
                _ => return None,
            };
            let minutes = unit * limit["number"].as_u64().unwrap_or(1);
            Some(window(
                kind_for_minutes(minutes),
                None,
                limit["percentage"].as_f64()?,
                timestamp(&limit["nextResetTime"]),
            ))
        })
        .collect()
}

fn opencode_go(usage: &Value, now: i64) -> Vec<UsageWindow> {
    [
        ("rolling", WindowKind::Session),
        ("weekly", WindowKind::Weekly),
        ("monthly", WindowKind::Monthly),
    ]
    .into_iter()
    .filter_map(|(key, kind)| {
        let entry = usage.get(key)?;
        let used = first(
            entry,
            &["usagePercent", "usedPercent", "percent", "used_percent", "utilization"],
        )?
        .as_f64()?;
        let relative = first(entry, &["resetInSec", "resetInSeconds", "reset_in_sec", "resetSec"])
            .and_then(Value::as_f64)
            .map(|seconds| now + (seconds * 1000.0) as i64);
        let absolute = first(entry, &["resetAt", "resetsAt", "reset_at", "resets_at"]).and_then(timestamp);
        Some(window(kind, None, used, relative.or(absolute)))
    })
    .collect()
}

fn first<'a>(value: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    keys.iter()
        .find_map(|key| value.get(*key).filter(|found| !found.is_null()))
}

fn grok(config: &Value) -> Vec<UsageWindow> {
    let direct = config["creditUsagePercent"].as_f64();
    let derived = config["onDemandCap"]["val"]
        .as_f64()
        .filter(|cap| *cap > 0.0)
        .and_then(|cap| Some(config["onDemandUsed"]["val"].as_f64()? / cap * 100.0));
    let Some(used) = direct.or(derived) else {
        return Vec::new();
    };

    let resets_at = timestamp(&config["currentPeriod"]["end"]).or_else(|| timestamp(&config["billingPeriodEnd"]));
    let kind = match config["currentPeriod"]["type"].as_str().unwrap_or_default() {
        period if period.contains("WEEKLY") => WindowKind::Weekly,
        period if period.contains("MONTHLY") => WindowKind::Monthly,
        _ => WindowKind::Period,
    };

    vec![window(kind, None, used, resets_at)]
}

/// Kimi's ratio pools can read zero while its counters move, so counters win when present.
fn kimi(body: &Value) -> Vec<UsageWindow> {
    let pool = |key: &str, kind| {
        let entry = body["usages"].get(key)?;
        Some(window(
            kind,
            None,
            entry["used_ratio"].as_f64()? * 100.0,
            timestamp(&entry["reset_time"]),
        ))
    };
    let session =
        counted(&body["limits"][0]["detail"], WindowKind::Session).or_else(|| pool("limit_5h", WindowKind::Session));
    let weekly = counted(&body["usage"], WindowKind::Weekly).or_else(|| pool("limit_7d", WindowKind::Weekly));
    let monthly = pool("limit_month_total", WindowKind::Monthly);

    [session, weekly, monthly].into_iter().flatten().collect()
}

fn counted(detail: &Value, kind: WindowKind) -> Option<UsageWindow> {
    let count = |key: &str| number(&detail[key]);
    let limit = count("limit").filter(|limit| *limit > 0.0)?;
    let used = count("used").or_else(|| Some(limit - count("remaining")?))?;
    let resets_at = first(detail, &["resetTime", "resetAt", "reset_time", "reset_at"]).and_then(timestamp);

    Some(window(kind, None, used / limit * 100.0, resets_at))
}

/// A number, or one sent as a string.
fn number(value: &Value) -> Option<f64> {
    value.as_f64().or_else(|| value.as_str()?.trim().parse().ok())
}

/// Epoch seconds or milliseconds; anything smaller is no time.
fn epoch(value: &Value) -> Option<i64> {
    match number(value)? {
        ms if ms > 1e12 => Some(ms as i64),
        seconds if seconds > 1e9 => Some((seconds * 1000.0) as i64),
        _ => None,
    }
}

/// The field names of one MiniMax window: the interval (five hours) or the week.
struct MiniMaxWindow {
    counts: &'static str,
    start: &'static str,
    end: &'static str,
    remains: &'static str,
    kind: Option<WindowKind>,
}

const MINIMAX_INTERVAL: MiniMaxWindow = MiniMaxWindow {
    counts: "current_interval",
    start: "start_time",
    end: "end_time",
    remains: "remains_time",
    kind: None,
};

const MINIMAX_WEEK: MiniMaxWindow = MiniMaxWindow {
    counts: "current_weekly",
    start: "weekly_start_time",
    end: "weekly_end_time",
    remains: "weekly_remains_time",
    kind: Some(WindowKind::Weekly),
};

/// MiniMax's Token Plan reports each model lane's windows by what is left; only the text lane (`general`, or a
/// MiniMax-M model on older plans) limits a coding agent. Status 1004 is a refused key.
fn minimax(body: &Value, now: i64) -> ProviderUsage {
    let data = if body["data"].is_object() { &body["data"] } else { body };
    let status = [&body["base_resp"], &data["base_resp"]]
        .into_iter()
        .find_map(|response| response["status_code"].as_i64());
    if status == Some(1004) {
        return signed_out(UsageStatus::Expired);
    }

    let plan = [
        "current_subscribe_title",
        "plan_name",
        "combo_title",
        "current_plan_title",
    ]
    .into_iter()
    .find_map(|key| text(data, key))
    .or_else(|| text(&data["current_combo_card"], "title"));
    let windows = data["model_remains"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|lane| lane["model_name"].as_str().is_some_and(minimax_text_lane))
        .flat_map(|lane| [&MINIMAX_INTERVAL, &MINIMAX_WEEK].map(|fields| minimax_window(lane, fields, now)))
        .flatten()
        .collect();

    ProviderUsage {
        status: UsageStatus::Ok,
        plan,
        windows,
    }
}

fn minimax_text_lane(name: &str) -> bool {
    let name = name.to_lowercase();
    name == "general" || name.contains("minimax-m") || name.starts_with("m2.")
}

/// A lane the plan leaves out, or a week it leaves unlimited, reads all left with status 3 and is no limit.
fn minimax_window(lane: &Value, fields: &MiniMaxWindow, now: i64) -> Option<UsageWindow> {
    let field = |suffix: &str| number(&lane[format!("{}_{suffix}", fields.counts)]);
    let left = field("remaining_percent");
    if field("status") == Some(3.0) && left.is_some_and(|left| left >= 100.0) {
        return None;
    }

    let total = field("total_count").filter(|total| *total > 0.0);
    let used = match (left, total) {
        (Some(left), _) => 100.0 - left,
        (None, Some(total)) => (total - field("usage_count")?) / total * 100.0,
        (None, None) => return None,
    };
    let (start, end) = (epoch(&lane[fields.start]), epoch(&lane[fields.end]));
    let kind = fields.kind.unwrap_or_else(|| match (start, end) {
        (Some(start), Some(end)) if end > start => kind_for_minutes(((end - start) / 60_000) as u64),
        _ => WindowKind::Session,
    });
    // `remains_time` is milliseconds when large, else seconds, as CodexBar reads it.
    let remains = number(&lane[fields.remains])
        .filter(|remains| *remains > 0.0)
        .map(|remains| if remains > 1e6 { remains } else { remains * 1000.0 });
    let resets_at = end.filter(|end| *end > now).or_else(|| Some(now + remains? as i64));

    Some(window(kind, None, used, resets_at))
}

fn copilot(body: &Value) -> Vec<UsageWindow> {
    let resets_at = timestamp(&body["quota_reset_date"]);
    [("premium_interactions", "premium"), ("chat", "chat")]
        .into_iter()
        .filter_map(|(key, label)| {
            let quota = body["quota_snapshots"]
                .get(key)
                .filter(|quota| quota["unlimited"] != Value::Bool(true))?;
            let entitlement = quota["entitlement"].as_f64().filter(|value| *value > 0.0);
            let remaining = quota["percent_remaining"]
                .as_f64()
                .or_else(|| Some(quota["remaining"].as_f64()? / entitlement? * 100.0))?;
            Some(window(
                WindowKind::Monthly,
                Some(label.into()),
                100.0 - remaining,
                resets_at,
            ))
        })
        .collect()
}

/// Antigravity's quota summary: the Gemini group's 5-hour and weekly limits. Claude and GPT through Antigravity
/// have their own group, which Drift does not use.
fn antigravity(body: &Value) -> Vec<UsageWindow> {
    let groups = body["groups"].as_array().into_iter().flatten();
    let buckets = groups.flat_map(|group| group["buckets"].as_array().into_iter().flatten());

    let mut windows: Vec<UsageWindow> = buckets
        .filter(|bucket| {
            text(bucket, "bucketId").is_some_and(|id| id.starts_with("gemini-")) && bucket["disabled"] != true
        })
        .filter_map(|bucket| {
            let kind = match bucket["window"].as_str()? {
                "5h" => WindowKind::Session,
                "weekly" => WindowKind::Weekly,
                _ => return None,
            };
            // A spent limit leaves out its zero remainingFraction.
            let used = (1.0 - bucket["remainingFraction"].as_f64().unwrap_or(0.0)) * 100.0;
            Some(window(kind, None, used, timestamp(&bucket["resetTime"])))
        })
        .collect();
    windows.sort_by_key(|window| window.kind != WindowKind::Session);

    windows
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as i64)
}

fn client() -> Result<&'static reqwest::Client, reqwest::Error> {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    if let Some(client) = CLIENT.get() {
        return Ok(client);
    }

    // Cache successful builds only so a failed initialization can be retried.
    let built = reqwest::Client::builder().timeout(REQUEST_TIMEOUT).build()?;
    Ok(CLIENT.get_or_init(|| built))
}

fn signed_out(status: UsageStatus) -> ProviderUsage {
    ProviderUsage {
        status,
        plan: None,
        windows: Vec::new(),
    }
}

fn failure_status(code: u16, body: &str) -> Option<UsageStatus> {
    match code {
        401 => Some(UsageStatus::Expired),
        403 if body.to_lowercase().contains("subscription") => Some(UsageStatus::Unsubscribed),
        403 => Some(UsageStatus::Expired),
        _ => None,
    }
}

/// Plan usage for the provider behind the current model, one entry per account in the user's order, with the
/// sign-ins the engine holds (renewed first when expired). Credentials stay on this side of the bridge.
#[tauri::command]
pub(crate) async fn provider_usage(
    native: tauri::State<'_, crate::native::Native>,
    provider: String,
) -> Result<Option<Vec<AccountUsage>>, String> {
    let Some(source) = source(&provider) else {
        return Ok(None);
    };

    let engine = native.engine().clone();
    let client = client().map_err(|error| error.to_string())?;
    let accounts = engine.account_credentials(&provider).await;

    let fetches = accounts
        .into_iter()
        .map(|(account, credential)| account_usage(client, source, account, credential));
    let reported: Vec<AccountUsage> = futures_util::future::join_all(fetches)
        .await
        .into_iter()
        .flatten()
        .collect();

    // No account, or none whose sign-in has a plan, means the provider has nothing to report.
    Ok((!reported.is_empty()).then_some(reported))
}

/// One account's usage, or `None` when its sign-in has no plan to report.
async fn account_usage(
    client: &reqwest::Client,
    source: Source,
    account: Account,
    credential: Option<drift_engine::llm::Credential>,
) -> Option<AccountUsage> {
    let usage = match lookup(source, credential)? {
        Lookup::Expired => Some(signed_out(UsageStatus::Expired)),
        Lookup::Fetch(request) => fetch(client, source, request).await.ok(),
        Lookup::Antigravity(credential) => drift_engine::llm::antigravity::quota_summary(client, &credential)
            .await
            .map(|body| parse(source, &body, now_ms())),
    };

    Some(AccountUsage {
        key: account.key,
        label: account.label,
        usage,
    })
}

async fn fetch(client: &reqwest::Client, source: Source, request: Request) -> Result<ProviderUsage, String> {
    let mut builder = client
        .get(request.url)
        .header("User-Agent", concat!("drift/", env!("CARGO_PKG_VERSION")));
    for (name, value) in request.headers {
        builder = builder.header(name, value);
    }

    let response = builder.send().await.map_err(|error| error.to_string())?;
    let code = response.status().as_u16();
    let body = response.bytes().await.map_err(|error| error.to_string())?;

    if !(200..300).contains(&code) {
        let text = String::from_utf8_lossy(&body);
        return failure_status(code, &text)
            .map(signed_out)
            .ok_or(format!("usage request failed ({code})"));
    }

    let parsed: Value = serde_json::from_slice(&body).map_err(|error| error.to_string())?;
    Ok(parse(source, &parsed, now_ms()))
}

#[cfg(test)]
#[path = "usage_limits_tests.rs"]
mod tests;
