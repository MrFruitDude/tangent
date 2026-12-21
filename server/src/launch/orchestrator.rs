//! A launch from Launch to Ready: the address first (the tunnel and its name, the team's own
//! domain if it brought one), then the target starts the server, the server claims its code and
//! gets its whole configuration, and the launch is ready once the address answers. A tick
//! follows every launch in flight, so a launch host restart picks up where it was.
//!
//! - `POST /api/launch/claim` `{code}`: once. The answer holds the relay client's secret and the
//!   tunnel token, read now and handed over in this answer only; a second claim is refused.
//! - `GET /launch/run.sh`, `/launch/run.ps1`, `/launch/aws-template.yaml`.

use super::LaunchHost;
use super::store::{self, Launch, set_step, steps_for};
use super::targets;
use crate::audit::{self, Origin};
use crate::auth::Email;
use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde_json::{Value as Json, json};

/// A launch not claimed this long after it started has stopped; the person can start it again.
pub const CLAIM_TIMEOUT_MS: i64 = 45 * 60 * 1000;

fn seal(host: &LaunchHost, id: &str, plain: &str) -> Option<String> {
    let key = crate::connections::key(&host.store).ok()?;
    crate::connections::seal(&key, &format!("launch:{id}"), plain.as_bytes()).ok()
}

pub fn open(host: &LaunchHost, id: &str, sealed: &str) -> Option<String> {
    let key = crate::connections::key(&host.store).ok()?;
    crate::connections::open_sealed(&key, &format!("launch:{id}"), sealed).ok().and_then(|b| String::from_utf8(b).ok())
}

pub fn seal_for(host: &LaunchHost, id: &str, plain: &str) -> Option<String> {
    seal(host, id, plain)
}

fn hosts(host: &LaunchHost, l: &Launch) -> Vec<String> {
    let shared = host.config().shared_host(&l.slug);
    match &l.address {
        store::Address::Custom { hostname } => vec![hostname.clone(), shared],
        store::Address::Shared => vec![shared],
    }
}

/// The address people open: the team's own name, else the shared one.
pub fn url_of(host: &LaunchHost, l: &Launch) -> String {
    format!("https://{}", hosts(host, l)[0])
}

/// The person's access to the launch's target, read when it is needed.
pub async fn access_token(host: &LaunchHost, l: &Launch) -> Option<String> {
    match l.target.as_deref() {
        Some("gcp") => super::google::token_for(host, &l.owner_email, super::google::CLOUD_SCOPE).await,
        Some("railway") => l.target_token.as_deref().and_then(|t| open(host, &l.id, t)),
        _ => None,
    }
}

fn log(host: &LaunchHost, kind: &str, l: &Launch, data: Json) {
    let now = host.store.now_ms();
    let _ = host.store.with_conn(|c| audit::log(c, &Origin::default(), now, kind, None, Some(("launch", &l.id)), data));
}

/// Starts (or starts again after a failure) a launch whose screens are filled in.
pub async fn start(host: &LaunchHost, mut l: Launch) -> Result<Launch, String> {
    if l.status == "launching" || l.status == "ready" {
        return Ok(l);
    }
    let target = l.target.clone().ok_or("Pick where it runs first.")?;
    let info = targets::info(host, &target).ok_or("Pick where it runs first.")?;
    if info.unavailable.is_some() {
        return Err("That place isn't available on this launch host.".into());
    }
    let cf = super::cloudflare::client(host).ok_or("This launch host has no Cloudflare account set up for addresses.")?;
    let now = host.store.now_ms();
    let code = store::random_code(24);
    l.status = "launching".into();
    l.code_hash = Some(crate::store::hash_token(&code));
    l.pending_code = seal(host, &l.id, &code);
    l.claimed_ms = None;
    l.error = None;
    l.relay_client_id = None;
    l.relay_secret_hash = None;
    l.steps = set_step(&steps_for(Some(&target)), "server", "running", None);
    l.target_state = merge(&l.target_state, json!({ "action": null }));
    host.store.with_conn(|c| store::save(c, &l, now, None)).map_err(|_| "Couldn't save the launch. Try again.".to_string())?;
    log(host, "launch.started", &l, json!({ "target": target, "team": l.team_name }));

    match run(host, &cf, &mut l, &code).await {
        Ok(()) => Ok(host.store.with_conn(|c| store::read(c, &l.id)).ok().flatten().unwrap_or(l)),
        Err(reason) => Ok(fail(host, &l.id, &reason).unwrap_or(l)),
    }
}

