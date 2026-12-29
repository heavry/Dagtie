use crate::account::{Account, Ticket};
use curl::{
    easy::{Easy2, Handler, List, WriteError},
    multi::Multi,
};
use rust_agent_cli_dev::{
    billing::{Budget, Kind},
    context::Profile,
    protocol::{Failure, Usage},
    runner::Provider,
    stream::{Decoder, MAX_BYTES, Reply},
    team::RouteRef,
};
use serde_json::Value;
use signal_hook::{consts::TERM_SIGNALS, flag};
use std::{
    collections::BTreeSet,
    env,
    net::SocketAddr,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

#[derive(Default)]
pub struct Options {
    pub vars: Option<(String, String)>,
    pub retries: Option<u32>,
    pub output: Option<u64>,
    pub budget: Option<Budget>,
}

fn variable(name: &str) -> Option<String> {
    let mut bytes = name.bytes();
    if !matches!(bytes.next(), Some(b'A'..=b'Z' | b'_'))
        || !bytes.all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'_')
    {
        return None;
    }
    env::var(name).ok()
}

fn valid_url(url: &str) -> bool {
    let Some((scheme, rest)) = url.split_once("://") else {
        return false;
    };
    let Some((authority, path)) = rest.split_once('/') else {
        return false;
    };
    if url.len() > 2048
        || !(path == "chat/completions" || path.ends_with("/chat/completions"))
        || path.split('/').any(|s| {
            matches!(s, "" | "." | "..")
                || !s
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"_.-~".contains(&c))
        })
    {
        return false;
    }
    if let Ok(addr) = authority.parse::<SocketAddr>() {
        return addr.port() != 0
            && (scheme == "https" || (scheme == "http" && addr.ip().is_loopback()));
    }
    if scheme != "https" {
        return false;
    }
    let host = match authority.split_once(':') {
        Some((host, port))
            if !port.is_empty()
                && port.bytes().all(|b| b.is_ascii_digit())
                && port.parse::<u16>().is_ok_and(|n| n != 0) =>
        {
            host
        }
        Some(_) => return false,
        None => authority,
    };
    host.len() <= 253
        && host.split('.').all(|s| {
            !s.is_empty()
                && s.len() <= 63
                && !s.starts_with('-')
                && !s.ends_with('-')
                && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

struct Endpoint {
    url: String,
    key: String,
}

impl Endpoint {
    fn load(endpoint: &str, secret: &str) -> Result<Self, &'static str> {
        let url = variable(endpoint)
            .filter(|s| valid_url(s))
            .ok_or("invalid endpoint reference or URL")?;
        let key = variable(secret)
            .filter(|s| {
                (8..=512).contains(&s.len())
                    && s.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-._~+/=".contains(&b))
            })
            .ok_or("invalid credential reference or value")?;

        if url.contains(&key) || env::var_os("SSLKEYLOGFILE").is_some() {
            return Err("invalid HTTP environment");
        }
        Ok(Self { url, key })
    }
}

fn protected_values(endpoints: &[Endpoint]) -> impl Iterator<Item = &str> {
    endpoints.iter().flat_map(|e| {
        [
            e.key.as_str(),
            e.url.strip_suffix("/chat/completions").unwrap_or(&e.url),
        ]
    })
}

fn stop_flag() -> Result<Arc<AtomicBool>, &'static str> {
    let stop = Arc::new(AtomicBool::new(false));
    for &signal in TERM_SIGNALS {
        flag::register(signal, stop.clone()).map_err(|_| "cannot install cancellation handler")?;
    }
    Ok(stop)
}

struct Spending {
    budget: Budget,
    input_limit: u64,
    ceiling: u64,
    remaining: u64,
}

impl Spending {
    fn new(budget: Budget, p: &Profile) -> Result<Self, &'static str> {
        let remaining = budget
            .project_nusd
            .into_iter()
            .chain(budget.model_nusd.get(&p.model).copied())
            .min()
            .ok_or("missing HTTP spending limit")?;
        // Use the declared service bound, never a local tokenizer estimate, for admission.
        let input_limit = p.service_input_limit()?;
        let ceiling = budget.ceiling(p)?.ok_or("missing HTTP model rate")?;
        if ceiling > remaining {
            return Err("HTTP budget cannot cover one request");
        }
        Ok(Self {
            budget,
            input_limit,
            ceiling,
            remaining,
        })
    }
}

struct Meter {
    account: Account,
    profile: Profile,
    kind: Kind,
    ticket: Option<Ticket>,
}

