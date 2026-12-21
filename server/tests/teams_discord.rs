//! The Microsoft Teams and Discord connectors (chat/teams.rs, chat/discord.rs), driven by
//! signed requests against one mock: Bot Framework's OpenID configuration and keys, the
//! Microsoft identity platform, Microsoft Graph, the Bot Connector and Discord's REST API.
//! Bot Framework tokens are RS256 JWTs signed with tests/fixtures/teams/bot-key.pk8 (its
//! public half is tests/fixtures/teams/jwks.json); Discord interactions are signed with an
//! Ed25519 key made from a fixed seed. Each test is named after the feature ID it proves.

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{HeaderMap, Method, Request, StatusCode, Uri};
use base64::Engine;
use http_body_util::BodyExt;
use ring::signature::KeyPair;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tangent_server::chat::{discord, teams};
use tangent_server::compat::Config;
use tangent_server::store::Mutation;
use tangent_server::{Store, router_with, seed};
use tower::ServiceExt;

const APP_ID: &str = "00000000-aaaa-bbbb-cccc-000000000001";
const CONTOSO: &str = "11111111-0000-0000-0000-00000000c0de";
const FABRIKAM: &str = "22222222-0000-0000-0000-00000000fab1";
const DISCORD_APP: &str = "1300000000000000001";
const GUILD: &str = "1200000000000000001";
const PUBLIC_URL: &str = "http://tangent.test";

// ---- the mock ---------------------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct Call {
    method: String,
    path: String,
    body: Value,
    auth: Option<String>,
}

#[derive(Default)]
struct MockState {
    calls: Mutex<Vec<Call>>,
    base: Mutex<String>,
    counter: Mutex<u64>,
    /// Graph `/me` answers for the person's sign-in (`oid`, `tid`, name).
    me: Mutex<Value>,
    /// The JWKS the OpenID configuration points at.
    jwks: Mutex<Value>,
}

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/fixtures/teams/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

async fn mock_handler(State(st): State<Arc<MockState>>, method: Method, uri: Uri, headers: HeaderMap, body: Bytes) -> axum::response::Response {
    use axum::response::IntoResponse;
    let path = uri.path().to_string();
    let ct = headers.get("content-type").and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
    let parsed: Value = if ct.starts_with("application/x-www-form-urlencoded") {
        json!(serde_urlencoded::from_bytes::<HashMap<String, String>>(&body).unwrap_or_default())
    } else {
        serde_json::from_slice(&body).unwrap_or(Value::Null)
    };
    let auth = headers.get("authorization").and_then(|v| v.to_str().ok()).map(str::to_string);
    st.calls.lock().unwrap().push(Call { method: method.to_string(), path: path.clone(), body: parsed.clone(), auth: auth.clone() });
    let n = {
        let mut c = st.counter.lock().unwrap();
        *c += 1;
        *c
    };
    let base = st.base.lock().unwrap().clone();
    let out = match (method.as_str(), path.as_str()) {
        ("GET", "/openid") => json!({ "issuer": "https://api.botframework.com", "jwks_uri": format!("{base}/keys") }),
        ("GET", "/keys") => st.jwks.lock().unwrap().clone(),
        ("POST", p) if p.starts_with("/login/") && p.ends_with("/oauth2/v2.0/token") => {
            let tenant = p.trim_start_matches("/login/").split('/').next().unwrap_or_default().to_string();
            match parsed["grant_type"].as_str().unwrap_or_default() {
                "client_credentials" => json!({ "access_token": format!("app-token:{tenant}:{}", parsed["scope"].as_str().unwrap_or_default()), "expires_in": 3600 }),
                "authorization_code" | "refresh_token" => {
                    let me = st.me.lock().unwrap().clone();
                    let claims = json!({ "oid": me["id"], "tid": me["tid"], "name": me["displayName"] });
                    json!({
                        "access_token": format!("user-token:{}", me["id"].as_str().unwrap_or_default()),
                        "refresh_token": "refresh-1", "expires_in": 3600,
                        "id_token": format!("{}.{}.sig", b64(b"{\"alg\":\"none\"}"), b64(claims.to_string().as_bytes())),
                    })
                }
                _ => json!({ "error": "unsupported_grant_type" }),
            }
        }
        ("GET", "/graph/organization") => {
            let a = auth.unwrap_or_default();
            let name = if a.contains(CONTOSO) { "Contoso" } else if a.contains(FABRIKAM) { "Fabrikam" } else { "Unknown" };
            json!({ "value": [{ "id": "org", "displayName": name }] })
        }
        ("GET", p) if p.starts_with("/graph/users/") => match p.trim_start_matches("/graph/users/") {
            "aad-ada" => json!({ "id": "aad-ada", "displayName": "Ada Admin", "mail": "ada@example.com", "userPrincipalName": "ada@contoso.onmicrosoft.com" }),
            "aad-bo" => json!({ "id": "aad-bo", "displayName": "Bo Builder", "mail": null, "userPrincipalName": "bo@example.com" }),
            other => json!({ "id": other, "displayName": "Jo Outsider", "mail": "jo@elsewhere.example" }),
        },
        ("GET", "/graph/me") => st.me.lock().unwrap().clone(),
        ("GET", "/graph/me/joinedTeams") => json!({ "value": [{ "id": "team-eng", "displayName": "Engineering" }] }),
        ("GET", "/graph/teams/team-eng/channels/19%3Alaunch%40thread.tacv2") => json!({"membershipType":"standard"}),
        ("GET", "/graph/teams/team-eng/channels/19%3Apartners%40thread.tacv2") => json!({"membershipType":"shared"}),
        ("GET", "/graph/teams/team-eng/channels") => json!({ "value": [
            { "id": "19:launch@thread.tacv2", "displayName": "Launch", "membershipType": "standard" },
            { "id": "19:general@thread.tacv2", "displayName": "General", "membershipType": "standard" },
            { "id": "19:partners@thread.tacv2", "displayName": "Partners", "membershipType": "shared" },
        ] }),
        ("POST", "/bot/v3/conversations") => json!({ "id": format!("a:private-{n}"), "activityId": format!("act-{n}") }),
        ("POST", p) if p.starts_with("/bot/v3/conversations/") => json!({ "id": format!("msg-{n}") }),
        // Discord
        ("POST", "/discord/oauth2/token") => {
            let me = st.me.lock().unwrap().clone();
            let mut out = json!({ "access_token": format!("discord-user:{}", me["discord_id"].as_str().unwrap_or("0")), "token_type": "Bearer", "scope": "identify" });
            if parsed["code"] == "bot-code" {
                out["guild"] = json!({ "id": GUILD, "name": "Tangent Community" });
            }
            out
        }
        ("GET", "/discord/users/@me") => {
            let me = st.me.lock().unwrap().clone();
            json!({ "id": me["discord_id"], "username": me["discord_name"], "global_name": me["discord_name"] })
        }
        ("PUT", p) if p.starts_with("/discord/applications/") => parsed.clone(),
        ("GET", "/discord/channels/1400000000000000001/messages/1500000000000000001") => json!({
            "id": "1500000000000000001", "channel_id": "1400000000000000001",
            "author": { "id": "1600000000000000001", "username": "jo", "global_name": "Jo Requester" },
            "content": "The export button does nothing on Safari\nMore detail follows",
        }),
        ("GET", "/discord/channels/1400000000000000001") => json!({ "id": "1400000000000000001", "name": "bug-reports", "guild_id": GUILD, "permission_overwrites": [] }),
        // #mods: hidden from everyone but the mod role.
        ("GET", "/discord/channels/1400000000000000002/messages/1500000000000000002") => json!({
            "id": "1500000000000000002", "channel_id": "1400000000000000002",
            "author": { "id": "1600000000000000002", "username": "mo", "global_name": "Mo Moderator" },
            "content": "Ban wave tonight",
        }),
        ("GET", "/discord/channels/1400000000000000002") => json!({ "id": "1400000000000000002", "name": "mods", "guild_id": GUILD, "permission_overwrites": [
            { "id": GUILD, "type": 0, "allow": "0", "deny": "1024" },
            { "id": "1900000000000000001", "type": 0, "allow": "1024", "deny": "0" },
        ] }),
        ("GET", p) if p == format!("/discord/guilds/{GUILD}") => json!({ "id": GUILD, "name": "Tangent Community", "owner_id": "1990000000000000001" }),
        ("GET", p) if p == format!("/discord/guilds/{GUILD}/roles") => json!([
            { "id": GUILD, "name": "@everyone", "permissions": "66560" },
            { "id": "1900000000000000001", "name": "mod", "permissions": "0" },
        ]),
        ("GET", p) if p.starts_with(&format!("/discord/guilds/{GUILD}/members/")) => match p.rsplit('/').next().unwrap_or_default() {
            "1800000000000000001" => json!({ "user": { "id": "1800000000000000001" }, "roles": ["1900000000000000001"] }),
            "1700000000000000001" => json!({ "user": { "id": "1700000000000000001" }, "roles": [] }),
            _ => return (StatusCode::NOT_FOUND, axum::Json(json!({ "message": "Unknown Member", "code": 10007 }))).into_response(),
        },
        _ => return (StatusCode::NOT_FOUND, axum::Json(json!({ "error": "not mocked", "path": path }))).into_response(),
    };
    axum::Json(out).into_response()
}

struct Mock {
    url: String,
    state: Arc<MockState>,
}