fn merge(state: &Json, patch: Json) -> Json {
    let mut s = if state.is_object() { state.clone() } else { json!({}) };
    if let (Some(o), Some(p)) = (s.as_object_mut(), patch.as_object()) {
        for (k, v) in p {
            if v.is_null() {
                o.remove(k);
            } else {
                o.insert(k.clone(), v.clone());
            }
        }
    }
    s
}

async fn run(host: &LaunchHost, cf: &super::cloudflare::Cloudflare<'_>, l: &mut Launch, code: &str) -> Result<(), String> {
    let address_failed = |e: crate::outbound::OutboundError| format!("Cloudflare didn't set up the address ({}). Try again in a minute.", e.status_only());
    // The address first: the server's tunnel needs its routes the moment it connects.
    let names = hosts(host, l);
    let shared = host.config().shared_host(&l.slug);
    let tunnel = cf.create_tunnel(&format!("tangent-{}-{}", l.slug, l.id)).await.map_err(address_failed)?;
    cf.route_tunnel(&tunnel, &names).await.map_err(address_failed)?;
    cf.point_name(&shared, &tunnel).await.map_err(address_failed)?;
    l.custom_hostname_id = match &l.address {
        store::Address::Custom { hostname } => Some(cf.add_custom_hostname(hostname, &shared).await.map_err(address_failed)?),
        store::Address::Shared => None,
    };
    l.tunnel_id = Some(tunnel);
    l.steps = set_step(&l.steps, "address", "running", Some(&names[0]));
    let now = host.store.now_ms();
    host.store.with_conn(|c| store::save(c, l, now, None)).map_err(|_| "Couldn't save the launch. Try again.".to_string())?;

    let token = access_token(host, l).await;
    let mut cx = targets::Context { host, launch: l.clone(), code: code.to_string(), access_token: token };
    let action = targets::deploy(&mut cx).await?;
    if let Some(a) = action {
        let now = host.store.now_ms();
        host.store.with_conn(|c| store::merge_state(c, &l.id, &json!({ "action": a.to_json() }), now)).map_err(|_| "Couldn't save the launch. Try again.".to_string())?;
    }
    Ok(())
}

/// Marks a launch failed with `reason`, in the person's words. Its code stops working.
pub fn fail(host: &LaunchHost, id: &str, reason: &str) -> Option<Launch> {
    let now = host.store.now_ms();
    let mut l = host.store.with_conn(|c| store::read(c, id)).ok().flatten()?;
    if let Some(running) = l.steps.iter().find(|s| s.state == "running").map(|s| s.id.clone()) {
        l.steps = set_step(&l.steps, &running, "failed", Some(reason));
    }
    l.status = "failed".into();
    l.error = Some(reason.to_string());
    l.code_hash = None;
    l.pending_code = None;
    l.target_token = None;
    host.store.with_conn(|c| store::save(c, &l, now, None)).ok()?;
    log(host, "launch.failed", &l, json!({ "reason": reason }));
    Some(l)
}

