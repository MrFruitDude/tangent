//! Rich embeds (`embeds.rs`): Figma snapshots (INT-70), the Figma plugin's API calls (INT-71,
//! INT-72) and video embeds for Descript (DIR-222), Loom (DIR-223), YouTube (DIR-353) and Tella
//! (DIR-355). Figma's REST API and each provider's oEmbed endpoint are a local mock that records
//! every request, so the tests assert the exact outbound calls, the headers and how often the
//! vendor is contacted (once per link, again only on refresh).

use crate::kit::{Server, body_json, m};
use axum::Router;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::IntoResponse;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

const KEY: &str = "AbCdEfGhIj1234567890";

#[derive(Clone, Debug)]
struct Call {
    method: String,
    path: String,
    query: Vec<(String, String)>,
    figma_token: String,
    auth: String,
    body: String,
    user_agent: String,
}

impl Call {
    fn q(&self, k: &str) -> Option<&str> {
        self.query.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str())
    }
}

/// What the mock answers: the status Figma returns, the frame's name (changes between takes).
#[derive(Clone)]
struct Behaviour {
    figma_status: u16,
    frame_name: String,
    oembed_status: u16,
    /// Answer oEmbed with a 403 bot-check page (HTML, not the provider's JSON).
    bot_check: bool,
}

struct Mock {
    base: String,
    calls: Arc<Mutex<Vec<Call>>>,
    behaviour: Arc<Mutex<Behaviour>>,
}

/// A PNG header with a size (enough for the server's size probe and content sniffing).
fn png(w: u32, h: u32, tag: u8) -> Vec<u8> {
    let mut b = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
    b.extend(w.to_be_bytes());
    b.extend(h.to_be_bytes());
    b.extend([8, 6, 0, 0, 0, tag]);
    b
}

