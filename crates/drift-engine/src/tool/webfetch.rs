use std::time::Duration;

use serde_json::{Value, json};

use super::ToolMetadata;
use super::{Ask, Context, Output, RunFuture, Tool, ToolError, image, required_str};
use crate::llm::ToolSpec;

pub mod favicon;

const TIMEOUT: Duration = Duration::from_secs(30);
pub(super) const MAX_BYTES: usize = 5 * 1024 * 1024;
/// The largest PDF saved for `read` to page through, the same ceiling as `read`'s.
const MAX_SAVED_PDF_BYTES: usize = 100 * 1024 * 1024;
/// An HTML page with less visible text than this is taken for one that builds itself with JavaScript.
const THIN_PAGE_CHARS: usize = 200;

pub struct WebFetch;

impl Tool for WebFetch {
    fn permissions(&self) -> &'static [&'static str] {
        &["webfetch"]
    }

    fn result_bytes(&self) -> usize {
        super::spool::SHORT_RESULT_BYTES
    }

    /// A fetch only reads, and a page takes long enough that starting it while the reply streams pays.
    fn starts_early(&self, _input: &Value) -> bool {
        true
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "webfetch".into(),
            description: include_str!("prompts/webfetch.txt").trim().into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "url": { "type": "string", "description": "Absolute http or https URL." },
                    "format": { "type": "string", "enum": ["markdown", "text", "html"], "description": "How to return HTML pages. Default markdown." },
                    "offset": { "type": "integer", "description": "Character to start from, to read a long page in parts; the result says where the next part starts. Default 0." },
                    "private": { "type": "boolean", "description": "Set only after a fetch said the host is on this machine or its network: asks the user first." }
                },
                "required": ["url"]
            }),
        }
    }

    fn ask(&self, _ctx: &Context, input: &Value) -> Option<Ask> {
        let url = input["url"].as_str()?;
        // As opencode, a public URL fetches unasked; this machine, its network or metadata hosts ask.
        let ask = Ask::new("webfetch", url, format!("Fetch {url}"));
        Some(if unasked(url, input) {
            ask.allow_by_default()
        } else {
            ask
        })
    }

    /// Fetches the page itself first; a page that will not load, or loads nearly empty, is read through a web search
    /// provider instead when one has a key.
    fn run<'a>(&'a self, ctx: &'a Context, input: Value) -> RunFuture<'a> {
        Box::pin(async move {
            let url = required_str(&input, "url")?;
            if !url.starts_with("http://") && !url.starts_with("https://") {
                return Err(ToolError("url must start with http:// or https://".into()));
            }
            let format = input["format"].as_str().unwrap_or("markdown");

            let fetched = match direct(ctx, url, format, unasked(url, &input)).await? {
                Fetched::Done(output) => output,
                Fetched::Thin(output) => match through_provider(ctx, url).await {
                    Some(Ok(rendered)) => rendered,
                    _ => output,
                },
                Fetched::Blocked(error) => match through_provider(ctx, url).await {
                    Some(Ok(rendered)) => rendered,
                    Some(Err(why)) => return Err(ToolError(format!("{}; {why}", error.0))),
                    None => return Err(error),
                },
            };

            match input["offset"].as_u64() {
                Some(offset) if fetched.metadata.images.is_none() => from_offset(fetched, offset as usize),
                _ => Ok(fetched),
            }
        })
    }
}

/// The page's text from character `offset`, as much as one result holds, and where the next part starts.
fn from_offset(mut output: Output, offset: usize) -> Result<Output, ToolError> {
    let total = output.output.chars().count();
    if offset >= total && offset > 0 {
        return Err(ToolError(format!(
            "the page has {total} characters, so offset {offset} is past its end"
        )));
    }
    let room = super::spool::SHORT_RESULT_BYTES - 256;
    let mut part = String::new();
    for character in output.output.chars().skip(offset) {
        if part.len() + character.len_utf8() > room {
            break;
        }
        part.push(character);
    }
    let end = offset + part.chars().count();
    if end < total {
        let note =
            format!("\n\n(characters {offset} to {end} of {total}; fetch again with `offset: {end}` for the rest)");
        part.push_str(&note);
    }
    output.output = part;

    Ok(output)
}

