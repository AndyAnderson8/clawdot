//! Carries chat requests to an OpenAI-compatible endpoint over HTTP/1.1 (REQ-AST-001, REQ-SEC-001).
//!
//! One request per connection, streamed and parsed incrementally. `https://` needs the `tls` feature
//! (rustls with a bundled root store); `http://` is for local servers such as Ollama or a LAN agent
//! gateway. Every call has an overall deadline so a stalled provider cannot hang the speaker.

use crate::llm::{
    ChatRequest, Completion, LlmError, StreamAccumulator, StreamEvent, parse_completion,
};
use crate::session::ChatBackend;
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::header::{AUTHORIZATION, CONTENT_TYPE};
use hyper::{Method, Request};
use hyper_util::rt::TokioIo;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::time::timeout;

/// Largest response body read when the provider does not stream.
const MAX_BODY: usize = 1024 * 1024;
/// Largest error body kept for diagnostics.
const MAX_ERROR_BODY: usize = 2048;

/// Longest message from a provider that is passed on to be shown.
const MAX_SHOWN: usize = 300;

/// A remote server's message made safe to show: its first line only, with `secret` replaced everywhere (before the
/// cut, so a key straddling the limit leaves no prefix behind), at most `max` characters.
pub(crate) fn scrub(text: &str, secret: &str, max: usize) -> String {
    let line = text.lines().next().unwrap_or_default();
    let line = if secret.is_empty() {
        line.to_owned()
    } else {
        line.replace(secret, "***")
    };
    if line.chars().count() <= max {
        return line;
    }
    line.chars().take(max).collect::<String>() + "…"
}

/// A parsed `http(s)://host[:port][/base]` URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    /// Use TLS.
    pub tls: bool,
    /// Host name.
    pub host: String,
    /// TCP port.
    pub port: u16,
    /// Path prefix without a trailing slash, for example `/api/v1`.
    pub base: String,
}

impl Endpoint {
    /// The value of the `Host` header: the port is part of it unless it is the scheme's default (RFC 9110
    /// section 7.2). A name-based proxy in front of a server on its own port picks the site by it.
    #[must_use]
    pub fn host_header(&self) -> String {
        if self.port == if self.tls { 443 } else { 80 } {
            self.host.clone()
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }

    /// A request to `path` on this server, with the headers every client here sends: `host`, `connection: close`
    /// (one request per connection) and `user-agent`. The caller adds the rest and the body.
    #[must_use]
    pub fn request_builder(
        &self,
        method: Method,
        path: &str,
        user_agent: &str,
    ) -> hyper::http::request::Builder {
        Request::builder()
            .method(method)
            .uri(path)
            .header("host", self.host_header())
            .header("connection", "close")
            .header("user-agent", user_agent)
    }

    /// Parse a base URL such as `https://openrouter.ai/api/v1`.
    ///
    /// # Errors
    /// A message describing what is wrong with the URL.
    pub fn parse(url: &str) -> Result<Self, String> {
        let (tls, rest) = if let Some(r) = url.strip_prefix("https://") {
            (true, r)
        } else if let Some(r) = url.strip_prefix("http://") {
            (false, r)
        } else {
            return Err("the URL must start with https:// or http://".into());
        };
        let (hostport, path) = rest.split_once('/').map_or((rest, ""), |(h, p)| (h, p));
        let (host, port) = match hostport.rsplit_once(':') {
            Some((h, p)) => (h, p.parse::<u16>().map_err(|_| format!("bad port `{p}`"))?),
            None => (hostport, if tls { 443 } else { 80 }),
        };
        // Letters, digits, dots, dashes and underscores only: no user name (`user@host`), query, fragment or
        // bracket. Such a text is not a name that resolves, but it can end in `.local` or `localhost` and so pass
        // the plain-http rule for the home network (REQ-SEC-001) while naming something else.
        if host.is_empty()
            || !host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
        {
            return Err("the URL has no valid host".into());
        }
        let base = path.trim_matches('/');
        Ok(Self {
            tls,
            host: host.to_owned(),
            port,
            base: if base.is_empty() {
                String::new()
            } else {
                format!("/{base}")
            },
        })
    }
}

/// An OpenAI-compatible chat endpoint.
pub struct HttpBackend {
    endpoint: Endpoint,
    api_key: String,
    deadline: Duration,
    connector: Connector,
    /// Set once the server has refused `stream_options`; later requests leave the field out, so a server
    /// that is strict about unknown fields costs one failed request, not one per turn.
    plain_stream: AtomicBool,
    /// The server is Anthropic's, spoken to with its own Messages API ([`crate::anthropic`]) rather than its
    /// OpenAI-compatible address, so the model's thinking survives the rounds of a turn.
    native: bool,
}

/// Whether a provider's error reads as a refusal of the `stream_options` field: it names the field, or it is
/// a bare 400 or 422 (servers that reject an unknown field often say nothing more).
fn refuses_usage_option(message: &str) -> bool {
    let m = message.to_ascii_lowercase();
    m.contains("stream_options")
        || m.contains("include_usage")
        || m.starts_with("http 400")
        || m.starts_with("http 422")
}

impl std::fmt::Debug for HttpBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never print the key.
        f.debug_struct("HttpBackend")
            .field("endpoint", &self.endpoint)
            .field("deadline", &self.deadline)
            .finish_non_exhaustive()
    }
}

