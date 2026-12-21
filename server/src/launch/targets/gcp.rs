//! Google Cloud: with the person's own Google sign-in (the `cloud-platform` scope), a project of
//! its own linked to their billing account, Compute Engine turned on, and one e2-small machine on
//! Container-Optimized OS with a 10 GB data disk snapshotted every night (seven kept). The
//! machine's startup script formats and mounts the disk, starts the team server in Docker with
//! its launch code and installs a nightly update; the server reaches the internet through its
//! own tunnel, so there is no firewall rule, public port or DNS to set here.
//!
//! Every step is kept in the launch's target state as soon as it is done, so a launch started
//! again after a failure carries on from the step that failed instead of making a second
//! project. Plain REST with the person's token; no Google SDK.
//!
//! Assumes (Google Cloud REST, as documented, Dec 2026): Cloud Billing v1 `GET billingAccounts`
//! and `PUT projects/{id}/billingInfo`; Resource Manager v3 `POST projects` (a long-running
//! operation with `done`); Service Usage v1 `POST projects/{id}/services/compute.googleapis.com:enable`;
//! Compute v1 `networks`, `regions/{r}/resourcePolicies`, `zones/{z}/disks`, `zones/{z}/instances`,
//! `setMetadata`, `start`, `reset`, whose operations report `status: DONE` and a `selfLink`; a
//! 403 with reason `SERVICE_DISABLED` or `accessNotConfigured` for a minute or two after Compute
//! Engine is turned on; and a new project getting the `default` network unless an organisation
//! policy skips it. Not run against a real account yet: tested against recorded answers.

use super::Context;
use crate::launch::http::{self, Body, Reply};
use serde_json::{Value as Json, json};
use std::time::Duration;

/// Not every region has an `-a` zone (us-east1 and europe-west1 start at `-b`).
pub const REGIONS: &[(&str, &str, &str)] = &[
    ("us-central1", "Iowa", "us-central1-a"),
    ("us-east1", "South Carolina", "us-east1-b"),
    ("northamerica-northeast1", "Montréal", "northamerica-northeast1-a"),
    ("europe-west1", "Belgium", "europe-west1-b"),
    ("europe-west3", "Frankfurt", "europe-west3-a"),
    ("asia-southeast1", "Singapore", "asia-southeast1-a"),
];

const INSTANCE: &str = "tangent";
const DATA_DISK: &str = "tangent-data";
const SNAPSHOTS: &str = "tangent-nightly";
const MACHINE: &str = "e2-small";
const IMAGE: &str = "projects/cos-cloud/global/images/family/cos-stable";
/// How long one long-running operation may take before the launch says so.
const OPERATION_LIMIT: Duration = Duration::from_secs(5 * 60);
const AGAIN: &str = "then launch again; Tangent carries on from where it stopped.";

/// Six lowercase letters and digits: project ids are global across every Google user.
pub fn random_suffix() -> String {
    use ring::rand::SecureRandom;
    let mut b = [0u8; 6];
    let _ = ring::rand::SystemRandom::new().fill(&mut b);
    b.iter().map(|x| b"abcdefghijklmnopqrstuvwxyz0123456789"[(*x as usize) % 36] as char).collect()
}

/// `tangent-<slug>-<suffix>`, within Google's 30 characters.
pub fn project_id(slug: &str, suffix: &str) -> String {
    let room = 30 - "tangent--".len() - suffix.len();
    let label: String = slug.chars().filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '-').take(room).collect();
    let label = label.trim_end_matches('-');
    if label.is_empty() { format!("tangent-{suffix}") } else { format!("tangent-{label}-{suffix}") }
}

/// A display name takes 4 to 30 letters, digits, spaces, hyphens, quotes and exclamation marks.
fn display_name(team: &str) -> String {
    let clean: String = team.chars().map(|c| if c.is_ascii_alphanumeric() || " '\"!-".contains(c) { c } else { ' ' }).collect();
    let clean = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    if clean.is_empty() { "Tangent team server".into() } else { format!("Tangent - {clean}").chars().take(30).collect::<String>().trim().to_string() }
}