/// What fetching the page itself got.
enum Fetched {
    /// A page or file to return as it is.
    Done(Output),
    /// An HTML page with almost no text, as one that builds itself with JavaScript sends.
    Thin(Output),
    /// Refused or unreachable in a way a provider may get past: blocked, rate limited, or no connection.
    Blocked(ToolError),
}

/// The page as this machine fetches it. A missing page, one too large, or an abort is an error no provider helps with;
/// so is a host fetched unasked that turns out to be on this machine or its network.
async fn direct(ctx: &Context, url: &str, format: &str, unasked: bool) -> Result<Fetched, ToolError> {
    let response = match respond(ctx, url, unasked).await {
        Ok(response) => response,
        Err(error) if ctx.abort.is_cancelled() || error.0.contains(PRIVATE_HOST) => return Err(error),
        Err(error) => return Ok(Fetched::Blocked(error)),
    };
    if let Some(target) = elsewhere(&response) {
        return Ok(Fetched::Done(redirected(url, target)));
    }
    let status = response.status();
    if !status.is_success() {
        // A page that is not there is not there for a provider either.
        return if matches!(status.as_u16(), 404 | 410) {
            Err(missing(ctx, url, status))
        } else {
            Ok(Fetched::Blocked(ToolError(format!("{url} answered {status}"))))
        };
    }

    let content_type = response
        .headers()
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_string();
    let bytes = tokio::select! {
        read = read_capped(response, url, cap_for(url, &content_type)) => read?,
        () = ctx.abort.cancelled() => return Err(ToolError("aborted".into())),
    };
    // An image or PDF, known by its bytes whatever the server calls it, comes back to look at.
    if let Some(mime) = image::sniff(&bytes).or(image::is_pdf(&bytes).then_some(image::PDF)) {
        return file_output(ctx, url, mime, &bytes).await.map(Fetched::Done);
    }
    if bytes.len() > MAX_BYTES {
        return Err(ToolError(format!("{url} is {} bytes; too large to fetch", bytes.len())));
    }

    let body = String::from_utf8_lossy(&bytes);
    let thin = content_type.contains("text/html") && visible_chars(&body) < THIN_PAGE_CHARS;
    let output = Output {
        title: url.into(),
        output: page_text(body, &content_type, format).trim().into(),
        metadata: ToolMetadata {
            content_type: Some(content_type),
            bytes: Some(bytes.len()),
            ..Default::default()
        },
    };

    Ok(if thin {
        Fetched::Thin(output)
    } else {
        Fetched::Done(output)
    })
}

fn visible_chars(html: &str) -> usize {
    strip_tags(html).chars().filter(|c| !c.is_whitespace()).count()
}

/// A page that is not there, with where to look instead when `websearch` is offered.
fn missing(ctx: &Context, url: &str, status: reqwest::StatusCode) -> ToolError {
    let hint = if ctx.engine.web_search_available() {
        "; use `websearch` to find where it lives rather than guessing another URL"
    } else {
        ""
    };

    ToolError(format!("{url} answered {status}{hint}"))
}

/// The page read through a web search provider, as markdown; `None` when no provider can read pages or the URL
/// must not leave this machine.
async fn through_provider(ctx: &Context, url: &str) -> Option<Result<Output, String>> {
    // Tests serve the site and the provider both on loopback, which a real fallback never sends anywhere.
    if !ctx.engine.web_scrape_available() || !(cfg!(test) || (public(url) && resolves_public(url).await)) {
        return None;
    }
    let read = tokio::select! {
        read = ctx.engine.web_scrape(&ctx.session_id, url) => read,
        () = ctx.abort.cancelled() => return Some(Err("aborted".into())),
    };

    Some(match read {
        Ok((provider, page)) => {
            let name = crate::websearch::provider_name(&provider);
            Ok(Output {
                title: url.into(),
                output: format!("(Read through {name}, as it did not load directly.)\n\n{}", page.text),
                metadata: ToolMetadata {
                    provider: Some(provider),
                    content_type: Some("text/markdown".into()),
                    bytes: Some(page.text.len()),
                    ..Default::default()
                },
            })
        }
        Err(why) => Err(format!("reading it through a web search provider failed too: {why}")),
    })
}