impl HttpBackend {
    /// A backend for `base_url`, authenticating with `api_key` (may be empty for local servers).
    ///
    /// # Errors
    /// A bad URL, or `https://` without the `tls` feature.
    pub fn new(base_url: &str, api_key: &str, deadline: Duration) -> Result<Self, String> {
        let endpoint = Endpoint::parse(base_url)?;
        // The key, the conversation and agent summaries travel here: same rule as the speech clients
        // (REQ-SEC-001), plain http only for this machine and the home network.
        if crate::netpolicy::crosses_internet_unencrypted(&endpoint) {
            return Err(format!(
                "{base_url}: the language model API key and conversation must not cross the internet unencrypted; use https:// (plain http:// is for localhost and the home network)"
            ));
        }
        #[cfg(not(feature = "tls"))]
        if endpoint.tls {
            return Err("this build has no TLS support (feature `tls`); use an http:// URL".into());
        }
        Ok(Self {
            connector: Connector::new()?,
            api_key: api_key.to_owned(),
            deadline,
            plain_stream: AtomicBool::new(false),
            native: crate::anthropic::is_anthropic_host(&endpoint.host),
            endpoint,
        })
    }

    /// Send a request, calling `on_text` for each piece of streamed text, and return the whole response.
    ///
    /// # Errors
    /// Transport, provider, and parse failures; the call is abandoned after the deadline.
    pub async fn stream(
        &self,
        req: &ChatRequest,
        mut on_text: impl FnMut(&str) + Send,
    ) -> Result<Completion, LlmError> {
        let first = self.attempt(req, &mut on_text).await;
        // The usage report is asked for with `stream_options`. A server that refuses the field is asked
        // again without it, once, and remembered; its replies then carry no usage and the spend cap
        // prices them from sizes instead (REQ-AST-011). A failed request is not billed.
        if let Err(LlmError::Provider(m)) = &first
            && !self.native
            && !self.plain_stream.load(Ordering::Relaxed)
            && refuses_usage_option(m)
        {
            self.plain_stream.store(true, Ordering::Relaxed);
            let second = self.attempt(req, &mut on_text).await;
            if second.is_err() {
                // The field was not the cause (a bare 400 can be anything): keep asking for usage.
                self.plain_stream.store(false, Ordering::Relaxed);
            }
            return second;
        }
        first
    }

    async fn attempt(
        &self,
        req: &ChatRequest,
        on_text: &mut (dyn FnMut(&str) + Send),
    ) -> Result<Completion, LlmError> {
        let began = AtomicBool::new(false);
        match timeout(self.deadline, self.exchange(req, on_text, &began)).await {
            // The provider's words are shown to the person: never with the key in them.
            Ok(Err(LlmError::Provider(m))) => {
                Err(LlmError::Provider(scrub(&m, &self.api_key, MAX_SHOWN)))
            }
            Ok(r) => r,
            Err(_) => {
                let why = format!("no complete response within {} s", self.deadline.as_secs());
                // Cut off after the provider had begun to answer: the prompt, and what was streamed, may be billed,
                // so the spend cap counts it (REQ-AST-011). Before that, nothing was taken.
                Err(if began.load(Ordering::Relaxed) {
                    LlmError::Interrupted(why)
                } else {
                    LlmError::Transport(why)
                })
            }
        }
    }

    /// The POST for one chat request: the body, headers and, when set, the bearer key.
    fn build_request(&self, req: &ChatRequest) -> Result<Request<Full<Bytes>>, LlmError> {
        if self.native {
            return self.build_native_request(req);
        }
        let mut json = req.to_json(true);
        if self.plain_stream.load(Ordering::Relaxed)
            && let Some(o) = json.as_object_mut()
        {
            o.remove("stream_options");
        }
        let body = serde_json::to_vec(&json).map_err(|e| LlmError::Malformed(e.to_string()))?;
        let mut builder = self
            .endpoint
            .request_builder(
                Method::POST,
                &format!("{}/chat/completions", self.endpoint.base),
                "clawdot",
            )
            .header(CONTENT_TYPE, "application/json")
            .header("accept", "text/event-stream, application/json");
        if !self.api_key.is_empty() {
            builder = builder.header(AUTHORIZATION, format!("Bearer {}", self.api_key));
        }
        builder
            .body(Full::new(Bytes::from(body)))
            .map_err(|e| LlmError::Malformed(e.to_string()))
    }

    /// Speak Anthropic's Messages API whatever the host, for tests against a local fake server.
    #[cfg(test)]
    fn native(mut self) -> Self {
        self.native = true;
        self
    }