impl Mock {
    fn calls(&self, prefix: &str) -> Vec<Call> {
        self.state.calls.lock().unwrap().iter().filter(|c| c.path.starts_with(prefix)).cloned().collect()
    }
    fn clear(&self) {
        self.state.calls.lock().unwrap().clear();
    }
    /// Messages the bot sent through the Bot Connector: (path, text).
    fn bot_texts(&self) -> Vec<(String, String)> {
        self.calls("/bot/v3/conversations/").into_iter().map(|c| (c.path, c.body["text"].as_str().unwrap_or_default().to_string())).collect()
    }
}

async fn mock() -> Mock {
    let state = Arc::new(MockState::default());
    *state.jwks.lock().unwrap() = serde_json::from_slice(&fixture("jwks.json")).unwrap();
    let app = Router::new().fallback(mock_handler).with_state(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    *state.base.lock().unwrap() = format!("http://{addr}");
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Mock { url: format!("http://{addr}"), state }
}

// ---- the app ----------------------------------------------------------------------------------------

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

fn discord_key() -> ring::signature::Ed25519KeyPair {
    ring::signature::Ed25519KeyPair::from_seed_unchecked(&[42u8; 32]).unwrap()
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn config(mock: &Mock) -> Config {
    let mut c = Config::new(PUBLIC_URL);
    c.teams.app_id = Some(APP_ID.into());
    c.teams.app_password = Some("teams-secret".into());
    c.teams.openid_url = format!("{}/openid", mock.url);
    c.teams.login_url = format!("{}/login", mock.url);
    c.teams.graph_url = format!("{}/graph", mock.url);
    c.teams.retries = vec![];
    c.discord.application_id = Some(DISCORD_APP.into());
    c.discord.public_key = Some(hex(discord_key().public_key().as_ref()));
    c.discord.bot_token = Some("discord-bot-token".into());
    c.discord.client_secret = Some("discord-secret".into());
    c.discord.api_url = format!("{}/discord", mock.url);
    c
}

struct App {
    router: Router,
    store: Arc<Store>,
    config: Arc<Config>,
    mock: Mock,
    admin: String,
    admin_token: String,
    team: String,
    states: Vec<(String, String)>,
}

async fn body(res: axum::response::Response) -> (StatusCode, Value, Vec<u8>) {
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes().to_vec();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null), bytes)
}

async fn app() -> App {
    let mock = mock().await;
    let store = Store::open_memory().unwrap();
    let admin = store.create_user("Ada Admin", Some("ada@example.com"), "#123456").unwrap();
    tangent_server::auth::set_role(&store, &admin, "owner").unwrap();
    let admin_token = store.create_token(&admin, "test").unwrap();
    let (team, states) = seed::create_team(&store, &admin, "TNG", "Tangent", "#000").unwrap();
    for n in 1..=3 {
        store.mutate(&admin, None, &[m("issues", &format!("i{n}"), "create", json!({"team_id": team, "title": format!("Issue {n}")}))]).unwrap();
    }
    let config = config(&mock);
    let store = Arc::new(store);
    let router = router_with(store.clone(), config.clone());
    tangent_server::chat::notify::start(&store);
    App { router, store, config: Arc::new(config), mock, admin, admin_token, team, states }
}

impl App {
    async fn send(&self, req: Request<Body>) -> (StatusCode, Value, Vec<u8>) {
        let out = body(self.router.clone().oneshot(req).await.unwrap()).await;
        self.config.teams.tasks.settle().await;
        out
    }

    async fn api(&self, method: &str, path: &str, token: &str, json_body: Option<Value>) -> (StatusCode, Value) {
        let mut b = Request::builder().method(method).uri(path).header("authorization", format!("Bearer {token}"));
        let body = match json_body {
            Some(v) => {
                b = b.header("content-type", "application/json");
                Body::from(v.to_string())
            }
            None => Body::empty(),
        };
        let (s, v, _) = self.send(b.body(body).unwrap()).await;
        (s, v)
    }

    async fn page(&self, uri: &str) -> String {
        let (_, _, bytes) = self.send(Request::builder().uri(uri).body(Body::empty()).unwrap()).await;
        String::from_utf8_lossy(&bytes).to_string()
    }

    fn query(&self, sql: &str) -> Vec<Vec<Value>> {
        self.store.with_conn(|c| {
            let mut stmt = c.prepare(sql).unwrap();
            let n = stmt.column_count();
            stmt.query_map([], |r| {
                Ok((0..n)
                    .map(|i| match r.get::<_, rusqlite::types::Value>(i).unwrap() {
                        rusqlite::types::Value::Null => Value::Null,
                        rusqlite::types::Value::Integer(i) => json!(i),
                        rusqlite::types::Value::Real(f) => json!(f),
                        rusqlite::types::Value::Text(t) => json!(t),
                        rusqlite::types::Value::Blob(_) => json!("<blob>"),
                    })
                    .collect::<Vec<_>>())
            })
            .unwrap()
            .map(Result::unwrap)
            .collect()
        })
    }

    fn newest_issue(&self) -> Value {
        let id = self.query("SELECT id FROM issues ORDER BY created_at DESC, rowid DESC LIMIT 1")[0][0].as_str().unwrap().to_string();
        self.store.with_conn(|c| tangent_server::store::read_row(c, &tangent_server::schema::ISSUES, &id).unwrap().unwrap())
    }

    fn identifier(&self, issue: &Value) -> String {
        self.store.with_conn(|c| tangent_server::lookup::identifier(c, issue))
    }

    fn state(&self, name: &str) -> String {
        self.states.iter().find(|(n, _)| n == name).unwrap().1.clone()
    }

    /// A Bot Framework token for this app, signed with the test key.
    fn token(&self, claims: Value) -> String {
        sign_jwt(&json!({ "alg": "RS256", "typ": "JWT", "kid": "tangent-test-key" }), &claims)
    }

    fn good_claims(&self) -> Value {
        let now = self.store.now_ms() / 1000;
        json!({ "iss": "https://api.botframework.com", "aud": APP_ID, "exp": now + 3600, "nbf": now - 10, "serviceUrl": format!("{}/bot/", self.mock.url) })
    }

    /// Send a Bot Framework activity with `token` (None: a valid one).
    async fn activity_with(&self, activity: &Value, token: Option<String>) -> (StatusCode, Value) {
        let token = token.unwrap_or_else(|| self.token(self.good_claims()));
        let req = Request::builder().method("POST").uri("/api/teams/messages").header("authorization", format!("Bearer {token}")).header("content-type", "application/json").body(Body::from(activity.to_string())).unwrap();
        let (s, v, _) = self.send(req).await;
        (s, v)
    }

    async fn activity(&self, activity: &Value) -> (StatusCode, Value) {
        self.activity_with(activity, None).await
    }

    /// Connect a tenant through admin consent, as Ada.
    async fn connect_tenant(&self, tenant: &str) -> String {
        let (s, out) = self.api("POST", "/api/teams/install", &self.admin_token, None).await;
        assert_eq!(s, StatusCode::OK, "{out}");
        let url = out["url"].as_str().unwrap();
        let state = url.split("state=").nth(1).unwrap().split('&').next().unwrap().to_string();
        self.page(&format!("/api/teams/oauth/callback?admin_consent=True&tenant={tenant}&state={state}")).await
    }

    /// Link `user` (with `token`) to Microsoft account `oid` in `tenant`.
    async fn link_microsoft(&self, token: &str, oid: &str, tenant: &str, name: &str) -> String {
        *self.mock.state.me.lock().unwrap() = json!({ "id": oid, "tid": tenant, "displayName": name, "userPrincipalName": format!("{oid}@contoso.example") });
        let (s, out) = self.api("POST", "/api/teams/connect", token, None).await;
        assert_eq!(s, StatusCode::OK, "{out}");
        let state = out["url"].as_str().unwrap().split("state=").nth(1).unwrap().split('&').next().unwrap().to_string();
        self.page(&format!("/api/teams/oauth/callback?code=c0de&state={state}")).await
    }

    /// A Discord interaction, signed with the application key (or `bad` to break it).
    async fn interaction(&self, payload: &Value) -> (StatusCode, Value) {
        let body = payload.to_string();
        let ts = (self.store.now_ms() / 1000).to_string();
        let mut msg = ts.as_bytes().to_vec();
        msg.extend_from_slice(body.as_bytes());
        let sig = hex(discord_key().sign(&msg).as_ref());
        let req = Request::builder().method("POST").uri("/api/discord/interactions").header("x-signature-ed25519", sig).header("x-signature-timestamp", ts).header("content-type", "application/json").body(Body::from(body)).unwrap();
        let (s, v, _) = self.send(req).await;
        (s, v)
    }

    /// Enable Tangent in the test Discord server (as Ada, who is linked as `discord_id`).
    async fn enable_discord(&self) -> String {
        *self.mock.state.me.lock().unwrap() = json!({ "discord_id": "1700000000000000001", "discord_name": "ada" });
        let (s, out) = self.api("POST", "/api/discord/install", &self.admin_token, None).await;
        assert_eq!(s, StatusCode::OK, "{out}");
        let state = out["url"].as_str().unwrap().split("state=").nth(1).unwrap().split('&').next().unwrap().to_string();
        self.page(&format!("/api/discord/oauth/callback?code=bot-code&guild_id={GUILD}&state={state}")).await
    }

    async fn link_discord(&self, token: &str, discord_id: &str, name: &str) -> String {
        *self.mock.state.me.lock().unwrap() = json!({ "discord_id": discord_id, "discord_name": name });
        let (s, out) = self.api("POST", "/api/discord/connect", token, None).await;
        assert_eq!(s, StatusCode::OK, "{out}");
        let state = out["url"].as_str().unwrap().split("state=").nth(1).unwrap().split('&').next().unwrap().to_string();
        self.page(&format!("/api/discord/oauth/callback?code=user-code&state={state}")).await
    }
}