/// Whether the fetch runs without asking: a public URL the model has not marked as on this machine or its network.
fn unasked(url: &str, input: &Value) -> bool {
    public(url) && !input["private"].as_bool().unwrap_or(false)
}

/// Whether `url` may go to a third party: a public host by name or address, with no credentials in it.
fn public(url: &str) -> bool {
    let Ok(parsed) = reqwest::Url::parse(url) else {
        return false;
    };
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return false;
    }
    let Some(host) = parsed.host_str() else {
        return false;
    };
    let host = host.trim_start_matches('[').trim_end_matches(']').to_ascii_lowercase();
    if let Ok(address) = host.parse::<std::net::IpAddr>() {
        return public_address(address);
    }

    let local = [".local", ".localhost", ".internal", ".lan", ".home.arpa"];
    host.contains('.') && !local.iter().any(|suffix| host.ends_with(suffix))
}

/// A public name that resolves to a private address here is a private host; one that does not resolve is
/// judged by its name, as a provider may still reach a site this machine's DNS cannot.
async fn resolves_public(url: &str) -> bool {
    let Some((host, port)) = reqwest::Url::parse(url)
        .ok()
        .and_then(|parsed| Some((parsed.host_str()?.to_owned(), parsed.port_or_known_default()?)))
    else {
        return false;
    };
    let lookup = tokio::time::timeout(Duration::from_secs(5), tokio::net::lookup_host((host, port))).await;

    match lookup {
        Ok(Ok(mut addresses)) => addresses.all(|address| public_address(address.ip())),
        _ => true,
    }
}

fn public_address(address: std::net::IpAddr) -> bool {
    match address {
        std::net::IpAddr::V4(v4) => {
            let shared = v4.octets()[0] == 100 && (v4.octets()[1] & 0xc0) == 64;
            !(v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || shared)
        }
        std::net::IpAddr::V6(v6) => {
            let first = v6.segments()[0];
            let local = (first & 0xfe00) == 0xfc00 || (first & 0xffc0) == 0xfe80;
            let mapped = v6
                .to_ipv4_mapped()
                .is_none_or(|v4| public_address(std::net::IpAddr::V4(v4)));
            !(v6.is_loopback() || v6.is_unspecified() || local) && mapped
        }
    }
}

/// The page as a browser asks for it, asked again honestly when Cloudflare challenges the browser agent.
async fn respond(ctx: &Context, url: &str, unasked: bool) -> Result<reqwest::Response, ToolError> {
    let client = client(unasked);
    let response = fetch(ctx, &client, url, BROWSER).await?;
    // Cloudflare challenges a browser agent whose TLS does not look like a browser's; an honest one often passes.
    let challenged = response.status() == reqwest::StatusCode::FORBIDDEN
        && response
            .headers()
            .get("cf-mitigated")
            .is_some_and(|value| value == "challenge");
    if challenged {
        return fetch(ctx, &client, url, HONEST).await;
    }
    Ok(response)
}

/// The answer for a redirect off the approved origin: where it points, unfetched.
fn redirected(url: &str, target: String) -> Output {
    let output = format!(
        "{url} redirects to {target}, outside the site that was approved (another host or port, or down to plain http), which was not fetched. Fetch {target} to follow it."
    );
    Output {
        title: url.into(),
        output,
        metadata: ToolMetadata {
            redirect: Some(target),
            ..Default::default()
        },
    }
}

/// HTML as markdown or plain text unless raw HTML was asked for; any other body as it came.
fn page_text(body: std::borrow::Cow<'_, str>, content_type: &str, format: &str) -> String {
    if !content_type.contains("text/html") || format == "html" {
        return body.into_owned();
    }
    if format == "text" {
        return strip_tags(&body);
    }
    markdown(&body)
}

/// Pages are asked for as a browser would; sites that refuse unknown agents are the common case.
const BROWSER: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/143.0.0.0 Safari/537.36";
const HONEST: &str = "Drift/1.0 (+https://driftagent.dev)";
const MAX_REDIRECTS: usize = 10;

const PRIVATE_HOST: &str = "is on this machine or its network";

/// Resolves a name to its public addresses only, so a fetch nobody was asked about never reaches this machine or its network.
struct PublicOnly;