/// The answer to a team server's claim: every variable it needs, the relay client's secret and
/// the tunnel token read now. Once: the code is spent by the first answer.
pub async fn answer_claim(host: &LaunchHost, code: &str) -> Result<Json, (StatusCode, &'static str)> {
    let gone = (StatusCode::GONE, "this launch code is not known here, was used already, or its launch was stopped");
    let mut l = host.store.with_conn(|c| store::by_code(c, code)).ok().flatten().ok_or(gone)?;
    if l.status != "launching" || l.claimed_ms.is_some() {
        return Err(gone);
    }
    let cf = super::cloudflare::client(host).ok_or((StatusCode::SERVICE_UNAVAILABLE, "this launch host has no address account"))?;
    let tunnel = match &l.tunnel_id {
        Some(t) => cf.tunnel_token(t).await.map_err(|_| (StatusCode::BAD_GATEWAY, "Cloudflare didn't hand over the tunnel; the server will ask again"))?,
        None => String::new(),
    };
    let origins = super::relay::origins(host, &l);
    let (client_id, secret) = super::relay::issue_client(&mut l);
    let join_code = l.join_code.clone().unwrap_or_else(|| store::random_code(18));
    let now = host.store.now_ms();
    l.join_code = Some(join_code.clone());
    l.claimed_ms = Some(now);
    l.code_hash = None;
    l.pending_code = None;
    l.target_state = merge(&l.target_state, json!({ "action": null }));
    let mut steps = set_step(&l.steps, "server", "done", None);
    if steps.iter().any(|s| s.id == "backups") {
        steps = set_step(&steps, "backups", "done", Some("every night"));
    }
    l.steps = set_step(&steps, "signin", "done", None);
    // Spent only if it still is this launch's code and unclaimed: two claims never both win.
    let claimed = host
        .store
        .with_conn(|c| -> rusqlite::Result<bool> {
            let n = c.execute("UPDATE launches SET code_hash = NULL WHERE id = ?1 AND code_hash = ?2 AND claimed_ms IS NULL", rusqlite::params![l.id, crate::store::hash_token(code)])?;
            if n == 0 {
                return Ok(false);
            }
            store::save(c, &l, now, Some("launching"))
        })
        .unwrap_or(false);
    if !claimed {
        return Err(gone);
    }
    log(host, "launch.claimed", &l, json!({ "relay_client_id": client_id }));

    let mut methods = vec![];
    if l.sign_in.google {
        methods.push("google");
    }
    if l.sign_in.email {
        methods.push("email");
    }
    let mut env = json!({
        "TANGENT_PUBLIC_URL": origins[0],
        "TANGENT_SERVER_NAME": l.team_name,
        "TANGENT_ADMIN": if l.owner_name.is_empty() { crate::workspace::name_from_email(&l.owner_email) } else { l.owner_name.clone() },
        "TANGENT_ADMIN_EMAIL": l.owner_email,
        "TANGENT_LAUNCH_ID": l.id,
        "TANGENT_LAUNCH_RELAY_ID": client_id,
        "TANGENT_LAUNCH_RELAY_SECRET": secret,
        "TANGENT_LAUNCH_JOIN_CODE": join_code,
        "TANGENT_LAUNCH_METHODS": methods.join(","),
        "TANGENT_LAUNCH_INVITES": l.invites,
        "TANGENT_MAIL_RELAY": "launch",
        "TANGENT_TUNNEL_TOKEN": tunnel,
        // cloudflared reaches the server on the same machine and forwards the visitor's address.
        "TANGENT_TRUSTED_PROXIES": "127.0.0.1,::1",
    });
    if l.sign_in.google {
        env["TANGENT_GOOGLE_CLIENT_ID"] = json!(client_id);
        env["TANGENT_GOOGLE_CLIENT_SECRET"] = json!(secret);
        env["TANGENT_GOOGLE_ISSUER"] = json!(super::relay::issuer(host));
    }
    if let Some(d) = &l.join_domain {
        env["TANGENT_LAUNCH_JOIN_DOMAIN"] = json!(d);
    }
    Ok(json!({ "env": env }))
}

/// `POST /api/launch/claim` `{code}`
async fn claim(State(host): State<LaunchHost>, headers: HeaderMap, body: Bytes) -> Response {
    let refuse = |s: StatusCode, m: &str| (s, axum::Json(json!({ "error": { "message": m } }))).into_response();
    let ip = Origin::from_headers(&headers).ip.unwrap_or_else(|| "unknown".into());
    if !host.take(&format!("claim:{ip}"), 30, 10 * 60 * 1000) {
        return refuse(StatusCode::TOO_MANY_REQUESTS, "too many claims; try again in a few minutes");
    }
    let code = serde_json::from_slice::<Json>(&body).ok().and_then(|v| v["code"].as_str().map(|s| s.trim().to_string())).unwrap_or_default();
    if !(16..=64).contains(&code.len()) || !code.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return refuse(StatusCode::BAD_REQUEST, "not a launch code");
    }
    match answer_claim(&host, &code).await {
        Ok(v) => {
            let mut res = axum::Json(v).into_response();
            res.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            res
        }
        Err((s, m)) => refuse(s, m),
    }
}

