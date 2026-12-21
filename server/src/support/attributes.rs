//! CUST-14. One workspace source. Read company pages through the existing
//! connection, then update only unambiguous, existing Tangent customers.
//! Never follow vendor-provided URLs with the workspace token.
use super::{CompatState, Creds, Provider, error, mutation, salesforce, vendors};
use crate::{Store, customers};
use axum::{
    Json as Answer,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use reqwest::Method;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    sync::Arc,
    time::Duration,
};

const INTERVAL: i64 = 15 * 60 * 1000;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    source: String,
    #[serde(default)]
    fields: BTreeMap<String, String>,
    // Only native editors restrict unmapped fields. API callers may always write them.
    #[serde(default, rename = "allow_manual")]
    _allow_manual: bool,
}

pub(crate) fn validate(v: &Value) -> Result<(), String> {
    let cfg: Config = serde_json::from_value(v.clone()).map_err(|_| "Invalid customer attribute settings")?;
    if cfg.source == "none" && cfg.fields.is_empty() {
        return Ok(());
    }
    let source = Provider::parse(&cfg.source).ok_or("Unknown customer attribute source")?;
    for (attr, field) in &cfg.fields {
        if !matches!(attr.as_str(), "owner" | "tier" | "status" | "size" | "revenue") {
            return Err("Unknown customer attribute".into());
        }
        if !field_ok(field) || (source == Provider::Salesforce && !field.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')) {
            return Err(format!("Invalid field name for {attr}"));
        }
    }
    Ok(())
}

fn field_ok(s: &str) -> bool {
    !s.trim().is_empty() && s.len() <= 160 && s.trim() == s && !s.chars().any(char::is_control)
}

fn key(c: &Connection, provider: Provider, config: &Value) -> rusqlite::Result<String> {
    // updated_at also changes after every health check. Only credentials
    // or identity changes should invalidate the result of an in-flight call.
    use sha2::Digest;
    let connection: Option<(String, String)> = c
        .query_row(
            "SELECT id, coalesce(credentials,'') FROM integration_connections WHERE provider=?1 AND user_id IS NULL ORDER BY created_at LIMIT 1",
            [provider.id()],
            |r| Ok((r.get(0)?, format!("{:x}", sha2::Sha256::digest(r.get::<_, String>(1)?)))),
        )
        .optional()?;
    Ok(json!([config, connection]).to_string())
}

fn provider(config: &Value) -> Option<Provider> {
    Provider::parse(config["source"].as_str()?)
}

fn admin(st: &CompatState, headers: &HeaderMap) -> Result<(), Response> {
    let user = crate::api::bearer_user(&st.store, headers).ok_or_else(|| error(StatusCode::UNAUTHORIZED, "Sign in to manage customer attributes"))?;
    let allowed = st
        .store
        .with_conn(|c| crate::auth::role_of(c, &user))
        .ok()
        .flatten()
        .as_deref()
        .is_some_and(crate::access::is_admin_role);
    if !allowed {
        return Err(error(StatusCode::FORBIDDEN, "Only admins manage customer attributes"));
    }
    Ok(())
}

pub(super) async fn status(State(st): State<CompatState>, headers: HeaderMap) -> Response {
    if let Err(r) = admin(&st, &headers) {
        return r;
    }
    let connected: Vec<_> = Provider::ALL
        .into_iter()
        .filter(|p| super::connection_id(&st.store, *p).is_some())
        .map(Provider::id)
        .collect();
    let last = st.store.with_conn(|c| -> rusqlite::Result<Option<String>> {
        let cfg = customers::settings(c)?.attribute_sync;
        let Some(p) = provider(&cfg) else {
            return Ok(None);
        };
        c.query_row(
            "SELECT result FROM customer_attribute_runs WHERE config=?1 AND result IS NOT NULL",
            [key(c, p, &cfg)?],
            |r| r.get(0),
        )
        .optional()
    });
    match last {
        Ok(raw) => {
            let report: Option<Value> = raw.and_then(|s| serde_json::from_str(&s).ok());
            Answer(json!({"connected":connected,"last":report})).into_response()
        }
        Err(_) => error(StatusCode::INTERNAL_SERVER_ERROR, "Could not load customer sync status"),
    }
}

pub(super) async fn run(State(st): State<CompatState>, headers: HeaderMap) -> Response {
    if let Err(r) = admin(&st, &headers) {
        return r;
    }
    match refresh(&st.store, true).await {
        Ok(Some(report)) => Answer(report).into_response(),
        Ok(None) => error(StatusCode::BAD_REQUEST, "Enable customer requests and choose an attribute source first"),
        Err(e) => error(StatusCode::BAD_GATEWAY, e),
    }
}

