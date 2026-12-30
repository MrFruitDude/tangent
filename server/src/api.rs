//! HTTP + WebSocket API. See docs/sync-protocol.md.

use crate::store::{Mutation, Op, Store, archive};
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{DefaultBodyLimit, FromRequestParts, Query, State};
use axum::http::{StatusCode, request::Parts};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
use tower_http::cors::CorsLayer;

pub type AppState = Arc<Store>;

/// The full HTTP API with the GraphQL layer configured from the environment.
pub fn router(store: AppState) -> Router {
    router_with(store, crate::compat::Config::from_env("127.0.0.1:7878"))
}

/// The native sync API plus the GraphQL API (`/graphql`, `/oauth/*`).
pub fn router_with(store: AppState, compat: crate::compat::Config) -> Router {
    let auth = crate::auth::AuthConfig::from_env(&compat.public_url);
    router_full(store, compat, auth)
}

/// `router_with`, with invite and sign-in settings given rather than read from the environment.
pub fn router_full(store: AppState, mut compat: crate::compat::Config, auth: crate::auth::AuthConfig) -> Router {
    compat.mail = auth.mailer.is_configured();
    let auth_config = Arc::new(auth);
    let auth = crate::auth::router_shared(store.clone(), auth_config.clone());
    // A launch host's wizard, claim and relays (launch/).
    let launch = match auth_config.launch.clone() {
        Some(setup) => crate::launch::routes(crate::launch::LaunchHost::new(store.clone(), setup)),
        None => Router::new(),
    };
    let store_admin = store.clone();
    let store_guard = store.clone();
    let store_peer = store.clone();
    let store_admin_agents = store.clone();
    let calendar = crate::calendar::router(store.clone(), &compat.public_url);
    let agent = crate::agent::router(store.clone(), &compat.public_url);
    let automations = crate::automations::router(store.clone(), &compat.public_url);
    let app_actions = crate::app_actions::router(store.clone(), &compat.public_url);
    let state = crate::compat::CompatState { store: store.clone(), config: Arc::new(compat), limiter: Default::default() };
    let intake_limit = store.max_upload().saturating_mul(3).max(2 << 20);
    let integrations = Router::new()
        .route("/mcp", post(crate::mcp::handle).get(crate::mcp::events))
        .route("/api/github/webhook", post(crate::github::webhook))
        .merge(crate::github_app::routes())
        .merge(crate::github_issues::routes())
        .merge(crate::gitlab::routes())
        .merge(crate::origin::routes())
        .merge(crate::support::routes())
        .merge(crate::monitoring::routes())
        .merge(crate::jira_sync::routes())
        .merge(crate::reviews::routes())
        .merge(crate::pr_detail::routes())
        .merge(crate::pr_changes::routes())
        // Guides, reviewed files, conflicts, commit signing and live agent diffs (agent_review.rs).
        .merge(crate::agent_review::routes())
        // Figma snapshots and video embeds (embeds.rs, INT-70).
        .merge(crate::embeds::routes())
        .merge(crate::figma::routes())
        .merge(crate::doop::routes())
        .route("/api/inbound/{token}", post(crate::inbound::receive))
        // Vendor adapters and email can carry files: allow the upload limit, plus room for base64.
        .route("/api/inbound/{token}/{adapter}", post(crate::adapters::receive).layer(DefaultBodyLimit::max(intake_limit)))
        .route("/api/inbound-email/{provider}", post(crate::email_intake::receive).layer(DefaultBodyLimit::max(intake_limit)))
        .route("/api/inbound-tokens", get(crate::inbound::list_tokens).post(crate::inbound::create_token))
        .route("/api/inbound-tokens/{id}", delete(crate::inbound::revoke_token))
        .route("/api/inbound-tokens/{id}/signing-secret", put(crate::inbound::rotate_secret))
        // Team and template intake email (intake_addresses.rs, ISS-04/ISS-05).
        .route("/api/intake-email", get(crate::intake_addresses::list))
        .route("/api/teams/{id}/intake-email", axum::routing::put(crate::intake_addresses::set_team))
        .route("/api/templates/{id}/intake-email", axum::routing::put(crate::intake_addresses::set_template))
        .route("/api/integrations/directory", get(crate::integrations::get_directory))
        .route("/api/integrations/connections", get(crate::integrations::list_connections).post(crate::integrations::create_connection))
        .route("/api/integrations/connections/{id}", delete(crate::integrations::delete_connection))
        .route("/api/integrations/clockify", get(crate::clockify::get_state).post(crate::clockify::connect).delete(crate::clockify::disconnect))
        .route("/api/integrations/clockify/sync", post(crate::clockify::sync_now))
        .route("/api/integrations/gong", get(crate::gong::get_state).post(crate::gong::connect).delete(crate::gong::disconnect))
        .route("/api/integrations/gong/settings", axum::routing::put(crate::gong::put_settings))
        .route("/api/integrations/gong/sync", post(crate::gong::sync_now))
        // Google Sheets export (google_sheets.rs) and the Airbyte source's key (airbyte.rs).
        .route("/api/integrations/google-sheets", get(crate::google_sheets::get_state).delete(crate::google_sheets::disconnect))
        .route("/api/integrations/google-sheets/connect", post(crate::google_sheets::connect))
        .route("/api/integrations/google-sheets/callback", get(crate::google_sheets::callback))
        .route("/api/integrations/google-sheets/settings", axum::routing::put(crate::google_sheets::put_settings))
        .route("/api/integrations/google-sheets/sync", post(crate::google_sheets::sync_now))
        .route("/api/integrations/airbyte", get(crate::airbyte::get_state).post(crate::airbyte::enable).delete(crate::airbyte::disable))
        // Meeting notes handed to the built-in agent by an authorized app (meeting_hooks.rs).
        .route("/api/agent/notes", post(crate::meeting_hooks::agent_notes))
        .with_state(state.clone());
    let chat = crate::chat::router(state.clone());
    // Microsoft Teams and Discord (chat/teams.rs, chat/discord.rs).
    let chat = chat.merge(crate::chat::teams::router(state.clone())).merge(crate::chat::discord::router(state.clone()));
    // Asks intake and requester views (asks.rs).
    let asks = crate::asks::router(state.clone());
    // Email Asks and the request portal (ask_email.rs, ask_portal.rs).
    let ask_state = crate::ask_email::AskState { store: store.clone(), compat: state.config.clone(), auth: auth_config.clone() };
    let asks = asks.merge(crate::ask_email::router(ask_state.clone())).merge(crate::ask_portal::router(ask_state));
    // Push devices, delivery status and server mail (notify_delivery.rs).
    let delivery = crate::notify_delivery::router(crate::notify_delivery::RouteState { store: store.clone(), auth: auth_config.clone(), push: auth_config.push.clone().unwrap_or_else(|| Arc::new(crate::apns::Push::from_env())) });
    // The agent as a writer: update drafts, page edits and import, release notes (ai_writing/).
    let ai_writing = crate::ai_writing::router(state.clone());
    let compat = crate::compat::router(state);
    Router::new()
        .route("/api/health", get(|| async { Json(json!({"ok": true, "name": "tangent", "protocol": 1})) }))
        .route("/api/me", get(me))
        .route("/api/bootstrap", get(bootstrap))
        .route("/api/archive/issues", post(archive::read))
        .route("/api/details", post(crate::details::read))  // Lean sync (details.rs)
        .route("/api/lookup", post(crate::details::lookup))
        .route("/api/teams/{team}/deleted-documents", get(deleted_documents))
        .route("/api/teams/{team}/deleted-documents/{ticket}/restore", post(restore_document))
        .route("/api/ops", get(ops))
        .route("/api/mutate", post(mutate))
        .route("/api/sync", get(sync))
        // The extractor's own cap is replaced by the store's upload limit (plus headroom so the
        // handler, not the extractor, reports an oversized file).
        .route("/api/files", post(crate::files::upload).layer(DefaultBodyLimit::max(store.max_upload().saturating_add(1))))
        // GET needs a token or a signed link; PUT takes the bytes of a presigned `fileUpload`.
        .route(
            "/api/files/{id}",
            get(crate::files::download).put(crate::compat::uploads::put).layer(DefaultBodyLimit::max(store.max_upload().saturating_add(1))),
        )
        .route("/api/issues/{id}/history", get(crate::history::issue_history))
        .route("/api/issues/{id}/description-versions", get(crate::history::issue_description_versions))
        .route("/api/documents/{id}/revisions", get(crate::doc_collab::revisions_route))
        .route("/api/documents/{id}/authorship", get(crate::doc_collab::authorship_route))
        .route("/api/labels/usage", get(crate::store::labels::usage))
        // New-issue links (links.rs): open the composer in the app, prefilled.
        .route("/new", get(crate::links::new_issue))
        .route("/team/{key}/new", get(crate::links::team_new_issue))
        // Saved view, filtered list and one-off issue list links (links.rs, saved_views.rs).
        .route("/view/{id}", get(crate::links::view))
        .route("/issue/{id}", get(crate::links::issue))
        // Long issue addresses (`/<workspace>/issue/<KEY>/<slug>`), for link parsers
        // written against that shape (GitBook, DIR-281; links.rs).
        .route("/issue/{id}/{slug}", get(crate::links::issue_slug))
        .route("/{workspace}/issue/{id}", get(crate::links::workspace_issue))
        .route("/{workspace}/issue/{id}/{slug}", get(crate::links::workspace_issue_slug))
        .route("/team/{key}/{page}", get(crate::links::team_list))
        .route("/issues", get(crate::links::issue_list))
        // Other page addresses, the browser's "Open in desktop app" choice and the update feed
        // (desktop shell: MOB-03, PREF-10, MOB-06; links.rs, open_in_app.rs).
        .merge(crate::open_in_app::routes())
        .with_state(store)
        .merge(compat)
        .merge(integrations)
        .merge(chat)
        .merge(asks)
        .merge(delivery)
        .merge(ai_writing)
        .merge(auth)
        .merge(launch)
        .merge(crate::members::router(store_admin.clone()))
        .merge(crate::home::router(store_admin.clone()))
        .merge(crate::codehost::router(store_admin.clone()))
        .merge(crate::project_updates::router(store_admin.clone()))
        .merge(crate::initiatives::router(store_admin.clone()))
        .merge(crate::pulse::router(store_admin.clone()))
        .merge(crate::agent_activity::router(store_admin.clone()))
        .merge(crate::agent_live::router(store_admin.clone()))
        .merge(crate::agent_board::router(store_admin.clone()))
        .merge(crate::customers::router(store_admin.clone()))
        .merge(crate::releases::router(store_admin.clone()))
        .merge(crate::project_page::router(store_admin.clone()))
        .merge(crate::agent_instructions::router(store_admin.clone()))
        .merge(crate::insights::router(store_admin.clone()))
        .merge(crate::dashboards::router(store_admin.clone()))
        .merge(crate::analytics_feed::router(store_admin.clone(), auth_config.clone()))
        .merge(crate::comments::router(store_admin.clone()))
        .merge(crate::ai::router(store_admin.clone()))
        .merge(crate::triage_ai::router(store_admin.clone()))
        .merge(app_actions)
        .merge(crate::ai_filter::router(store_admin.clone()))
        .merge(crate::captions::router(store_admin.clone()))
        .merge(crate::exports::router(store_admin.clone(), auth_config.clone()))
        .merge(crate::imports::router(store_admin.clone(), auth_config))
        .merge(crate::audit::router(store_admin))
        .merge(calendar)
        .merge(agent)
        .merge(automations)
        .merge(crate::agent_apps::routes::router(store_admin_agents))
        // Where each request came from, and the IP allowlist (security/sessions.rs, allowlist.rs).
        .layer(axum::middleware::from_fn_with_state(store_guard, crate::security::sessions::guard))
        .layer(axum::middleware::from_fn_with_state(store_peer, crate::audit::stamp_peer))
        .layer(CorsLayer::permissive())
}

