//! Rate and complexity limits for the Linear-compatible API (API-21).
//!
//! Every `/graphql` request draws on three leaky buckets, each refilling evenly over an hour:
//!
//! - requests per calling address (counted before authentication, so guessing keys is slow too);
//! - requests per person;
//! - query complexity per person, where a query's cost is estimated from its shape: 0.1 per
//!   scalar field, 1 per object, and everything inside a list multiplied by its `first`/`last`
//!   (50 when not given). One query may cost at most `max_complexity`.
//!
//! Each response reports the person's buckets in `X-RateLimit-Requests-*` and
//! `X-RateLimit-Complexity-*` headers (limit, remaining, and the epoch-millisecond time the
//! bucket is full again) and the query's cost in `X-Complexity`. A request over a limit gets
//! HTTP 429, a `Retry-After` header and an error of type `ratelimited`.
//!
//! The default budgets come from `TANGENT_API_REQUESTS_PER_HOUR`,
//! `TANGENT_API_COMPLEXITY_PER_HOUR`, `TANGENT_API_MAX_COMPLEXITY` and
//! `TANGENT_API_IP_REQUESTS_PER_HOUR`.
//!
//! Plans: a hosted service scales budgets by what the customer pays for; a self-hosted server
//! scales them by plans its operator defines in `TANGENT_API_PLANS` (JSON, see `Plans`), each
//! assigned to people by role, to OAuth apps, or to named people (an integration's account).
//! The plan in force is reported in `X-RateLimit-Plan` and by `rateLimitStatus`.

use async_graphql::parser::types::{DocumentOperations, ExecutableDocument, Selection, SelectionSet};
use async_graphql::{Name, Value};
use axum::http::{HeaderMap, HeaderValue};
use serde_json::Value as Json;
use std::collections::HashMap;
use std::sync::Mutex;

const HOUR_MS: f64 = 3_600_000.0;
/// List size assumed for a list field queried without `first` or `last`.
const DEFAULT_PAGE: f64 = 50.0;

#[derive(Clone, Debug)]
pub struct Limits {
    pub requests_per_hour: f64,
    pub complexity_per_hour: f64,
    pub max_complexity: f64,
    pub ip_requests_per_hour: f64,
}

/// The defaults allow a 250-item page of fully selected issues (about 11,000 points), which
/// SDKs routinely ask for.
impl Default for Limits {
    fn default() -> Self {
        Limits { requests_per_hour: 5_000.0, complexity_per_hour: 3_000_000.0, max_complexity: 25_000.0, ip_requests_per_hour: 10_000.0 }
    }
}

impl Limits {
    pub fn from_env() -> Self {
        let num = |k: &str, d: f64| std::env::var(k).ok().and_then(|v| v.trim().parse::<f64>().ok()).filter(|v| *v > 0.0).unwrap_or(d);
        let d = Limits::default();
        Limits {
            requests_per_hour: num("TANGENT_API_REQUESTS_PER_HOUR", d.requests_per_hour),
            complexity_per_hour: num("TANGENT_API_COMPLEXITY_PER_HOUR", d.complexity_per_hour),
            max_complexity: num("TANGENT_API_MAX_COMPLEXITY", d.max_complexity),
            ip_requests_per_hour: num("TANGENT_API_IP_REQUESTS_PER_HOUR", d.ip_requests_per_hour),
        }
    }
}

/// Operator-defined plans (`TANGENT_API_PLANS`), for example:
///
/// ```json
/// { "plans": { "light": { "requestsPerHour": 500, "complexityPerHour": 200000 },
///              "integration": { "requestsPerHour": 20000, "maxComplexity": 50000 } },
///   "roles": { "guest": "light" },
///   "oauth": "integration",
///   "people": { "ci-bot@example.com": "integration" } }
/// ```
///
/// A plan's missing budgets are the defaults. Who gets which plan, first match wins: a person
/// named in `people` (by email), then an OAuth app's token (`oauth`), then the caller's role
/// (`roles`: owner, admin, member, guest), else the defaults (plan `default`). The per-address
/// budget is checked before anyone is known, so it is the same for everyone.
#[derive(Clone, Debug, Default)]
pub struct Plans {
    pub plans: HashMap<String, Limits>,
    pub roles: HashMap<String, String>,
    pub oauth: Option<String>,
    /// Lower-cased email → plan.
    pub people: HashMap<String, String>,
}

