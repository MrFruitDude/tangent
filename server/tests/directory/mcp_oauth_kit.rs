//! Hosted AI clients that connect to `/mcp` with OAuth discovery (`mcp_oauth_clients.rs`):
//! ChatGPT, Claude, v0, Lovable, Notion, Figma Make, Canva and the rest add Tangent by its URL
//! alone and find everything else themselves, as the MCP authorization spec lays out.
//!
//! [`McpConnector`] is one such product: its MCP profile (`mcp_kit.rs`), its OAuth callback,
//! how it registers (public client with PKCE only, or a confidential one that posts its secret)
//! and the scopes it asks for. [`OAuthMcp::connect`] plays the whole connection as that product
//! does on first use:
//!
//! 1. `POST /mcp` with no token: a 401 whose `WWW-Authenticate` names `resource_metadata`.
//! 2. Protected resource metadata (RFC 9728) from that URL: `resource` and the issuer.
//! 3. Authorization server metadata (RFC 8414) at the issuer's well-known path: endpoints,
//!    `S256`, registration, and RFC 9207 issuer identification.
//! 4. Dynamic client registration (RFC 7591) with the product's callback.
//! 5. The consent page with PKCE (`S256`), `state` and `resource` (RFC 8707); the person
//!    approves (optionally picking teams), and the browser comes back to the callback with
//!    `code`, the same `state` and `iss` equal to the issuer.
//! 6. The token request with the verifier and `resource` (and the secret when confidential).
//! 7. The MCP handshake with the access token (`McpSession::connect`).
//!
//! [`OAuthMcp::refresh`] is the refresh grant; [`OAuthMcp::expire_and_recover`] moves the
//! server's clock past the access token's lifetime, checks that `/mcp` answers 401 with the
//! challenge again, and refreshes, which is what every one of these clients does in the
//! background. Nothing here reaches a vendor; the server never branches on the product.

#![allow(dead_code)]

use crate::kit::*;
use crate::mcp_kit::*;
use base64::Engine;
use serde_json::{Value, json};
use sha2::Digest;

/// How a product registers with `POST /oauth/register`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ClientAuth {
    /// A public client: `token_endpoint_auth_method: none`, PKCE only.
    Public,
    /// A confidential client that sends `client_secret` in the token request body.
    SecretPost,
    /// A confidential client that sends HTTP Basic credentials.
    SecretBasic,
}

/// One hosted MCP client product as it connects with OAuth.
#[derive(Clone, Debug)]
pub struct McpConnector {
    pub profile: McpProfile,
    /// `client_name` it registers.
    pub client_name: &'static str,
    /// Its OAuth callback.
    pub callback: &'static str,
    pub auth: ClientAuth,
    /// Scopes it asks for at registration and on the consent page (space separated); empty for
    /// none (the server then grants what registration recorded, read and write).
    pub scope: &'static str,
    /// Its `logo_uri` and `client_uri`, when it sends them.
    pub logo: Option<&'static str>,
    pub site: Option<&'static str>,
}

/// A live OAuth MCP connection.
pub struct OAuthMcp {
    pub session: McpSession,
    pub client_id: String,
    pub client_secret: Option<String>,
    pub access: String,
    pub refresh_token: String,
    pub issuer: String,
    pub token_endpoint: String,
    pub resource: String,
    pub base: String,
    pub http: reqwest::Client,
    pub connector: McpConnector,
    /// What the token endpoint granted.
    pub scope: String,
}

/// The consent page's team choice: every team, or only these team ids.
pub enum Teams<'a> {
    All,
    Only(&'a [&'a str]),
}

impl OAuthMcp {
    /// Connect `c` as the person whose native token is `approver`, approving every team.
    pub async fn connect(s: &Server, approver: &str, c: McpConnector) -> OAuthMcp {
        OAuthMcp::connect_with(s, approver, c, Teams::All).await
    }