pub struct ApiError(pub StatusCode, pub Value);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "error": self.1 }))).into_response()
    }
}

fn internal(e: impl std::fmt::Display) -> ApiError {
    ApiError(StatusCode::INTERNAL_SERVER_ERROR, json!({ "message": e.to_string() }))
}

/// The person signed in with `Authorization: Bearer <token>` (a native token or personal API
/// key), for endpoints outside the sync API.
pub fn bearer_user(store: &Store, headers: &axum::http::HeaderMap) -> Option<String> {
    let raw = headers.get(axum::http::header::AUTHORIZATION)?.to_str().ok()?.trim();
    let token = raw.strip_prefix("Bearer ").or_else(|| raw.strip_prefix("bearer "))?.trim();
    store.authenticate(token)
}

/// The authenticated user, from `Authorization: Bearer` or `?token=`.
pub struct Actor(pub String);

impl FromRequestParts<AppState> for Actor {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, store: &AppState) -> Result<Self, Self::Rejection> {
        let header = parts
            .headers
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            .map(str::to_string);
        let query = parts.uri.query().and_then(|q| {
            q.split('&').find_map(|pair| pair.strip_prefix("token=").map(str::to_string))
        });
        let token = header.or(query).ok_or_else(|| {
            ApiError(StatusCode::UNAUTHORIZED, json!({ "message": "missing token; send Authorization: Bearer <token>" }))
        })?;
        store
            .authenticate(&token)
            .map(Actor)
            .ok_or_else(|| ApiError(StatusCode::UNAUTHORIZED, json!({ "message": "token not recognised" })))
    }
}