    /// The POST for one request to Anthropic's Messages API: its own path, key header, version and betas.
    fn build_native_request(&self, req: &ChatRequest) -> Result<Request<Full<Bytes>>, LlmError> {
        let body = serde_json::to_vec(&crate::anthropic::request_body(req))
            .map_err(|e| LlmError::Malformed(e.to_string()))?;
        let mut builder = self
            .endpoint
            .request_builder(
                Method::POST,
                &format!("{}/messages", self.endpoint.base),
                "clawdot",
            )
            .header(CONTENT_TYPE, "application/json")
            .header("accept", "text/event-stream, application/json")
            .header("anthropic-version", crate::anthropic::API_VERSION);
        if let Some(b) = crate::anthropic::betas(&req.model) {
            builder = builder.header("anthropic-beta", b);
        }
        if !self.api_key.is_empty() {
            builder = builder.header("x-api-key", self.api_key.as_str());
        }
        builder
            .body(Full::new(Bytes::from(body)))
            .map_err(|e| LlmError::Malformed(e.to_string()))
    }

    async fn exchange(
        &self,
        req: &ChatRequest,
        on_text: &mut (dyn FnMut(&str) + Send),
        began: &AtomicBool,
    ) -> Result<Completion, LlmError> {
        let request = self.build_request(req)?;
        let response = self
            .connector
            .request(&self.endpoint, request)
            .await
            .map_err(LlmError::Transport)?;

        let status = response.status();
        let streaming = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.contains("text/event-stream"));
        let body = response.into_body();

        if !status.is_success() {
            return Err(read_error(body, status).await);
        }
        began.store(true, Ordering::Relaxed);
        if self.native {
            return read_native(body, streaming, on_text)
                .await
                .map_err(after_answer_began);
        }
        if !streaming {
            return read_whole(body, on_text).await.map_err(after_answer_began);
        }
        read_stream(body, on_text).await.map_err(after_answer_began)
    }
}

/// A failure once the provider has started to answer (a 200 status): the prompt was received and may be
/// billed, so it is an [`LlmError::Interrupted`] rather than a refusal. A provider's own error object stays
/// what it is.
fn after_answer_began(e: LlmError) -> LlmError {
    match e {
        LlmError::Transport(m) | LlmError::Malformed(m) => LlmError::Interrupted(m),
        other => other,
    }
}

/// The error for a non-success reply: the provider's own message from a JSON error body, else the status.
async fn read_error(mut body: hyper::body::Incoming, status: hyper::StatusCode) -> LlmError {
    let mut kept = Vec::new();
    while let Some(frame) = body.frame().await {
        let Ok(frame) = frame else { break };
        if let Some(data) = frame.data_ref() {
            kept.extend_from_slice(data);
            if kept.len() >= MAX_ERROR_BODY {
                break;
            }
        }
    }
    let text = String::from_utf8_lossy(&kept[..kept.len().min(MAX_ERROR_BODY)]).into_owned();
    // A JSON error body carries the provider's own message; otherwise show the status.
    match parse_completion(&text) {
        Err(e @ LlmError::Provider(_)) => e,
        _ => LlmError::Provider(format!("HTTP {status}")),
    }
}

/// A reply that is not streamed: read it whole (capped), parse it, and pass its text on at once.
async fn read_whole(
    mut body: hyper::body::Incoming,
    on_text: &mut (dyn FnMut(&str) + Send),
) -> Result<Completion, LlmError> {
    let mut all = Vec::new();
    while let Some(frame) = body.frame().await {
        let frame = frame.map_err(|e| LlmError::Transport(format!("read: {e}")))?;
        if let Some(data) = frame.data_ref() {
            all.extend_from_slice(data);
            if all.len() > MAX_BODY {
                return Err(LlmError::Malformed("response too large".into()));
            }
        }
    }
    let completion = parse_completion(&String::from_utf8_lossy(&all))?;
    if !completion.text.is_empty() {
        on_text(&completion.text);
    }
    Ok(completion)
}

/// A server-sent-events reply: parse it line by line as it arrives.
async fn read_stream(
    mut body: hyper::body::Incoming,
    on_text: &mut (dyn FnMut(&str) + Send),
) -> Result<Completion, LlmError> {
    let mut acc = StreamAccumulator::default();
    let mut buf: Vec<u8> = Vec::new();
    let mut done = false;
    while !done {
        let Some(frame) = body.frame().await else {
            break;
        };
        let frame = frame.map_err(|e| LlmError::Transport(format!("read: {e}")))?;
        let Some(data) = frame.data_ref() else {
            continue;
        };
        buf.extend_from_slice(data);
        if buf.len() > MAX_BODY {
            return Err(LlmError::Malformed("stream line too long".into()));
        }
        while let Some(pos) = buf.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = buf.drain(..=pos).collect();
            let line = String::from_utf8_lossy(&line);
            for ev in acc.feed_line(line.trim_end_matches(['\n', '\r']))? {
                match ev {
                    StreamEvent::Text(t) => on_text(&t),
                    StreamEvent::Done => done = true,
                }
            }
        }
    }
    acc.check_whole(done)?;
    Ok(acc.finish())
}