pub struct Http {
    meter: Option<Meter>,
    spending: Option<Spending>,
    endpoints: Arc<Vec<Endpoint>>,
    route: usize,
    model: String,
    output: u64,
    retries: u32,
    retry_after: Option<Duration>,
    deadline: Instant,
    stop: Arc<AtomicBool>,
    transport_started: bool,
    cancel_file: Option<std::path::PathBuf>,
}

pub(crate) fn valid_model(model: &str, output: u64) -> bool {
    (1..=262144).contains(&output)
        && (1..=256).contains(&model.len())
        && model
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._/:@+".contains(&b))
}

impl Options {
    pub fn open(
        self,
        model: &str,
        timeout: Duration,
        profile: Option<&Profile>,
    ) -> Result<Http, &'static str> {
        let (endpoint, secret) = self.vars.ok_or("HTTP options require --http")?;
        let auth = Endpoint::load(&endpoint, &secret)?;
        let output = self.output.unwrap_or(512);
        let retries = self.retries.unwrap_or(0);
        if !valid_model(model, output) || retries > 2 || model.contains(&auth.key) {
            return Err("invalid HTTP model, limits or environment");
        }
        let spending = if let Some(b) = self.budget {
            let p = profile.ok_or("HTTP budget requires --context")?;
            if retries != 0 || model != p.model || output != p.output {
                return Err("HTTP budget requires matching profile and no retries");
            }
            Some(Spending::new(b, p)?)
        } else {
            None
        };
        Ok(Http {
            meter: None,
            spending,
            endpoints: Arc::new(vec![auth]),
            route: 0,
            model: model.into(),
            output,
            retries,
            retry_after: None,
            deadline: Instant::now() + timeout,
            stop: stop_flag()?,
            transport_started: false,
            cancel_file: None,
        })
    }
}

pub struct Team {
    endpoints: Arc<Vec<Endpoint>>,
    routes: Vec<RouteRef>,
    stop: Arc<AtomicBool>,
    account: Option<Account>,
}

pub fn team(
    vars: Option<(String, String)>,
    routes: &[RouteRef],
    spec: &mut rust_agent_cli_dev::team::Spec,
) -> Result<Team, &'static str> {
    let endpoints = if let Some((url, key)) = vars {
        if !routes.is_empty() {
            return Err("conflicting HTTP routes");
        }
        vec![Endpoint::load(&url, &key)?]
    } else {
        let mut expected: BTreeSet<_> = spec
            .plan
            .agents
            .iter()
            .map(|a| (false, &a.model))
            .chain(spec.coordination.iter().map(|c| (true, &c.model)))
            .collect();
        if routes.is_empty()
            || routes.len() != expected.len()
            || routes
                .iter()
                .any(|r| !expected.remove(&(r.summary, &r.model)))
        {
            return Err("expected exactly one route per worker model and enabled summary");
        }
        routes
            .iter()
            .map(|r| Endpoint::load(&r.url_env, &r.key_env))
            .collect::<Result<Vec<_>, _>>()?
    };
    let plan = serde_json::to_string(&(&spec, routes)).map_err(|_| "invalid plan")?;
    if protected_values(&endpoints).any(|s| plan.contains(s))
        || endpoints.iter().any(|a| {
            endpoints
                .iter()
                .any(|b| a.url.contains(&b.key) || (a.url != b.url && a.key == b.key))
        })
        || spec
            .profiles
            .values()
            .any(|p| !valid_model(&p.model, p.output))
    {
        return Err("invalid HTTP team model, credential routing or sensitive plan content");
    }
    let account = spec.account.as_deref().map(Account::open).transpose()?;
    if spec.coordination.is_some() && account.is_none() {
        return Err("team summary requires --account");
    }
    if let Some(a) = &account {
        for model in spec
            .plan
            .agents
            .iter()
            .map(|a| &a.model)
            .chain(spec.coordination.iter().map(|c| &c.model))
        {
            let rate = a.policy.rates.get(model).ok_or("missing account rate")?;
            if spec
                .budget
                .rates
                .insert(model.clone(), *rate)
                .is_some_and(|prior| prior != *rate)
            {
                return Err("team and account rates disagree");
            }
        }
    }
    Ok(Team {
        endpoints: Arc::new(endpoints),
        routes: routes.to_vec(),
        stop: stop_flag()?,
        account,
    })
}