impl reqwest::dns::Resolve for PublicOnly {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let host = name.as_str().to_owned();
        Box::pin(async move {
            let public: Vec<std::net::SocketAddr> = tokio::net::lookup_host((host.as_str(), 0))
                .await?
                .filter(|address| public_address(address.ip()))
                .collect();
            if public.is_empty() {
                return Err(format!("{host} {PRIVATE_HOST}; fetch it again with private: true to ask the user").into());
            }
            Ok(Box::new(public.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

/// Follows redirects only within the URL's own origin: the user approved that URL, not wherever it points.
/// A fetch nobody was asked about resolves only to public addresses.
fn client(unasked: bool) -> reqwest::Client {
    static ASKED: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    static UNASKED: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    let policy = reqwest::redirect::Policy::custom(|attempt| {
        let same = attempt
            .previous()
            .first()
            .is_some_and(|first| same_origin(first, attempt.url()));
        match attempt.previous().len() {
            hops if hops > MAX_REDIRECTS => attempt.error("too many redirects"),
            _ if same => attempt.follow(),
            _ => attempt.stop(),
        }
    });

    let build = || {
        let builder = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .no_gzip()
            .redirect(policy);
        let builder = if unasked {
            builder.dns_resolver(PublicOnly)
        } else {
            builder
        };
        builder.build().unwrap_or_default()
    };

    if unasked { &UNASKED } else { &ASKED }.get_or_init(build).clone()
}

/// The same host, on the same scheme and port, or moved from http to https (the usual upgrade).
fn same_origin(from: &reqwest::Url, to: &reqwest::Url) -> bool {
    let upgrade = from.scheme() == "http" && to.scheme() == "https" && from.port().is_none() && to.port().is_none();
    let same = from.scheme() == to.scheme() && from.port_or_known_default() == to.port_or_known_default();
    from.host_str() == to.host_str() && (same || upgrade)
}

async fn fetch(
    ctx: &Context,
    client: &reqwest::Client,
    url: &str,
    agent: &str,
) -> Result<reqwest::Response, ToolError> {
    let request = client
        .get(url)
        .timeout(TIMEOUT)
        .header("user-agent", agent)
        .header(
            "accept",
            "text/html, text/markdown, text/plain, application/json;q=0.9, */*;q=0.5",
        )
        .header("accept-language", "en-US,en;q=0.9");

    tokio::select! {
        response = request.send() => response.map_err(|error| ToolError(format!("request failed: {}", causes(&error)))),
        () = ctx.abort.cancelled() => Err(ToolError("aborted".into())),
    }
}

/// An error with every cause behind it, so a refused private host says why.
fn causes(error: &dyn std::error::Error) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        let line = cause.to_string();
        if !text.contains(&line) {
            text = format!("{text}: {line}");
        }
        source = cause.source();
    }

    text
}

/// Where a redirect the client would not follow points, resolved against the page that sent it.
fn elsewhere(response: &reqwest::Response) -> Option<String> {
    if !response.status().is_redirection() {
        return None;
    }

    let location = response.headers().get("location")?.to_str().ok()?;
    response.url().join(location).ok().map(String::from)
}

/// The most of a response worth reading: a PDF's ceiling when it says it is one, else the largest any other file takes.
fn cap_for(url: &str, content_type: &str) -> usize {
    let named_pdf = reqwest::Url::parse(url).is_ok_and(|parsed| parsed.path().to_ascii_lowercase().ends_with(".pdf"));
    if named_pdf || content_type.contains(image::PDF) {
        MAX_SAVED_PDF_BYTES
    } else {
        MAX_BYTES.max(image::MAX_PDF_BYTES)
    }
}

/// The body, read a chunk at a time and given up on once it passes `cap`, so a huge or endless response never
/// fills memory.
async fn read_capped(mut response: reqwest::Response, url: &str, cap: usize) -> Result<Vec<u8>, ToolError> {
    let too_large = |size: u64| {
        ToolError(format!(
            "{url} is over {} MB ({size} bytes or more); too large to fetch",
            cap / 1024 / 1024
        ))
    };
    if let Some(size) = response.content_length().filter(|size| *size > cap as u64) {
        return Err(too_large(size));
    }

    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| ToolError(format!("read failed: {error}")))?
    {
        bytes.extend_from_slice(&chunk);
        if bytes.len() > cap {
            return Err(too_large(bytes.len() as u64));
        }
    }

    Ok(bytes)
}

/// An image or PDF to look at; a PDF too large to attach is saved for `read` to page through instead.
async fn file_output(ctx: &Context, url: &str, mime: &str, bytes: &[u8]) -> Result<Output, ToolError> {
    if mime != image::PDF || bytes.len() <= image::MAX_PDF_BYTES {
        return fetched_file(url, mime, bytes);
    }

    let path = super::conversation_scratch(&ctx.engine.store, &ctx.session_id).join(pdf_name(url, &ctx.call_id));
    tokio::fs::write(&path, bytes)
        .await
        .map_err(|error| ToolError(format!("could not save {url} to {}: {error}", path.display())))?;
    Ok(Output {
        title: url.into(),
        output: format!(
            "{url} is a PDF of {} MB, too large to attach, so it was saved to {}; read it with `read` and `pages`.",
            bytes.len().div_ceil(1024 * 1024),
            path.display()
        ),
        metadata: ToolMetadata {
            content_type: Some(mime.into()),
            bytes: Some(bytes.len()),
            ..Default::default()
        },
    })
}

/// The URL's own file name when it is a plain one ending in `.pdf`, tagged with the call's id so parallel calls
/// sharing a scratch folder never overwrite each other; else one named for the call.
fn pdf_name(url: &str, call_id: &str) -> String {
    let call = super::call_file_name(call_id);
    let named = reqwest::Url::parse(url).ok().and_then(|parsed| {
        let last = parsed.path_segments()?.next_back()?.to_string();
        let plain = last
            .chars()
            .all(|char| char.is_ascii_alphanumeric() || matches!(char, '.' | '_' | '-'));
        (plain && !last.starts_with('.') && last.to_ascii_lowercase().ends_with(".pdf")).then_some(last)
    });

    match named {
        Some(last) => format!(
            "{}-{}.pdf",
            &last[..last.len() - 4],
            &call[call.len().saturating_sub(6)..]
        ),
        None => format!("{call}.pdf"),
    }
}

fn fetched_file(url: &str, mime: &str, bytes: &[u8]) -> Result<Output, ToolError> {
    let limit = if mime == image::PDF {
        image::MAX_PDF_BYTES
    } else {
        image::MAX_SOURCE_BYTES
    };
    if bytes.len() > limit {
        return Err(ToolError(format!(
            "{url} is {mime} of {} bytes; too large to look at (the limit is {} MB)",
            bytes.len(),
            limit / 1024 / 1024
        )));
    }

    let file = image::Image::from_bytes(mime, bytes);
    Ok(Output {
        title: url.into(),
        output: format!(
            "{url} is {mime} ({} KB); it follows this result.",
            bytes.len().div_ceil(1024)
        ),
        metadata: ToolMetadata {
            content_type: Some(mime.into()),
            bytes: Some(bytes.len()),
            images: Some(image::metadata(&[file])),
            ..Default::default()
        },
    })
}

fn markdown(html: &str) -> String {
    htmd::HtmlToMarkdown::builder()
        .skip_tags(vec!["script", "style", "noscript", "nav", "footer", "svg"])
        .build()
        .convert(html)
        .unwrap_or_else(|_| strip_tags(html))
}

fn strip_tags(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut skip_until: Option<&str> = None;
    let mut rest = html;

    while let Some(start) = rest.find('<') {
        if skip_until.is_none() {
            out.push_str(&rest[..start]);
        }
        let Some(end) = rest[start..].find('>') else { break };
        let tag = rest[start + 1..start + end].trim().to_ascii_lowercase();
        match skip_until {
            Some(closing) if tag == closing => skip_until = None,
            None if tag.starts_with("script") => skip_until = Some("/script"),
            None if tag.starts_with("style") => skip_until = Some("/style"),
            None if tag.starts_with("br")
                || tag.starts_with("/p")
                || tag.starts_with("/div")
                || tag.starts_with("/h") =>
            {
                out.push('\n');
            }
            _ => {}
        }
        rest = &rest[start + end + 1..];
    }
    if skip_until.is_none() {
        out.push_str(rest);
    }

    out.split('\n')
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests;