impl Plans {
    /// Parse the JSON form, filling each plan's missing budgets from `base`. Every plan named in
    /// `roles`, `oauth` or `people` must be defined.
    pub fn parse(text: &str, base: &Limits) -> Result<Self, String> {
        let v: Json = serde_json::from_str(text).map_err(|e| format!("TANGENT_API_PLANS is not JSON: {e}"))?;
        let obj = v.as_object().ok_or("TANGENT_API_PLANS must be an object")?;
        for k in obj.keys() {
            if !["plans", "roles", "oauth", "people"].contains(&k.as_str()) {
                return Err(format!("TANGENT_API_PLANS has an unknown key `{k}`"));
            }
        }
        let mut plans = HashMap::new();
        for (name, p) in obj.get("plans").and_then(Json::as_object).into_iter().flatten() {
            if name == "default" {
                return Err("the plan name `default` is reserved for the TANGENT_API_* budgets".into());
            }
            let p = p.as_object().ok_or_else(|| format!("plan `{name}` must be an object"))?;
            let mut l = base.clone();
            for (k, v) in p {
                let n = v.as_f64().filter(|n| *n > 0.0).ok_or_else(|| format!("plan `{name}`: `{k}` must be a positive number"))?;
                match k.as_str() {
                    "requestsPerHour" => l.requests_per_hour = n,
                    "complexityPerHour" => l.complexity_per_hour = n,
                    "maxComplexity" => l.max_complexity = n,
                    _ => return Err(format!("plan `{name}`: unknown budget `{k}` (requestsPerHour, complexityPerHour, maxComplexity)")),
                }
            }
            plans.insert(name.clone(), l);
        }
        let known = |n: &str| if plans.contains_key(n) { Ok(n.to_string()) } else { Err(format!("TANGENT_API_PLANS names an undefined plan `{n}`")) };
        let map = |key: &str, lower: bool| -> Result<HashMap<String, String>, String> {
            let mut out = HashMap::new();
            for (k, v) in obj.get(key).and_then(Json::as_object).into_iter().flatten() {
                let plan = v.as_str().ok_or_else(|| format!("`{key}.{k}` must be a plan name"))?;
                out.insert(if lower { k.to_lowercase() } else { k.clone() }, known(plan)?);
            }
            Ok(out)
        };
        let roles = map("roles", false)?;
        for r in roles.keys() {
            if !["owner", "admin", "member", "guest"].contains(&r.as_str()) {
                return Err(format!("`roles.{r}`: roles are owner, admin, member and guest"));
            }
        }
        let people = map("people", true)?;
        let oauth = match obj.get("oauth") {
            None | Some(Json::Null) => None,
            Some(v) => Some(known(v.as_str().ok_or("`oauth` must be a plan name")?)?),
        };
        Ok(Plans { plans, roles, oauth, people })
    }

    /// `TANGENT_API_PLANS`, if set. An invalid value stops the server rather than silently
    /// giving everyone the defaults.
    pub fn from_env(base: &Limits) -> Self {
        match std::env::var("TANGENT_API_PLANS") {
            Ok(text) if !text.trim().is_empty() => Plans::parse(&text, base).unwrap_or_else(|e| panic!("{e}")),
            _ => Plans::default(),
        }
    }

