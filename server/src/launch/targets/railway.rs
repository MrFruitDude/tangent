//! Railway: the person signs in with "Login with Railway" (OAuth 2.0 with PKCE), picks the
//! workspace on Railway's consent screen, and the launch host makes one project there holding
//! one service from the team server image with a volume at `/data`. The server reaches the
//! internet through its own Cloudflare tunnel, so the service needs no Railway domain or port.
//!
//! Assumes (Railway's OAuth docs and public GraphQL schema, Dec 2026): `<oauth>/auth` and
//! `<oauth>/token` (client secret as HTTP Basic), `<oauth>/me` with `email`/`name`; the
//! mutations `projectCreate`, `serviceCreate`, `volumeCreate`, `variableCollectionUpsert`,
//! `serviceInstanceUpdate` (`source.image`), `environmentPatchCommit` (auto-updates, shape from
//! Railway's IaC SDKs, not the schema: best effort) and `serviceInstanceDeployV2`, and the query
//! `serviceInstance { latestDeployment { status } }`. `RAILWAY_RUN_UID=0` runs the image as root
//! so Railway's root-owned volume is writable. Not run against a real account yet.

use super::Context;
use crate::launch::LaunchHost;
use crate::launch::http::{self, Body};
use base64::Engine;
use serde_json::{Value as Json, json};

pub const SCOPES: &str = "openid email profile offline_access workspace:member";
const DATA_PATH: &str = "/data";
const SERVICE: &str = "tangent";

pub fn authorize_url(host: &LaunchHost, state: &str, redirect: &str, challenge: &str) -> Option<String> {
    let (id, _) = host.config().railway.clone()?;
    let q = serde_urlencoded::to_string([
        ("response_type", "code"),
        ("client_id", id.as_str()),
        ("redirect_uri", redirect),
        ("scope", SCOPES),
        ("state", state),
        ("code_challenge", challenge),
        ("code_challenge_method", "S256"),
        // The consent screen every time: the person picks the workspace, and only then is a
        // refresh token issued.
        ("prompt", "consent"),
    ])
    .ok()?;
    Some(format!("{}/auth?{q}", host.config().endpoints.railway_oauth))
}

/// The label under the tiles: the account's email, else its name.
pub async fn account(host: &LaunchHost, token: &str) -> Option<String> {
    let r = http::call(&host.store, "GET", &format!("{}/me", host.config().endpoints.railway_oauth), &[http::bearer(token)], Body::None).await.ok()?;
    r.body["email"].as_str().or_else(|| r.body["name"].as_str()).map(str::to_string)
}

/// Trades the code from "Login with Railway" for a token.
pub async fn exchange(host: &LaunchHost, code: &str, verifier: &str, redirect: &str) -> Result<(String, Option<String>), String> {
    let (id, secret) = host.config().railway.clone().ok_or("Railway isn't set up on this launch host.")?;
    let basic = base64::engine::general_purpose::STANDARD.encode(format!("{id}:{secret}"));
    let form = serde_urlencoded::to_string([("grant_type", "authorization_code"), ("code", code), ("redirect_uri", redirect), ("code_verifier", verifier)]).unwrap_or_default();
    let r = http::call(&host.store, "POST", &format!("{}/token", host.config().endpoints.railway_oauth), &[("authorization", format!("Basic {basic}"))], Body::Form(form))
        .await
        .map_err(|_| "Railway could not be reached. Try again in a minute.".to_string())?;
    if !r.ok() {
        return Err(match r.body["error"].as_str() {
            Some("invalid_grant") => "That Railway sign-in expired or was already used. Sign in to Railway again.".into(),
            Some("invalid_client" | "unauthorized_client") => "Railway did not accept this launch host. Its Railway app is not set up correctly.".into(),
            _ => format!("Railway did not accept the sign-in (HTTP {}). Sign in to Railway again.", r.status),
        });
    }
    let token = r.body["access_token"].as_str().ok_or("Railway did not hand over a sign-in. Sign in to Railway again.")?.to_string();
    let label = account(host, &token).await;
    Ok((token, label))
}