fn labels(launch_id: &str) -> Json {
    let v: String = launch_id.to_ascii_lowercase().chars().map(|c| if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_' { c } else { '_' }).take(63).collect();
    json!({ "tangent-launch": v })
}

fn shell_quote(v: &str) -> String {
    format!("'{}'", v.replace('\'', "'\\''"))
}

/// The machine's startup script. Container-Optimized OS runs it as root on every boot, so it is
/// safe to run again: the disk is formatted only when it has no filesystem, and the container is
/// made again only when what it runs changed. /etc is rebuilt on every boot on COS, so the timer
/// is written each time; Docker's files go under /var/lib/tangent, which is kept.
pub fn startup_script(launch_url: &str, code: &str, image: &str) -> String {
    use sha2::Digest;
    let config: String = sha2::Sha256::digest(format!("{image}\n{launch_url}\n{code}").as_bytes()).iter().take(8).map(|b| format!("{b:02x}")).collect();
    let (url, code, image) = (shell_quote(launch_url), shell_quote(code), shell_quote(image));
    format!(
        r#"#!/bin/bash
# Starts the Tangent team server a launch prepared, on every boot of this machine.
set -euo pipefail

device=/dev/disk/by-id/google-{DATA_DISK}
mnt=/mnt/disks/{DATA_DISK}
home=/var/lib/tangent
export HOME="$home" DOCKER_CONFIG="$home/.docker"
mkdir -p "$home" "$DOCKER_CONFIG"
chmod 700 "$home"

# The data disk: formatted the first time only, mounted every time, owned by the server's user.
for _ in $(seq 1 60); do [ -e "$device" ] && break; sleep 2; done
if [ -z "$(blkid -o value -s TYPE "$device" || true)" ]; then
  mkfs.ext4 -m 0 -E lazy_itable_init=0,lazy_journal_init=0,discard "$device"
fi
mkdir -p "$mnt"
mountpoint -q "$mnt" || mount -o discard,defaults "$device" "$mnt"
chown 10001:10001 "$mnt"

cat > "$home/run.sh" <<'RUN'
#!/bin/bash
set -eu
export HOME=/var/lib/tangent DOCKER_CONFIG=/var/lib/tangent/.docker
docker run -d --name tangent --restart unless-stopped --label tangent.config={config} \
  -v /mnt/disks/{DATA_DISK}:/data \
  -e TANGENT_LAUNCH_URL={url} \
  -e TANGENT_LAUNCH_CODE={code} \
  {image} >/dev/null
RUN

cat > "$home/update.sh" <<'UPDATE'
#!/bin/bash
set -eu
export HOME=/var/lib/tangent DOCKER_CONFIG=/var/lib/tangent/.docker
image={image}
docker pull "$image" >/dev/null
new=$(docker image inspect --format '{{{{.Id}}}}' "$image")
old=$(docker inspect --format '{{{{.Image}}}}' tangent 2>/dev/null || true)
if [ "$old" != "$new" ]; then
  docker rm -f tangent >/dev/null 2>&1 || true
  /bin/bash /var/lib/tangent/run.sh
  docker image prune -f >/dev/null || true
fi
UPDATE
chmod 700 "$home/run.sh" "$home/update.sh"

cat > /etc/systemd/system/tangent-update.service <<'UNIT'
[Unit]
Description=Update the Tangent team server
Wants=network-online.target
After=network-online.target docker.service

[Service]
Type=oneshot
ExecStart=/bin/bash /var/lib/tangent/update.sh
UNIT
cat > /etc/systemd/system/tangent-update.timer <<'UNIT'
[Unit]
Description=Update the Tangent team server every night

[Timer]
OnCalendar=*-*-* 03:30:00
RandomizedDelaySec=1h
Persistent=true

[Install]
WantedBy=timers.target
UNIT
systemctl daemon-reload
systemctl start tangent-update.timer

for _ in $(seq 1 60); do docker info >/dev/null 2>&1 && break; sleep 2; done
current=$(docker inspect --format '{{{{index .Config.Labels "tangent.config"}}}}' tangent 2>/dev/null || true)
if [ "$current" = "{config}" ]; then
  docker start tangent >/dev/null
else
  docker rm -f tangent >/dev/null 2>&1 || true
  for _ in $(seq 1 20); do docker pull {image} >/dev/null && break; sleep 15; done
  /bin/bash "$home/run.sh"
fi
"#
    )
}

/// A Google refusal: its status and the reason code it gave (never its text).
struct Refusal {
    status: u16,
    reason: String,
}

fn refusal(r: &Reply) -> Refusal {
    let e = &r.body["error"];
    let reason = e["details"].as_array().and_then(|d| d.iter().find_map(|x| x["reason"].as_str())).or_else(|| e["errors"][0]["reason"].as_str()).or_else(|| e["status"].as_str()).unwrap_or("").to_string();
    Refusal { status: r.status, reason }
}

fn quota(reason: &str) -> bool {
    matches!(reason, "RESOURCE_EXHAUSTED" | "quotaExceeded" | "QUOTA_EXCEEDED" | "rateLimitExceeded")
}

/// What a step is, in the person's words.
fn step_words(step: &str) -> &'static str {
    match step {
        "billing_list" => "reading your billing accounts",
        "project" => "making a Google Cloud project for the server",
        "billing" => "linking your billing account to the new project",
        "compute" => "turning on Compute Engine in the project",
        "network" => "setting up the project's network",
        "snapshots" => "setting up nightly backups of the disk",
        "disk" => "making the server's disk",
        _ => "starting the server's machine",
    }
}