/// A fingerprint of every field a synced row can have. It changes when an update adds one: no op
/// carries that to rows a client already has, so the client bootstraps again (docs/sync-protocol.md).
fn row_fields() -> &'static str {
    static FIELDS: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
        let names: Vec<String> = crate::schema::ENTITIES.iter().flat_map(|e| e.fields.iter().map(move |f| format!("{}.{}", e.name, f.name))).collect();
        crate::store::hash_token(&names.join("\n")).chars().take(16).collect()
    });
    &FIELDS
}

async fn me(State(store): State<AppState>, Actor(id): Actor) -> Result<impl IntoResponse, ApiError> {
    let user = store.user(&id).ok_or_else(|| internal("user missing"))?;
    Ok(([("x-tangent-rows", row_fields())], Json(user)))
}

#[derive(Deserialize)]
struct ReplicaOptions {
    #[serde(default)]
    archive_index: bool,
    /// Bootstrap only: leave out what `/api/details` reads (details.rs).
    #[serde(default)]
    lean: bool,
}

async fn bootstrap(State(store): State<AppState>, Actor(actor): Actor, Query(q): Query<ReplicaOptions>) -> Result<Json<Value>, ApiError> {
    tokio::task::spawn_blocking(move || store.bootstrap_inner(Some(&actor), q.archive_index, q.lean)).await.map_err(internal)?.map(Json).map_err(internal)
}