    /// The plan for a caller: its name and budgets.
    pub fn choose<'a>(&'a self, base: &'a Limits, email: Option<&str>, role: Option<&str>, oauth: bool) -> (&'a str, &'a Limits) {
        let name = email
            .and_then(|e| self.people.get(&e.to_lowercase()))
            .or(if oauth { self.oauth.as_ref() } else { None })
            .or_else(|| role.and_then(|r| self.roles.get(r)));
        match name.and_then(|n| self.plans.get_key_value(n)) {
            Some((n, l)) => (n.as_str(), l),
            None => ("default", base),
        }
    }
}

/// What `rateLimitStatus` reports for a request: the plan and its buckets after this request.
#[derive(Clone, Debug)]
pub struct Status(pub Json);

impl Verdict {
    /// Linear's `RateLimitPayload` for this request.
    pub fn status(&self, caller: &str, plan: &str) -> Status {
        let limit = |kind: &str, s: Option<Snapshot>, requested: f64| {
            s.map(|s| {
                serde_json::json!({
                    "type": kind, "allowedAmount": s.limit, "remainingAmount": s.remaining.floor(),
                    "requestedAmount": requested, "period": HOUR_MS, "reset": s.reset as f64,
                })
            })
        };
        let limits: Vec<Json> = [limit("requestLimit", self.requests, 1.0), limit("complexityLimit", self.complexity, self.cost.ceil())].into_iter().flatten().collect();
        Status(serde_json::json!({ "identifier": caller, "kind": plan, "limits": limits }))
    }
}

/// How full a bucket is: `used` drains at `capacity` per hour.
#[derive(Clone, Copy)]
struct Bucket {
    used: f64,
    at: i64,
}

/// One bucket as reported in headers.
#[derive(Clone, Copy, Debug)]
pub struct Snapshot {
    pub limit: f64,
    pub remaining: f64,
    /// Epoch milliseconds when the bucket is full again.
    pub reset: i64,
}

#[derive(Default)]
pub struct Limiter {
    buckets: Mutex<HashMap<String, Bucket>>,
}

/// What a request may do, and how its buckets stand.
pub struct Verdict {
    pub allowed: bool,
    /// Seconds until the request would fit, when it does not.
    pub retry_after: i64,
    pub requests: Option<Snapshot>,
    pub complexity: Option<Snapshot>,
    pub cost: f64,
}

fn drained(b: Bucket, capacity: f64, now: i64) -> Bucket {
    let used = (b.used - capacity * (now - b.at).max(0) as f64 / HOUR_MS).max(0.0);
    Bucket { used, at: now }
}

fn snapshot(b: Bucket, capacity: f64, now: i64) -> Snapshot {
    Snapshot { limit: capacity, remaining: (capacity - b.used).max(0.0), reset: now + (b.used / capacity * HOUR_MS).ceil() as i64 }
}

/// Whole seconds, rounded up, at least one.
fn secs(ms: i64) -> i64 {
    ((ms + 999) / 1000).max(1)
}

/// Milliseconds until `amount` more fits in the bucket.
fn wait_ms(b: Bucket, capacity: f64, amount: f64) -> i64 {
    (((b.used + amount - capacity).max(0.0)) / capacity * HOUR_MS).ceil() as i64
}

impl Limiter {
    /// Take one request from `key`'s address bucket. `Err` carries the seconds to wait.
    pub fn take_address(&self, limits: &Limits, key: &str, now: i64) -> Result<(), i64> {
        let mut map = self.buckets.lock().unwrap_or_else(|e| e.into_inner());
        let k = format!("ip:{key}");
        let b = drained(map.get(&k).copied().unwrap_or(Bucket { used: 0.0, at: now }), limits.ip_requests_per_hour, now);
        if b.used + 1.0 > limits.ip_requests_per_hour {
            map.insert(k, b);
            return Err(secs(wait_ms(b, limits.ip_requests_per_hour, 1.0)));
        }
        map.insert(k, Bucket { used: b.used + 1.0, at: now });
        Self::prune(&mut map, limits, now);
        Ok(())
    }