/// The sentence a person reads when a step fails: what went wrong and what to do.
fn plain(step: &str, r: Option<Refusal>) -> String {
    let Some(r) = r else { return format!("Google Cloud didn't answer while {}. Wait a few minutes, {AGAIN}", step_words(step)) };
    if r.status == 401 {
        return format!("Your Google sign-in has run out. Sign in to Google Cloud again, {AGAIN}");
    }
    if quota(&r.reason) {
        return match step {
            "project" => format!("Your Google account can't make another project: it has as many as Google allows. Delete one you no longer use at console.cloud.google.com/cloud-resource-manager, {AGAIN}"),
            "billing" => format!("Your billing account already has as many projects as Google allows. Unlink one at console.cloud.google.com/billing/projects, {AGAIN}"),
            _ => format!("A Google Cloud limit stopped Tangent while {}. Raise it at console.cloud.google.com/iam-admin/quotas, {AGAIN}", step_words(step)),
        };
    }
    if r.status == 429 || r.status >= 500 {
        return format!("Google Cloud didn't answer while {}. Wait a few minutes, {AGAIN}", step_words(step));
    }
    if step == "billing" && r.status == 403 {
        return format!("Your Google account may not link projects to that billing account. Ask whoever manages it for the Billing Account User role, {AGAIN}");
    }
    if r.reason.to_ascii_uppercase().contains("BILLING") {
        return format!("Billing isn't turned on for the new project, so Google won't run a machine there. Check your billing account at console.cloud.google.com/billing, {AGAIN}");
    }
    if r.status == 403 {
        return format!("Your Google account isn't allowed to do this ({}). Ask whoever manages your Google Cloud for that permission, {AGAIN}", step_words(step));
    }
    format!("Google Cloud refused {} (HTTP {}). {}", step_words(step), r.status, AGAIN.trim_start_matches("then "))
}

struct Api<'a, 'b> {
    cx: &'a mut Context<'b>,
    token: String,
}

impl Api<'_, '_> {
    async fn call(&self, method: &str, url: &str, body: Option<Json>) -> Result<Reply, Option<Refusal>> {
        let r = http::call(&self.cx.host.store, method, url, &[http::bearer(&self.token)], body.map(Body::Json).unwrap_or(Body::None)).await.map_err(|_| None)?;
        if r.ok() { Ok(r) } else { Err(Some(refusal(&r))) }
    }

    async fn sleep(&self, d: Duration) {
        (self.cx.host.setup.sleep)(d).await
    }

    /// Asks again while Google is busy or the project is still settling (Compute Engine answers
    /// "not enabled" for a minute or two after it was turned on).
    async fn retrying(&self, method: &str, url: &str, body: Option<Json>, also: impl Fn(&Refusal) -> bool) -> Result<Reply, Option<Refusal>> {
        let mut delay = Duration::from_secs(2);
        for attempt in 1.. {
            match self.call(method, url, body.clone()).await {
                Ok(r) => return Ok(r),
                Err(e) => {
                    let settling = match &e {
                        None => true,
                        Some(r) => (r.status == 429 || r.status >= 500) && !quota(&r.reason) || r.status == 403 && matches!(r.reason.as_str(), "SERVICE_DISABLED" | "accessNotConfigured") || also(r),
                    };
                    if attempt >= 8 || !settling {
                        return Err(e);
                    }
                    self.sleep(delay).await;
                    delay = (delay * 3 / 2).min(Duration::from_secs(15));
                }
            }
        }
        unreachable!()
    }