#[derive(Deserialize)]
pub struct OpsQuery {
    #[serde(default)]
    since: i64,
    #[serde(default)]
    archive_index: bool,
    limit: Option<i64>,
}

async fn ops(State(store): State<AppState>, Actor(actor): Actor, Query(q): Query<OpsQuery>) -> Result<Json<Value>, ApiError> {
    let limit = q.limit.unwrap_or(1000).clamp(1, 5000);
    let mut ops = store.ops_for(q.since, limit, &actor).map_err(internal)?;
    if q.archive_index { archive::project(&mut ops); }
    Ok(Json(json!({ "ops": ops })))
}

#[derive(Deserialize)]
pub struct MutateBody {
    client_id: Option<String>,
    mutations: Vec<Mutation>,
}

async fn mutate(State(store): State<AppState>, Actor(actor): Actor, Query(q): Query<ReplicaOptions>, headers: axum::http::HeaderMap, Json(body): Json<MutateBody>) -> Result<Json<Value>, ApiError> {
    if body.mutations.len() > 500 {
        return Err(ApiError(StatusCode::PAYLOAD_TOO_LARGE, json!({ "message": "send at most 500 mutations per batch" })));
    }
    let store2 = store.clone();
    let viewer = actor.clone();
    let origin = crate::audit::Origin::from_headers(&headers);
    let result = tokio::task::spawn_blocking(move || store2.mutate_request(&actor, body.client_id.as_deref(), &body.mutations, origin))
        .await
        .map_err(internal)?;
    match result {
        Ok(ops) => {
            // A write can create other people's notifications, or rows in teams hidden from the
            // caller: answer with what the caller may see (`access.rs`).
            let access = store.access_for(&viewer).map_err(internal)?;
            let mut ops: Vec<Op> = ops.into_iter().filter(|o| access.sees_op(o)).map(|o| access.redact_op(o)).collect();
            if q.archive_index { archive::project(&mut ops); }
            let seq = ops.last().map(|o| o.seq);
            Ok(Json(json!({ "seq": seq, "ops": ops })))
        }
        Err(e) => Err(ApiError(StatusCode::UNPROCESSABLE_ENTITY, serde_json::to_value(e).unwrap_or_default())),
    }
}

#[derive(Deserialize)]
pub struct SyncQuery {
    #[serde(default)]
    since: i64,
    #[serde(default)]
    archive_index: bool,
    /// Also hear when the board of agents may look different: `{"type": "agents"}` (agent_board.rs).
    #[serde(default)]
    agents: bool,
}

async fn sync(State(store): State<AppState>, Actor(actor): Actor, Query(q): Query<SyncQuery>, headers: axum::http::HeaderMap, uri: axum::http::Uri, ws: WebSocketUpgrade) -> Response {
    // A revoked or signed-out session closes its socket at once (security/sessions.rs).
    let token = crate::security::sessions::request_token_hash(&headers, uri.query());
    // Its address, for re-checking the IP allowlist when it changes.
    let ip = crate::security::sessions::seen().ip;
    ws.on_upgrade(move |socket| stream_ops(socket, store, q.since, actor, token, ip, q.archive_index, q.agents))
}