/// A reply from Anthropic's Messages API, streamed or whole.
async fn read_native(
    mut body: hyper::body::Incoming,
    streaming: bool,
    on_text: &mut (dyn FnMut(&str) + Send),
) -> Result<Completion, LlmError> {
    use crate::anthropic::{Accumulator, Event, parse_message};
    let mut all: Vec<u8> = Vec::new();
    let mut acc = Accumulator::default();
    let mut done = false;
    while !done {
        let Some(frame) = body.frame().await else {
            break;
        };
        let frame = frame.map_err(|e| LlmError::Transport(format!("read: {e}")))?;
        let Some(data) = frame.data_ref() else {
            continue;
        };
        all.extend_from_slice(data);
        if all.len() > MAX_BODY {
            return Err(LlmError::Malformed("response too large".into()));
        }
        if !streaming {
            continue;
        }
        while let Some(pos) = all.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = all.drain(..=pos).collect();
            let line = String::from_utf8_lossy(&line);
            for ev in acc.feed_line(line.trim_end_matches(['\n', '\r']))? {
                match ev {
                    Event::Text(t) => on_text(&t),
                    Event::Done => done = true,
                }
            }
        }
    }
    if !streaming {
        let completion = parse_message(&String::from_utf8_lossy(&all))?;
        if !completion.text.is_empty() {
            on_text(&completion.text);
        }
        return Ok(completion);
    }
    acc.check_whole()?;
    Ok(acc.finish())
}

/// Opens a connection (with TLS when the URL asks for it) and performs one HTTP/1.1 request.
#[derive(Clone)]
pub struct Connector {
    #[cfg(feature = "tls")]
    tls: tokio_rustls::TlsConnector,
}

impl std::fmt::Debug for Connector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Connector").finish_non_exhaustive()
    }
}

impl Connector {
    /// A connector.
    ///
    /// # Errors
    /// A TLS configuration failure.
    pub fn new() -> Result<Self, String> {
        Ok(Self {
            #[cfg(feature = "tls")]
            tls: tls_connector()?,
        })
    }

    /// Send `request` to `endpoint` and return the response, whose body is still to be read. The request
    /// must carry its own `host` header.
    ///
    /// # Errors
    /// Connection, TLS, and protocol failures, or `https://` in a build without the `tls` feature.
    pub async fn request(
        &self,
        endpoint: &Endpoint,
        request: Request<Full<Bytes>>,
    ) -> Result<hyper::Response<hyper::body::Incoming>, String> {
        let io = self.dial(endpoint).await.map_err(|e| e.to_string())?;
        roundtrip(TokioIo::new(io), request).await
    }

    /// Open a connection to `endpoint`, with TLS when its URL asks for it, and hand back the stream. The one
    /// place a connection is made: HTTP requests and the realtime WebSocket both start here.
    ///
    /// # Errors
    /// [`DialError`] saying which step failed.
    pub async fn dial(&self, endpoint: &Endpoint) -> Result<Box<dyn Io>, DialError> {
        // The name is resolved here, and link-local answers are dropped before anything connects: nothing the device
        // talks to lives there except a cloud metadata service, and a URL from the portal (a provider, a connection
        // to test) must not be able to reach it under any spelling of the address or any DNS name (REQ-SEC-001).
        let resolved: Vec<std::net::SocketAddr> =
            tokio::net::lookup_host((endpoint.host.as_str(), endpoint.port))
                .await
                .map_err(DialError::Connect)?
                .filter(|a| !crate::netpolicy::is_link_local(a.ip()))
                .collect();
        if resolved.is_empty() {
            return Err(DialError::Connect(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "link-local addresses (169.254.0.0/16, fe80::/10) are never contacted",
            )));
        }
        let tcp = TcpStream::connect(&resolved[..])
            .await
            .map_err(DialError::Connect)?;
        #[cfg(feature = "tls")]
        if endpoint.tls {
            let name = rustls::pki_types::ServerName::try_from(endpoint.host.clone())
                .map_err(|e| DialError::HostName(e.to_string()))?;
            let stream = self.tls.connect(name, tcp).await.map_err(DialError::Tls)?;
            return Ok(Box::new(stream));
        }
        #[cfg(not(feature = "tls"))]
        if endpoint.tls {
            return Err(DialError::NoTls);
        }
        Ok(Box::new(tcp))
    }
}

/// A byte stream a connection runs over: plain TCP or TLS on top of it.
pub trait Io: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send {}
impl<T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send> Io for T {}