    /// Waits for a long-running operation, in either of Google's two shapes.
    async fn wait(&self, url: &str, first: Option<Json>, step: &str) -> Result<(), String> {
        let mut op = first;
        let mut waited = Duration::ZERO;
        let mut delay = Duration::from_secs(1);
        loop {
            if let Some(o) = &op
                && (o["done"] == json!(true) || o["status"] == "DONE")
            {
                if !o["error"].is_null() {
                    let status = o["httpErrorStatusCode"].as_u64().unwrap_or(400) as u16;
                    let reason = o["error"]["errors"][0]["code"].as_str().unwrap_or_default().to_string();
                    return Err(plain(step, Some(Refusal { status, reason })));
                }
                return Ok(());
            }
            if op.is_some() {
                if waited >= OPERATION_LIMIT {
                    return Err(format!("Google Cloud is taking longer than usual ({}). Launch again in a few minutes; Tangent carries on from where it stopped.", step_words(step)));
                }
                self.sleep(delay).await;
                waited += delay;
                delay = (delay * 3 / 2).min(Duration::from_secs(10));
            }
            match self.call("GET", url, None).await {
                Ok(r) => op = Some(r.body),
                Err(Some(r)) if !(r.status == 429 || r.status >= 500) => return Err(plain(step, Some(r))),
                Err(_) => op = Some(op.unwrap_or_else(|| json!({ "status": "RUNNING" }))),
            }
        }
    }

    fn state(&self, k: &str) -> Option<String> {
        self.cx.launch.target_state[k].as_str().filter(|s| !s.is_empty()).map(str::to_string)
    }

    fn done(&self, k: &str) -> bool {
        self.cx.launch.target_state["done"][k] == json!(true)
    }

    fn save(&mut self, patch: Json) -> Result<(), String> {
        self.cx.save(patch).map_err(|_| "Couldn't save the launch. Try again.".to_string())
    }

    fn mark(&mut self, k: &str) -> Result<(), String> {
        let mut done = self.cx.launch.target_state["done"].clone();
        if !done.is_object() {
            done = json!({});
        }
        done[k] = json!(true);
        self.save(json!({ "done": done }))
    }
}