async fn send_ops(socket: &mut futures_util::stream::SplitSink<WebSocket, Message>, ops: &[Op]) -> bool {
    if ops.is_empty() {
        return true;
    }
    let text = json!({ "type": "ops", "ops": ops }).to_string();
    socket.send(Message::Text(text.into())).await.is_ok()
}

/// Every read of the log is filtered to what `viewer` may see (`Store::ops_for`, `Op::visible_to`).
#[allow(clippy::too_many_arguments)]
async fn stream_ops(socket: WebSocket, store: AppState, since: i64, viewer: String, token: Option<String>, ip: Option<String>, archive_index: bool, agents: bool) {
    // Subscribe before catching up so nothing committed in between is missed.
    let mut rx = store.events.subscribe();
    let mut ended = crate::security::sessions::ENDED.subscribe();
    let mut board = crate::agent_board::Changes::new(&store, agents);
    let (mut tx, mut incoming) = socket.split();
    let mut last = since;

    loop {
        let Ok(mut batch) = store.ops_for(last, 2000, &viewer) else { return };
        let Some(end) = batch.last().map(|o| o.seq) else { break };
        if archive_index { archive::project(&mut batch); }
        if !send_ops(&mut tx, &batch).await {
            return;
        }
        last = end;
    }
    let _ = tx.send(Message::Text(json!({ "type": "ready", "seq": last }).to_string().into())).await;

    loop {
        tokio::select! {
            event = rx.recv() => match event {
                Ok(ops) => {
                    // Re-check who the viewer is on every batch: a suspended or removed person's
                    // socket closes at once, and a role or team change applies to the next op.
                    let Ok(access) = store.access_for(&viewer) else { return };
                    if !store.is_active(&viewer) {
                        let _ = tx.send(Message::Close(None)).await;
                        return;
                    }
                    board.wrote(&ops);
                    let mut fresh: Vec<Op> = ops.iter().filter(|o| o.seq > last && access.sees_op(o)).map(|o| access.redact_op(o.clone())).collect();
                    if let Some(end) = fresh.last().map(|o| o.seq) {
                        if archive_index { archive::project(&mut fresh); }
                        if !send_ops(&mut tx, &fresh).await { return; }
                        last = end;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                    // Fell behind the channel: catch up from the log.
                    let Ok(mut batch) = store.ops_for(last, 5000, &viewer) else { return };
                    if let Some(end) = batch.last().map(|o| o.seq) {
                        if archive_index { archive::project(&mut batch); }
                        if !send_ops(&mut tx, &batch).await { return; }
                        last = end;
                    }
                }
                Err(_) => return,
            },
            _ = board.next() => {
                if tx.send(Message::Text(json!({ "type": "agents" }).to_string().into())).await.is_err() { return; }
            }
            _ = ended.recv() => {
                // A session ended or lapsed, or the IP allowlist changed: is this one still allowed?
                let now = store.now_ms();
                if !store.with_conn(|c| crate::security::sessions::socket_may_stay(c, token.as_deref(), ip.as_deref(), now)) {
                    let _ = tx.send(Message::Close(None)).await;
                    return;
                }
            }
            msg = incoming.next() => match msg {
                Some(Ok(Message::Ping(p))) => { let _ = tx.send(Message::Pong(p)).await; }
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => return,
                _ => {}
            },
        }
    }
}

async fn deleted_documents(State(store): State<AppState>, Actor(actor): Actor, axum::extract::Path(team): axum::extract::Path<String>) -> Result<Json<Value>, ApiError> {
    let pages = crate::documents::deleted_pages(&store, &actor, &team).map_err(internal)?;
    Ok(Json(json!({"pages": pages})))
}

async fn restore_document(
    State(store): State<AppState>,
    Actor(actor): Actor,
    axum::extract::Path((team, ticket)): axum::extract::Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    match crate::documents::restore_pages(&store, &actor, &team, &ticket) {
        Ok(Some(id)) => Ok(Json(json!({"id": id}))),
        Ok(None) => Err(ApiError(StatusCode::NOT_FOUND, json!({"message": "This page is no longer available to restore."}))),
        Err(e) => Err(ApiError(StatusCode::CONFLICT, json!({"message": e.message}))),
    }
}