pub fn spawn(store: Arc<Store>) {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(15)).await;
            if let Err(e) = refresh(&store, false).await {
                tracing::warn!("Customer attribute refresh: {e}");
            }
        }
    });
}

/// A changed mapping or connection becomes due on the next tick. Persist
/// the last attempt across restarts, including failures, to avoid hot retries.
pub async fn refresh(store: &Store, force: bool) -> Result<Option<Value>, String> {
    let now = store.now_ms();
    let claim_run = |c: &Connection| -> anyhow::Result<_> {
        let s = customers::settings(c)?;
        let Some(p) = provider(&s.attribute_sync).filter(|_| s.enabled) else {
            return Ok(None);
        };
        validate(&s.attribute_sync).map_err(anyhow::Error::msg)?;
        let signature = key(c, p, &s.attribute_sync)?;
        let cfg: Config = serde_json::from_value(s.attribute_sync)?;
        let claimed = c.execute(
            "INSERT INTO customer_attribute_runs(id, config, started) VALUES(1,?1,?2)
            ON CONFLICT(id) DO UPDATE SET config=excluded.config, started=excluded.started, result=NULL
            WHERE config!=?1 OR started<=?3 OR (?4 AND result IS NOT NULL)",
            params![signature, now, now - INTERVAL, force],
        )?;
        if claimed == 0 && force {
            anyhow::bail!("Customer attributes are already refreshing")
        }
        Ok((claimed > 0).then_some((p, cfg, signature)))
    };
    let claim = store.with_conn(claim_run).map_err(|e| e.to_string())?;
    let Some((p, cfg, signature)) = claim else {
        return Ok(None);
    };
    let result = async {
        let creds = super::creds(store, p)?;
        let mut companies = Companies::default();
        companies.read(store, &creds, &cfg).await?;
        companies.apply(store, p, &cfg, &signature, now)
    }
    .await;
    let mut report = result.unwrap_or_else(|e: String| json!({"error":e}));
    report["source"] = json!(p.id());
    report["at"] = json!(store.now_ms());
    store
        .with_conn(|c| {
            c.execute(
                "UPDATE customer_attribute_runs SET result=?1 WHERE config=?2 AND started=?3",
                params![report.to_string(), signature, now],
            )
        })
        .map_err(|e| e.to_string())?;
    if let Some(e) = report["error"].as_str() {
        return Err(e.into());
    }
    Ok(Some(report))
}

#[derive(Default)]
struct Companies {
    fields: BTreeSet<String>,
    rows: Vec<Company>,
}
struct Company {
    id: String,
    name: Option<String>,
    domains: BTreeSet<String>,
    values: BTreeMap<String, Value>,
}

fn text(v: &Value) -> Option<String> {
    match v {
        Value::Number(n) => Some(n.to_string()),
        Value::String(s) if !s.trim().is_empty() => Some(s.trim().into()),
        _ => None,
    }
}

impl Companies {
    fn collect(&mut self, p: Provider, cfg: &Config, record: &Value) {
        let (id, name, domains, nested) = match p {
            Provider::Zendesk => (text(&record["id"]), "name", "domain_names", "organization_fields"),
            Provider::Intercom => (
                text(&record["company_id"]).or_else(|| text(&record["id"])),
                "name",
                "website",
                "custom_attributes",
            ),
            Provider::Front => (text(&record["id"]), "name", "domains", "custom_fields"),
            Provider::Salesforce => (text(&record["Id"]), "Name", "Website", ""),
        };
        let Some(id) = id else { return };
        let raw = &record[domains];
        let domains = raw
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_else(|| std::slice::from_ref(raw))
            .iter()
            .filter_map(|v| customers::normalize_domain(v.as_str()?))
            .collect();
        let mut values = BTreeMap::new();
        let mut add = |field: String, value: &Value| {
            if !field_ok(&field) || value.is_object() || value.is_array() {
                return;
            }
            self.fields.insert(field.clone());
            for (attr, key) in &cfg.fields {
                if *key == field {
                    values.insert(attr.clone(), value.clone());
                }
            }
        };
        for (k, v) in record.as_object().into_iter().flatten() {
            if k == nested {
                for (sub, value) in v.as_object().into_iter().flatten() {
                    add(format!("{k}.{sub}"), value);
                }
            } else {
                add(k.clone(), v);
            }
        }
        self.rows.push(Company {
            id: format!("{}:{id}", p.id()),
            name: text(&record[name]),
            domains,
            values,
        });
    }