    /// Take one request and `cost` complexity from `user`'s buckets, both or neither.
    pub fn take_user(&self, limits: &Limits, user: &str, cost: f64, now: i64) -> Verdict {
        let mut map = self.buckets.lock().unwrap_or_else(|e| e.into_inner());
        let (rk, ck) = (format!("req:{user}"), format!("cx:{user}"));
        let fresh = Bucket { used: 0.0, at: now };
        let r = drained(map.get(&rk).copied().unwrap_or(fresh), limits.requests_per_hour, now);
        let c = drained(map.get(&ck).copied().unwrap_or(fresh), limits.complexity_per_hour, now);
        let too_complex = cost > limits.max_complexity;
        let fits = !too_complex && r.used + 1.0 <= limits.requests_per_hour && c.used + cost <= limits.complexity_per_hour;
        let (r, c) = if fits { (Bucket { used: r.used + 1.0, at: now }, Bucket { used: c.used + cost, at: now }) } else { (r, c) };
        map.insert(rk, r);
        map.insert(ck, c);
        let retry_after = if fits || too_complex {
            0
        } else {
            secs(wait_ms(r, limits.requests_per_hour, 1.0).max(wait_ms(c, limits.complexity_per_hour, cost)))
        };
        Verdict {
            allowed: fits,
            retry_after,
            requests: Some(snapshot(r, limits.requests_per_hour, now)),
            complexity: Some(snapshot(c, limits.complexity_per_hour, now)),
            cost,
        }
    }

    /// Forget buckets that have drained, so the map stays the size of recent callers.
    fn prune(map: &mut HashMap<String, Bucket>, limits: &Limits, now: i64) {
        if map.len() < 10_000 {
            return;
        }
        let longest = limits.requests_per_hour.min(limits.complexity_per_hour).min(limits.ip_requests_per_hour).max(1.0);
        map.retain(|_, b| drained(*b, longest, now).used > 0.0);
    }
}

impl Verdict {
    /// The rate-limit headers for a response.
    pub fn headers(&self, h: &mut HeaderMap) {
        let mut set = |k: &'static str, v: String| {
            if let Ok(v) = HeaderValue::from_str(&v) {
                h.insert(k, v);
            }
        };
        if let Some(r) = self.requests {
            set("x-ratelimit-requests-limit", format!("{}", r.limit.floor()));
            set("x-ratelimit-requests-remaining", format!("{}", r.remaining.floor()));
            set("x-ratelimit-requests-reset", r.reset.to_string());
        }
        if let Some(c) = self.complexity {
            set("x-ratelimit-complexity-limit", format!("{}", c.limit.floor()));
            set("x-ratelimit-complexity-remaining", format!("{}", c.remaining.floor()));
            set("x-ratelimit-complexity-reset", c.reset.to_string());
        }
        set("x-complexity", format!("{}", self.cost.ceil()));
        if !self.allowed && self.retry_after > 0 {
            set("retry-after", self.retry_after.to_string());
        }
    }
}

// ---- query cost -------------------------------------------------------------------------

/// A request variable as a constant (unknown variables are null).
fn variable(name: Name, vars: &Json) -> Result<Value, ()> {
    Ok(vars.get(name.as_str()).cloned().and_then(|j| Value::from_json(j).ok()).unwrap_or(Value::Null))
}

fn as_number(v: Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        _ => None,
    }
}