impl Mock {
    async fn start() -> Mock {
        let calls: Arc<Mutex<Vec<Call>>> = Arc::default();
        let behaviour = Arc::new(Mutex::new(Behaviour { figma_status: 200, frame_name: "Checkout".into(), oembed_status: 200, bot_check: false }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let (seen, b, me) = (calls.clone(), behaviour.clone(), base.clone());
        let app = Router::new().fallback(move |method: axum::http::Method, uri: Uri, headers: HeaderMap, body: String| {
            let (seen, b, me) = (seen.clone(), b.lock().unwrap().clone(), me.clone());
            async move {
                let h = |k: &str| headers.get(k).and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
                let path = uri.path().to_string();
                let query: Vec<(String, String)> = reqwest::Url::parse(&format!("http://mock{uri}")).unwrap().query_pairs().into_owned().collect();
                seen.lock().unwrap().push(Call { method: method.to_string(), path: path.clone(), query: query.clone(), figma_token: h("x-figma-token"), auth: h("authorization"), body: body.clone(), user_agent: h("user-agent") });
                let q = |k: &str| query.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone()).unwrap_or_default();
                let json = |s: u16, v: Value| (StatusCode::from_u16(s).unwrap(), [("content-type", "application/json")], v.to_string()).into_response();
                let image = |bytes: Vec<u8>| (StatusCode::OK, [("content-type", "image/png")], bytes).into_response();
                // Figma REST.
                if let Some(rest) = path.strip_prefix("/figma/v1/") {
                    // Who a token is, and Figma OAuth's token endpoints (Basic auth: cid:csec).
                    let known = h("x-figma-token") == "figd_secret" || ["Bearer oauth_tok", "Bearer oauth_fresh"].contains(&h("authorization").as_str());
                    let basic = format!("Basic {}", base64::Engine::encode(&base64::engine::general_purpose::STANDARD, "cid:csec"));
                    match rest {
                        "me" if known => return json(200, json!({"id": "42", "handle": "Ada Figma", "email": "ada@figma.example", "img_url": ""})),
                        "me" => return json(403, json!({"status": 403, "err": "Invalid token"})),
                        "oauth/token" if h("authorization") == basic && body.contains("code=good") => {
                            return json(200, json!({"user_id_string": "42", "access_token": "oauth_tok", "token_type": "bearer", "expires_in": 10, "refresh_token": "oauth_refresh"}));
                        }
                        "oauth/refresh" if h("authorization") == basic && body.contains("refresh_token=oauth_refresh") => {
                            return json(200, json!({"access_token": "oauth_fresh", "token_type": "bearer", "expires_in": 7776000}));
                        }
                        "oauth/token" | "oauth/refresh" => return json(400, json!({"error": true, "message": "secret vendor text"})),
                        _ => {}
                    }
                    if b.figma_status != 200 {
                        return json(b.figma_status, json!({"status": b.figma_status, "err": "secret vendor text"}));
                    }
                    let parts: Vec<&str> = rest.split('/').collect();
                    return match parts.as_slice() {
                        ["files", key, "nodes"] => json(200, json!({"name": format!("Mobile app ({key})"), "nodes": {q("ids"): {"document": {"id": q("ids"), "name": b.frame_name, "type": "FRAME"}}}})),
                        ["images", _key] => json(200, json!({"err": null, "images": {q("ids"): format!("{me}/render/{}.png", b.frame_name)}})),
                        ["files", key] => json(200, json!({"name": format!("Mobile app ({key})"), "thumbnailUrl": format!("{me}/render/thumb.png"), "lastModified": "2026-12-01T00:00:00Z"})),
                        _ => json(404, json!({"status": 404})),
                    };
                }
                if path.starts_with("/render/") {
                    return image(png(800, 600, path.len() as u8));
                }
                if path.starts_with("/poster/") {
                    return image(png(1280, 720, 1));
                }
                // oEmbed: /oembed/<provider>?url=…
                if let Some(provider) = path.strip_prefix("/oembed/") {
                    // CodePen, like the real one, answers clients that send no User-Agent with a
                    // 403 bot-check page instead of JSON.
                    if b.bot_check || provider == "codepen" && h("user-agent").is_empty() {
                        return (StatusCode::FORBIDDEN, [("content-type", "text/html")], "<!DOCTYPE html><html><head><title>Just a moment...</title></head></html>".to_string()).into_response();
                    }
                    if b.oembed_status != 200 {
                        return json(b.oembed_status, json!({"error": "secret vendor text"}));
                    }
                    let url = q("url");
                    let id = url.rsplit(['/', '=']).next().unwrap_or_default().to_string();
                    let iframe = match provider {
                        "youtube" => format!(r#"<iframe width="200" height="113" src="https://www.youtube.com/embed/{id}?feature=oembed" frameborder="0" allowfullscreen></iframe>"#),
                        "loom" => format!(r#"<iframe src="https://www.loom.com/embed/{id}" frameborder="0" allowfullscreen></iframe>"#),
                        "descript" => format!(r#"<iframe src="https://share.descript.com/embed/{id}" width="640" height="360"></iframe>"#),
                        "vimeo" => format!(r#"<iframe src="https://player.vimeo.com/video/{id}?h=5ec" width="640" height="360" allow="autoplay; fullscreen"></iframe>"#),
                        "codepen" => format!(r#"<iframe height="300" src="https://codepen.io/ada/embed/preview/{id}?default-tabs=css%2Cresult" loading="lazy"></iframe>"#),
                        "miro" => r#"<iframe width="768" height="432" src="https://miro.com/app/live-embed/uXjVN1a2b3c=/?embedMode=view_only_without_ui" allowfullscreen></iframe>"#.to_string(),
                        // Tella's iframe: keep only the provider's own hosts (this one is not).
                        _ => format!(r#"<iframe src="https://evil.example/{id}"></iframe>"#),
                    };
                    return json(200, json!({"type": "video", "version": "1.0", "title": format!("{provider} demo {id}"), "author_name": "Ada", "provider_name": provider,
                                            "thumbnail_url": format!("{me}/poster/{id}.png"), "thumbnail_width": 1280, "thumbnail_height": 720, "html": iframe}));
                }
                // Pages a link points at (GitHub, Google Docs): /page/<provider>/<path>.
                if let Some(rest) = path.strip_prefix("/page/") {
                    let html = |s: &str| (StatusCode::OK, [("content-type", "text/html; charset=utf-8")], s.to_string()).into_response();
                    return match rest {
                        r if r.starts_with("github/tangent-dev/tangent/pull/7") => html(&format!(
                            r#"<html><head><title>x</title><meta property="og:image" content="{me}/poster/gh.png"><meta property="og:title" content="Resume sync after sleep by ada &#183; Pull Request #7 &#183; tangent-dev/tangent"><meta property="og:site_name" content="GitHub"></head></html>"#
                        )),
                        // As the real docs.google.com: the bare document address redirects to `/edit`,
                        // which serves a shared document's card and sends a private one to sign in.
                        r if r.starts_with("google_docs/") && !r.ends_with("/edit") => {
                            (StatusCode::FOUND, [("location", format!("{me}/page/{r}/edit"))], String::new()).into_response()
                        }
                        "google_docs/document/d/PUBLICdoc_123/edit" => html(&format!(r#"<meta property="og:title" content="Roadmap 2027"><meta property="og:image" content="{me}/poster/doc.png"><meta property="og:site_name" content="Google Docs">"#)),
                        r if r.starts_with("google_docs/") => {
                            (StatusCode::FOUND, [("location", "https://accounts.google.com/ServiceLogin?continue=x".to_string())], String::new()).into_response()
                        }
                        _ => json(404, json!({})),
                    };
                }
                json(404, json!({}))
            }
        });
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Mock { base, calls, behaviour }
    }

    fn calls(&self) -> Vec<Call> {
        self.calls.lock().unwrap().clone()
    }

    fn clear(&self) {
        self.calls.lock().unwrap().clear();
    }
}

async fn get(s: &Server, token: &str, url: &str) -> (u16, Value) {
    let res = s.http.get(format!("{}/api/embeds", s.base)).query(&[("url", url)]).bearer_auth(token).send().await.unwrap();
    (res.status().as_u16(), body_json(res).await)
}

async fn refresh(s: &Server, token: &str, url: &str) -> (u16, Value) {
    let res = s.http.post(format!("{}/api/embeds/refresh", s.base)).bearer_auth(token).header("content-type", "application/json").body((json!({"url": url})).to_string()).send().await.unwrap();
    (res.status().as_u16(), body_json(res).await)
}

async fn image(s: &Server, token: &str, path: &str) -> (u16, String, Vec<u8>) {
    let res = s.http.get(format!("{}{path}", s.base)).bearer_auth(token).send().await.unwrap();
    let status = res.status().as_u16();
    let ty = res.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
    (status, ty, res.bytes().await.unwrap().to_vec())
}

async fn point_at_mock(s: &Server, mock: &Mock) {
    let mut endpoints: serde_json::Map<String, Value> = ["loom", "youtube", "descript", "tella", "vimeo", "miro", "codepen"].iter().map(|p| (p.to_string(), json!(format!("{}/oembed/{p}", mock.base)))).collect();
    for p in ["github", "google_docs"] {
        endpoints.insert(p.to_string(), json!(format!("{}/page/{p}", mock.base)));
    }
    let res = s.http.put(format!("{}/api/embeds/settings", s.base)).bearer_auth(&s.token).header("content-type", "application/json").body((json!({"endpoints": endpoints})).to_string()).send().await.unwrap();
    assert_eq!(res.status(), 200);
}

async fn connect_figma(s: &Server, mock: &Mock, credentials: Value) {
    let mut creds = credentials;
    creds["api_base"] = json!(format!("{}/figma", mock.base));
    let res = s.http.post(format!("{}/api/integrations/connections", s.base)).bearer_auth(&s.token).header("content-type", "application/json").body((json!({"provider": "figma", "credentials": creds})).to_string()).send().await.unwrap();
    assert_eq!(res.status(), 201, "{}", res.text().await.unwrap());
}

/// A guest who is in team TNG (guests see only the teams they're in).
fn guest(s: &Server) -> String {
    let gus = s.store.create_user("Gus Guest", Some("gus@example.com"), "#999999").unwrap();
    tangent_server::auth::set_role(&s.store, &gus, "guest").unwrap();
    s.native(&[m("team_members", "tm-gus", "create", json!({"team_id": s.team, "user_id": gus}))]);
    s.store.create_token(&gus, "native").unwrap()
}

/// An issue in `team` whose description holds `text` (embeds are answered only for links in
/// content the caller can see).
fn issue_with(s: &Server, team: &str, text: &str) -> String {
    let id = uuid::Uuid::new_v4().to_string();
    s.native(&[m("issues", &id, "create", json!({"team_id": team, "title": "Has a link", "description": text}))]);
    id
}

/// One video provider end to end: poster and player from oEmbed, kept after the first look,
/// fetched again only on refresh, private videos and foreign links refused plainly.
async fn video(provider: &str, link: &str, canonical: &str, id: &str, player: &str) {
    let s = Server::start().await;
    let mock = Mock::start().await;
    point_at_mock(&s, &mock).await;
    let sam = s.store.create_token(&s.sam, "native").unwrap();
    issue_with(&s, &s.team, &format!("Watch this:\n\n{link}\n"));

    let (status, e) = get(&s, &sam, link).await;
    assert_eq!(status, 200, "{e}");
    assert_eq!(e["provider"], provider);
    assert_eq!(e["kind"], "video");
    assert_eq!(e["url"], canonical);
    assert_eq!(e["status"], "ok");
    assert_eq!(e["title"], format!("{provider} demo {id}"));
    assert_eq!(e["subtitle"], "Ada");
    assert_eq!(e["player"], player, "the player stays on the provider's own host");
    assert_eq!((e["imageWidth"].as_i64(), e["imageHeight"].as_i64()), (Some(1280), Some(720)));
    let calls = mock.calls();
    assert_eq!(calls[0].path, format!("/oembed/{provider}"));
    assert_eq!(calls[0].q("url"), Some(canonical), "the vendor gets the canonical link, percent-encoded");
    assert_eq!(calls[0].q("format"), Some("json"));
    assert_eq!(calls[1].path, format!("/poster/{id}.png"));
    let (st, ty, bytes) = image(&s, &sam, e["image"].as_str().unwrap()).await;
    assert_eq!((st, ty.as_str()), (200, "image/png"));
    assert_eq!(bytes, png(1280, 720, 1), "the poster is served from Tangent, not hot-linked");

    // Seen again (another person, another spelling of the same link): no new call.
    mock.clear();
    let (_, again) = get(&s, &s.token, link).await;
    assert_eq!(again["fetchedAt"], e["fetchedAt"]);
    assert!(mock.calls().is_empty(), "a kept snapshot is not fetched again: {:?}", mock.calls());

    // Refresh: fetched again.
    let (st, r) = refresh(&s, &sam, link).await;
    assert_eq!(st, 200);
    assert_eq!(r["refreshes"], 1);
    assert_eq!(mock.calls().len(), 2);
    let (st, _, _) = image(&s, &sam, e["image"].as_str().unwrap()).await;
    assert_eq!(st, 404, "the old poster is dropped when replaced");

    // A guest may read the snapshot but not take one or refresh it.
    let gus = guest(&s);
    assert_eq!(get(&s, &gus, link).await.0, 200);
    assert_eq!(refresh(&s, &gus, link).await.0, 403);

    // A private or removed video: a plain error, nothing the vendor wrote; a later refresh keeps
    // the poster people already saw.
    mock.behaviour.lock().unwrap().oembed_status = 401;
    let (_, stale) = refresh(&s, &sam, link).await;
    assert_eq!(stale["status"], "stale");
    assert_eq!(stale["error"]["code"], "private");
    assert!(!stale.to_string().contains("secret vendor text"));
    assert!(stale["image"].is_string());
    // Wave 28 fix: a 403 bot-check page (HTML, not the provider's JSON refusal) is not called
    // private; it says the provider would not answer the server.
    {
        let mut b = mock.behaviour.lock().unwrap();
        b.oembed_status = 403;
        b.bot_check = true;
    }
    let (_, checked) = refresh(&s, &sam, link).await;
    assert_eq!(checked["status"], "stale");
    assert_ne!(checked["error"]["code"], "private", "{checked}");
    assert_eq!(checked["error"]["code"], "blocked", "{checked}");
    mock.behaviour.lock().unwrap().bot_check = false;

    // Not this provider's link, and no token.
    assert_eq!(get(&s, &sam, "https://example.com/video/1").await.0, 422);
    assert_eq!(s.http.get(format!("{}/api/embeds", s.base)).query(&[("url", link)]).send().await.unwrap().status(), 401);

    // The listing reads the embeds kept for it.
    let dir: Value = body_json(s.http.get(format!("{}/api/integrations/directory", s.base)).bearer_auth(&s.token).send().await.unwrap()).await;
    let listing = dir["entries"].as_array().unwrap().iter().find(|e| e["id"] == provider).unwrap().clone();
    assert_eq!(listing["health"]["state"], "connected", "{listing}");
    assert_eq!(listing["health"]["detail"], "1 embed");
}

#[tokio::test]
async fn dir_222_descript_share_links_embed() {
    video("descript", "https://share.descript.com/view/aB3xY9kLm", "https://share.descript.com/view/aB3xY9kLm", "aB3xY9kLm", "https://share.descript.com/embed/aB3xY9kLm").await;
}

#[tokio::test]
async fn dir_223_loom_videos_embed() {
    let id = "0123456789abcdef0123456789abcdef";
    video("loom", &format!("https://www.loom.com/share/{id}?sid=x"), &format!("https://www.loom.com/share/{id}"), id, &format!("https://www.loom.com/embed/{id}")).await;
}

#[tokio::test]
async fn dir_353_youtube_videos_embed() {
    video("youtube", "https://youtu.be/dQw4w9WgXcQ?t=42", "https://www.youtube.com/watch?v=dQw4w9WgXcQ", "dQw4w9WgXcQ", "https://www.youtube.com/embed/dQw4w9WgXcQ?feature=oembed").await;
}

#[tokio::test]
async fn dir_355_tella_videos_embed() {
    // The mock's iframe points off Tella's hosts, so the player falls back to Tella's own address.
    video("tella", "https://www.tella.tv/video/launch-demo-1a2b", "https://www.tella.tv/video/launch-demo-1a2b", "launch-demo-1a2b", "https://www.tella.tv/video/launch-demo-1a2b/embed").await;
}

#[tokio::test]
async fn int_70_figma_frame_snapshots_and_manual_refresh() {
    let s = Server::start().await;
    let mock = Mock::start().await;
    let sam = s.store.create_token(&s.sam, "native").unwrap();
    let frame = format!("https://www.figma.com/design/{KEY}/Mobile-app?node-id=12-34&t=abc");
    let issue = issue_with(&s, &s.team, &format!("The design:\n\n{frame}"));
    s.native(&[m("comments", "c-file", "create", json!({"issue_id": issue, "body": format!("Whole file: https://www.figma.com/file/{KEY}/Mobile-app")}))]);

    // Before Figma is connected: a plain "connect" error, nothing called.
    let (st, e) = get(&s, &sam, &frame).await;
    assert_eq!(st, 200);
    assert_eq!((e["status"].as_str(), e["error"]["code"].as_str()), (Some("error"), Some("not_connected")));
    assert!(mock.calls().is_empty());

    // Connected with a personal token: the frame is rendered through the images API.
    connect_figma(&s, &mock, json!({"token": "figd_secret", "kind": "personal"})).await;
    let (_, e) = refresh(&s, &sam, &frame).await;
    assert_eq!(e["status"], "ok", "{e}");
    assert_eq!(e["provider"], "figma");
    assert_eq!(e["kind"], "design");
    assert_eq!(e["url"], format!("https://www.figma.com/design/{KEY}?node-id=12-34"));
    assert_eq!(e["title"], "Checkout");
    assert_eq!(e["subtitle"], format!("Mobile app ({KEY})"));
    assert_eq!((e["imageWidth"].as_i64(), e["imageHeight"].as_i64()), (Some(800), Some(600)));
    let calls = mock.calls();
    assert_eq!(calls.len(), 3, "{calls:?}");
    assert_eq!(calls[0].path, format!("/figma/v1/files/{KEY}/nodes"));
    assert_eq!((calls[0].q("ids"), calls[0].q("depth")), (Some("12:34"), Some("1")));
    assert_eq!(calls[1].path, format!("/figma/v1/images/{KEY}"));
    assert_eq!((calls[1].q("ids"), calls[1].q("format"), calls[1].q("scale")), (Some("12:34"), Some("png"), Some("2")));
    assert!(calls[..2].iter().all(|c| c.figma_token == "figd_secret" && c.auth.is_empty()), "personal tokens go in X-Figma-Token");
    assert_eq!(calls[2].path, "/render/Checkout.png");
    assert!(calls[2].figma_token.is_empty(), "the token never goes to the image host");
    let first_image = e["image"].as_str().unwrap().to_string();
    let (st, ty, bytes) = image(&s, &sam, &first_image).await;
    assert_eq!((st, ty.as_str(), bytes.len()), (200, "image/png", 30));

    // The frame changes in Figma: the snapshot stays as it was until someone refreshes.
    mock.behaviour.lock().unwrap().frame_name = "Checkout v2".into();
    mock.clear();
    let (_, same) = get(&s, &s.token, &format!("https://www.figma.com/design/{KEY}/Renamed?node-id=12:34")).await;
    assert_eq!((same["title"].as_str(), same["image"].as_str()), (Some("Checkout"), Some(first_image.as_str())));
    assert!(mock.calls().is_empty());
    let (_, fresh) = refresh(&s, &sam, &frame).await;
    assert_eq!(fresh["title"], "Checkout v2");
    assert_eq!(fresh["refreshes"], 2);
    assert_ne!(fresh["image"], json!(first_image));

    // The person who connected Figma lost access: the snapshot stays, with a plain reason.
    mock.behaviour.lock().unwrap().figma_status = 403;
    let (_, stale) = refresh(&s, &sam, &frame).await;
    assert_eq!((stale["status"].as_str(), stale["error"]["code"].as_str(), stale["title"].as_str()), (Some("stale"), Some("no_access"), Some("Checkout v2")));
    assert!(stale["error"]["message"].as_str().unwrap().contains("Share it with them"));
    assert!(!stale.to_string().contains("secret vendor text"));
    // The connection's health keeps the status only.
    let conns: Value = body_json(s.http.get(format!("{}/api/integrations/connections", s.base)).bearer_auth(&s.token).send().await.unwrap()).await;
    let figma = conns["connections"].as_array().unwrap().iter().find(|c| c["provider"] == "figma").unwrap();
    assert_eq!(figma["status"], "error");
    assert_eq!(figma["last_error"], "HTTP 403 after 1 attempt(s): permission is missing");
    let dir: Value = body_json(s.http.get(format!("{}/api/integrations/directory", s.base)).bearer_auth(&s.token).send().await.unwrap()).await;
    let listing = dir["entries"].as_array().unwrap().iter().find(|e| e["id"] == "figma").unwrap().clone();
    assert_eq!(listing["health"]["state"], "attention");

    // A file link uses the file's thumbnail; an OAuth token goes as a bearer.
    mock.behaviour.lock().unwrap().figma_status = 200;
    connect_figma(&s, &mock, json!({"token": "oauth_tok", "kind": "oauth"})).await;
    mock.clear();
    let (_, file) = get(&s, &sam, &format!("https://www.figma.com/file/{KEY}/Mobile-app")).await;
    assert_eq!((file["status"].as_str(), file["title"].as_str(), file["subtitle"].as_str()), (Some("ok"), Some(&*format!("Mobile app ({KEY})")), Some("Figma file")));
    let calls = mock.calls();
    assert_eq!((calls[0].path.as_str(), calls[0].q("depth")), (&*format!("/figma/v1/files/{KEY}"), Some("1")));
    assert_eq!(calls[0].auth, "Bearer oauth_tok");
    assert_eq!(calls[1].path, "/render/thumb.png");

    // Ids that could reach other API paths are refused before any call.
    mock.clear();
    for bad in [format!("https://www.figma.com/design/{KEY}/x?node-id=1-2%2F..%2Fme"), "https://www.figma.com/design/..%2F..%2Fv1%2Fme/x".to_string(), format!("https://www.figma.com/design/{KEY}%3F/x")] {
        assert_eq!(get(&s, &sam, &bad).await.0, 422, "{bad}");
    }
    assert!(mock.calls().is_empty());

    // Guests read, but cannot refresh; managing endpoints needs the integrations permission.
    let gus = guest(&s);
    assert_eq!(get(&s, &gus, &frame).await.0, 200);
    assert_eq!(refresh(&s, &gus, &frame).await.0, 403);
    assert_eq!(s.http.put(format!("{}/api/embeds/settings", s.base)).bearer_auth(&gus).header("content-type", "application/json").body((json!({"endpoints": {"loom": "https://x.example/oembed"}})).to_string()).send().await.unwrap().status(), 403);
    assert_eq!(s.http.put(format!("{}/api/embeds/settings", s.base)).bearer_auth(&s.token).header("content-type", "application/json").body((json!({"endpoints": {"dailymotion": "https://x.example"}})).to_string()).send().await.unwrap().status(), 400);
}

/// EDIT-17: every link the editor offers a preview for is previewed from the server, never by
/// the viewer's app: Vimeo plays in place like the other videos, a Miro board or a pen opens
/// live in place, and GitHub and Google Docs links show the page's own card. A private page
/// (no card) is kept as `no_preview`, and the apps draw a plain link card.
#[tokio::test]
async fn edit_17_every_supported_link_previews_from_the_server() {
    let s = Server::start().await;
    let mock = Mock::start().await;
    point_at_mock(&s, &mock).await;
    let sam = s.store.create_token(&s.sam, "native").unwrap();
    let links = [
        "https://vimeo.com/76979871",
        "https://miro.com/app/board/uXjVN1a2b3c=/?share_link_id=9",
        "https://codepen.io/ada/pen/KKbVpQx",
        "https://github.com/tangent-dev/tangent/pull/7#issuecomment-1",
        "https://docs.google.com/document/d/PUBLICdoc_123/edit?usp=sharing",
        "https://docs.google.com/document/d/PRIVATEdoc_9/edit",
    ];
    issue_with(&s, &s.team, &links.map(|l| format!("{l}\n")).concat());

    // Vimeo: oEmbed poster and player, like the other videos.
    let (st, v) = get(&s, &sam, links[0]).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!((v["provider"].as_str(), v["kind"].as_str(), v["url"].as_str()), (Some("vimeo"), Some("video"), Some("https://vimeo.com/76979871")));
    assert_eq!(v["player"], "https://player.vimeo.com/video/76979871?h=5ec");
    assert_eq!(v["title"], "vimeo demo 76979871");
    assert!(v["image"].is_string());
    let call = mock.calls().into_iter().find(|c| c.path == "/oembed/vimeo").unwrap();
    assert_eq!(call.q("url"), Some("https://vimeo.com/76979871"));

    // Miro and CodePen: a live frame in place, from the provider's own host.
    let (_, b) = get(&s, &sam, links[1]).await;
    assert_eq!((b["provider"].as_str(), b["kind"].as_str(), b["url"].as_str()), (Some("miro"), Some("frame"), Some("https://miro.com/app/board/uXjVN1a2b3c=/")));
    assert_eq!(b["player"], "https://miro.com/app/live-embed/uXjVN1a2b3c=/?embedMode=view_only_without_ui");
    let (_, c) = get(&s, &sam, links[2]).await;
    assert_eq!((c["provider"].as_str(), c["kind"].as_str(), c["url"].as_str()), (Some("codepen"), Some("frame"), Some("https://codepen.io/ada/pen/KKbVpQx")));
    assert_eq!(c["player"], "https://codepen.io/ada/embed/preview/KKbVpQx?default-tabs=css%2Cresult");
    // Wave 28 fix: every outbound fetch names Tangent as its User-Agent.
    let ua = mock.calls().into_iter().find(|c| c.path == "/oembed/codepen").unwrap().user_agent;
    assert!(ua.starts_with("Tangent/"), "{ua}");

    // GitHub: the page's card, fetched by the server; the viewer's app never asks GitHub.
    mock.clear();
    let (_, g) = get(&s, &sam, links[3]).await;
    assert_eq!((g["provider"].as_str(), g["kind"].as_str(), g["url"].as_str()), (Some("github"), Some("link"), Some("https://github.com/tangent-dev/tangent/pull/7")));
    assert_eq!(g["title"], "Resume sync after sleep by ada · Pull Request #7 · tangent-dev/tangent");
    assert_eq!(g["subtitle"], "github.com");
    assert_eq!(g["player"], Value::Null);
    let calls = mock.calls();
    assert_eq!(calls.iter().map(|c| c.path.as_str()).collect::<Vec<_>>(), ["/page/github/tangent-dev/tangent/pull/7", "/poster/gh.png"]);
    let (st, ty, _) = image(&s, &sam, g["image"].as_str().unwrap()).await;
    assert_eq!((st, ty.as_str()), (200, "image/png"));

    // Google Docs: a public document's card; a private one has none (a plain link card).
    // Wave 28 fix: the server asks for `/edit` itself, since Google redirects the bare address.
    mock.clear();
    let (_, d) = get(&s, &sam, links[4]).await;
    assert_eq!(mock.calls().first().map(|c| c.path.clone()).as_deref(), Some("/page/google_docs/document/d/PUBLICdoc_123/edit"));
    assert_eq!((d["provider"].as_str(), d["kind"].as_str(), d["title"].as_str()), (Some("google_docs"), Some("link"), Some("Roadmap 2027")));
    assert_eq!(d["url"], "https://docs.google.com/document/d/PUBLICdoc_123");
    let (_, p) = get(&s, &sam, links[5]).await;
    assert_eq!((p["status"].as_str(), p["error"]["code"].as_str(), p["image"].as_str()), (Some("error"), Some("no_preview"), None));

    // Kept: seen again, nothing is fetched.
    mock.clear();
    for l in links {
        assert_eq!(get(&s, &s.token, l).await.0, 200, "{l}");
    }
    assert!(mock.calls().is_empty(), "{:?}", mock.calls());
    // Links that are not a pen, a board, a repository or a document are not previews.
    for bad in ["https://codepen.io/ada", "https://miro.com/pricing", "https://github.com/tangent-dev", "https://docs.google.com/document/d/a%2Fb/edit", "https://vimeo.com/about"] {
        assert_eq!(get(&s, &sam, bad).await.0, 422, "{bad}");
    }
}

// ---- the Figma plugin (integrations/figma-plugin) ---------------------------------------------

/// The plugin's GraphQL documents, read from its source so the test runs what the plugin sends.
fn plugin_documents() -> std::collections::HashMap<String, String> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../integrations/figma-plugin/src/queries.ts");
    let src = std::fs::read_to_string(path).unwrap();
    let mut out = std::collections::HashMap::new();
    for chunk in src.split("export const ").skip(1) {
        let name = chunk.split_whitespace().next().unwrap().to_string();
        let body = chunk.split_once('`').unwrap().1.split_once('`').unwrap().0.to_string();
        out.insert(name, body);
    }
    let fields = out["ISSUE_FIELDS"].clone();
    for v in out.values_mut() {
        *v = v.replace("${ISSUE_FIELDS}", &fields);
    }
    out
}

fn node_url(node: &str) -> String {
    format!("https://www.figma.com/design/{KEY}/Mobile-app?node-id={}", node.replace(':', "-"))
}

#[tokio::test]
async fn int_71_figma_plugin_files_issues_linked_to_selected_nodes() {
    let s = Server::start().await;
    let q = plugin_documents();
    let api = s.api_key();
    let viewer = api.ok(&q["VIEWER"], json!({})).await;
    let teams = viewer["viewer"]["teams"]["nodes"].as_array().unwrap();
    assert_eq!(teams.iter().map(|t| t["key"].as_str().unwrap()).collect::<Vec<_>>(), ["TNG"], "teams I've joined");

    // + with a frame and a section selected.
    let created = api.ok(&q["CREATE_ISSUE"], json!({"input": {"teamId": s.team, "title": "Pay button misaligned", "description": "From Figma"}})).await;
    let issue = created["issueCreate"]["issue"].clone();
    assert_eq!(issue["identifier"], "TNG-1");
    for (node, title) in [("12:34", "Frame “Checkout” in Mobile app"), ("5:0", "Section “Payments” in Mobile app")] {
        let l = api.ok(&q["LINK"], json!({"issueId": issue["id"], "url": node_url(node), "title": title})).await;
        assert_eq!(l["attachmentLinkURL"]["success"], true);
    }
    // A page link too, on another issue.
    let other = api.ok(&q["CREATE_ISSUE"], json!({"input": {"teamId": s.team, "title": "Flows page copy"}})).await["issueCreate"]["issue"].clone();
    api.ok(&q["LINK"], json!({"issueId": other["id"], "url": node_url("0:1"), "title": "Page “Flows” in Mobile app"})).await;

    let linked = api.ok(&q["LINKED_ISSUES"], json!({"fileKey": KEY})).await;
    let nodes = linked["issues"]["nodes"].as_array().unwrap();
    assert_eq!(nodes.len(), 2);
    let first = nodes.iter().find(|n| n["identifier"] == "TNG-1").unwrap();
    let mut urls: Vec<&str> = first["attachments"]["nodes"].as_array().unwrap().iter().map(|a| a["url"].as_str().unwrap()).collect();
    urls.sort();
    assert_eq!(urls, [node_url("12:34"), node_url("5:0")]);
    assert_eq!(first["creator"]["name"], "Ada Admin");
    // The plugin offers only teams I've joined: a team Sam made without me is not in the list.
    tangent_server::seed::create_team(&s.store, &s.sam, "SEC", "Security", "#111").unwrap();
    s.store.with_conn(|c| c.execute("DELETE FROM team_members WHERE user_id = ?1 AND team_id = (SELECT id FROM teams WHERE key = 'SEC')", [&s.admin])).unwrap();
    let viewer = api.ok(&q["VIEWER"], json!({})).await;
    let keys: Vec<&str> = viewer["viewer"]["teams"]["nodes"].as_array().unwrap().iter().map(|t| t["key"].as_str().unwrap()).collect();
    assert_eq!(keys, ["TNG"]);
}

#[tokio::test]
async fn int_72_figma_plugin_lists_links_edits_and_filters_issues() {
    let s = Server::start().await;
    let q = plugin_documents();
    let api = s.api_key();
    let make = |title: &'static str| {
        let (api, q, team) = (&api, &q, s.team.clone());
        async move { api.ok(&q["CREATE_ISSUE"], json!({"input": {"teamId": team, "title": title, "description": format!("{title} details")}})).await["issueCreate"]["issue"].clone() }
    };
    let a = make("Checkout spacing").await;
    let b = make("Receipt typography").await;
    let c = make("Unrelated backend task").await;
    // Linking: several issues to one frame; one issue to several frames; another file ignored.
    for (issue, node) in [(&a, "12:34"), (&b, "12:34"), (&b, "40:2")] {
        api.ok(&q["LINK"], json!({"issueId": issue["id"], "url": node_url(node), "title": "Frame"})).await;
    }
    api.ok(&q["LINK"], json!({"issueId": c["id"], "url": "https://www.figma.com/design/ZyXwVuTsRq0987654321/Other?node-id=1-1", "title": "Frame"})).await;
    let linked = |api: &crate::kit::ApiKeyClient| {
        let q = q["LINKED_ISSUES"].clone();
        let api = crate::kit::ApiKeyClient { http: api.http.clone(), url: api.url.clone(), auth: api.auth.clone() };
        async move { api.ok(&q, json!({"fileKey": KEY})).await["issues"]["nodes"].as_array().unwrap().clone() }
    };
    let list = linked(&api).await;
    let mut ids: Vec<&str> = list.iter().map(|i| i["identifier"].as_str().unwrap()).collect();
    ids.sort();
    assert_eq!(ids, ["TNG-1", "TNG-2"], "only this file's issues");

    // Find an existing issue by ID, title or description, then link it.
    for term in ["TNG-3", "backend", "Unrelated backend task details"] {
        let found = api.ok(&q["SEARCH"], json!({"term": term})).await;
        assert!(found["searchIssues"]["nodes"].as_array().unwrap().iter().any(|i| i["identifier"] == "TNG-3"), "{term}: {found}");
    }
    api.ok(&q["LINK"], json!({"issueId": c["id"], "url": node_url("40:2"), "title": "Frame"})).await;
    assert_eq!(linked(&api).await.len(), 3);
    // Linking the same frame again changes nothing (one link per issue and address).
    api.ok(&q["LINK"], json!({"issueId": c["id"], "url": node_url("40:2"), "title": "Frame again"})).await;
    let c_links = linked(&api).await.into_iter().find(|i| i["id"] == c["id"]).unwrap()["attachments"]["nodes"].as_array().unwrap().len();
    assert_eq!(c_links, 2);

    // Edit team, status, assignee and project.
    let opts = api.ok(&q["TEAM_OPTIONS"], json!({"id": s.team})).await["team"].clone();
    let started = opts["states"]["nodes"].as_array().unwrap().iter().find(|st| st["type"] == "started").unwrap()["id"].clone();
    let completed = opts["states"]["nodes"].as_array().unwrap().iter().find(|st| st["type"] == "completed").unwrap()["id"].clone();
    s.store.mutate(&s.admin, None, &[m("team_members", &uuid::Uuid::new_v4().to_string(), "create", json!({"team_id": s.team, "user_id": s.sam}))]).ok();
    s.native(&[m("projects", "proj-mobile", "create", json!({"name": "Mobile launch", "team_ids": [s.team]}))]);
    let opts = api.ok(&q["TEAM_OPTIONS"], json!({"id": s.team})).await["team"].clone();
    let sam = opts["members"]["nodes"].as_array().unwrap().iter().find(|u| u["name"] == "Sam Lee").expect("Sam is a member").clone();
    assert!(opts["projects"]["nodes"].as_array().unwrap().iter().any(|p| p["id"] == "proj-mobile"));
    let up = api.ok(&q["UPDATE_ISSUE"], json!({"id": a["id"], "input": {"stateId": started, "assigneeId": sam["id"], "projectId": "proj-mobile"}})).await;
    let i = &up["issueUpdate"]["issue"];
    assert_eq!((i["state"]["type"].as_str(), i["assignee"]["name"].as_str(), i["project"]["name"].as_str()), (Some("started"), Some("Sam Lee"), Some("Mobile launch")));
    api.ok(&q["UPDATE_ISSUE"], json!({"id": b["id"], "input": {"stateId": completed}})).await;
    let (design, _) = tangent_server::seed::create_team(&s.store, &s.admin, "DES", "Design", "#222").unwrap();
    let moved = api.ok(&q["UPDATE_ISSUE"], json!({"id": c["id"], "input": {"teamId": design}})).await;
    assert_eq!(moved["issueUpdate"]["issue"]["team"]["key"], "DES");
    // Changes made in Tangent show in the plugin's next list.
    s.native(&[m("issues", a["id"].as_str().unwrap(), "update", json!({"title": "Checkout spacing (renamed in Tangent)"}))]);
    let list = linked(&api).await;
    assert!(list.iter().any(|i| i["title"] == "Checkout spacing (renamed in Tangent)"));
    // What the plugin filters and sorts on is all there: state type, assignee, creator, priority, createdAt.
    for i in &list {
        for k in ["createdAt", "priority"] {
            assert!(!i[k].is_null(), "{k} in {i}");
        }
        assert!(i["state"]["type"].is_string() && i["creator"]["id"].is_string());
    }
    assert_eq!(list.iter().filter(|i| i["state"]["type"] == "completed").count(), 1);
    assert_eq!(list.iter().filter(|i| i["assignee"]["id"] == sam["id"]).count(), 1);

    // Unlink.
    let att = list.iter().find(|i| i["id"] == a["id"]).unwrap()["attachments"]["nodes"][0]["id"].clone();
    assert_eq!(api.ok(&q["UNLINK"], json!({"id": att})).await["attachmentDelete"]["success"], true);
    assert_eq!(linked(&api).await.len(), 2);
}

// ---- wave 25 fixes: who may see a preview, and how much the server fetches and keeps --------

/// A private team's Figma frame: its members get the snapshot; a guest and a member outside the
/// team get 404, for the preview and for its image, and a link in no content gets 404 with no
/// call to Figma.
#[tokio::test]
async fn embeds_answer_only_people_who_can_see_the_link() {
    let s = Server::start().await;
    let mock = Mock::start().await;
    connect_figma(&s, &mock, json!({"token": "figd_secret", "kind": "personal"})).await;
    let (sec, _) = tangent_server::seed::create_team(&s.store, &s.admin, "SEC", "Security", "#111").unwrap();
    s.native(&[m("teams", &sec, "update", json!({"private": true}))]);
    let frame = format!("https://www.figma.com/design/{KEY}/Secret?node-id=7-7");
    issue_with(&s, &sec, &format!("Plan:\n{frame}"));
    let outsider = s.store.create_token(&s.sam, "native").unwrap();
    let gus = guest(&s);

    let (st, e) = get(&s, &s.token, &frame).await;
    assert_eq!((st, e["status"].as_str()), (200, Some("ok")), "a member of SEC: {e}");
    let image_path = e["image"].as_str().unwrap().to_string();
    for (who, token) in [("guest", &gus), ("outsider", &outsider)] {
        assert_eq!(get(&s, token, &frame).await.0, 404, "{who}");
        assert_eq!(refresh(&s, token, &frame).await.0, 404, "{who} refresh");
        assert_eq!(image(&s, token, &image_path).await.0, 404, "{who} image");
    }
    assert_eq!(image(&s, &s.token, &image_path).await.0, 200);
    // The same frame posted where Sam can see it (a public team): now Sam may see it too.
    issue_with(&s, &s.team, &format!("Also here: https://figma.com/design/{KEY}/Other-name?node-id=7:7"));
    assert_eq!(get(&s, &outsider, &frame).await.0, 200);
    // A link nobody wrote anywhere: 404, and Figma is never asked.
    mock.clear();
    assert_eq!(get(&s, &s.token, &format!("https://www.figma.com/design/{KEY}/X?node-id=99-1")).await.0, 404);
    assert!(mock.calls().is_empty(), "{:?}", mock.calls());
}

/// Each person causes a limited number of vendor fetches; image storage is capped with the least
/// recently viewed snapshots dropped first; snapshots whose link is gone are swept.
#[tokio::test]
async fn embeds_fetches_are_limited_storage_capped_and_unused_snapshots_swept() {
    let s = Server::start().await;
    let mock = Mock::start().await;
    point_at_mock(&s, &mock).await;
    s.store.with_conn(|c| tangent_server::audit::set_setting(c, "embeds_fetches_per_window", Some("3"))).unwrap();
    let links: Vec<String> = (0..5).map(|n| format!("https://www.youtube.com/watch?v=video{n}abcd")).collect();
    let issue = issue_with(&s, &s.team, &links.join("\n"));
    let sam = s.store.create_token(&s.sam, "native").unwrap();

    // Rate limit: three new snapshots, then 429 for a fourth; reading a kept one still works,
    // and someone else has their own allowance.
    for l in &links[..3] {
        assert_eq!(get(&s, &sam, l).await.0, 200, "{l}");
    }
    let (st, e) = get(&s, &sam, &links[3]).await;
    assert_eq!(st, 429, "{e}");
    assert_eq!(refresh(&s, &sam, &links[0]).await.0, 429, "a refresh is a fetch too");
    assert_eq!(get(&s, &sam, &links[0]).await.0, 200, "reading a kept snapshot is free");
    assert_eq!(get(&s, &s.token, &links[3]).await.0, 200, "Ada's own allowance");
    let posters = mock.calls().iter().filter(|c| c.path.starts_with("/poster/")).count();
    assert_eq!(posters, 4);

    // Storage cap: each poster is 30 bytes; with room for three, taking a fifth drops the least
    // recently viewed (links[1], then links[2]; links[0] and links[3] were viewed since).
    s.store.with_conn(|c| tangent_server::audit::set_setting(c, "embeds_storage_max_bytes", Some("100"))).unwrap();
    let images: i64 = s.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM link_embed_images", [], |r| r.get(0))).unwrap();
    assert_eq!(images, 4);
    let (_, newest) = get(&s, &s.token, &links[4]).await;
    assert_eq!(newest["status"], "ok");
    let kept: Vec<String> = s.store.with_conn(|c| c.prepare("SELECT key FROM link_embeds ORDER BY key")?.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<Vec<String>>>()).unwrap();
    assert_eq!(kept, [links[0].clone(), links[3].clone(), links[4].clone()], "the least recently viewed went first");
    let bytes: i64 = s.store.with_conn(|c| c.query_row("SELECT SUM(length(bytes)) FROM link_embed_images", [], |r| r.get(0))).unwrap();
    assert_eq!(bytes, 90);

    // Sweep: links taken out of the description lose their snapshots.
    s.native(&[m("issues", &issue, "update", json!({"description": links[4].clone()}))]);
    assert_eq!(tangent_server::embeds::sweep(&s.store), 2);
    let left: Vec<String> = s.store.with_conn(|c| c.prepare("SELECT key FROM link_embeds")?.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<Vec<String>>>()).unwrap();
    assert_eq!(left, [links[4].clone()]);
    let images: i64 = s.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM link_embed_images", [], |r| r.get(0))).unwrap();
    assert_eq!(images, 1);
}

// ---- INT-70: connecting Figma (Settings › Integrations › Figma) -------------------------------

async fn figma_state(s: &Server, token: &str) -> (u16, Value) {
    let res = s.http.get(format!("{}/api/integrations/figma", s.base)).bearer_auth(token).send().await.unwrap();
    (res.status().as_u16(), body_json(res).await)
}

/// Without a Figma OAuth app: paste a personal token (checked with Figma first), see the
/// connected account, take snapshots with it, disconnect. The token is sealed and never shown.
#[tokio::test]
async fn int_70_figma_connects_with_a_personal_token() {
    let mock = Mock::start().await;
    let api = format!("{}/figma", mock.base);
    let s = Server::start_with(|c| c.figma.api_url = api.clone()).await;
    let gus = guest(&s);
    assert_eq!(figma_state(&s, &gus).await.0, 403, "guests don't see it");
    let (st, v) = figma_state(&s, &s.token).await;
    assert_eq!(st, 200);
    assert_eq!((v["oauth_available"].as_bool(), v["connection"].is_null(), v["editable"].as_bool()), (Some(false), true, Some(true)), "{v}");
    let connect = s.http.post(format!("{}/api/integrations/figma/connect", s.base)).bearer_auth(&s.token).send().await.unwrap();
    assert_eq!(connect.status(), 503, "no OAuth app: the token form is the way");

    let put = |token: &str| s.http.put(format!("{}/api/integrations/figma/token", s.base)).bearer_auth(&s.token).header("content-type", "application/json").body(json!({"token": token}).to_string()).send();
    let bad = put("figd_wrong").await.unwrap();
    assert_eq!(bad.status(), 400);
    assert!(!body_json(bad).await.to_string().contains("Invalid token"), "Figma's own text is not passed on");
    let ok = put("figd_secret").await.unwrap();
    assert_eq!(ok.status(), 200);
    let v = body_json(ok).await;
    let c = &v["connection"];
    assert_eq!((c["account"].as_str(), c["email"].as_str(), c["kind"].as_str(), c["connected_by"].as_str()), (Some("Ada Figma"), Some("ada@figma.example"), Some("personal"), Some("Ada Admin")), "{v}");
    assert!(!v.to_string().contains("figd_secret"));
    let me = mock.calls().into_iter().find(|c| c.path == "/figma/v1/me" && c.figma_token == "figd_secret");
    assert!(me.is_some(), "the token is checked with Figma before it is saved");
    let stored: String = s.store.with_conn(|c| c.query_row("SELECT COALESCE(CAST(credentials AS TEXT), '') FROM integration_connections WHERE provider = 'figma'", [], |r| r.get(0))).unwrap();
    assert!(!stored.contains("figd_secret"), "sealed at rest");
    let (_, sam_view) = figma_state(&s, &s.store.create_token(&s.sam, "native").unwrap()).await;
    assert!(!sam_view.to_string().contains("figd_secret"));
    assert_eq!(sam_view["connection"]["account"], "Ada Figma");

    // Snapshots now come from the connected account.
    let frame = format!("https://www.figma.com/design/{KEY}/Mobile-app?node-id=12-34");
    issue_with(&s, &s.team, &frame);
    mock.clear();
    let (st, e) = get(&s, &s.token, &frame).await;
    assert_eq!((st, e["status"].as_str(), e["title"].as_str()), (200, Some("ok"), Some("Checkout")), "{e}");
    assert!(mock.calls().iter().any(|c| c.path.ends_with("/nodes") && c.figma_token == "figd_secret"));

    // Disconnect.
    let gone = s.http.delete(format!("{}/api/integrations/figma", s.base)).bearer_auth(&s.token).send().await.unwrap();
    assert_eq!(gone.status(), 200);
    assert!(figma_state(&s, &s.token).await.1["connection"].is_null());
    let audit: i64 = s.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM audit_events WHERE type IN ('integration.figma_connected', 'integration.figma_disconnected')", [], |r| r.get(0))).unwrap();
    assert_eq!(audit, 2);
}

/// With the operator's Figma OAuth app: Connect opens Figma's page, the callback trades the code
/// (Basic auth) and saves the account; an expiring access token is refreshed before a snapshot.
#[tokio::test]
async fn int_70_figma_connects_with_figma_sign_in() {
    let mock = Mock::start().await;
    let (api, auth) = (format!("{}/figma", mock.base), format!("{}/oauth", mock.base));
    let s = Server::start_with(|c| {
        c.figma.api_url = api.clone();
        c.figma.auth_url = auth.clone();
        c.figma.client_id = Some("cid".into());
        c.figma.client_secret = Some("csec".into());
    })
    .await;
    assert_eq!(figma_state(&s, &s.token).await.1["oauth_available"], true);
    let res = s.http.post(format!("{}/api/integrations/figma/connect", s.base)).bearer_auth(&s.token).send().await.unwrap();
    let url = body_json(res).await["url"].as_str().unwrap().to_string();
    let u = reqwest::Url::parse(&url).unwrap();
    assert!(url.starts_with(&auth));
    let q: std::collections::HashMap<String, String> = u.query_pairs().into_owned().collect();
    assert_eq!((q["client_id"].as_str(), q["scope"].as_str(), q["response_type"].as_str()), ("cid", "file_content:read current_user:read", "code"));
    assert_eq!(q["redirect_uri"], format!("{}/api/integrations/figma/callback", s.base));
    let state = q["state"].clone();
    let page = s.http.get(format!("{}/api/integrations/figma/callback", s.base)).query(&[("code", "good"), ("state", state.as_str())]).send().await.unwrap().text().await.unwrap();
    assert!(page.contains("Figma connected"), "{page}");
    let traded = mock.calls().into_iter().find(|c| c.path == "/figma/v1/oauth/token").unwrap();
    assert_eq!(traded.method, "POST");
    assert!(traded.body.contains("grant_type=authorization_code") && traded.body.contains("redirect_uri="), "{}", traded.body);
    let c = figma_state(&s, &s.token).await.1["connection"].clone();
    assert_eq!((c["account"].as_str(), c["kind"].as_str()), (Some("Ada Figma"), Some("oauth")));
    // The state works once.
    let again = s.http.get(format!("{}/api/integrations/figma/callback", s.base)).query(&[("code", "good"), ("state", state.as_str())]).send().await.unwrap().text().await.unwrap();
    assert!(again.contains("expired or was already used"));

    // The access token expires within a minute: refreshed first, then used as a bearer.
    let frame = format!("https://www.figma.com/design/{KEY}/Mobile-app?node-id=12-34");
    issue_with(&s, &s.team, &frame);
    mock.clear();
    let (_, e) = get(&s, &s.token, &frame).await;
    assert_eq!(e["status"], "ok", "{e}");
    let calls = mock.calls();
    assert_eq!(calls[0].path, "/figma/v1/oauth/refresh");
    assert!(calls.iter().any(|c| c.path.ends_with("/nodes") && c.auth == "Bearer oauth_fresh"), "{calls:?}");
}