async fn gql(cx: &Context<'_>, token: &str, query: &str, variables: Json) -> Result<Json, String> {
    let url = cx.host.config().endpoints.railway_graphql.clone();
    let r = http::call(&cx.host.store, "POST", &url, &[http::bearer(token)], Body::Json(json!({ "query": query, "variables": variables })))
        .await
        .map_err(|_| "Railway could not be reached. Try again in a minute.".to_string())?;
    if r.status == 401 || r.status == 403 {
        return Err("The Railway sign-in has expired. Sign in to Railway again.".into());
    }
    if r.body["errors"].as_array().is_some_and(|e| !e.is_empty()) {
        // Railway's own words are not repeated; a refusal is usually the workspace.
        return Err("Railway refused a step. Sign in again and pick a workspace you can add to.".into());
    }
    if !r.ok() || !r.body["data"].is_object() {
        return Err(format!("Railway did not answer as expected (HTTP {}). Try again in a minute.", r.status));
    }
    Ok(r.body["data"].clone())
}

fn first_node(conn: &Json) -> Option<String> {
    conn["edges"].as_array()?.iter().find_map(|e| e["node"]["id"].as_str().map(str::to_string))
}

pub async fn deploy(cx: &mut Context<'_>) -> Result<(), String> {
    let token = cx.access_token.clone().ok_or("Sign in to Railway first.")?;
    let s = |cx: &Context<'_>, k: &str| cx.launch.target_state[k].as_str().filter(|v| !v.is_empty()).map(str::to_string);
    let save = |cx: &mut Context<'_>, v: Json| cx.save(v).map_err(|_| "Couldn't save the launch. Try again.".to_string());

    let workspace = match s(cx, "workspace_id") {
        Some(w) => w,
        None => {
            // Only the workspaces the person picked on Railway's consent screen come back.
            let d = gql(cx, &token, "query { me { workspaces { id name } } }", json!({})).await?;
            let w = d["me"]["workspaces"].as_array().and_then(|l| l.iter().find_map(|w| w["id"].as_str())).ok_or("Railway gave no workspace to launch in. Sign in to Railway again and pick one.")?.to_string();
            save(cx, json!({ "workspace_id": w }))?;
            w
        }
    };
    if s(cx, "project_id").is_none() {
        let team = cx.launch.team_name.clone();
        let d = gql(
            cx,
            &token,
            "mutation ($input: ProjectCreateInput!) { projectCreate(input: $input) { id environments { edges { node { id name } } } } }",
            json!({ "input": { "name": format!("Tangent · {team}"), "workspaceId": workspace, "defaultEnvironmentName": "production" } }),
        )
        .await?;
        let project = d["projectCreate"]["id"].as_str().ok_or("Railway did not make the project. Try again in a minute.")?.to_string();
        let env = first_node(&d["projectCreate"]["environments"]);
        save(cx, json!({ "project_id": project, "environment_id": env }))?;
    }
    let project = s(cx, "project_id").unwrap_or_default();
    if s(cx, "environment_id").is_none() {
        let d = gql(cx, &token, "query ($id: String!) { project(id: $id) { environments { edges { node { id } } } } }", json!({ "id": project })).await?;
        let env = first_node(&d["project"]["environments"]).ok_or("The Railway project has no environment to run in.")?;
        save(cx, json!({ "environment_id": env }))?;
    }
    let env = s(cx, "environment_id").unwrap_or_default();
    if s(cx, "service_id").is_none() {
        // Made without a source, so nothing starts before the volume is attached: a first start on
        // a passing disk would claim the code and then lose what it wrote.
        let d = gql(cx, &token, "mutation ($input: ServiceCreateInput!) { serviceCreate(input: $input) { id } }", json!({ "input": { "projectId": project, "environmentId": env, "name": SERVICE } })).await?;
        let id = d["serviceCreate"]["id"].as_str().ok_or("Railway did not make the service. Try again in a minute.")?.to_string();
        save(cx, json!({ "service_id": id }))?;
    }
    let service = s(cx, "service_id").unwrap_or_default();
    if s(cx, "volume_id").is_none() {
        let d = gql(cx, &token, "mutation ($input: VolumeCreateInput!) { volumeCreate(input: $input) { id } }", json!({ "input": { "projectId": project, "environmentId": env, "serviceId": service, "mountPath": DATA_PATH } })).await?;
        let id = d["volumeCreate"]["id"].as_str().ok_or("Railway did not make the volume. Try again in a minute.")?.to_string();
        save(cx, json!({ "volume_id": id }))?;
    }
    // Every start of a launch has a new code, so the variables are written each time.
    let (url, code, image) = (cx.launch_url().to_string(), cx.code.clone(), cx.image().to_string());
    gql(
        cx,
        &token,
        "mutation ($input: VariableCollectionUpsertInput!) { variableCollectionUpsert(input: $input) }",
        json!({ "input": { "projectId": project, "environmentId": env, "serviceId": service, "skipDeploys": true, "variables": { "TANGENT_LAUNCH_URL": url, "TANGENT_LAUNCH_CODE": code, "RAILWAY_RUN_UID": "0" } } }),
    )
    .await?;
    gql(
        cx,
        &token,
        "mutation ($serviceId: String!, $environmentId: String!, $input: ServiceInstanceUpdateInput!) { serviceInstanceUpdate(serviceId: $serviceId, environmentId: $environmentId, input: $input) }",
        json!({ "serviceId": service, "environmentId": env, "input": { "source": { "image": image } } }),
    )
    .await?;
    if cx.launch.target_state["auto_updates"] != json!(true) {
        let nightly: Vec<Json> = (0..7).map(|day| json!({ "day": day, "startHour": 2, "endHour": 6 })).collect();
        let patch = json!({ "services": { service.clone(): { "source": { "autoUpdates": { "type": "minor", "schedule": nightly } } } } });
        match gql(cx, &token, "mutation ($environmentId: String!, $patch: EnvironmentConfig) { environmentPatchCommit(environmentId: $environmentId, patch: $patch, skipDeploys: true) }", json!({ "environmentId": env, "patch": patch })).await {
            Ok(_) => save(cx, json!({ "auto_updates": true }))?,
            Err(_) => tracing::warn!("railway auto-updates were not set; the server runs without them"),
        }
    }
    let d = gql(cx, &token, "mutation ($serviceId: String!, $environmentId: String!) { serviceInstanceDeployV2(serviceId: $serviceId, environmentId: $environmentId) }", json!({ "serviceId": service, "environmentId": env })).await?;
    if let Some(id) = d["serviceInstanceDeployV2"].as_str() {
        save(cx, json!({ "deployment_id": id }))?;
    }
    Ok(())
}

/// A deployment that will not come up, in the person's words.
pub async fn check(cx: &Context<'_>) -> Option<String> {
    let token = cx.access_token.as_deref()?;
    let (service, env) = (cx.launch.target_state["service_id"].as_str()?, cx.launch.target_state["environment_id"].as_str()?);
    let d = gql(
        cx,
        token,
        "query ($serviceId: String!, $environmentId: String!) { serviceInstance(serviceId: $serviceId, environmentId: $environmentId) { latestDeployment { id status } } }",
        json!({ "serviceId": service, "environmentId": env }),
    )
    .await
    .ok()?;
    match d["serviceInstance"]["latestDeployment"]["status"].as_str()? {
        "FAILED" => Some("Railway could not start the server: the deployment failed. Its logs are in the Railway project.".into()),
        "CRASHED" => Some("The server crashed on Railway. Its logs are in the Railway project.".into()),
        "REMOVED" => Some("The server was removed on Railway before it started.".into()),
        _ => None,
    }
}