/// Why [`Connector::dial`] failed.
#[derive(Debug)]
pub enum DialError {
    /// The TCP connection could not be made.
    Connect(std::io::Error),
    /// The host name is not one TLS can check.
    HostName(String),
    /// The TLS handshake failed.
    Tls(std::io::Error),
    /// `https://` in a build without the `tls` feature.
    NoTls,
}

impl std::fmt::Display for DialError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Connect(e) => write!(f, "connect: {e}"),
            Self::HostName(e) => write!(f, "bad host name: {e}"),
            Self::Tls(e) => write!(f, "TLS: {e}"),
            Self::NoTls => {
                f.write_str("this build has no TLS support (feature `tls`); use an http:// URL")
            }
        }
    }
}

async fn roundtrip<T>(
    io: T,
    request: Request<Full<Bytes>>,
) -> Result<hyper::Response<hyper::body::Incoming>, String>
where
    T: hyper::rt::Read + hyper::rt::Write + Unpin + Send + 'static,
{
    let (mut sender, conn) = hyper::client::conn::http1::handshake(io)
        .await
        .map_err(|e| format!("handshake: {e}"))?;
    tokio::spawn(async move {
        let _ = conn.await;
    });
    sender
        .send_request(request)
        .await
        .map_err(|e| format!("request: {e}"))
}

#[cfg(feature = "tls")]
pub(crate) fn tls_connector() -> Result<tokio_rustls::TlsConnector, String> {
    use std::sync::Arc;
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("TLS configuration: {e}"))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(tokio_rustls::TlsConnector::from(Arc::new(config)))
}

impl ChatBackend for HttpBackend {
    async fn complete(&self, req: &ChatRequest) -> Result<Completion, LlmError> {
        self.stream(req, |_| {}).await
    }
}