pub async fn deploy(cx: &mut Context<'_>) -> Result<(), String> {
    let token = cx.access_token.clone().ok_or("Sign in to Google Cloud first, so Tangent can set it up with your account.")?;
    let ep = cx.host.config().endpoints.clone();
    let (launch_id, slug, team) = (cx.launch.id.clone(), cx.launch.slug.clone(), cx.launch.team_name.clone());
    let (launch_url, code, image) = (cx.launch_url().to_string(), cx.code.clone(), cx.image().to_string());
    let suffix = cx.host.setup.suffix.clone();
    let lbl = labels(&launch_id);
    let mut api = Api { cx, token };

    if api.state("zone").is_none() {
        let region = api.cx.launch.region.clone();
        let r = match region.as_deref() {
            None => REGIONS[0],
            Some(id) => *REGIONS.iter().find(|r| r.0 == id).ok_or_else(|| format!("Tangent doesn't run in the Google Cloud region \"{id}\". Pick another region."))?,
        };
        api.save(json!({ "region": r.0, "zone": r.2 }))?;
    }
    let zone = api.state("zone").unwrap_or_default();
    let region = api.state("region").unwrap_or_else(|| zone.rsplit_once('-').map(|z| z.0.to_string()).unwrap_or_default());

    // 1. billing: the account the person already pays Google with (the first open one).
    if api.state("billing_account").is_none() {
        let mut found = None;
        let mut page = String::new();
        for _ in 0..10 {
            let url = format!("{}/billingAccounts?pageSize=50{}", ep.gcp_billing, if page.is_empty() { String::new() } else { format!("&pageToken={}", crate::compat::oauth::encode(&page)) });
            let r = api.retrying("GET", &url, None, |_| false).await.map_err(|e| plain("billing_list", e))?;
            found = r.body["billingAccounts"].as_array().and_then(|l| l.iter().find(|a| a["open"] == json!(true)).and_then(|a| a["name"].as_str()).map(str::to_string));
            match r.body["nextPageToken"].as_str() {
                Some(t) if found.is_none() && !t.is_empty() => page = t.to_string(),
                _ => break,
            }
        }
        let account = found.ok_or("Your Google account has no billing account. Add one at console.cloud.google.com/billing, then launch again.")?;
        api.save(json!({ "billing_account": account }))?;
    }

    // 2. the project: its id is global, so a taken one is tried again with another ending.
    if api.state("project_id").is_none() {
        if let (Some(op), Some(_)) = (api.state("project_operation"), api.state("pending_project_id")) {
            api.wait(&format!("{}/{op}", ep.gcp_projects), None, "project").await?;
        } else {
            let mut made = None;
            for _ in 0..3 {
                let id = project_id(&slug, &suffix());
                match api.retrying("POST", &format!("{}/projects", ep.gcp_projects), Some(json!({ "projectId": id, "displayName": display_name(&team), "labels": lbl })), |_| false).await {
                    Ok(r) => {
                        made = Some((id, r.body));
                        break;
                    }
                    Err(Some(r)) if r.status == 409 => continue,
                    Err(e) => return Err(plain("project", e)),
                }
            }
            let (id, op) = made.ok_or("Google Cloud had no free project name for this team. Launch again to try another.")?;
            let name = op["name"].as_str().unwrap_or_default().to_string();
            api.save(json!({ "pending_project_id": id, "project_operation": name }))?;
            api.wait(&format!("{}/{name}", ep.gcp_projects), Some(op), "project").await?;
        }
        let id = api.state("pending_project_id");
        api.save(json!({ "project_id": id, "pending_project_id": null, "project_operation": null }))?;
    }
    let project = api.state("project_id").unwrap_or_default();
    let base = format!("{}/projects/{project}", ep.gcp_compute);

    // 3. billing on the project; right after it was made Google may not know it yet.
    if !api.done("billing") {
        let account = api.state("billing_account");
        api.retrying("PUT", &format!("{}/projects/{project}/billingInfo", ep.gcp_billing), Some(json!({ "billingAccountName": account })), |r| (r.status == 403 || r.status == 404) && !quota(&r.reason))
            .await
            .map_err(|e| plain("billing", e))?;
        api.mark("billing")?;
    }

    // 4. Compute Engine.
    if !api.done("compute") {
        let r = api.retrying("POST", &format!("{}/projects/{project}/services/compute.googleapis.com:enable", ep.gcp_services), Some(json!({})), |_| false).await.map_err(|e| plain("compute", e))?;
        let name = r.body["name"].as_str().unwrap_or_default().to_string();
        api.wait(&format!("{}/{name}", ep.gcp_services), Some(r.body), "compute").await?;
        api.mark("compute")?;
    }

    // 5a. the default network, for the machine's way out (an ephemeral address, no firewall rule).
    if !api.done("network") {
        match api.call("GET", &format!("{base}/global/networks/default"), None).await {
            Ok(_) => {}
            Err(Some(r)) if r.status == 404 => match api.retrying("POST", &format!("{base}/global/networks"), Some(json!({ "name": "default", "autoCreateSubnetworks": true })), |_| false).await {
                Ok(op) => {
                    let link = op.body["selfLink"].as_str().unwrap_or_default().to_string();
                    api.wait(&link, Some(op.body), "network").await?;
                }
                Err(Some(r)) if r.status == 409 => {}
                Err(e) => return Err(plain("network", e)),
            },
            Err(e) => return Err(plain("network", e)),
        }
        api.mark("network")?;
    }

    // 5b. nightly snapshots of the data disk, kept a week (and kept if the disk is deleted);
    // 5c. the data disk with the schedule attached, outliving the machine.
    let parts = [
        (
            "snapshots",
            format!("{base}/regions/{region}/resourcePolicies"),
            json!({
                "name": SNAPSHOTS,
                "description": "Nightly snapshots of the Tangent team server data disk, kept 7 days",
                "snapshotSchedulePolicy": {
                    "schedule": { "dailySchedule": { "daysInCycle": 1, "startTime": "04:00" } },
                    "retentionPolicy": { "maxRetentionDays": 7, "onSourceDiskDelete": "KEEP_AUTO_SNAPSHOTS" },
                    "snapshotProperties": { "labels": lbl },
                },
            }),
        ),
        (
            "disk",
            format!("{base}/zones/{zone}/disks"),
            json!({
                "name": DATA_DISK,
                "sizeGb": "10",
                "type": format!("projects/{project}/zones/{zone}/diskTypes/pd-balanced"),
                "resourcePolicies": [format!("projects/{project}/regions/{region}/resourcePolicies/{SNAPSHOTS}")],
                "labels": lbl,
            }),
        ),
    ];
    for (part, url, body) in parts {
        if api.done(part) {
            continue;
        }
        match api.retrying("POST", &url, Some(body), |_| false).await {
            Ok(op) => {
                let link = op.body["selfLink"].as_str().unwrap_or_default().to_string();
                api.wait(&link, Some(op.body), part).await?;
            }
            Err(Some(r)) if r.status == 409 => {}
            Err(e) => return Err(plain(part, e)),
        }
        api.mark(part)?;
    }

    // 5d. the machine. A launch started again has a new code, so a machine made before gets the
    // new startup script and a reset (or a start) instead of a second machine.
    let script = startup_script(&launch_url, &code, &image);
    let instance_url = format!("{base}/zones/{zone}/instances/{INSTANCE}");
    let created = api
        .retrying(
            "POST",
            &format!("{base}/zones/{zone}/instances"),
            Some(json!({
                "name": INSTANCE,
                "description": format!("Tangent team server for {team}"),
                "machineType": format!("zones/{zone}/machineTypes/{MACHINE}"),
                "labels": lbl,
                "disks": [
                    { "boot": true, "autoDelete": true, "initializeParams": { "sourceImage": IMAGE, "diskSizeGb": "10", "diskType": format!("zones/{zone}/diskTypes/pd-balanced"), "labels": lbl } },
                    { "boot": false, "autoDelete": false, "deviceName": DATA_DISK, "source": format!("zones/{zone}/disks/{DATA_DISK}") },
                ],
                "networkInterfaces": [{ "network": "global/networks/default", "accessConfigs": [{ "name": "External NAT", "type": "ONE_TO_ONE_NAT" }] }],
                "metadata": { "items": [{ "key": "startup-script", "value": script }] },
                "scheduling": { "automaticRestart": true, "onHostMaintenance": "MIGRATE" },
            })),
            |_| false,
        )
        .await;
    match created {
        Ok(op) => {
            let link = op.body["selfLink"].as_str().unwrap_or_default().to_string();
            api.wait(&link, Some(op.body), "instance").await?;
        }
        // Made by an earlier attempt: it carries that attempt's code.
        Err(Some(r)) if r.status == 409 => {
            let vm = api.retrying("GET", &instance_url, None, |_| false).await.map_err(|e| plain("instance", e))?.body;
            let mut items: Vec<Json> = vm["metadata"]["items"].as_array().cloned().unwrap_or_default();
            let changed = items.iter().find(|i| i["key"] == "startup-script").and_then(|i| i["value"].as_str()) != Some(script.as_str());
            if changed {
                items.retain(|i| i["key"] != "startup-script");
                items.push(json!({ "key": "startup-script", "value": script }));
                let op = api.retrying("POST", &format!("{instance_url}/setMetadata"), Some(json!({ "fingerprint": vm["metadata"]["fingerprint"], "items": items })), |_| false).await.map_err(|e| plain("instance", e))?;
                api.wait(op.body["selfLink"].as_str().unwrap_or_default(), Some(op.body.clone()), "instance").await?;
            }
            let action = match vm["status"].as_str() {
                Some("TERMINATED" | "STOPPED") => Some("start"),
                Some("SUSPENDED") => Some("resume"),
                _ if changed => Some("reset"),
                _ => None,
            };
            if let Some(a) = action {
                let op = api.retrying("POST", &format!("{instance_url}/{a}"), Some(json!({})), |_| false).await.map_err(|e| plain("instance", e))?;
                api.wait(op.body["selfLink"].as_str().unwrap_or_default(), Some(op.body.clone()), "instance").await?;
            }
        }
        Err(e) => return Err(plain("instance", e)),
    }
    api.save(json!({ "instance": INSTANCE }))?;
    Ok(())
}

/// While waiting for the claim: a machine that is gone or stopped.
pub async fn check(cx: &Context<'_>) -> Option<String> {
    let s = &cx.launch.target_state;
    let (Some(project), Some(zone), Some(_), Some(token)) = (s["project_id"].as_str(), s["zone"].as_str(), s["instance"].as_str(), cx.access_token.as_deref()) else { return None };
    let url = format!("{}/projects/{project}/zones/{zone}/instances/{INSTANCE}", cx.host.config().endpoints.gcp_compute);
    let r = http::call(&cx.host.store, "GET", &url, &[http::bearer(token)], Body::None).await.ok()?;
    if r.status == 404 {
        return Some("The machine Tangent made on Google Cloud is gone. Launch again to make it again.".into());
    }
    match r.body["status"].as_str() {
        Some("TERMINATED" | "STOPPED" | "SUSPENDED") if r.ok() => Some("The machine on Google Cloud stopped before the server finished starting. Launch again to start it.".into()),
        _ => None,
    }
}