    pub async fn connect_with(s: &Server, approver: &str, c: McpConnector, teams: Teams<'_>) -> OAuthMcp {
        let http = &s.http;
        let product = c.profile.product;
        let mcp_url = format!("{}/mcp", s.base);

        // 1. The first request carries no token.
        let init = json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"protocolVersion": c.profile.asks, "capabilities": c.profile.capabilities, "clientInfo": c.profile.client_info}});
        let res = http.post(&mcp_url).header("content-type", "application/json").header("accept", "application/json, text/event-stream").header("user-agent", c.profile.user_agent).body(init.to_string()).send().await.unwrap();
        assert_eq!(res.status(), 401, "{product}: /mcp without a token is 401");
        let prm_url = resource_metadata_url(&res);

        // 2. Protected resource metadata.
        let prm = body_json(http.get(&prm_url).header("user-agent", c.profile.user_agent).send().await.unwrap()).await;
        assert_eq!(prm["resource"], mcp_url, "{product}: the resource is the MCP URL it was given");
        let issuer = prm["authorization_servers"][0].as_str().unwrap_or_else(|| panic!("{product}: no authorization server in {prm}")).to_string();
        assert!(prm["bearer_methods_supported"].as_array().is_some_and(|m| m.contains(&json!("header"))));
        // The path-suffixed form (RFC 9728 §3.1) answers the same.
        let suffixed = body_json(http.get(format!("{}/.well-known/oauth-protected-resource/mcp", s.base)).send().await.unwrap()).await;
        assert_eq!(suffixed, prm);

        // 3. Authorization server metadata.
        let asm = body_json(http.get(format!("{issuer}/.well-known/oauth-authorization-server")).send().await.unwrap()).await;
        assert_eq!(asm["issuer"], issuer, "{product}: issuer matches authorization_servers exactly");
        assert!(asm["code_challenge_methods_supported"].as_array().unwrap().contains(&json!("S256")), "{product}: S256 PKCE");
        assert!(asm["response_types_supported"].as_array().unwrap().contains(&json!("code")));
        assert!(asm["grant_types_supported"].as_array().unwrap().contains(&json!("refresh_token")));
        assert_eq!(asm["authorization_response_iss_parameter_supported"], true, "{product}: RFC 9207 issuer identification");
        let method = match c.auth {
            ClientAuth::Public => "none",
            ClientAuth::SecretPost => "client_secret_post",
            ClientAuth::SecretBasic => "client_secret_basic",
        };
        assert!(asm["token_endpoint_auth_methods_supported"].as_array().unwrap().contains(&json!(method)), "{product}: {method}");
        // The OpenID path some clients try first answers the same document.
        let oidc = body_json(http.get(format!("{issuer}/.well-known/openid-configuration")).send().await.unwrap()).await;
        assert_eq!(oidc["authorization_endpoint"], asm["authorization_endpoint"]);

        // 4. Dynamic client registration.
        let mut reg = json!({"client_name": c.client_name, "redirect_uris": [c.callback], "token_endpoint_auth_method": method, "grant_types": ["authorization_code", "refresh_token"], "response_types": ["code"]});
        if !c.scope.is_empty() {
            reg["scope"] = json!(c.scope);
        }
        if let Some(l) = c.logo {
            reg["logo_uri"] = json!(l);
        }
        if let Some(u) = c.site {
            reg["client_uri"] = json!(u);
        }
        let res = http.post(asm["registration_endpoint"].as_str().unwrap()).header("content-type", "application/json").body(reg.to_string()).send().await.unwrap();
        assert_eq!(res.status(), 201, "{product}: registration");
        let registered = body_json(res).await;
        assert_eq!(registered["redirect_uris"], json!([c.callback]));
        assert_eq!(registered["token_endpoint_auth_method"], method);
        let client_id = registered["client_id"].as_str().unwrap().to_string();
        let client_secret = registered["client_secret"].as_str().map(str::to_string);
        assert_eq!(client_secret.is_some(), c.auth != ClientAuth::Public, "{product}: a secret only for confidential clients");

        // 5. Consent with PKCE, state and resource.
        let verifier = format!("{}-{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
        let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(sha2::Sha256::digest(verifier.as_bytes()));
        let state = format!("st-{}", uuid::Uuid::new_v4().simple());
        let mut flow: Vec<(&str, String)> = vec![
            ("response_type", "code".into()),
            ("client_id", client_id.clone()),
            ("redirect_uri", c.callback.into()),
            ("state", state.clone()),
            ("code_challenge", challenge),
            ("code_challenge_method", "S256".into()),
            ("resource", mcp_url.clone()),
        ];
        if !c.scope.is_empty() {
            flow.push(("scope", c.scope.into()));
        }
        let cookie = format!("tangent_oauth={approver}");
        let page = http.get(format!("{}?{}", asm["authorization_endpoint"].as_str().unwrap(), serde_urlencoded::to_string(&flow).unwrap())).header("cookie", &cookie).send().await.unwrap();
        assert_eq!(page.status(), 200, "{product}: consent page");
        let page = page.text().await.unwrap();
        assert!(page.contains(&format!("Authorize {}", c.client_name)), "{product}: the page names the client");
        assert!(page.contains("Teams this connection can see"), "{product}: an MCP connection offers team scoping");
        let at = page.find("name=\"csrf\" value=\"").expect("csrf") + 19;
        let csrf = page[at..at + page[at..].find('"').unwrap()].to_string();
        let mut form = flow.clone();
        form.extend([("csrf", csrf), ("decision", "approve".into())]);
        match teams {
            Teams::All => form.push(("team_mode", "all".into())),
            Teams::Only(ids) => {
                form.push(("team_mode", "some".into()));
                form.extend(ids.iter().map(|t| ("scope_team", t.to_string())));
            }
        }
        let res = http.post(format!("{}/oauth/authorize", s.base)).header("cookie", &cookie).header("content-type", "application/x-www-form-urlencoded").body(serde_urlencoded::to_string(&form).unwrap()).send().await.unwrap();
        assert!(res.status().is_redirection(), "{product}: approval redirects");
        let loc = res.headers()["location"].to_str().unwrap().to_string();
        assert!(loc.starts_with(c.callback), "{product}: back to {} (got {loc})", c.callback);
        let back = query_of(&loc);
        assert_eq!(back.get("state"), Some(&state), "{product}: state echoed");
        assert_eq!(back.get("iss"), Some(&issuer), "{product}: iss is the issuer, exactly (RFC 9207)");
        let code = back.get("code").expect("a code").clone();

        // 6. The token request.
        let token_endpoint = asm["token_endpoint"].as_str().unwrap().to_string();
        let mut form: Vec<(&str, String)> = vec![("grant_type", "authorization_code".into()), ("code", code), ("redirect_uri", c.callback.into()), ("code_verifier", verifier), ("resource", mcp_url.clone())];
        let mut req = http.post(&token_endpoint).header("content-type", "application/x-www-form-urlencoded");
        match c.auth {
            ClientAuth::Public => form.push(("client_id", client_id.clone())),
            ClientAuth::SecretPost => {
                form.push(("client_id", client_id.clone()));
                form.push(("client_secret", client_secret.clone().unwrap()));
            }
            ClientAuth::SecretBasic => req = req.basic_auth(&client_id, client_secret.as_deref()),
        }
        let res = req.body(serde_urlencoded::to_string(&form).unwrap()).send().await.unwrap();
        assert_eq!(res.status(), 200, "{product}: token");
        let t = body_json(res).await;
        assert_eq!(t["token_type"], "Bearer");
        assert!(t["expires_in"].as_i64().unwrap() > 0);
        let access = t["access_token"].as_str().unwrap().to_string();
        let refresh_token = t["refresh_token"].as_str().expect("a refresh token").to_string();
        let scope = t["scope"].as_str().unwrap_or_default().to_string();

        // 7. The MCP session.
        let session = McpSession::connect(&s.base, &access, c.profile.clone()).await;
        OAuthMcp { session, client_id, client_secret, access, refresh_token, issuer, token_endpoint, resource: mcp_url, base: s.base.clone(), http: s.http.clone(), connector: c, scope }
    }

    /// The refresh grant (with `resource`, as these clients send it); the session carries on
    /// with the new access token, and the old pair stops working.
    pub async fn refresh(&mut self) {
        let mut form: Vec<(&str, String)> = vec![("grant_type", "refresh_token".into()), ("refresh_token", self.refresh_token.clone()), ("resource", self.resource.clone())];
        let mut req = self.http.post(&self.token_endpoint).header("content-type", "application/x-www-form-urlencoded");
        match self.connector.auth {
            ClientAuth::Public => form.push(("client_id", self.client_id.clone())),
            ClientAuth::SecretPost => {
                form.push(("client_id", self.client_id.clone()));
                form.push(("client_secret", self.client_secret.clone().unwrap()));
            }
            ClientAuth::SecretBasic => req = req.basic_auth(&self.client_id, self.client_secret.as_deref()),
        }
        let res = req.body(serde_urlencoded::to_string(&form).unwrap()).send().await.unwrap();
        assert_eq!(res.status(), 200, "{}: refresh", self.connector.profile.product);
        let t = body_json(res).await;
        let old = std::mem::replace(&mut self.access, t["access_token"].as_str().unwrap().to_string());
        self.refresh_token = t["refresh_token"].as_str().unwrap().to_string();
        self.session.auth = format!("Bearer {}", self.access);
        assert_eq!(self.status_with(&old).await, 401, "the refreshed-away token stops working");
    }

    /// `tools/list` with `token`: its HTTP status.
    pub async fn status_with(&self, token: &str) -> u16 {
        self.http
            .post(&self.resource)
            .bearer_auth(token)
            .header("content-type", "application/json")
            .body(json!({"jsonrpc": "2.0", "id": 99, "method": "tools/list"}).to_string())
            .send()
            .await
            .unwrap()
            .status()
            .as_u16()
    }

    /// A day later the access token has expired: `/mcp` answers 401 with the challenge, the
    /// client refreshes and the session works again. The clock returns to normal afterwards.
    pub async fn expire_and_recover(&mut self, s: &Server) {
        s.store.set_now(Some(s.store.now_ms() + 25 * 3600 * 1000));
        let res = self.http.post(&self.resource).bearer_auth(&self.access).header("content-type", "application/json").body(json!({"jsonrpc": "2.0", "id": 98, "method": "tools/list"}).to_string()).send().await.unwrap();
        assert_eq!(res.status(), 401, "an expired access token is refused");
        assert!(resource_metadata_url(&res).ends_with("/.well-known/oauth-protected-resource"), "with the challenge again");
        self.refresh().await;
        let list = self.session.rpc("tools/list", json!({})).await;
        assert!(list["result"]["tools"].as_array().is_some_and(|t| !t.is_empty()));
        s.store.set_now(None);
    }
}