    async fn read(&mut self, store: &Store, creds: &Creds, cfg: &Config) -> Result<(), String> {
        let p = creds.provider;
        let mut path = match p {
            Provider::Intercom => "/companies/list?page=1&per_page=60".into(),
            Provider::Front => "/accounts?limit=100".into(),
            Provider::Zendesk => "/api/v2/organizations.json?page%5Bsize%5D=100".into(),
            Provider::Salesforce => {
                let fields = salesforce::account_fields(store, creds).await?;
                self.fields.extend(fields.iter().map(|f| f.0.clone()));
                let mut cols = BTreeSet::from(["Id", "Name", "Website"]);
                for (attr, field) in &cfg.fields {
                    if !fields.iter().any(|(n, _, ty)| n == field && salesforce::type_fits(attr, ty)) {
                        return Err(format!("Check the Salesforce Account field for {attr}"));
                    }
                    cols.insert(field.as_str());
                }
                let query = format!("SELECT {} FROM Account", cols.into_iter().collect::<Vec<_>>().join(","));
                format!("/query?q={}", salesforce::encode(&query))
            }
        };
        let mut visited = HashSet::new();
        for page in 1.. {
            if !visited.insert(path.clone()) {
                return Err("Repeated company page".into());
            }
            let (body, list) = match p {
                Provider::Salesforce => (salesforce::call(store, creds, Method::GET, &path, None).await?, "records"),
                Provider::Intercom => (vendors::call(store, creds, Method::POST, &path, None).await?, "data"),
                Provider::Front => (vendors::call(store, creds, Method::GET, &path, None).await?, "_results"),
                Provider::Zendesk => (vendors::call(store, creds, Method::GET, &path, None).await?, "organizations"),
            };
            let rows = body[list].as_array().ok_or_else(|| format!("{} did not return a company list", p.name()))?;
            for r in rows {
                self.collect(p, cfg, r);
            }
            let bad_page = "Invalid company page cursor";
            path = match p {
                Provider::Intercom => {
                    let pages = &body["pages"];
                    if pages["next"].is_null() && pages["total_pages"].as_i64().unwrap_or(0) <= page {
                        break;
                    }
                    if rows.is_empty() {
                        return Err(bad_page.into());
                    }
                    format!("/companies/list?page={}&per_page=60", page + 1)
                }
                Provider::Zendesk => {
                    if body["meta"]["has_more"] != true {
                        break;
                    }
                    let after = body["meta"]["after_cursor"].as_str().ok_or(bad_page)?;
                    format!("/api/v2/organizations.json?page%5Bsize%5D=100&page%5Bafter%5D={}", salesforce::encode(after))
                }
                Provider::Front => {
                    let Some(next) = body["_pagination"]["next"].as_str() else {
                        break;
                    };
                    let url = reqwest::Url::parse(next).map_err(|_| bad_page)?;
                    let token = url.query_pairs().find(|(k, _)| k == "page_token").ok_or(bad_page)?.1;
                    format!("/accounts?limit=100&page_token={}", salesforce::encode(&token))
                }
                Provider::Salesforce => {
                    let Some(next) = body["nextRecordsUrl"].as_str() else {
                        break;
                    };
                    let suffix = next.strip_prefix(salesforce::API).and_then(|s| s.strip_prefix("/query/")).ok_or(bad_page)?;
                    if !suffix.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
                        return Err(bad_page.into());
                    }
                    format!("/query/{suffix}")
                }
            };
        }
        Ok(())
    }

    fn apply(self, store: &Store, p: Provider, cfg: &Config, signature: &str, started: i64) -> Result<Value, String> {
        let mut changed = 0;
        let mut matched = 0;
        let mut conflicts = 0;
        let mut invalid = 0;
        let mut stale = false;
        let mut owners = HashMap::new();
        for row in &self.rows {
            for d in &row.domains {
                *owners.entry(d).or_insert(0) += 1;
            }
        }
        let plan = |c: &Connection| -> rusqlite::Result<Vec<crate::store::Mutation>> {
            let settings = customers::settings(c)?;
            if !settings.enabled
                || key(c, p, &settings.attribute_sync)? != signature
                || !c.query_row(
                    "SELECT EXISTS(SELECT 1 FROM customer_attribute_runs WHERE config=?1 AND started=?2)",
                    params![signature, started],
                    |r| r.get::<_, bool>(0),
                )?
            {
                stale = true;
                return Ok(vec![]);
            }
            let index = |field: &str| -> rusqlite::Result<HashMap<String, String>> {
                c.prepare(&format!("SELECT lower(j.value),c.id FROM customers c,json_each(c.{field}) j"))?
                    .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                    .collect()
            };
            let domains = index("domains")?;
            let ids = index("external_ids")?;
            let mut candidates = HashMap::new();
            for remote in &self.rows {
                let external = ids.get(&remote.id.to_lowercase());
                let hosts: BTreeSet<_> = remote.domains.iter().filter(|d| !customers::is_excluded_domain(&settings, d)).collect();
                let mut matches: BTreeSet<_> = hosts.iter().filter_map(|d| domains.get(*d)).collect();
                matches.extend(external);
                if matches.is_empty() {
                    continue;
                }
                if matches.len() > 1 || hosts.iter().any(|d| owners.get(*d).copied().unwrap_or(0) > 1) {
                    conflicts += 1;
                    continue;
                }
                let id = *matches.first().unwrap();
                // Two upstream companies must never race to set one customer's values.
                candidates.entry(id).and_modify(|v| *v = None).or_insert(Some((remote, hosts)));
            }
            let mut labels: HashMap<(&str, String), String> = HashMap::new();
            let mut batch = vec![];
            for (id, entry) in candidates {
                let Some((company, hosts)) = entry else {
                    conflicts += 1;
                    continue;
                };
                let Some(row) = crate::store::read_row(c, &customers::CUSTOMERS, id)? else {
                    continue;
                };
                let mut external = customers::strings(&row["external_ids"]);
                if !external.iter().any(|s| s.eq_ignore_ascii_case(&company.id)) {
                    if external.iter().any(|s| s.to_lowercase().starts_with(&format!("{}:", p.id()))) {
                        conflicts += 1;
                        continue;
                    }
                    external.push(company.id.clone());
                }
                matched += 1;
                let mut data = json!({"external_ids":external});
                if let Some(name) = &company.name {
                    data["name"] = json!(name);
                }
                if !hosts.is_empty() {
                    // Replace domains supplied by this source, retaining manually added aliases.
                    let old: Option<String> = c
                        .query_row(
                            "SELECT domains FROM customer_synced_domains WHERE customer_id=?1 AND external_id=?2",
                            params![id, company.id],
                            |r| r.get(0),
                        )
                        .optional()?;
                    let prior: Vec<String> = old.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
                    let mut current = customers::strings(&row["domains"]);
                    current.retain(|s| !prior.contains(s) || hosts.contains(s));
                    for host in &hosts {
                        if !current.contains(host) {
                            current.push((*host).clone());
                        }
                    }
                    data["domains"] = json!(current);
                    c.execute(
                        "INSERT OR REPLACE INTO customer_synced_domains(customer_id,external_id,domains) VALUES(?1,?2,?3)",
                        params![id, company.id, json!(hosts).to_string()],
                    )?;
                }
                for (attr, value) in &company.values {
                    let column = match attr.as_str() {
                        "owner" => "owner_id",
                        "tier" => "tier_id",
                        "status" => "status_id",
                        "size" => "size",
                        "revenue" => "revenue",
                        _ => continue,
                    };
                    if value.is_null() {
                        data[column] = Value::Null;
                        continue;
                    }
                    let Some(v) = text(value) else {
                        invalid += 1;
                        continue;
                    };
                    match attr.as_str() {
                        "owner" => {
                            let who: Option<String> = c
                                .query_row(
                                    "SELECT id FROM users WHERE active=1 AND kind='person' AND role!='guest' AND lower(email)=lower(?1)",
                                    [&v],
                                    |r| r.get(0),
                                )
                                .optional()?;
                            if let Some(user) = who { data[column] = json!(user) } else { invalid += 1 }
                        }
                        "size" | "revenue" => {
                            if let Ok(n) = v.parse::<f64>()
                                && n >= 0.
                                && n < i64::MAX as f64
                            {
                                data[column] = json!(n.round() as i64);
                            } else {
                                invalid += 1
                            }
                        }
                        _ => {
                            let table = if attr == "tier" { "customer_tiers" } else { "customer_statuses" };
                            let key = (table, v.to_lowercase());
                            if !labels.contains_key(&key) {
                                let found: Option<String> = c
                                    .query_row(&format!("SELECT id FROM {table} WHERE lower(name)=lower(?1) LIMIT 1"), [&v], |r| r.get(0))
                                    .optional()?;
                                let label = found.unwrap_or_else(|| {
                                    let label = uuid::Uuid::new_v4().to_string();
                                    batch.push(mutation(table, &label, "create", json!({"name":v})));
                                    label
                                });
                                labels.insert(key.clone(), label);
                            }
                            data[column] = json!(labels[&key]);
                        }
                    }
                }
                let patch = data.as_object_mut().unwrap();
                patch.retain(|key, v| row.get(key) != Some(v));
                if !patch.is_empty() {
                    batch.push(mutation("customers", id, "update", data));
                    changed += 1;
                }
            }
            Ok(batch)
        };
        store.mutate_computed("", Some(p.id()), plan).map_err(|e| e.message)?;
        if stale {
            return Err("The source changed during refresh. Try again.".into());
        }
        let missing: Vec<_> = cfg.fields.values().filter(|f| !self.fields.contains(*f)).collect();
        Ok(json!({"matched":matched,"changed":changed,"conflicts":conflicts,"invalid":invalid,"fields":self.fields,"missing":missing}))
    }
}