fn set_cost(set: &SelectionSet, doc: &ExecutableDocument, vars: &Json, depth: usize) -> f64 {
    if depth > 64 {
        return 0.0;
    }
    let mut total = 0.0;
    for item in &set.items {
        total += match &item.node {
            Selection::Field(f) => {
                let f = &f.node;
                if f.selection_set.node.items.is_empty() {
                    0.1
                } else {
                    let page = f.arguments.iter().find(|(n, _)| n.node == "first" || n.node == "last").and_then(|(_, v)| v.node.clone().into_const_with(|n| variable(n, vars)).ok().and_then(as_number));
                    let names: Vec<&Name> = f.selection_set.node.items.iter().filter_map(|s| if let Selection::Field(x) = &s.node { Some(&x.node.name.node) } else { None }).collect();
                    let is_list = page.is_some() || names.iter().any(|n| *n == "nodes" || *n == "edges");
                    let times = if is_list { page.unwrap_or(DEFAULT_PAGE).clamp(1.0, 250.0) } else { 1.0 };
                    // A list costs as many of its objects as it may return.
                    1.0 + times * set_cost(&f.selection_set.node, doc, vars, depth + 1)
                }
            }
            Selection::FragmentSpread(s) => doc.fragments.get(&s.node.fragment_name.node).map(|fr| set_cost(&fr.node.selection_set.node, doc, vars, depth + 1)).unwrap_or(0.0),
            Selection::InlineFragment(i) => set_cost(&i.node.selection_set.node, doc, vars, depth + 1),
        };
    }
    total
}

/// The estimated cost of running `operation` (or the only operation) of `doc`.
pub fn cost(doc: &ExecutableDocument, operation: Option<&str>, vars: &Json) -> f64 {
    let op = match (&doc.operations, operation) {
        (DocumentOperations::Single(op), _) => Some(op),
        (DocumentOperations::Multiple(ops), Some(name)) => ops.get(&Name::new(name)),
        (DocumentOperations::Multiple(ops), None) => ops.values().next(),
    };
    op.map(|op| set_cost(&op.node.selection_set.node, doc, vars, 0)).unwrap_or(0.0).max(1.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_graphql::parser::parse_query;
    use serde_json::json;

    fn of(q: &str, vars: Json) -> f64 {
        cost(&parse_query(q).unwrap(), None, &vars)
    }

    #[test]
    fn cost_grows_with_page_size_and_depth() {
        // One object with two scalars.
        assert!((of("{ viewer { id name } }", json!({})) - 1.2).abs() < 1e-9);
        // 50 issues by default, 10 when asked.
        let fifty = of("{ issues { nodes { id title } } }", json!({}));
        let ten = of("query($n: Int) { issues(first: $n) { nodes { id title } } }", json!({"n": 10}));
        assert!(fifty > ten * 4.0, "{fifty} vs {ten}");
        // Nested lists multiply.
        let nested = of("{ teams(first: 10) { nodes { issues(first: 10) { nodes { id } } } } }", json!({}));
        assert!(nested > 100.0, "{nested}");
        // Fragments count where they are spread.
        let frag = of("{ issues(first: 10) { nodes { ...F } } } fragment F on Issue { id title }", json!({}));
        assert!((frag - ten).abs() < 1e-9, "{frag} vs {ten}");
    }

    #[test]
    fn buckets_drain_over_the_hour() {
        let limits = Limits { requests_per_hour: 2.0, complexity_per_hour: 100.0, max_complexity: 60.0, ip_requests_per_hour: 3.0 };
        let l = Limiter::default();
        assert!(l.take_user(&limits, "u", 10.0, 0).allowed);
        assert!(l.take_user(&limits, "u", 10.0, 0).allowed);
        let v = l.take_user(&limits, "u", 10.0, 0);
        assert!(!v.allowed && v.retry_after == 1800, "half an hour frees one request: {}", v.retry_after);
        assert!(l.take_user(&limits, "u", 10.0, 1_800_000).allowed);
        assert!(!l.take_user(&limits, "v", 61.0, 0).allowed, "one query may not exceed max_complexity");
        for _ in 0..3 {
            assert!(l.take_address(&limits, "1.2.3.4", 0).is_ok());
        }
        assert_eq!(l.take_address(&limits, "1.2.3.4", 0), Err(1200));
    }
}