pub async fn default_probe(url: String) -> bool {
    let Ok((host, addr)) = crate::outbound::check(&url, crate::outbound::private_allowed_by_env()).await else { return false };
    let client = crate::outbound::pinned_client(&host, addr, std::time::Duration::from_secs(10));
    client.get(&url).send().await.is_ok_and(|r| r.status().is_success())
}

/// One pass over the launches in flight: a claimed launch is ready once its address answers;
/// an unclaimed one asks its target whether something failed, and stops after the timeout.
pub async fn tick(host: &LaunchHost) {
    let Ok(launches) = host.store.with_conn(store::in_flight) else { return };
    let now = host.store.now_ms();
    for l in launches {
        if l.claimed_ms.is_none() {
            if now - l.updated_ms > CLAIM_TIMEOUT_MS {
                fail(host, &l.id, "The server didn't start in time. Start the launch again.");
                continue;
            }
            if let Some(code) = l.pending_code.as_deref().and_then(|c| open(host, &l.id, c)) {
                let token = access_token(host, &l).await;
                let cx = targets::Context { host, launch: l.clone(), code, access_token: token };
                if let Some(reason) = targets::check(&cx).await {
                    fail(host, &l.id, &reason);
                }
            }
            continue;
        }
        let Some(cf) = super::cloudflare::client(host) else { continue };
        let url = url_of(host, &l);
        if let (store::Address::Custom { hostname }, Some(id)) = (&l.address, &l.custom_hostname_id)
            && !cf.custom_hostname_active(id).await.unwrap_or(false)
        {
            let mut w = l.clone();
            w.steps = set_step(&l.steps, "address", "running", Some(&format!("waiting for {hostname}")));
            let _ = host.store.with_conn(|c| store::save(c, &w, now, Some("launching")));
            continue;
        }
        if !(host.setup.probe)(format!("{url}/api/health")).await {
            continue;
        }
        let mut r = l.clone();
        r.steps = set_step(&set_step(&l.steps, "address", "done", Some(url.trim_start_matches("https://"))), "admin", "done", Some(&l.owner_email));
        r.status = "ready".into();
        r.ready_ms = Some(now);
        r.target_token = None;
        if host.store.with_conn(|c| store::save(c, &r, now, Some("launching"))).unwrap_or(false) {
            log(host, "launch.ready", &r, json!({ "url": url }));
            if r.notify {
                let mail = Email {
                    to: r.owner_email.clone(),
                    subject: format!("{} is ready", r.team_name),
                    body: format!("{} is ready at {url}\n\nOpen it in Tangent, or sign in there with Google. Anyone you invite gets a link from there.\n", r.team_name),
                };
                if host.setup.mailer.send(&mail).await.is_err() {
                    tracing::warn!("the ready notice for launch {} was not sent", r.id);
                }
            }
        }
    }
}

async fn run_sh(State(host): State<LaunchHost>) -> Response {
    let c = host.config();
    ([(header::CONTENT_TYPE, "text/x-shellscript; charset=utf-8")], super::installer::script(&c.public_url, &c.image)).into_response()
}

async fn run_ps1(State(host): State<LaunchHost>) -> Response {
    let c = host.config();
    ([(header::CONTENT_TYPE, "text/plain; charset=utf-8")], super::installer::powershell(&c.public_url, &c.image)).into_response()
}

async fn aws_template() -> Response {
    ([(header::CONTENT_TYPE, "text/yaml; charset=utf-8")], super::aws_template::template()).into_response()
}

pub fn routes() -> Router<LaunchHost> {
    Router::new().route("/api/launch/claim", post(claim)).route("/launch/run.sh", get(run_sh)).route("/launch/run.ps1", get(run_ps1)).route("/launch/aws-template.yaml", get(aws_template))
}