impl rust_agent_cli_dev::worker::Remote for Team {
    fn sensitive(&self, text: &str) -> bool {
        protected_values(&self.endpoints).any(|v| text.contains(v))
    }
    fn provider(
        &self,
        p: &Profile,
        deadline: Instant,
        cancel: std::path::PathBuf,
        kind: Kind,
    ) -> Result<Option<rust_agent_cli_dev::worker::RemoteProvider>, &'static str> {
        let route = if self.routes.is_empty() {
            0
        } else {
            self.routes
                .iter()
                .position(|r| r.model == p.model && r.summary == (kind == Kind::Summary))
                .ok_or("model route not authorized")?
        };
        let mut http = Http {
            meter: None,
            endpoints: self.endpoints.clone(),
            route,
            stop: self.stop.clone(),
            model: p.model.clone(),
            output: p.output,
            deadline,
            transport_started: false,
            cancel_file: Some(cancel),
            spending: None,
            retries: 0,
            retry_after: None,
        };
        if let Some(a) = &self.account {
            http.bind(a.clone(), p, kind);
            if !http.reserve()? {
                return Ok(None);
            }
        }
        Ok(Some(Box::new(http)))
    }
}

#[derive(Default)]
struct Body {
    bytes: Vec<u8>,
    received: usize,
    headers_done: bool,
    retry_after: Option<Duration>,
}

impl Handler for Body {
    fn header(&mut self, data: &[u8]) -> bool {
        if data.starts_with(b"HTTP/") {
            self.headers_done = false;
            self.retry_after = None;
        } else if data == b"\r\n" || data == b"\n" {
            self.headers_done = true;
        } else if data
            .get(..12)
            .is_some_and(|s| s.eq_ignore_ascii_case(b"Retry-After:"))
        {
            // Do not retry sooner than requested, including unrecognised HTTP dates.
            self.retry_after = Some(
                std::str::from_utf8(&data[12..])
                    .ok()
                    .and_then(|s| s.trim().parse().ok())
                    .map(Duration::from_secs)
                    .unwrap_or(Duration::MAX),
            );
        }
        true
    }
    fn write(&mut self, data: &[u8]) -> Result<usize, WriteError> {
        self.received += data.len();
        if self.received > MAX_BYTES {
            return Ok(0);
        }
        self.bytes.extend_from_slice(data);
        Ok(data.len())
    }
}

fn transport(e: curl::Error) -> Failure {
    if e.is_operation_timedout() {
        Failure::Timeout
    } else {
        Failure::Transport
    }
}

impl Http {
    pub fn bind(&mut self, account: Account, profile: &Profile, kind: Kind) {
        self.meter = Some(Meter {
            account,
            profile: profile.clone(),
            kind,
            ticket: None,
        });
    }
    pub fn reserve(&mut self) -> Result<bool, &'static str> {
        if let Some(m) = &mut self.meter
            && m.ticket.is_none()
        {
            m.ticket = m.account.reserve(&m.profile, m.kind)?;
            return Ok(m.ticket.is_some());
        }
        Ok(true)
    }
    pub fn sensitive(&self, text: &str) -> bool {
        protected_values(&self.endpoints).any(|v| text.contains(v))
    }
    fn request(&self, req: &str) -> Result<Easy2<Body>, curl::Error> {
        let mut easy = Easy2::new(Body::default());
        let endpoint = &self.endpoints[self.route];
        easy.url(&endpoint.url)?;
        easy.proxy("")?;
        easy.follow_location(false)?;
        easy.ssl_verify_host(true)?;
        easy.ssl_verify_peer(true)?;
        easy.timeout(
            self.deadline
                .saturating_duration_since(Instant::now())
                .max(Duration::from_millis(1)),
        )?;
        let mut headers = List::new();
        headers.append("Content-Type: application/json")?;
        headers.append("Accept: text/event-stream")?;
        headers.append("Expect:")?;
        headers.append(&format!("Authorization: Bearer {}", endpoint.key))?;
        easy.http_headers(headers)?;
        easy.post_fields_copy(req.as_bytes())?;
        Ok(easy)
    }
}