fn sign_jwt(header: &Value, claims: &Value) -> String {
    let key = ring::signature::RsaKeyPair::from_pkcs8(&fixture("bot-key.pk8")).unwrap();
    let input = format!("{}.{}", b64(header.to_string().as_bytes()), b64(claims.to_string().as_bytes()));
    let mut sig = vec![0; key.public().modulus_len()];
    key.sign(&ring::signature::RSA_PKCS1_SHA256, &ring::rand::SystemRandom::new(), input.as_bytes(), &mut sig).unwrap();
    format!("{input}.{}", b64(&sig))
}

/// A channel message to the bot from `aad` in `tenant`, mentioning it.
fn channel_message(mock: &Mock, tenant: &str, aad: &str, id: &str, text: &str) -> Value {
    json!({
        "type": "message", "id": id, "timestamp": "2026-12-11T09:00:00Z", "channelId": "msteams",
        "serviceUrl": format!("{}/bot/", mock.url),
        "from": { "id": format!("29:{aad}"), "name": "Someone", "aadObjectId": aad },
        "conversation": { "id": format!("19:launch@thread.tacv2;messageid={id}"), "conversationType": "channel", "isGroup": true, "tenantId": tenant },
        "recipient": { "id": format!("28:{APP_ID}"), "name": "Tangent" },
        "text": format!("<at>Tangent</at> {text}"),
        "entities": [{ "type": "mention", "text": "<at>Tangent</at>", "mentioned": { "id": format!("28:{APP_ID}"), "name": "Tangent" } }],
        "channelData": {
            "tenant": { "id": tenant },
            "team": { "id": "19:team-eng@thread.tacv2", "aadGroupId": "team-eng", "name": "Engineering" },
            "channel": { "id": "19:launch@thread.tacv2", "name": "Launch" },
        },
    })
}

fn personal_message(mock: &Mock, tenant: &str, aad: &str, id: &str, text: &str) -> Value {
    json!({
        "type": "message", "id": id, "channelId": "msteams", "serviceUrl": format!("{}/bot/", mock.url),
        "from": { "id": format!("29:{aad}"), "name": "Someone", "aadObjectId": aad },
        "conversation": { "id": format!("a:dm-{aad}"), "conversationType": "personal", "tenantId": tenant },
        "recipient": { "id": format!("28:{APP_ID}"), "name": "Tangent" },
        "text": text, "channelData": { "tenant": { "id": tenant } },
    })
}

fn install_activity(mock: &Mock, tenant: &str) -> Value {
    json!({
        "type": "installationUpdate", "action": "add", "id": "inst-1", "channelId": "msteams", "serviceUrl": format!("{}/bot/", mock.url),
        "from": { "id": "29:aad-ada", "aadObjectId": "aad-ada" },
        "conversation": { "id": "19:general@thread.tacv2", "conversationType": "channel", "tenantId": tenant },
        "recipient": { "id": format!("28:{APP_ID}") },
        "channelData": { "tenant": { "id": tenant }, "team": { "id": "19:team-eng@thread.tacv2", "aadGroupId": "team-eng", "name": "Engineering" }, "settings": { "selectedChannel": { "id": "19:general@thread.tacv2" } } },
    })
}