/// The models a language-model server offers, from `GET <base>/models` (the OpenAI-style list that OpenRouter, Ollama
/// and most others serve).
///
/// # Errors
/// A plain description of why the list could not be had.
pub async fn list_models(
    base_url: &str,
    key: &str,
) -> Result<Vec<String>, crate::apiclient::ProviderError> {
    crate::apiclient::list_names(
        base_url,
        key,
        "/models",
        "models",
        &crate::apiclient::ModelList,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::Message;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn request() -> ChatRequest {
        ChatRequest {
            model: "m".into(),
            messages: vec![Message::user("hi")],
            tools: vec![],
            max_tokens: 50,
        }
    }

    #[test]
    fn requests_carry_the_headers_every_client_sends() {
        let ep = Endpoint::parse("http://hub.local:8123/api").unwrap();
        let r = ep
            .request_builder(Method::PUT, "/api/x", "agent/1")
            .body(())
            .unwrap();
        assert_eq!((r.method(), r.uri().path()), (&Method::PUT, "/api/x"));
        let h = r.headers();
        assert_eq!(h["host"], "hub.local:8123");
        assert_eq!(h["connection"], "close");
        assert_eq!(h["user-agent"], "agent/1");
    }

    #[tokio::test]
    async fn dialing_a_closed_port_says_the_connection_failed() {
        let free = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = free.local_addr().unwrap().port();
        drop(free);
        let ep = Endpoint::parse(&format!("http://127.0.0.1:{port}")).unwrap();
        let e = Connector::new().unwrap().dial(&ep).await.err().unwrap();
        assert!(matches!(e, DialError::Connect(_)), "{e}");
        assert!(e.to_string().starts_with("connect: "), "{e}");
    }

    /// Serve exactly one canned response and report the request that arrived.
    async fn fake_server(
        response: &'static [u8],
        pause_after_headers: bool,
    ) -> (u16, tokio::task::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut seen = Vec::new();
            let mut chunk = [0_u8; 4096];
            // Read until the headers and the declared body are in.
            loop {
                let n = s.read(&mut chunk).await.unwrap();
                seen.extend_from_slice(&chunk[..n]);
                let text = String::from_utf8_lossy(&seen).into_owned();
                if let Some((head, body)) = text.split_once("\r\n\r\n") {
                    let want = head
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .map(|v| v.trim().parse::<usize>().unwrap_or(0))
                        })
                        .unwrap_or(0);
                    if body.len() >= want {
                        break;
                    }
                }
                if n == 0 {
                    break;
                }
            }
            if pause_after_headers {
                tokio::time::sleep(Duration::from_secs(30)).await;
            }
            s.write_all(response).await.unwrap();
            let _ = s.shutdown().await;
            String::from_utf8_lossy(&seen).into_owned()
        });
        (port, handle)
    }

    // REQ-AST-011: a stream the deadline cuts off after the provider began to answer may be billed, so it is not
    // counted as a free failure.
    #[tokio::test]
    async fn a_stream_cut_by_the_deadline_counts_as_maybe_billed() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut buf = [0_u8; 8192];
            let _ = s.read(&mut buf).await;
            s.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\ndata: {\"choices\":[{\"delta\":{\"content\":\"Hel\"}}]}\n\n")
                .await
                .unwrap();
            tokio::time::sleep(Duration::from_secs(30)).await;
        });
        let b = HttpBackend::new(
            &format!("http://127.0.0.1:{port}/v1"),
            "",
            Duration::from_secs(1),
        )
        .unwrap();
        let e = b.complete(&request()).await.unwrap_err();
        assert!(e.may_be_billed(), "{e:?}");
        // No answer at all within the deadline costs nothing.
        let (port, _h) = fake_server(SSE, true).await;
        let b = HttpBackend::new(
            &format!("http://127.0.0.1:{port}/v1"),
            "",
            Duration::from_secs(1),
        )
        .unwrap();
        let e = b.complete(&request()).await.unwrap_err();
        assert!(!e.may_be_billed(), "{e:?}");
    }

    const ANTHROPIC_SSE: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\nevent: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":9,\"output_tokens\":1}}}\n\nevent: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"thinking\",\"thinking\":\"\"}}\n\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"signature_delta\",\"signature\":\"sig\"}}\n\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\ndata: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\ndata: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"text_delta\",\"text\":\"Hello.\"}}\n\ndata: {\"type\":\"content_block_stop\",\"index\":1}\n\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":3}}\n\ndata: {\"type\":\"message_stop\"}\n\n";

    // REQ-AST-001: Anthropic is asked at /messages with its own key header, version and betas, and its stream is read.
    #[tokio::test]
    async fn anthropic_is_spoken_to_natively() {
        let (port, seen) = fake_server(ANTHROPIC_SSE, false).await;
        let b = HttpBackend::new(
            &format!("http://127.0.0.1:{port}/v1"),
            "sk-ant-test",
            Duration::from_secs(5),
        )
        .unwrap()
        .native();
        let mut req = request();
        req.model = "claude-opus-5-5".into();
        let mut heard = String::new();
        let c = b.stream(&req, |t| heard.push_str(t)).await.unwrap();
        assert_eq!((c.text.as_str(), heard.as_str()), ("Hello.", "Hello."));
        assert_eq!(c.blocks.unwrap()[0]["signature"], "sig");
        assert_eq!(c.usage.unwrap().completion_tokens, 3);
        let head = seen.await.unwrap().to_ascii_lowercase();
        assert!(head.starts_with("post /v1/messages "), "{head}");
        assert!(head.contains("x-api-key: sk-ant-test"), "{head}");
        assert!(!head.contains("authorization:"), "{head}");
        assert!(head.contains("anthropic-version: 2026-10-21"), "{head}");
        assert!(head.contains("anthropic-beta: thinking-binding-controls-2026-08-01,server-side-fallback-2026-07-01"), "{head}");
        assert!(head.contains("\"block_binding\""), "{head}");
    }

    // REQ-SEC-001: no URL reaches a link-local address (a cloud metadata service), however it is spelt.
    #[tokio::test]
    async fn link_local_addresses_are_never_dialled() {
        let c = Connector::new().unwrap();
        for url in [
            "http://169.254.169.254/latest",
            "http://2852039166/",
            "http://169.254.0.1:8080/v1",
        ] {
            let e = c.dial(&Endpoint::parse(url).unwrap()).await.err().unwrap();
            assert!(e.to_string().contains("link-local"), "{url}: {e}");
        }
        // Loopback and the home network still work (a local model server, a speech server on the LAN).
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        assert!(
            c.dial(&Endpoint::parse(&format!("http://127.0.0.1:{port}/v1")).unwrap())
                .await
                .is_ok()
        );
    }

    const SSE: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n: PROCESSING\n\ndata: {\"choices\":[{\"delta\":{\"content\":\"Hel\"}}]}\n\ndata: {\"choices\":[{\"delta\":{\"content\":\"lo.\"}}]}\n\ndata: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":4,\"completion_tokens\":2,\"cost\":0.001}}\n\ndata: [DONE]\n\n";

    #[test]
    fn urls_parse() {
        let e = Endpoint::parse("https://openrouter.ai/api/v1/").unwrap();
        assert_eq!(
            (e.tls, e.host.as_str(), e.port, e.base.as_str()),
            (true, "openrouter.ai", 443, "/api/v1")
        );
        let l = Endpoint::parse("http://localhost:11434/v1").unwrap();
        assert_eq!((l.tls, l.port, l.base.as_str()), (false, 11434, "/v1"));
        assert_eq!(Endpoint::parse("http://h").unwrap().base, "");
        for (url, host) in [
            ("http://h", "h"),
            ("http://h:80/x", "h"),
            ("http://h:8080", "h:8080"),
            ("https://h:443", "h"),
            ("https://h:8443/v1", "h:8443"),
            ("https://h:80", "h:80"),
        ] {
            assert_eq!(Endpoint::parse(url).unwrap().host_header(), host, "{url}");
        }
        for bad in [
            "ftp://h",
            "h",
            "http://",
            "http://h:x",
            "http://a b",
            "http://x@evil.example.local",
            "http://evil.example#.local/",
            "http://evil.example?.local",
            "http://[::1]:8080",
            "http://h\u{e9}/",
        ] {
            assert!(Endpoint::parse(bad).is_err(), "{bad}");
        }
        // The plain-http rule cannot be passed with such a host.
        let d = Duration::from_secs(1);
        assert!(HttpBackend::new("http://evil.example#.local/v1", "", d).is_err());
    }

    #[test]
    fn plain_http_to_the_language_model_is_only_for_this_machine_and_the_home_network() {
        let d = Duration::from_secs(1);
        for ok in [
            "http://localhost:11434/v1",
            "http://127.0.0.1:8080/v1",
            "http://192.168.1.20:11434/v1",
            "http://ollama.local/v1",
        ] {
            assert!(HttpBackend::new(ok, "", d).is_ok(), "{ok}");
        }
        for bad in [
            "http://api.example.com/v1",
            "http://8.8.8.8/v1",
            "http://openrouter.ai/api/v1",
        ] {
            let e = HttpBackend::new(bad, "sk-secret", d).unwrap_err();
            assert!(e.contains("https://") && !e.contains("sk-secret"), "{e}");
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_streamed_reply_is_parsed_and_text_is_delivered_as_it_arrives() {
        let (port, server) = fake_server(SSE, false).await;
        let backend = HttpBackend::new(
            &format!("http://127.0.0.1:{port}/v1"),
            "sk-test",
            Duration::from_secs(10),
        )
        .unwrap();
        let mut pieces = Vec::new();
        let c = backend
            .stream(&request(), |t| pieces.push(t.to_owned()))
            .await
            .unwrap();
        assert_eq!(
            (c.text.as_str(), c.finish_reason.as_deref()),
            ("Hello.", Some("stop"))
        );
        assert_eq!(pieces, vec!["Hel", "lo."]);
        assert_eq!(c.usage.and_then(|u| u.cost_usd), Some(0.001));

        let seen = server.await.unwrap();
        assert!(
            seen.starts_with("POST /v1/chat/completions HTTP/1.1"),
            "{seen}"
        );
        assert!(
            seen.to_lowercase()
                .contains("authorization: bearer sk-test")
        );
        assert!(seen.contains("\"stream\":true") && seen.contains("\"max_tokens\":50"));
        // The port is part of the Host header when it is not the default one.
        assert!(
            seen.to_lowercase()
                .contains(&format!("host: 127.0.0.1:{port}\r\n")),
            "{seen}"
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_plain_json_reply_works_too() {
        const JSON: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{\"choices\":[{\"message\":{\"content\":\"Hi.\"},\"finish_reason\":\"stop\"}]}";
        let (port, _s) = fake_server(JSON, false).await;
        let backend = HttpBackend::new(
            &format!("http://127.0.0.1:{port}"),
            "",
            Duration::from_secs(10),
        )
        .unwrap();
        assert_eq!(backend.complete(&request()).await.unwrap().text, "Hi.");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn http_errors_surface_the_providers_message_without_leaking_anything() {
        const E401: &[u8] = b"HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{\"error\":{\"message\":\"No auth credentials found\"}}";
        let (port, _s) = fake_server(E401, false).await;
        let backend = HttpBackend::new(
            &format!("http://127.0.0.1:{port}"),
            "sk-secret",
            Duration::from_secs(10),
        )
        .unwrap();
        let err = backend.complete(&request()).await.unwrap_err();
        assert_eq!(err, LlmError::Provider("No auth credentials found".into()));
        assert!(
            !format!("{backend:?}").contains("sk-secret"),
            "the key must never be printed"
        );

        const E500: &[u8] =
            b"HTTP/1.1 500 Internal Server Error\r\nConnection: close\r\n\r\n<html>oops</html>";
        let (port2, _s2) = fake_server(E500, false).await;
        let b2 = HttpBackend::new(
            &format!("http://127.0.0.1:{port2}"),
            "",
            Duration::from_secs(10),
        )
        .unwrap();
        assert!(
            matches!(b2.complete(&request()).await, Err(LlmError::Provider(m)) if m.contains("500"))
        );
    }

    // REQ-SEC-001
    #[tokio::test(flavor = "current_thread")]
    async fn a_provider_that_echoes_the_key_does_not_get_it_into_the_error() {
        const ECHO: &[u8] = b"HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{\"error\":{\"message\":\"Bad key sk-secret-12345 for you\"}}";
        let (port, _s) = fake_server(ECHO, false).await;
        let backend = HttpBackend::new(
            &format!("http://127.0.0.1:{port}"),
            "sk-secret-12345",
            Duration::from_secs(10),
        )
        .unwrap();
        let err = backend.complete(&request()).await.unwrap_err();
        assert!(!err.to_string().contains("sk-secret-12345"), "{err}");
        assert!(err.to_string().contains("Bad key"), "{err}");
    }

    #[test]
    fn scrubbing_hides_the_key_clips_and_keeps_one_line() {
        assert_eq!(scrub("a sk-1 b", "sk-1", 100), "a *** b");
        assert_eq!(scrub("first\nsecond", "", 100), "first");
        assert_eq!(scrub(&"x".repeat(500), "k", 300).chars().count(), 301);
        // A key cut by the length limit must not survive as a prefix.
        let msg = format!("{}sk-abcdef", "x".repeat(295));
        assert!(!scrub(&msg, "sk-abcdef", 300).contains("sk-"));
    }

    // REQ-AST-011: a server that refuses `stream_options` is asked again without it, once, and remembered.
    #[tokio::test(flavor = "current_thread")]
    async fn a_server_that_refuses_the_usage_option_is_asked_again_without_it_and_remembered() {
        const REFUSED: &[u8] = b"HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{\"error\":{\"message\":\"Unrecognized request argument supplied: stream_options\"}}";
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let mut bodies = Vec::new();
            for n in 0..3 {
                let (mut s, _) = listener.accept().await.unwrap();
                let mut seen = Vec::new();
                let mut chunk = [0_u8; 4096];
                loop {
                    let k = s.read(&mut chunk).await.unwrap();
                    seen.extend_from_slice(&chunk[..k]);
                    let text = String::from_utf8_lossy(&seen).into_owned();
                    if k == 0 || text.contains("\"max_tokens\"") && text.ends_with('}') {
                        break;
                    }
                }
                bodies.push(String::from_utf8_lossy(&seen).into_owned());
                s.write_all(if n == 0 { REFUSED } else { SSE })
                    .await
                    .unwrap();
                let _ = s.shutdown().await;
            }
            bodies
        });
        let backend = HttpBackend::new(
            &format!("http://127.0.0.1:{port}"),
            "",
            Duration::from_secs(10),
        )
        .unwrap();
        assert_eq!(backend.complete(&request()).await.unwrap().text, "Hello.");
        assert_eq!(backend.complete(&request()).await.unwrap().text, "Hello.");
        let bodies = server.await.unwrap();
        assert!(
            bodies[0].contains("stream_options"),
            "first try asks for usage"
        );
        assert!(
            !bodies[1].contains("stream_options"),
            "the retry leaves it out"
        );
        assert!(
            !bodies[2].contains("stream_options"),
            "and so does the next request"
        );
    }

    #[test]
    fn only_a_refusal_that_reads_like_one_about_the_field_is_retried() {
        for m in [
            "Unrecognized request argument supplied: stream_options",
            "HTTP 400",
            "HTTP 422 Unprocessable",
            "extra fields not permitted: include_usage",
        ] {
            assert!(refuses_usage_option(m), "{m}");
        }
        for m in [
            "HTTP 401",
            "HTTP 429",
            "HTTP 500",
            "Bad key",
            "model not found",
        ] {
            assert!(!refuses_usage_option(m), "{m}");
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_stalled_provider_hits_the_deadline() {
        let (port, _s) = fake_server(SSE, true).await;
        let backend = HttpBackend::new(
            &format!("http://127.0.0.1:{port}"),
            "",
            Duration::from_millis(300),
        )
        .unwrap();
        let err = backend.complete(&request()).await.unwrap_err();
        assert!(matches!(err, LlmError::Transport(m) if m.contains("no complete response")));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_refused_connection_is_a_transport_error() {
        let port = {
            let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
            l.local_addr().unwrap().port()
        };
        let backend = HttpBackend::new(
            &format!("http://127.0.0.1:{port}"),
            "",
            Duration::from_secs(5),
        )
        .unwrap();
        assert!(matches!(
            backend.complete(&request()).await,
            Err(LlmError::Transport(_))
        ));
    }

    // REQ-AST-011: a stream that is cut before it finishes is an error the caller prices as billed.
    #[tokio::test(flavor = "current_thread")]
    async fn a_stream_cut_off_part_way_is_an_interrupted_answer() {
        const CUT: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {\"choices\":[{\"delta\":{\"content\":\"Hel\"}}]}\n\n";
        let (port, _s) = fake_server(CUT, false).await;
        let backend = HttpBackend::new(
            &format!("http://127.0.0.1:{port}/v1"),
            "",
            Duration::from_secs(10),
        )
        .unwrap();
        let err = backend.stream(&request(), |_| {}).await.unwrap_err();
        assert!(matches!(err, LlmError::Interrupted(_)), "{err}");
        assert!(err.may_be_billed());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_malformed_line_in_a_stream_is_an_interrupted_answer() {
        const BAD: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {not json\n\n";
        let (port, _s) = fake_server(BAD, false).await;
        let backend = HttpBackend::new(
            &format!("http://127.0.0.1:{port}/v1"),
            "",
            Duration::from_secs(10),
        )
        .unwrap();
        let err = backend.stream(&request(), |_| {}).await.unwrap_err();
        assert!(err.may_be_billed(), "{err}");
    }
}