impl Provider for Http {
    fn settle(&mut self, usage: Option<Usage>, needs_followup: bool) -> Result<(), Failure> {
        if let Some(m) = &mut self.meter {
            let bound = m
                .profile
                .service_input_limit()
                .map_err(|_| Failure::Budget)?;
            if usage.is_some_and(|u| u.input > bound || u.output > self.output) {
                return Err(Failure::Budget);
            }
            m.ticket
                .take()
                .ok_or(Failure::Budget)?
                .settle(usage)
                .map_err(|_| Failure::Budget)?;
        }
        let Some(s) = &mut self.spending else {
            return Ok(());
        };
        if usage.is_some_and(|u| u.input > s.input_limit || u.output > self.output) {
            return Err(Failure::Budget);
        }
        let price = s
            .budget
            .price(&self.model, usage)
            .map_err(|_| Failure::Budget)?;
        if let Some(cost) = price {
            s.remaining = s.remaining.checked_sub(cost).ok_or(Failure::Budget)?;
        }
        if needs_followup
            && (price.is_none()
                || s.remaining < s.ceiling
                || !self.reserve().map_err(|_| Failure::Budget)?)
        {
            return Err(Failure::Budget);
        }
        Ok(())
    }

    fn transport_started(&self) -> bool {
        self.transport_started
    }
    fn is_http(&self) -> bool {
        true
    }
    fn cancelled(&self) -> bool {
        self.stop.load(Ordering::Relaxed) || self.cancel_file.as_ref().is_some_and(|p| p.exists())
    }
    fn retry_delay(&self, retries: u32) -> Option<Duration> {
        if retries >= self.retries {
            return None;
        }
        Some(
            self.retry_after
                .unwrap_or_default()
                .max(Duration::from_millis(250 << retries)),
        )
    }
    fn complete(
        &mut self,
        req: &Value,
        emit: &mut dyn FnMut(&str) -> Result<(), Failure>,
    ) -> Result<Reply, Failure> {
        if req["model"] != self.model || req["stream"] != true {
            return Err(Failure::InvalidPlan);
        }
        let mut req = req.clone();
        req.as_object_mut()
            .ok_or(Failure::InvalidPlan)?
            .remove("max_completion_tokens");
        req["max_tokens"] = self.output.into();
        self.retry_after = None;
        let req = req.to_string();
        if self.sensitive(&req) {
            return Err(Failure::Permission);
        }
        if !self.reserve().map_err(|_| Failure::Budget)? {
            return Err(Failure::Budget);
        }
        let multi = Multi::new();
        let mut handle = multi
            .add2(self.request(&req).map_err(transport)?)
            .map_err(|_| Failure::Transport)?;
        let mut decoder = Decoder::default();
        let mut pending = String::new();
        self.transport_started = false;
        loop {
            if self.cancelled() {
                return Err(Failure::Cancelled);
            }
            if Instant::now() >= self.deadline {
                return Err(Failure::Timeout);
            }
            if !self.transport_started
                && let Some(m) = &mut self.meter
            {
                m.ticket
                    .as_mut()
                    .ok_or(Failure::Budget)?
                    .start()
                    .map_err(|_| Failure::Budget)?;
            }
            self.transport_started = true;
            let active = multi.perform().map_err(|_| Failure::Transport)?;
            let code = handle.response_code().map_err(transport)?;
            if handle.get_ref().headers_done && code >= 200 && code != 200 {
                self.retry_after = handle.get_ref().retry_after;
                return Err(match code {
                    401 | 403 => Failure::Authentication,
                    429 => Failure::RateLimited,
                    500 | 502 | 503 | 504 => Failure::Server,
                    _ => Failure::HttpStatus,
                });
            }
            if handle.get_ref().received > MAX_BYTES {
                return Err(Failure::Limit);
            }
            if active == 0 {
                let mut result = None;
                multi.messages(|m| result = m.result_for2(&handle));
                result.ok_or(Failure::Transport)?.map_err(transport)?;
            }
            if !handle.get_ref().bytes.is_empty() {
                if code != 200
                    || !handle.content_type().map_err(transport)?.is_some_and(|s| {
                        s.split(';')
                            .next()
                            .unwrap_or("")
                            .trim()
                            .eq_ignore_ascii_case("text/event-stream")
                    })
                {
                    return Err(Failure::Stream);
                }
                let bytes = std::mem::take(&mut handle.get_mut().bytes);
                let reply = decoder.feed(&bytes, Some(&self.model), &mut |part| {
                    // Withhold a possible key prefix across deltas if a server echoes credentials.
                    pending.extend(
                        part.chars()
                            .filter(|c| !c.is_control() || matches!(c, '\n' | '\t')),
                    );
                    if self.sensitive(&pending) {
                        return Err(Failure::Stream);
                    }
                    let keep = protected_values(&self.endpoints)
                        .filter_map(|v| {
                            (1..v.len().min(pending.len() + 1))
                                .rev()
                                .find(|&n| pending.ends_with(&v[..n]))
                        })
                        .max()
                        .unwrap_or(0);
                    let end = pending.len() - keep;
                    if end > 0 {
                        emit(&pending[..end])?;
                        pending.drain(..end);
                    }
                    Ok(())
                })?;
                if let Some(reply) = reply {
                    if self.sensitive(&reply.text)
                        || reply.calls.iter().any(|c| {
                            [&c.id, &c.name, &c.arguments]
                                .iter()
                                .any(|s| self.sensitive(s))
                        })
                    {
                        return Err(Failure::Stream);
                    }
                    if !pending.is_empty() {
                        emit(&pending)?;
                    }
                    return Ok(reply);
                }
            }
            if active == 0 {
                return Err(Failure::Stream);
            }
            multi
                .wait(&mut [], Duration::from_millis(40))
                .map_err(|_| Failure::Transport)?;
        }
    }
}