/// The `resource_metadata` URL from a 401's `WWW-Authenticate: Bearer resource_metadata="…"`.
pub fn resource_metadata_url(res: &reqwest::Response) -> String {
    let h = res.headers().get("www-authenticate").expect("a WWW-Authenticate challenge").to_str().unwrap().to_string();
    assert!(h.starts_with("Bearer "), "a Bearer challenge: {h}");
    let at = h.find("resource_metadata=\"").unwrap_or_else(|| panic!("no resource_metadata in {h}")) + 19;
    h[at..at + h[at..].find('"').unwrap()].to_string()
}

/// The query of a redirect `Location` as a map.
pub fn query_of(loc: &str) -> std::collections::HashMap<String, String> {
    serde_urlencoded::from_str::<Vec<(String, String)>>(loc.split_once('?').map(|x| x.1).unwrap_or_default()).unwrap().into_iter().collect()
}

/// A profile for a hosted client: the fields that differ between products.
pub fn hosted(product: &'static str, client_info: Value, asks: &'static str, user_agent: &'static str) -> McpProfile {
    McpProfile {
        product,
        client_info,
        asks,
        expects: asks,
        capabilities: json!({}),
        user_agent,
        opens_stream: false,
        lists_everything: false,
        tool_prefix: "",
        max_tool_name: 64,
    }
}