/// A model speaking the Anthropic Messages shape, answering with `answer` and recording requests.
async fn ai_model(app: &App, answer: &str) -> Arc<Mutex<Vec<Value>>> {
    let seen = Arc::new(Mutex::new(vec![]));
    let (se, text) = (seen.clone(), answer.to_string());
    let router = Router::new().fallback(move |body: String| {
        let (se, text) = (se.clone(), text.clone());
        async move {
            se.lock().unwrap().push(serde_json::from_str::<Value>(&body).unwrap_or(Value::Null));
            axum::Json(json!({ "content": [{ "type": "text", "text": text }], "usage": { "input_tokens": 10, "output_tokens": 5 } }))
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    app.store.set_allow_private_outbound(true);
    let (s, out) = app.api("POST", "/api/ai/providers", &app.admin_token, Some(json!({"kind": "anthropic", "api_key": "sk-test", "base_url": format!("http://{addr}")}))).await;
    assert_eq!(s, StatusCode::CREATED, "{out}");
    seen
}

fn member(app: &App, name: &str, email: &str) -> (String, String) {
    let id = app.store.create_user(name, Some(email), "#222").unwrap();
    tangent_server::auth::set_role(&app.store, &id, "member").unwrap();
    app.store.mutate(&app.admin, None, &[m("team_members", &format!("{id}-tng"), "create", json!({"team_id": app.team, "user_id": id}))]).unwrap();
    let token = app.store.create_token(&id, "t").unwrap();
    (id, token)
}

// ---- Microsoft Teams ---------------------------------------------------------------------------------

#[tokio::test]
async fn bot_framework_tokens_are_checked() {
    let app = app().await;
    app.connect_tenant(CONTOSO).await;
    app.mock.clear();
    let msg = channel_message(&app.mock, CONTOSO, "aad-ada", "1001", "create issue Should not be filed");
    let good = app.good_claims();
    let now = app.store.now_ms() / 1000;
    let with = |k: &str, v: Value| {
        let mut c = good.clone();
        c[k] = v;
        c
    };
    let cases: Vec<(&str, Option<String>)> = vec![
        ("no token", Some(String::new())),
        ("wrong audience", Some(app.token(with("aud", json!("someone-else"))))),
        ("wrong issuer", Some(app.token(with("iss", json!("https://evil.example"))))),
        ("expired", Some(app.token(with("exp", json!(now - 3600))))),
        ("not yet valid", Some(app.token(with("nbf", json!(now + 3600))))),
        ("serviceUrl mismatch", Some(app.token(with("serviceUrl", json!("https://smba.evil.example/"))))),
        ("unknown key", Some(sign_jwt(&json!({ "alg": "RS256", "kid": "rotated-away" }), &good))),
        ("not RS256", Some(format!("{}.{}.", b64(br#"{"alg":"none","kid":"tangent-test-key"}"#), b64(good.to_string().as_bytes())))),
    ];
    for (why, token) in cases {
        let (s, out) = app.activity_with(&msg, token).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED, "{why}: {out}");
    }
    // A tampered body keeps the token valid but changes nothing it vouches for except the
    // serviceUrl claim, which must match the activity's.
    let mut tampered = msg.clone();
    tampered["serviceUrl"] = json!("https://smba.evil.example/");
    assert_eq!(app.activity(&tampered).await.0, StatusCode::UNAUTHORIZED);
    // A signature made with another key.
    let token = app.token(good.clone());
    let mut parts: Vec<String> = token.split('.').map(str::to_string).collect();
    parts[2] = b64(&[7u8; 256]);
    assert_eq!(app.activity_with(&msg, Some(parts.join("."))).await.0, StatusCode::UNAUTHORIZED);
    // A key endorsed only for another channel.
    *app.mock.state.jwks.lock().unwrap() = {
        let mut j: Value = serde_json::from_slice(&fixture("jwks.json")).unwrap();
        j["keys"][0]["kid"] = json!("skype-only");
        j["keys"][0]["endorsements"] = json!(["skype"]);
        j
    };
    let skype = sign_jwt(&json!({ "alg": "RS256", "kid": "skype-only" }), &good);
    let (s, out) = app.activity_with(&msg, Some(skype)).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED, "{out}");
    assert!(out["error"]["message"].as_str().unwrap().contains("endorsed"), "{out}");
    assert_eq!(app.query("SELECT COUNT(*) FROM issues WHERE title = 'Should not be filed'")[0][0], json!(0));
    assert!(app.mock.calls("/bot/").is_empty(), "nothing was sent to Teams");
    // A server without the app's credentials refuses everything.
    let mut bare = config(&app.mock);
    bare.teams.app_id = None;
    let r = router_with(app.store.clone(), bare);
    let res = r.oneshot(Request::builder().method("POST").uri("/api/teams/messages").body(Body::from(msg.to_string())).unwrap()).await.unwrap();
    assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn int_23_tenant_connection_and_app_install() {
    let app = app().await;
    // Only someone who manages integrations connects a tenant.
    app.api("PUT", "/api/workspace/permissions", &app.admin_token, Some(json!({"manage_integrations": "admin"}))).await;
    let (_, bo_token) = member(&app, "Bo Builder", "bo@example.com");
    assert_eq!(app.api("POST", "/api/teams/install", &bo_token, None).await.0, StatusCode::FORBIDDEN);
    let (_, status) = app.api("GET", "/api/teams", &bo_token, None).await;
    assert_eq!((status["configured"].clone(), status["can_manage"].clone(), status["tenants"].clone()), (json!(true), json!(false), json!([])));

    // Admin consent: Microsoft's page for the whole tenant.
    let (s, out) = app.api("POST", "/api/teams/install", &app.admin_token, None).await;
    assert_eq!(s, StatusCode::OK);
    let url = out["url"].as_str().unwrap();
    assert!(url.starts_with(&format!("{}/login/organizations/v2.0/adminconsent?client_id={APP_ID}", app.mock.url)), "{url}");
    assert!(url.contains("redirect_uri=http%3A%2F%2Ftangent.test%2Fapi%2Fteams%2Foauth%2Fcallback"), "{url}");
    let state = url.split("state=").nth(1).unwrap().to_string();
    // A forged state, and consent refused, connect nothing.
    let page = app.page(&format!("/api/teams/oauth/callback?admin_consent=True&tenant={CONTOSO}&state=forged")).await;
    assert!(page.contains("was not connected"), "{page}");
    let page = app.page(&format!("/api/teams/oauth/callback?error=access_denied&error_description=The+admin+canceled&state={state}")).await;
    assert!(page.contains("The admin canceled"), "{page}");
    assert_eq!(app.query("SELECT COUNT(*) FROM chat_installs WHERE provider = 'teams'")[0][0], json!(0));

    let page = app.connect_tenant(CONTOSO).await;
    assert!(page.contains("Microsoft Teams connected") && page.contains("Contoso"), "{page}");
    // The tenant's name came from Graph with the app's own token for that tenant.
    let org = &app.mock.calls("/graph/organization")[0];
    assert!(org.auth.as_deref().unwrap().contains(CONTOSO), "{org:?}");
    let token_call = app.mock.calls(&format!("/login/{CONTOSO}/oauth2/v2.0/token"));
    assert_eq!(token_call[0].body["grant_type"], "client_credentials");
    assert_eq!(token_call[0].body["client_secret"], "teams-secret");
    assert_eq!(app.query("SELECT workspace_id, workspace_name, installed_by FROM chat_installs WHERE provider = 'teams'")[0], vec![json!(CONTOSO), json!("Contoso"), json!(app.admin)]);
    // The directory connection is active.
    assert_eq!(app.query("SELECT status, account FROM integration_connections WHERE provider = 'teams' AND user_id IS NULL")[0], vec![json!("active"), json!(CONTOSO)]);

    // The Teams app package an admin uploads: a zip with the manifest and two icons.
    let req = Request::builder().uri("/api/teams/app-package").header("authorization", format!("Bearer {}", app.admin_token)).body(Body::empty()).unwrap();
    let (s, _, zip) = app.send(req).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(&zip[..4], b"PK\x03\x04");
    let text = String::from_utf8_lossy(&zip);
    for name in ["manifest.json", "color.png", "outline.png"] {
        assert!(text.contains(name), "{name} is in the package");
    }
    let manifest = teams::manifest(&app.config);
    assert_eq!(manifest["bots"][0]["botId"], APP_ID);
    assert_eq!(manifest["bots"][0]["scopes"], json!(["personal", "team", "groupChat"]));
    assert_eq!(manifest["validDomains"], json!(["tangent.test"]));

    // Installing the app in a team: Teams tells the bot, and settings list the team.
    let (s, _) = app.activity(&install_activity(&app.mock, CONTOSO)).await;
    assert_eq!(s, StatusCode::OK);
    let (_, status) = app.api("GET", "/api/teams", &app.admin_token, None).await;
    let t = &status["tenants"][0];
    assert_eq!((t["name"].clone(), t["connected_by_name"].clone()), (json!("Contoso"), json!("Ada Admin")));
    assert_eq!(t["teams"], json!([{ "id": "team-eng", "name": "Engineering" }]), "{status}");
    assert_eq!(status["messaging_endpoint"], "http://tangent.test/api/teams/messages");
    // Removing it forgets the team.
    let mut removed = install_activity(&app.mock, CONTOSO);
    removed["action"] = json!("remove");
    app.activity(&removed).await;
    let (_, status) = app.api("GET", "/api/teams", &app.admin_token, None).await;
    assert_eq!(status["tenants"][0]["teams"], json!([]));

    // Disconnecting: members can't, an admin can.
    assert_eq!(app.api("DELETE", &format!("/api/teams/install?tenant_id={CONTOSO}"), &bo_token, None).await.0, StatusCode::FORBIDDEN);
    assert_eq!(app.api("DELETE", &format!("/api/teams/install?tenant_id={CONTOSO}"), &app.admin_token, None).await.0, StatusCode::OK);
    assert_eq!(app.query("SELECT COUNT(*) FROM chat_installs WHERE provider = 'teams'")[0][0], json!(0));
    assert_eq!(app.query("SELECT status FROM integration_connections WHERE provider = 'teams' AND user_id IS NULL")[0][0], json!("disconnected"));
}

#[tokio::test]
async fn int_24_bot_creates_issues_and_projects_and_answers_questions() {
    let app = app().await;
    // In a tenant nobody connected, the bot says so and does nothing else.
    app.activity(&channel_message(&app.mock, CONTOSO, "aad-ada", "2001", "create issue Too early")).await;
    assert_eq!(app.mock.bot_texts().last().unwrap().1, teams::NOT_CONNECTED);
    app.connect_tenant(CONTOSO).await;
    app.mock.clear();

    // Help.
    app.activity(&channel_message(&app.mock, CONTOSO, "aad-ada", "2002", "help")).await;
    assert_eq!(app.mock.bot_texts()[0].1, teams::HELP);
    // The answer is a reply in the message's thread, with the bot's own token.
    let call = &app.mock.calls("/bot/v3/conversations/")[0];
    assert_eq!(call.path, "/bot/v3/conversations/19%3Alaunch%40thread.tacv2%3Bmessageid%3D2002/activities/2002");
    assert!(call.auth.as_deref().unwrap().contains("app-token:botframework.com"), "{call:?}");

    // A mention from someone Graph names by a workspace email (Ada) files an issue in the team
    // named. Without a confirmed link the bot files it as itself, naming her (wave 30 fix).
    let (s, _) = app.activity(&channel_message(&app.mock, CONTOSO, "aad-ada", "2003", "create issue TNG Printer on floor 3 jams")).await;
    assert_eq!(s, StatusCode::OK);
    let issue = app.newest_issue();
    assert_eq!(issue["title"], "Printer on floor 3 jams");
    assert_eq!(issue["creator_id"], teams::TEAMS_USER_ID);
    assert_eq!(issue["created_as"]["name"], "Ada Admin");
    assert_eq!(issue["source"], "teams");
    let ident = app.identifier(&issue);
    let link = app.query(&format!("SELECT source, title, subtitle, url FROM attachments WHERE issue_id = '{}'", issue["id"].as_str().unwrap()));
    assert_eq!(link[0][0], "teams");
    assert_eq!(link[0][1], "Teams message from Someone");
    assert_eq!(link[0][2], "#Launch");
    assert!(link[0][3].as_str().unwrap().starts_with("https://teams.microsoft.com/l/message/19%3Alaunch%40thread.tacv2/2003"), "{link:?}");
    let reply = app.mock.bot_texts().last().unwrap().1.clone();
    assert_eq!(reply, format!("Created [{ident} Printer on floor 3 jams](http://tangent.test/issue/{ident})."));

    // A direct message starts a project.
    app.activity(&personal_message(&app.mock, CONTOSO, "aad-ada", "2004", "create project Mobile launch")).await;
    let project = app.query("SELECT name, creator_id, team_ids FROM projects WHERE name = 'Mobile launch'");
    assert_eq!(project[0][1], json!(teams::TEAMS_USER_ID));
    assert!(project[0][2].as_str().unwrap().contains(&app.team));
    assert!(app.mock.bot_texts().last().unwrap().1.starts_with("Created project [Mobile launch](http://tangent.test/project/"), "{:?}", app.mock.bot_texts());

    // Someone Graph can't match to a person of the workspace gets nothing filed.
    let before = app.query("SELECT COUNT(*) FROM issues")[0][0].clone();
    app.activity(&channel_message(&app.mock, CONTOSO, "aad-stranger", "2005", "create issue From a guest")).await;
    assert_eq!(app.query("SELECT COUNT(*) FROM issues")[0][0], before);
    assert_eq!(app.mock.bot_texts().last().unwrap().1, teams::NOT_A_MEMBER);

    // Questions go to the built-in agent, as the person, only once they linked their account
    // themselves (an email match isn't enough).
    let model = ai_model(&app, "TNG-1 is in Todo and nobody has it.").await;
    app.activity(&channel_message(&app.mock, CONTOSO, "aad-ada", "2006", "what's going on with TNG-1?")).await;
    assert_eq!(app.mock.bot_texts().last().unwrap().1, teams::LINK_FIRST);
    assert!(model.lock().unwrap().is_empty());
    app.link_microsoft(&app.admin_token, "aad-ada", CONTOSO, "Ada Admin").await;
    app.mock.clear();
    app.activity(&channel_message(&app.mock, CONTOSO, "aad-ada", "2007", "what's going on with TNG-1?")).await;
    let seen = model.lock().unwrap().clone();
    assert_eq!(seen.len(), 1);
    assert!(seen[0].to_string().contains("Microsoft Teams"), "the agent is told where it answers");
    // In a channel the answer goes to the asker in a private chat; the channel hears only that.
    let open = &app.mock.calls("/bot/v3/conversations")[0];
    assert_eq!(open.path, "/bot/v3/conversations");
    assert_eq!(open.body["members"], json!([{ "id": "29:aad-ada" }]));
    assert_eq!(open.body["isGroup"], false);
    let texts = app.mock.bot_texts();
    assert!(texts.iter().any(|(p, t)| p.starts_with("/bot/v3/conversations/a%3Aprivate-") && t == "TNG-1 is in Todo and nobody has it."), "{texts:?}");
    assert_eq!(texts.last().unwrap().1, "I sent you my answer in a private chat.");
    // A direct message is answered right there.
    app.mock.clear();
    app.activity(&personal_message(&app.mock, CONTOSO, "aad-ada", "2008", "what's going on with TNG-1?")).await;
    assert_eq!(app.mock.bot_texts(), vec![("/bot/v3/conversations/a%3Adm-aad-ada/activities/2008".to_string(), "TNG-1 is in Todo and nobody has it.".to_string())]);
}

#[tokio::test]
async fn int_25_microsoft_account_linking() {
    let app = app().await;
    let (bo, bo_token) = member(&app, "Bo Builder", "bo.builder@example.com");
    // Nothing to link to before a tenant is connected.
    assert_eq!(app.api("POST", "/api/teams/connect", &bo_token, None).await.0, StatusCode::CONFLICT);
    app.connect_tenant(CONTOSO).await;
    let (s, out) = app.api("POST", "/api/teams/connect", &bo_token, None).await;
    assert_eq!(s, StatusCode::OK);
    let url = out["url"].as_str().unwrap();
    assert!(url.contains("/login/organizations/oauth2/v2.0/authorize?client_id=") && url.contains("response_type=code"), "{url}");
    assert!(url.contains("scope=openid+profile+offline_access+User.Read+Team.ReadBasic.All+Channel.ReadBasic.All"), "{url}");

    // Bo's Microsoft email differs from his Tangent one: the bot doesn't know him.
    app.activity(&channel_message(&app.mock, CONTOSO, "aad-bo2", "3001", "create issue Before linking")).await;
    assert_eq!(app.mock.bot_texts().last().unwrap().1, teams::NOT_A_MEMBER);

    // Linking his account: the code is traded, Graph names him, and the link is his.
    let page = app.link_microsoft(&bo_token, "aad-bo2", CONTOSO, "Bo B. (Contoso)").await;
    assert!(page.contains("Microsoft account connected") && page.contains("Bo B. (Contoso)"), "{page}");
    let exchange = app.mock.calls("/login/organizations/oauth2/v2.0/token");
    assert_eq!(exchange[0].body["grant_type"], "authorization_code");
    assert_eq!(exchange[0].body["code"], "c0de");
    assert_eq!(app.query("SELECT workspace_id, external_user_id, user_id, confirmed FROM chat_users WHERE provider = 'teams'")[0], vec![json!(CONTOSO), json!("aad-bo2"), json!(bo), json!(1)]);
    let creds = app.query(&format!("SELECT credentials FROM integration_connections WHERE provider = 'teams' AND user_id = '{bo}'"));
    assert!(creds[0][0].as_str().unwrap().starts_with("v1:") && !creds[0][0].as_str().unwrap().contains("user-token"), "tokens are encrypted at rest");
    let (_, status) = app.api("GET", "/api/teams", &bo_token, None).await;
    assert_eq!(status["me"]["linked"], true);
    assert_eq!(status["me"]["tenant_name"], "Contoso");

    // Now the bot knows him and acts as him.
    app.activity(&channel_message(&app.mock, CONTOSO, "aad-bo2", "3002", "create issue After linking")).await;
    let issue = app.newest_issue();
    assert_eq!((issue["title"].clone(), issue["creator_id"].clone()), (json!("After linking"), json!(bo)));

    // One Microsoft account per person: linking another replaces the first.
    app.link_microsoft(&bo_token, "aad-bo3", CONTOSO, "Bo Again").await;
    assert_eq!(app.query(&format!("SELECT external_user_id FROM chat_users WHERE provider = 'teams' AND user_id = '{bo}'")), vec![vec![json!("aad-bo3")]]);
    // An account from a tenant that isn't connected is refused.
    let page = app.link_microsoft(&bo_token, "aad-elsewhere", "33333333-0000-0000-0000-000000000000", "Elsewhere").await;
    assert!(page.contains("isn't connected to that Microsoft tenant"), "{page}");
    // Unlinking.
    assert_eq!(app.api("DELETE", "/api/teams/me", &bo_token, None).await.0, StatusCode::OK);
    assert_eq!(app.query(&format!("SELECT COUNT(*) FROM chat_users WHERE provider = 'teams' AND user_id = '{bo}'"))[0][0], json!(0));
}

#[tokio::test]
async fn int_26_project_channel_posts_updates_and_gives_context() {
    let app = app().await;
    app.connect_tenant(CONTOSO).await;
    app.activity(&install_activity(&app.mock, CONTOSO)).await;
    app.store.mutate(&app.admin, None, &[m("projects", "p1", "create", json!({"name": "Faster search", "team_ids": [app.team], "lead_team_id": app.team}))]).unwrap();
    // Picking a channel needs your own Microsoft account.
    assert_eq!(app.api("GET", "/api/teams/channels", &app.admin_token, None).await.0, StatusCode::CONFLICT);
    app.link_microsoft(&app.admin_token, "aad-ada", CONTOSO, "Ada Admin").await;
    let (s, out) = app.api("GET", "/api/teams/channels", &app.admin_token, None).await;
    assert_eq!(s, StatusCode::OK, "{out}");
    let names: Vec<&str> = out["channels"].as_array().unwrap().iter().map(|c| c["channel_name"].as_str().unwrap()).collect();
    assert_eq!(names, ["Launch", "General"], "shared channels can't be connected");
    // Ada's own delegated token was used, not the app's.
    assert!(app.mock.calls("/graph/me/joinedTeams")[0].auth.as_deref().unwrap().contains("user-token:aad-ada"));
    // A shared channel, or one from a team she isn't in, is refused.
    let (s, _) = app.api("POST", "/api/teams/project-channels", &app.admin_token, Some(json!({"project_id": "p1", "channel_id": "19:partners@thread.tacv2"}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, out) = app.api("POST", "/api/teams/project-channels", &app.admin_token, Some(json!({"project_id": "p1", "channel_id": "19:launch@thread.tacv2"}))).await;
    assert_eq!(s, StatusCode::OK, "{out}");
    let pc = &out["project_channels"][0];
    assert_eq!((pc["channel_name"].clone(), pc["team_name"].clone(), pc["project_name"].clone()), (json!("Launch"), json!("Engineering"), json!("Faster search")));

    // A new project update is posted to the channel as a new post.
    app.mock.clear();
    app.store.mutate(&app.admin, None, &[m("project_updates", "u1", "create", json!({"project_id": "p1", "health": "at_risk", "body": "Indexing is behind; we need another week."}))]).unwrap();
    let posted = tangent_server::chat::notify::dispatch_pending(&app.store, &app.config).await;
    assert_eq!(posted, 1);
    let post = &app.mock.calls("/bot/v3/conversations")[0];
    assert_eq!(post.path, "/bot/v3/conversations");
    assert_eq!(post.body["channelData"]["channel"]["id"], "19:launch@thread.tacv2");
    assert_eq!(post.body["isGroup"], true);
    let text = post.body["activity"]["text"].as_str().unwrap();
    assert!(text.starts_with("Project update for [Faster search](http://tangent.test/project/") && text.contains("At risk") && text.contains("Indexing is behind"), "{text}");
    // Other activity doesn't go to Teams.
    app.mock.clear();
    app.store.mutate(&app.admin, None, &[m("issues", "i9", "create", json!({"team_id": app.team, "title": "Unrelated", "project_id": "p1"}))]).unwrap();
    tangent_server::chat::notify::dispatch_pending(&app.store, &app.config).await;
    assert!(app.mock.calls("/bot/").is_empty());

    // In that channel the bot files into the project and answers with it in mind.
    app.activity(&channel_message(&app.mock, CONTOSO, "aad-ada", "4001", "create issue Ranking ignores titles")).await;
    let issue = app.newest_issue();
    assert_eq!(issue["project_id"], "p1");
    assert!(app.mock.bot_texts().last().unwrap().1.ends_with("in project **Faster search**."), "{:?}", app.mock.bot_texts());
    let model = ai_model(&app, "It's at risk: indexing is behind.").await;
    app.activity(&channel_message(&app.mock, CONTOSO, "aad-ada", "4002", "how is this project doing?")).await;
    let system = model.lock().unwrap()[0].to_string();
    assert!(system.contains("connected to the project \\\"Faster search\\\""), "{system}");

    // Removing the connection stops the posts.
    let id = pc["id"].as_str().unwrap().to_string();
    assert_eq!(app.api("DELETE", &format!("/api/teams/project-channels/{id}"), &app.admin_token, None).await.0, StatusCode::OK);
    app.mock.clear();
    app.store.mutate(&app.admin, None, &[m("project_updates", "u2", "create", json!({"project_id": "p1", "health": "on_track", "body": "Back on track."}))]).unwrap();
    tangent_server::chat::notify::dispatch_pending(&app.store, &app.config).await;
    assert!(app.mock.calls("/bot/").is_empty());
}

#[tokio::test]
async fn int_27_several_tenants() {
    let app = app().await;
    assert!(app.connect_tenant(CONTOSO).await.contains("Contoso"));
    let (_, again) = app.api("POST", "/api/teams/install", &app.admin_token, None).await;
    assert_eq!(again["another"], true, "a second tenant can be added");
    assert!(app.connect_tenant(FABRIKAM).await.contains("Fabrikam"));
    let (_, status) = app.api("GET", "/api/teams", &app.admin_token, None).await;
    let names: Vec<&str> = status["tenants"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["Contoso", "Fabrikam"]);
    // The bot works in each.
    app.activity(&channel_message(&app.mock, CONTOSO, "aad-ada", "5001", "create issue From Contoso")).await;
    app.activity(&channel_message(&app.mock, FABRIKAM, "aad-ada", "5002", "create issue From Fabrikam")).await;
    assert_eq!(app.query("SELECT COUNT(*) FROM issues WHERE title IN ('From Contoso', 'From Fabrikam') AND source = 'teams'")[0][0], json!(2));
    // Graph was asked in the sender's own tenant.
    let lookups: Vec<String> = app.mock.calls("/login/").into_iter().filter(|c| c.body["scope"] == "https://graph.microsoft.com/.default").map(|c| c.path).collect();
    assert!(lookups.iter().any(|p| p.contains(FABRIKAM)), "{lookups:?}");
    // Disconnecting one keeps the other.
    app.api("DELETE", &format!("/api/teams/install?tenant_id={CONTOSO}"), &app.admin_token, None).await;
    let (_, status) = app.api("GET", "/api/teams", &app.admin_token, None).await;
    assert_eq!(status["tenants"].as_array().unwrap().len(), 1);
    assert_eq!(status["tenants"][0]["name"], "Fabrikam");
    app.mock.clear();
    app.activity(&channel_message(&app.mock, CONTOSO, "aad-ada", "5003", "create issue After disconnecting")).await;
    assert_eq!(app.mock.bot_texts().last().unwrap().1, teams::NOT_CONNECTED);
}

// ---- Discord -----------------------------------------------------------------------------------------

fn command(user: &str, sub: &str, options: Value) -> Value {
    json!({
        "type": 2, "id": "int-1", "application_id": DISCORD_APP, "guild_id": GUILD, "channel_id": "1400000000000000001", "token": "interaction-token",
        "member": { "user": { "id": user, "username": "someone" } },
        "data": { "id": "cmd-1", "name": "tangent", "type": 1, "options": [{ "type": 1, "name": sub, "options": options }] },
    })
}

fn autocomplete(user: &str, sub: &str, options: Value) -> Value {
    let mut c = command(user, sub, options);
    c["type"] = json!(4);
    c
}

const ADA_DISCORD: &str = "1700000000000000001";

#[tokio::test]
async fn discord_interactions_are_signed() {
    let app = app().await;
    // A ping, signed: pong.
    let (s, out) = app.interaction(&json!({ "type": 1 })).await;
    assert_eq!((s, out), (StatusCode::OK, json!({ "type": 1 })));
    let body = json!({ "type": 1 }).to_string();
    let ts = (app.store.now_ms() / 1000).to_string();
    let sign = |ts: &str, body: &str| {
        let mut msg = ts.as_bytes().to_vec();
        msg.extend_from_slice(body.as_bytes());
        hex(discord_key().sign(&msg).as_ref())
    };
    let send = |sig: Option<String>, ts: Option<String>, body: String| {
        let mut b = Request::builder().method("POST").uri("/api/discord/interactions");
        if let Some(s) = sig {
            b = b.header("x-signature-ed25519", s);
        }
        if let Some(t) = ts {
            b = b.header("x-signature-timestamp", t);
        }
        b.body(Body::from(body)).unwrap()
    };
    // Tampered body, stale timestamp, missing headers, another key: refused.
    assert_eq!(app.send(send(Some(sign(&ts, &body)), Some(ts.clone()), json!({ "type": 2 }).to_string())).await.0, StatusCode::UNAUTHORIZED);
    let old = (app.store.now_ms() / 1000 - 600).to_string();
    assert_eq!(app.send(send(Some(sign(&old, &body)), Some(old), body.clone())).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(app.send(send(None, None, body.clone())).await.0, StatusCode::UNAUTHORIZED);
    let other = ring::signature::Ed25519KeyPair::from_seed_unchecked(&[1u8; 32]).unwrap();
    let mut msg = ts.as_bytes().to_vec();
    msg.extend_from_slice(body.as_bytes());
    assert_eq!(app.send(send(Some(hex(other.sign(&msg).as_ref())), Some(ts.clone()), body.clone())).await.0, StatusCode::UNAUTHORIZED);
    // Without the public key the server refuses everything.
    let mut bare = config(&app.mock);
    bare.discord.public_key = None;
    let res = router_with(app.store.clone(), bare).oneshot(send(Some(sign(&ts, &body)), Some(ts), body)).await.unwrap();
    assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn int_73_create_issue_command() {
    let app = app().await;
    // Before it is enabled in the Discord server.
    let (_, out) = app.interaction(&command(ADA_DISCORD, "issue", json!([{ "name": "title", "value": "x" }, { "name": "team", "value": "TNG" }]))).await;
    assert_eq!(out["data"]["content"], discord::NOT_ENABLED);
    assert_eq!(out["data"]["flags"], 64);
    // An admin enables it: the bot joins with the permissions it needs, and `/tangent` is registered.
    let (_, start) = app.api("POST", "/api/discord/install", &app.admin_token, None).await;
    let url = start["url"].as_str().unwrap();
    assert!(url.starts_with("https://discord.com/oauth2/authorize?client_id=1300000000000000001") && url.contains("scope=identify+bot+applications.commands") && url.contains(&format!("permissions={}", discord::BOT_PERMISSIONS)), "{url}");
    let page = app.enable_discord().await;
    assert!(page.contains("Tangent is enabled in Tangent Community"), "{page}");
    let reg = &app.mock.calls(&format!("/discord/applications/{DISCORD_APP}/guilds/{GUILD}/commands"))[0];
    assert_eq!(reg.method, "PUT");
    assert_eq!(reg.auth.as_deref(), Some("Bot discord-bot-token"));
    let subs: Vec<&str> = reg.body[0]["options"].as_array().unwrap().iter().map(|o| o["name"].as_str().unwrap()).collect();
    assert_eq!(subs, ["issue", "search", "wrap"]);
    let fields: Vec<(String, bool)> = reg.body[0]["options"][0]["options"].as_array().unwrap().iter().map(|o| (o["name"].as_str().unwrap().to_string(), o["required"].as_bool().unwrap())).collect();
    assert_eq!(fields, [("title".into(), true), ("team".into(), true), ("description".into(), false), ("status".into(), false), ("assignee".into(), false), ("project".into(), false)]);

    // Someone who hasn't linked their account is told how, privately.
    let jo = "1600000000000000001";
    let (_, out) = app.interaction(&command(jo, "issue", json!([{ "name": "title", "value": "x" }, { "name": "team", "value": "TNG" }]))).await;
    assert_eq!((out["data"]["content"].clone(), out["data"]["flags"].clone()), (json!(discord::LINK_FIRST), json!(64)));

    // Autocomplete offers what the linked person can pick.
    let (bo, _) = member(&app, "Bo Builder", "bo@example.com");
    app.store.mutate(&app.admin, None, &[m("projects", "p1", "create", json!({"name": "Faster search", "team_ids": [app.team]}))]).unwrap();
    let (_, out) = app.interaction(&autocomplete(ADA_DISCORD, "issue", json!([{ "name": "title", "value": "x" }, { "name": "team", "value": "", "focused": true }]))).await;
    assert_eq!(out["type"], 8);
    assert_eq!(out["data"]["choices"], json!([{ "name": "Tangent (TNG)", "value": app.team }]));
    let (_, out) = app.interaction(&autocomplete(ADA_DISCORD, "issue", json!([{ "name": "team", "value": app.team }, { "name": "status", "value": "prog", "focused": true }]))).await;
    assert_eq!(out["data"]["choices"], json!([{ "name": "In Progress", "value": app.state("In Progress") }]));
    let (_, out) = app.interaction(&autocomplete(ADA_DISCORD, "issue", json!([{ "name": "team", "value": app.team }, { "name": "assignee", "value": "bo", "focused": true }]))).await;
    assert_eq!(out["data"]["choices"], json!([{ "name": "Bo Builder", "value": bo }]));
    let (_, out) = app.interaction(&autocomplete(ADA_DISCORD, "issue", json!([{ "name": "project", "value": "", "focused": true }]))).await;
    assert_eq!(out["data"]["choices"], json!([{ "name": "Faster search", "value": "p1" }]));
    // An unlinked person gets no names.
    let (_, out) = app.interaction(&autocomplete(jo, "issue", json!([{ "name": "assignee", "value": "", "focused": true }]))).await;
    assert_eq!(out["data"]["choices"], json!([]));

    // Filing with every field.
    let (_, out) = app
        .interaction(&command(
            ADA_DISCORD,
            "issue",
            json!([
                { "name": "title", "value": "Export button does nothing on Safari" },
                { "name": "team", "value": app.team },
                { "name": "description", "value": "Clicking **Export** shows no dialog." },
                { "name": "status", "value": app.state("In Progress") },
                { "name": "assignee", "value": bo },
                { "name": "project", "value": "p1" },
            ]),
        ))
        .await;
    let issue = app.newest_issue();
    let ident = app.identifier(&issue);
    assert_eq!(issue["title"], "Export button does nothing on Safari");
    assert_eq!(issue["description"], "Clicking **Export** shows no dialog.");
    assert_eq!(issue["state_id"], app.state("In Progress").as_str());
    assert_eq!(issue["assignee_id"], bo.as_str());
    assert_eq!(issue["project_id"], "p1");
    assert_eq!(issue["creator_id"], app.admin.as_str());
    assert_eq!(issue["source"], "discord");
    // The confirmation is posted to the channel (not only to the person), with the issue's card.
    assert_eq!(out["type"], 4);
    assert!(out["data"]["flags"].is_null());
    assert_eq!(out["data"]["content"], format!("Ada Admin created [{ident} Export button does nothing on Safari](<http://tangent.test/issue/{ident}>) in Tangent."));
    let embed = &out["data"]["embeds"][0];
    assert_eq!(embed["url"], format!("http://tangent.test/issue/{ident}"));
    assert!(embed["fields"].as_array().unwrap().iter().any(|f| f["value"] == "In Progress"), "{embed}");
    // Names typed instead of picked work too; a wrong one is refused privately.
    let (_, out) = app.interaction(&command(ADA_DISCORD, "issue", json!([{ "name": "title", "value": "Typed names" }, { "name": "team", "value": "tng" }, { "name": "status", "value": "todo" }]))).await;
    assert!(out["data"]["content"].as_str().unwrap().contains("Typed names"), "{out}");
    let (_, out) = app.interaction(&command(ADA_DISCORD, "issue", json!([{ "name": "title", "value": "x" }, { "name": "team", "value": "NOPE" }]))).await;
    assert_eq!((out["data"]["content"].clone(), out["data"]["flags"].clone()), (json!("Pick a team you can file into."), json!(64)));
    let (_, out) = app.interaction(&command(ADA_DISCORD, "issue", json!([{ "name": "title", "value": "x" }, { "name": "team", "value": "TNG" }, { "name": "status", "value": "Shipped" }]))).await;
    assert_eq!(out["data"]["content"], "Tangent has no status called \"Shipped\".");
}

#[tokio::test]
async fn int_74_search_command_posts_the_chosen_issue() {
    let app = app().await;
    app.enable_discord().await;
    let (sec, _) = seed::create_team(&app.store, &app.admin, "SEC", "Security", "#000").unwrap();
    app.store.mutate(&app.admin, None, &[m("teams", &sec, "update", json!({"private": true}))]).unwrap();
    app.store.mutate(&app.admin, None, &[m("issues", "s1", "create", json!({"team_id": sec, "title": "Embargoed login bypass"}))]).unwrap();
    app.store.mutate(&app.admin, None, &[m("issues", "a1", "create", json!({"team_id": app.team, "title": "Login page flickers", "description": "On slow networks"}))]).unwrap();
    let (bo, bo_token) = member(&app, "Bo Builder", "bo@example.com");
    let _ = bo;
    app.link_discord(&bo_token, "1800000000000000001", "bo").await;

    // As Bo types, issues he can see are suggested; the private team's are not.
    let (_, out) = app.interaction(&autocomplete("1800000000000000001", "search", json!([{ "name": "query", "value": "login", "focused": true }]))).await;
    let names: Vec<&str> = out["data"]["choices"].as_array().unwrap().iter().map(|c| c["name"].as_str().unwrap()).collect();
    assert!(names.iter().any(|n| n.ends_with("Login page flickers")), "{names:?}");
    assert!(!names.iter().any(|n| n.contains("Embargoed")), "{names:?}");
    let picked = out["data"]["choices"][0]["value"].as_str().unwrap().to_string();
    // Choosing one posts it for the channel.
    let (_, out) = app.interaction(&command("1800000000000000001", "search", json!([{ "name": "query", "value": picked }]))).await;
    assert_eq!(out["type"], 4);
    assert!(out["data"]["flags"].is_null(), "visible to the channel");
    assert!(out["data"]["content"].as_str().unwrap().contains("Login page flickers"), "{out}");
    assert_eq!(out["data"]["embeds"][0]["description"], "On slow networks");
    // By identifier, too.
    let (_, out) = app.interaction(&command("1800000000000000001", "search", json!([{ "name": "query", "value": "TNG-1" }]))).await;
    assert!(out["data"]["content"].as_str().unwrap().starts_with("[TNG-1 Issue 1]"), "{out}");
    // The private team's issue is never posted, even by id or identifier.
    let (_, out) = app.interaction(&command("1800000000000000001", "search", json!([{ "name": "query", "value": "s1" }]))).await;
    assert_eq!(out["data"]["flags"], 64);
    let (_, out) = app.interaction(&command("1800000000000000001", "search", json!([{ "name": "query", "value": "SEC-1" }]))).await;
    assert_eq!(out["data"]["flags"], 64);
    // Ada can see it, and it is shown to her alone: a channel carries only public teams' issues.
    let (_, out) = app.interaction(&command(ADA_DISCORD, "search", json!([{ "name": "query", "value": "embargoed" }]))).await;
    assert!(out["data"]["content"].as_str().unwrap().contains("Embargoed login bypass"), "{out}");
    assert_eq!(out["data"]["flags"], 64, "a private team's issue is never posted for the channel");
}

#[tokio::test]
async fn int_75_daily_wrap() {
    let app = app().await;
    app.enable_discord().await;
    let (bo, _) = member(&app, "Bo Builder", "bo@example.com");
    let day = 24 * 60 * 60 * 1000;
    let t0 = 1_765_400_000_000_i64;
    // Two days ago: Ada finished one (too old for the wrap).
    app.store.set_now(Some(t0));
    let mk = |id: &str, title: &str, who: &str| app.store.mutate(&app.admin, None, &[m("issues", id, "create", json!({"team_id": app.team, "title": title, "assignee_id": who}))]).unwrap();
    mk("old", "Finished two days ago", &app.admin);
    mk("done", "Finished this morning", &app.admin);
    mk("wip", "Started this morning", &app.admin);
    mk("bos", "Bo's own work", &bo);
    mk("idle", "Not touched", &app.admin);
    let set = |id: &str, state: &str| app.store.mutate(&app.admin, None, &[m("issues", id, "update", json!({"state_id": app.state(state)}))]).unwrap();
    set("old", "In Progress");
    set("old", "Done");
    app.store.set_now(Some(t0 + 2 * day - 3 * 60 * 60 * 1000));
    set("done", "In Progress");
    set("done", "Done");
    set("wip", "In Progress");
    set("bos", "Done");
    app.store.set_now(Some(t0 + 2 * day));
    let (_, out) = app.interaction(&command(ADA_DISCORD, "wrap", json!([]))).await;
    assert_eq!(out["type"], 4);
    assert!(out["data"]["flags"].is_null(), "posted to the channel");
    let text = out["data"]["content"].as_str().unwrap();
    assert!(text.starts_with("**Ada Admin's daily wrap**"), "{text}");
    assert!(text.contains("**Completed (1)**") && text.contains("Finished this morning"), "{text}");
    assert!(text.contains("**Started (1)**") && text.contains("Started this morning"), "{text}");
    for absent in ["Finished two days ago", "Bo's own work", "Not touched"] {
        assert!(!text.contains(absent), "{absent}: {text}");
    }
    // Nothing in the last day.
    app.store.set_now(Some(t0 + 5 * day));
    let (_, out) = app.interaction(&command(ADA_DISCORD, "wrap", json!([]))).await;
    assert_eq!(out["data"]["content"], "**Ada Admin's daily wrap**\nNo issues started or completed in the last day.");
}

#[tokio::test]
async fn int_76_discord_message_links() {
    let app = app().await;
    let url = "https://discord.com/channels/1200000000000000001/1400000000000000001/1500000000000000001";
    // Without the bot in that server, the link is still attached, without the message's details.
    let (s, out) = app.api("POST", "/api/discord/link-message", &app.admin_token, Some(json!({"issue_id": "TNG-1", "url": url}))).await;
    assert_eq!(s, StatusCode::CREATED, "{out}");
    assert_eq!(out["title"], "Discord message");
    app.api("DELETE", &format!("/api/discord/install?guild_id={GUILD}"), &app.admin_token, None).await;
    // With the bot there (Read Message History), it names the author, channel and first line.
    app.enable_discord().await;
    let (s, out) = app.api("POST", "/api/discord/link-message", &app.admin_token, Some(json!({"issue_id": "TNG-2", "url": url}))).await;
    assert_eq!(s, StatusCode::CREATED, "{out}");
    assert_eq!(out["title"], "Discord message from Jo Requester");
    assert_eq!(out["subtitle"], "#bug-reports · The export button does nothing on Safari");
    let row = app.query("SELECT a.source, a.external_id, a.url FROM attachments a JOIN issues i ON i.id = a.issue_id WHERE i.title = 'Issue 2'");
    assert_eq!(row[0], vec![json!("discord"), json!("1400000000000000001/1500000000000000001"), json!(url)]);
    // Once per issue.
    let (s, out) = app.api("POST", "/api/discord/link-message", &app.admin_token, Some(json!({"issue_id": "TNG-2", "url": url}))).await;
    assert_eq!((s, out["created"].clone()), (StatusCode::OK, json!(false)));
    // Not a message link; an issue the person can't see.
    let (s, _) = app.api("POST", "/api/discord/link-message", &app.admin_token, Some(json!({"issue_id": "TNG-2", "url": "https://discord.gg/invite"}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _) = app.api("POST", "/api/discord/link-message", &app.admin_token, Some(json!({"issue_id": "TNG-404", "url": url}))).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    // A Discord URL added as a plain link is named Discord too, so the Links › Discord filter finds both.
    app.store.mutate(&app.admin, None, &[m("attachments", "l3", "create", json!({"issue_id": "i3", "kind": "link", "url": "https://discord.com/channels/1/2/3", "title": "Thread"}))]).unwrap();
    assert_eq!(app.query("SELECT source FROM attachments WHERE id = 'l3'")[0][0], json!("discord"));
}

// ---- wave 30 fix pass ---------------------------------------------------------------------------------

/// Defect 9: /tangent search, wrap and issue never post a private team's issue for the channel:
/// such an answer is shown only to the person who asked.
#[tokio::test]
async fn wave30_fix_discord_private_results_are_ephemeral() {
    let app = app().await;
    app.enable_discord().await;
    let (sec, sec_states) = seed::create_team(&app.store, &app.admin, "SEC", "Security", "#000").unwrap();
    app.store.mutate(&app.admin, None, &[m("teams", &sec, "update", json!({"private": true}))]).unwrap();
    // Creating in the private team: confirmed privately.
    let (_, out) = app.interaction(&command(ADA_DISCORD, "issue", json!([{ "name": "title", "value": "Rotate leaked key" }, { "name": "team", "value": "SEC" }]))).await;
    assert!(out["data"]["content"].as_str().unwrap().contains("Rotate leaked key"), "{out}");
    assert_eq!(out["data"]["flags"], 64, "{out}");
    // Searching for it: privately.
    let (_, out) = app.interaction(&command(ADA_DISCORD, "search", json!([{ "name": "query", "value": "SEC-1" }]))).await;
    assert_eq!(out["data"]["flags"], 64, "{out}");
    // The wrap: public when it names only public teams' issues, private once it names a private one.
    let done = |team_states: &Vec<(String, String)>, n: &str| team_states.iter().find(|(x, _)| x == n).unwrap().1.clone();
    app.store.mutate(&app.admin, None, &[m("issues", "i1", "update", json!({"assignee_id": app.admin, "state_id": app.state("Done")}))]).unwrap();
    let (_, out) = app.interaction(&command(ADA_DISCORD, "wrap", json!([]))).await;
    assert!(out["data"]["flags"].is_null(), "{out}");
    let sec_issue = app.newest_issue();
    app.store.mutate(&app.admin, None, &[m("issues", sec_issue["id"].as_str().unwrap(), "update", json!({"assignee_id": app.admin, "state_id": done(&sec_states, "Done")}))]).unwrap();
    let (_, out) = app.interaction(&command(ADA_DISCORD, "wrap", json!([]))).await;
    assert!(out["data"]["content"].as_str().unwrap().contains("Rotate leaked key"), "{out}");
    assert_eq!(out["data"]["flags"], 64, "{out}");
}

/// Defect 9: the bot reads a linked message only for a caller whose own Discord account can see
/// that channel; anyone else gets the link attached without its content.
#[tokio::test]
async fn wave30_fix_discord_link_message_reads_only_what_the_caller_can_see() {
    let app = app().await;
    app.enable_discord().await;
    let bug = "https://discord.com/channels/1200000000000000001/1400000000000000001/1500000000000000001";
    let mods = "https://discord.com/channels/1200000000000000001/1400000000000000002/1500000000000000002";
    let (_, cy_token) = member(&app, "Cy Member", "cy@example.com");
    let (_, bo_token) = member(&app, "Bo Builder", "bo@example.com");
    app.link_discord(&bo_token, "1800000000000000001", "bo").await;
    // Cy has no linked Discord account: attached, nothing read.
    app.mock.clear();
    let (s, out) = app.api("POST", "/api/discord/link-message", &cy_token, Some(json!({"issue_id": "TNG-1", "url": bug}))).await;
    assert_eq!(s, StatusCode::CREATED, "{out}");
    assert_eq!(out["title"], "Discord message");
    assert!(app.mock.calls("/discord/channels/1400000000000000001/messages").is_empty(), "the bot read nothing for Cy");
    // Ada is linked but #mods is hidden from her: nothing read.
    app.mock.clear();
    let (s, out) = app.api("POST", "/api/discord/link-message", &app.admin_token, Some(json!({"issue_id": "TNG-2", "url": mods}))).await;
    assert_eq!(s, StatusCode::CREATED, "{out}");
    assert_eq!(out["title"], "Discord message");
    assert!(app.mock.calls("/discord/channels/1400000000000000002/messages").is_empty());
    // Ada can see #bug-reports: named. Bo has the mod role: #mods is named for him.
    let (_, out) = app.api("POST", "/api/discord/link-message", &app.admin_token, Some(json!({"issue_id": "TNG-3", "url": bug}))).await;
    assert_eq!(out["title"], "Discord message from Jo Requester");
    let (_, out) = app.api("POST", "/api/discord/link-message", &bo_token, Some(json!({"issue_id": "TNG-3", "url": mods}))).await;
    assert_eq!(out["title"], "Discord message from Mo Moderator");
    assert_eq!(out["subtitle"], "#mods · Ban wave tonight");
}

/// Defect 11: disconnecting names what to disconnect; a tenant takes its people's stored
/// Microsoft tokens with it; an unconnected tenant's conversations aren't stored.
#[tokio::test]
async fn wave30_fix_disconnecting_needs_an_id_and_forgets_tokens() {
    let app = app().await;
    let (_, bo_token) = member(&app, "Bo Builder", "bo.builder@example.com");
    app.connect_tenant(CONTOSO).await;
    app.connect_tenant(FABRIKAM).await;
    app.link_microsoft(&bo_token, "aad-bo2", CONTOSO, "Bo B.").await;
    assert_eq!(app.query("SELECT COUNT(*) FROM integration_connections WHERE provider = 'teams' AND user_id IS NOT NULL")[0][0], json!(1));
    // No id: 400, nothing disconnected.
    assert_eq!(app.api("DELETE", "/api/teams/install", &app.admin_token, None).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(app.query("SELECT COUNT(*) FROM chat_installs WHERE provider = 'teams'")[0][0], json!(2));
    app.enable_discord().await;
    assert_eq!(app.api("DELETE", "/api/discord/install", &app.admin_token, None).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(app.query("SELECT COUNT(*) FROM chat_installs WHERE provider = 'discord'")[0][0], json!(1));
    // Disconnecting Contoso removes Bo's stored tokens for it; Fabrikam stays.
    assert_eq!(app.api("DELETE", &format!("/api/teams/install?tenant_id={CONTOSO}"), &app.admin_token, None).await.0, StatusCode::OK);
    assert_eq!(app.query("SELECT COUNT(*) FROM integration_connections WHERE provider = 'teams' AND user_id IS NOT NULL")[0][0], json!(0));
    assert_eq!(app.query("SELECT workspace_id FROM chat_installs WHERE provider = 'teams'"), vec![vec![json!(FABRIKAM)]]);
    // A message from the now unconnected tenant is answered but not remembered.
    app.store.with_conn(|c| c.execute("DELETE FROM teams_conversations", [])).unwrap();
    app.activity(&channel_message(&app.mock, CONTOSO, "aad-ada", "7001", "help")).await;
    assert_eq!(app.mock.bot_texts().last().unwrap().1, teams::NOT_CONNECTED);
    assert_eq!(app.query("SELECT COUNT(*) FROM teams_conversations")[0][0], json!(0));
    let mut inst = install_activity(&app.mock, CONTOSO);
    inst["id"] = json!("inst-2");
    app.activity(&inst).await;
    assert_eq!(app.query("SELECT COUNT(*) FROM teams_conversations")[0][0], json!(0));
}

/// Defect 10: an email match in some tenant is not a confirmed link. Without one, the bot files as
/// itself, naming who asked; with one, as the person, and only in the tenant they linked.
#[tokio::test]
async fn wave30_fix_teams_acts_as_a_person_only_with_a_confirmed_link() {
    let app = app().await;
    app.connect_tenant(CONTOSO).await;
    app.connect_tenant(FABRIKAM).await;
    // In Fabrikam, an account whose Graph email is Ada's.
    app.activity(&channel_message(&app.mock, FABRIKAM, "aad-ada", "8001", "create issue Filed by email match")).await;
    let issue = app.newest_issue();
    assert_eq!(issue["title"], "Filed by email match");
    assert_eq!(issue["creator_id"], teams::TEAMS_USER_ID, "not as Ada");
    assert_eq!(issue["created_as"]["name"], "Ada Admin");
    app.activity(&personal_message(&app.mock, FABRIKAM, "aad-ada", "8002", "create project Email match project")).await;
    let project = app.query("SELECT creator_id, description FROM projects WHERE name = 'Email match project'");
    assert_eq!(project[0][0], json!(teams::TEAMS_USER_ID));
    assert!(project[0][1].as_str().unwrap_or_default().contains("Ada Admin"), "{project:?}");
    // Ada links her account in Contoso: there the bot acts as her.
    app.link_microsoft(&app.admin_token, "aad-ada", CONTOSO, "Ada Admin").await;
    app.activity(&channel_message(&app.mock, CONTOSO, "aad-ada", "8003", "create issue Filed as Ada")).await;
    assert_eq!(app.newest_issue()["creator_id"], app.admin.as_str());
    // Fabrikam's account is still not her.
    app.activity(&channel_message(&app.mock, FABRIKAM, "aad-ada", "8004", "create issue Still the bot")).await;
    assert_eq!(app.newest_issue()["creator_id"], teams::TEAMS_USER_ID);
}

mod code_qa;

#[tokio::test]
async fn code_questions_in_teams_require_opt_in_and_never_reach_shared_channels() {
    let app = app().await;
    app.connect_tenant(CONTOSO).await;
    app.link_microsoft(&app.admin_token, "aad-ada", CONTOSO, "Ada Admin").await;
    code_qa::setup(&app).await;
    for (i, (enabled, channel, offered)) in [
        (false, "launch", false),
        (true, "launch", true),
        (true, "partners", false),
        (true, "unknown", false),
        (true, "dm", true),
        (false, "dm", false),
    ]
    .into_iter()
    .enumerate()
    {
        code_qa::policy(&app, true, enabled).await;
        app.mock.clear();
        let id = format!("50{i}");
        let mut a = if channel == "dm" {
            personal_message(&app.mock, CONTOSO, "aad-ada", &id, "How does sync work?")
        } else {
            channel_message(&app.mock, CONTOSO, "aad-ada", &id, "How does sync work?")
        };
        if channel != "dm" {
            a["channelData"]["channel"]["id"] = json!(format!("19:{channel}@thread.tacv2"));
        }
        app.activity(&a).await;
        let messages = app.mock.bot_texts();
        let expected = if offered { code_qa::ANSWER } else { code_qa::REFUSAL };
        let prefix = if channel == "dm" {
            "/bot/v3/conversations/a%3Adm-"
        } else {
            "/bot/v3/conversations/a%3Aprivate-"
        };
        assert!(
            messages.iter().any(|(path, text)| path.starts_with(prefix) && text == expected),
            "{channel} {messages:?}"
        );
        assert!(
            messages
                .iter()
                .all(|(path, text)| path.starts_with(prefix) || text == "I sent you my answer in a private chat.")
        );
    }
}