#[cfg(feature = "acp")]
pub struct MixedHttp {
    endpoints: Arc<Vec<Endpoint>>,
    agents: Vec<String>,
    stop: Arc<AtomicBool>,
    account: Account,
}

#[cfg(feature = "acp")]
impl MixedHttp {
    pub fn open(
        routes: &[(String, String, String)],
        profiles: &std::collections::BTreeMap<String, Profile>,
        account: &str,
        protected_plan: &str,
        stop: Arc<AtomicBool>,
    ) -> Result<Self, &'static str> {
        let expected: BTreeSet<_> = profiles.keys().cloned().collect();
        if routes.len() != expected.len()
            || routes.iter().map(|r| r.0.clone()).collect::<BTreeSet<_>>() != expected
        {
            return Err("expected one route per HTTP agent");
        }
        let endpoints = routes
            .iter()
            .map(|r| Endpoint::load(&r.1, &r.2))
            .collect::<Result<Vec<_>, _>>()?;
        if protected_values(&endpoints).any(|s| protected_plan.contains(s))
            || endpoints.iter().any(|a| {
                endpoints
                    .iter()
                    .any(|b| a.url.contains(&b.key) || (a.url != b.url && a.key == b.key))
            })
            || profiles.values().any(|p| !valid_model(&p.model, p.output))
        {
            return Err("invalid HTTP mixed routes or sensitive plan");
        }
        let account = Account::open(account)?;
        for p in profiles.values() {
            if account.policy.ceiling(p)?.is_none() {
                return Err("missing HTTP account model rate");
            }
        }
        Ok(Self {
            endpoints: Arc::new(endpoints),
            agents: routes.iter().map(|r| r.0.clone()).collect(),
            stop,
            account,
        })
    }

    pub fn sensitive(&self, text: &str) -> bool {
        protected_values(&self.endpoints).any(|v| text.contains(v))
    }

    pub fn ready(&self) -> Result<bool, &'static str> {
        self.account.ready()
    }

    pub fn provider(
        &self,
        agent: &str,
        p: &Profile,
        deadline: Instant,
        cancel_file: std::path::PathBuf,
    ) -> Result<Option<Http>, &'static str> {
        let route = self
            .agents
            .iter()
            .position(|a| a == agent)
            .ok_or("HTTP agent route not authorized")?;
        let mut http = Http {
            meter: None,
            endpoints: self.endpoints.clone(),
            route,
            stop: self.stop.clone(),
            model: p.model.clone(),
            output: p.output,
            deadline,
            transport_started: false,
            cancel_file: Some(cancel_file),
            spending: None,
            retries: 0,
            retry_after: None,
        };
        http.bind(self.account.clone(), p, Kind::Worker);
        if !http.reserve()? {
            return Ok(None);
        }
        Ok(Some(http))
    }
}

#[cfg(test)]
mod tests {
    use super::valid_url;

    #[test]
    fn restrict_authority_and_protocol_before_connecting() {
        for url in [
            "https://host.invalid/v1/chat/completions",
            "https://host.invalid:8443/tenant/v1/chat/completions",
            "http://127.0.0.1:12345/chat/completions",
            "http://[::1]:12345/chat/completions",
        ] {
            assert!(valid_url(url));
        }
        for url in [
            "http://host.invalid/v1/chat/completions",
            "http://127.0.0.1.evil.invalid:1234/chat/completions",
            "https://host.invalid:0/chat/completions",
            "https://user@host.invalid/chat/completions",
            "https://host.invalid/a/%2e%2e/chat/completions",
            "https://host.invalid/chat/completions#x",
            "https://host.invalid/v1",
            "file:///chat/completions",
        ] {
            assert!(!valid_url(url));
        }
    }
}
