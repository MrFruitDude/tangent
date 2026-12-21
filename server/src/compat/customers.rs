//! Customers and customer requests (`customers.rs`) as Linear's `Customer`, `CustomerNeed`,
//! `CustomerTier` and `CustomerStatus` (API-26): what CRMs, helpdesks and feedback boards use to
//! sync accounts and attach requests to issues.
//!
//! - Reads: `customers` (filters on name, revenue, size, tier, status, owner, needs and, at the
//!   top level, `domains` / `externalIds`), `customer(id:)` (id or `slugId`), `customerNeeds`,
//!   `customerNeed`, `customerTiers`, `customerStatuses`, and `needs` on issues and projects.
//!   Guests see none of it (`access.rs`), as in the apps.
//! - Writes: `customerCreate`, `customerUpdate`, `customerUpsert` (matched by id, then
//!   `externalId`, then any domain; `tierName` reuses or makes a tier), `customerDelete`,
//!   `customerNeedCreate`, `customerNeedUpdate`, `customerNeedDelete`. They go through
//!   `Store::mutate`, so the native rules hold: customer tracking must be on, domains and
//!   external IDs stay unique, excluded domains are refused, and a request belongs to an issue.
//!   An app installed with `actor=app` may name the outside person with `createAsUser` (shown as
//!   the requester).
//! - Mapping: a need's `priority` is Tangent's `important` flag (1 or 0), its `attachmentUrl` the
//!   request's source link, `body` the quote. Not supported: `mainSourceId`, `slackChannelId`
//!   (CUST-16), `commentId`, back-dated `createdAt`, needs without an issue or project.

use super::filter::{Cx, F, Val, compare_at, d, id_of, n, s as sv};
use super::model::{Kind, Obj, Out, related, slug};
use super::mutation::{apply, deleted, id_arg, input, mutation, payload, translate};
use super::query::{Scope, list, not_found};
use super::{Env, invalid, unsupported};
use async_graphql::Result;
use serde_json::{Map, Value as Json, json};

fn s<'a>(r: &'a Json, k: &str) -> Option<&'a str> {
    r.get(k).and_then(Json::as_str)
}

fn strings(v: &Json) -> Vec<String> {
    v.as_array().into_iter().flatten().filter_map(|x| x.as_str().map(str::to_string)).collect()
}

/// A customer's short slug, used in its URL and accepted by `customer(id:)`.
fn slug_id(r: &Json) -> String {
    let id = s(r, "id").unwrap_or_default();
    let short: String = id.chars().filter(|c| c.is_ascii_alphanumeric()).take(8).collect();
    let name = slug(s(r, "name").unwrap_or_default());
    if name.is_empty() { short } else { format!("{name}-{short}") }
}

/// The first status by position: what a customer without one shows (Linear's default).
fn first_status(env: &Env) -> Result<Option<Json>> {
    let mut all = env.all(Kind::CustomerStatus)?;
    all.sort_by(|a, b| a["position"].as_f64().partial_cmp(&b["position"].as_f64()).unwrap_or(std::cmp::Ordering::Equal));
    Ok(all.into_iter().next())
}

fn needs_scope(column: &'static str, id: &str) -> Scope {
    match column {
        // A project's needs: its own and those of its issues.
        "project_id" => Scope::Sql("WHERE project_id = ?1 OR issue_id IN (SELECT id FROM issues WHERE project_id = ?1)", id.to_string()),
        _ => Scope::Eq(column, id.to_string()),
    }
}

/// `needs` on an issue (`issue_id`) or project (`project_id`).
pub fn needs_of(env: &Env, args: &Map<String, Json>, column: &'static str, id: &str) -> Result<Out> {
    Ok(Out::One(list(env, Kind::CustomerNeed, args, needs_scope(column, id))?))
}

/// The attachment on the need's issue whose URL is the need's source link, if any.
fn source_attachment(env: &Env, r: &Json) -> Result<Option<Json>> {
    let (Some(issue), Some(url)) = (s(r, "issue_id"), s(r, "source_url")) else { return Ok(None) };
    let found = env.db(|c| super::db::rows(c, &crate::schema::ATTACHMENTS, "WHERE issue_id = ?1 AND url = ?2", [issue, url]))?;
    Ok(env.visible(Kind::Attachment, found)?.pop())
}

pub fn field(env: &Env, args: &Map<String, Json>, kind: Kind, r: &Json, field: &str) -> Result<Option<Out>> {
    let id = s(r, "id").unwrap_or_default().to_string();
    Ok(Some(match (kind, field) {
        (_, "id") => Out::Val(r["id"].clone()),
        (_, "createdAt") => Out::Val(r["created_at"].clone()),
        (_, "updatedAt") => Out::Val(if r["updated_at"].is_string() { r["updated_at"].clone() } else { r["created_at"].clone() }),
        (_, "archivedAt") => Out::Null,

        // Customer
        (Kind::Customer, "name") => Out::Val(r["name"].clone()),
        (Kind::Customer, "logoUrl") => Out::Val(r["logo_url"].clone()),
        (Kind::Customer, "domains") => Out::Val(json!(strings(&r["domains"]))),
        (Kind::Customer, "externalIds") => Out::Val(json!(strings(&r["external_ids"]))),
        (Kind::Customer, "revenue") => Out::Val(r["revenue"].clone()),
        (Kind::Customer, "size") => Out::Val(r["size"].as_f64().map(Json::from).unwrap_or(Json::Null)),
        (Kind::Customer, "slugId") => Out::Val(json!(slug_id(r))),
        (Kind::Customer, "url") => Out::Val(json!(format!("{}/customer/{}", env.config.public_url, slug_id(r)))),
        (Kind::Customer, "owner") => related(env, Kind::User, s(r, "owner_id"))?,
        (Kind::Customer, "tier") => related(env, Kind::CustomerTier, s(r, "tier_id"))?,
        (Kind::Customer, "status") => match s(r, "status_id").map(|st| env.row(Kind::CustomerStatus, st)).transpose()?.flatten() {
            Some(st) => Out::One(Kind::CustomerStatus.wrap(st)),
            None => match first_status(env)? {
                Some(st) => Out::One(Kind::CustomerStatus.wrap(st)),
                // No statuses at all (customer tracking never switched on): a stand-in.
                None => Out::One(Obj::Plain(json!({"id": "default", "name": "Active", "displayName": "Active", "color": "#4cb782", "position": 0.0, "createdAt": r["created_at"], "updatedAt": r["created_at"], "archivedAt": null, "description": null, "type": null}))),
            },
        },
        (Kind::Customer, "needs") => {
            let found = env.db(|c| super::db::rows(c, &crate::customers::CUSTOMER_REQUESTS, "WHERE customer_id = ?1 ORDER BY created_at", [&id]))?;
            Out::Many(env.visible(Kind::CustomerNeed, found)?.into_iter().map(|n| Kind::CustomerNeed.wrap(n)).collect())
        }
        (Kind::Customer, "approximateNeedCount") => {
            // Distinct issues and projects asked for.
            let found = env.db(|c| super::db::rows(c, &crate::customers::CUSTOMER_REQUESTS, "WHERE customer_id = ?1", [&id]))?;
            let mut targets: Vec<String> = env.visible(Kind::CustomerNeed, found)?.iter().map(|n| format!("{}{}", s(n, "issue_id").unwrap_or(""), s(n, "project_id").unwrap_or(""))).collect();
            targets.sort();
            targets.dedup();
            Out::Val(json!(targets.len() as f64))
        }
        (Kind::Customer, "integration" | "mainSourceId" | "slackChannelId") => Out::Null,

        // CustomerNeed
        (Kind::CustomerNeed, "body") => match s(r, "body").filter(|b| !b.is_empty()) {
            Some(b) => Out::Val(json!(env.file_links(b))),
            None => Out::Null,
        },
        (Kind::CustomerNeed, "content") => match s(r, "body").filter(|b| !b.is_empty()) {
            Some(b) => Out::Val(json!(env.file_links(b))),
            None => Out::Null,
        },
        (Kind::CustomerNeed, "priority") => Out::Val(json!(if r["important"].as_bool().unwrap_or_else(|| r["important"].as_i64() == Some(1)) { 1.0 } else { 0.0 })),
        (Kind::CustomerNeed, "url") => Out::Val(r["source_url"].clone()),
        (Kind::CustomerNeed, "customer") => related(env, Kind::Customer, s(r, "customer_id"))?,
        (Kind::CustomerNeed, "issue") => related(env, Kind::Issue, s(r, "issue_id"))?,
        (Kind::CustomerNeed, "project") => match s(r, "project_id") {
            Some(p) => related(env, Kind::Project, Some(p))?,
            None => match s(r, "issue_id").map(|i| env.row(Kind::Issue, i)).transpose()?.flatten() {
                Some(issue) => related(env, Kind::Project, s(&issue, "project_id"))?,
                None => Out::Null,
            },
        },
        (Kind::CustomerNeed, "creator") => related(env, Kind::User, s(r, "creator_id"))?,
        (Kind::CustomerNeed, "attachment") => source_attachment(env, r)?.map(|a| Out::One(Kind::Attachment.wrap(a))).unwrap_or(Out::Null),
        (Kind::CustomerNeed, "comment" | "originalIssue" | "projectAttachment") => Out::Null,

        // CustomerTier, CustomerStatus
        (Kind::CustomerTier | Kind::CustomerStatus, "name" | "displayName") => Out::Val(r["name"].clone()),
        (Kind::CustomerTier | Kind::CustomerStatus, "color") => Out::Val(json!(s(r, "color").unwrap_or("#95a2b3"))),
        (Kind::CustomerTier | Kind::CustomerStatus, "description") => Out::Val(r["description"].clone()),
        (Kind::CustomerTier | Kind::CustomerStatus, "position") => Out::Val(json!(r["position"].as_f64().unwrap_or(0.0))),
        (Kind::CustomerStatus, "type") => Out::Null,
        _ => {
            let _ = args;
            return Ok(None);
        }
    }))
}

/// Filter keys of the customer kinds (`filter.rs` asks here for kinds it does not know).
pub(crate) fn filter_field(cx: &Cx, kind: Kind, row: &Json, key: &str) -> Result<Option<F>> {
    use F::*;
    let rel = |k: Kind, col: &str| -> Result<F> { Ok(Rel(k, cx.lookup(k, id_of(row, col))?)) };
    Ok(Some(match (kind, key) {
        (Kind::Customer | Kind::CustomerNeed | Kind::CustomerTier | Kind::CustomerStatus, "createdAt") => Scalar(d(row, "created_at")),
        (Kind::Customer | Kind::CustomerNeed, "updatedAt") => Scalar(Val::Date(row.get("updated_at").or(row.get("created_at")).and_then(Json::as_str).and_then(super::db::parse_ts))),
        (Kind::Customer | Kind::CustomerTier | Kind::CustomerStatus, "name" | "displayName") => Scalar(sv(row, "name")),
        (Kind::Customer, "revenue") => Scalar(n(row, "revenue")),
        (Kind::Customer, "size") => Scalar(n(row, "size")),
        (Kind::Customer, "slackChannelId") => Scalar(Val::Str(None)),
        (Kind::Customer, "owner") => rel(Kind::User, "owner_id")?,
        (Kind::Customer, "tier") => rel(Kind::CustomerTier, "tier_id")?,
        (Kind::Customer, "status") => rel(Kind::CustomerStatus, "status_id")?,
        (Kind::Customer, "needs") => Coll(Kind::CustomerNeed, super::filter::children(cx, Kind::CustomerNeed, "customer_id", row)?),
        (Kind::CustomerNeed, "priority") => Scalar(Val::Num(Some(if row["important"].as_bool().unwrap_or_else(|| row["important"].as_i64() == Some(1)) { 1.0 } else { 0.0 }))),
        (Kind::CustomerNeed, "customer") => rel(Kind::Customer, "customer_id")?,
        (Kind::CustomerNeed, "issue") => rel(Kind::Issue, "issue_id")?,
        (Kind::CustomerNeed, "project") => rel(Kind::Project, "project_id")?,
        (Kind::CustomerNeed, "comment") => Rel(Kind::Comment, None),
        (Kind::CustomerTier | Kind::CustomerStatus, "position") => Scalar(n(row, "position")),
        (Kind::CustomerTier | Kind::CustomerStatus, "color") => Scalar(sv(row, "color")),
        (Kind::CustomerTier | Kind::CustomerStatus, "description") => Scalar(sv(row, "description")),
        _ => return Ok(None),
    }))
}

/// `StringArrayComparator` (`domains`, `externalIds`): `some`, `every`, `length`.
fn array_matches(values: &[String], cmp: &Json, key: &str, now: i64) -> Result<bool> {
    let Some(ops) = cmp.as_object() else { return Err(invalid(format!("`{key}` needs a comparator object"))) };
    for (op, arg) in ops {
        if arg.is_null() {
            continue;
        }
        let each = |v: &String| compare_at(arg, &Val::Str(Some(v.clone())), key, now);
        let ok = match op.as_str() {
            "some" => values.iter().map(each).collect::<Result<Vec<_>>>()?.into_iter().any(|b| b),
            "every" => values.iter().map(each).collect::<Result<Vec<_>>>()?.into_iter().all(|b| b),
            "length" => compare_at(arg, &Val::Num(Some(values.len() as f64)), key, now)?,
            other => return Err(unsupported(format!("`{key}.{other}` is not supported; use some, every or length"))),
        };
        if !ok {
            return Ok(false);
        }
    }
    Ok(true)
}

fn customers_list(env: &Env, args: &Map<String, Json>) -> Result<Obj> {
    let mut a = args.clone();
    let mut arrays = vec![];
    if let Some(Json::Object(f)) = a.get_mut("filter") {
        for (k, col) in [("domains", "domains"), ("externalIds", "external_ids")] {
            if let Some(cmp) = f.remove(k).filter(|v| !v.is_null()) {
                arrays.push((k, col, cmp));
            }
        }
    }
    if arrays.is_empty() {
        return list(env, Kind::Customer, &a, Scope::All);
    }
    let now = env.store.now_ms();
    let mut ids = vec![];
    for c in env.all(Kind::Customer)? {
        let mut ok = true;
        for (k, col, cmp) in &arrays {
            ok = ok && array_matches(&strings(&c[*col]), cmp, k, now)?;
        }
        if ok {
            ids.push(s(&c, "id").unwrap_or_default().to_string());
        }
    }
    list(env, Kind::Customer, &a, Scope::Ids(ids))
}

/// A customer by id or `slugId`.
fn customer_ref(env: &Env, r: &str) -> Result<Option<Json>> {
    if let Some(c) = env.row(Kind::Customer, r)? {
        return Ok(Some(c));
    }
    Ok(env.all(Kind::Customer)?.into_iter().find(|c| slug_id(c) == r))
}

fn customer_by_external(env: &Env, ext: &str) -> Result<Option<Json>> {
    Ok(env.all(Kind::Customer)?.into_iter().find(|c| strings(&c["external_ids"]).iter().any(|e| e == ext)))
}

pub fn query(env: &Env, args: &Map<String, Json>, field: &str) -> Result<Option<Out>> {
    let one = |kind: Kind| -> Result<Option<Out>> {
        let id = args.get("id").and_then(Json::as_str).ok_or_else(|| invalid("`id` is required"))?;
        env.row(kind, id)?.map(|r| Some(Out::One(kind.wrap(r)))).ok_or_else(|| not_found(kind.linear_name()))
    };
    match field {
        "customers" => Ok(Some(Out::One(customers_list(env, args)?))),
        "customer" => {
            let id = args.get("id").and_then(Json::as_str).ok_or_else(|| invalid("`id` is required"))?;
            customer_ref(env, id)?.map(|c| Some(Out::One(Kind::Customer.wrap(c)))).ok_or_else(|| not_found("Customer"))
        }
        "customerNeeds" => Ok(Some(Out::One(list(env, Kind::CustomerNeed, args, Scope::All)?))),
        "customerNeed" => {
            if let Some(h) = args.get("hash").and_then(Json::as_str) {
                if h.len() < 8 {
                    return Err(invalid("`hash` needs at least 8 characters"));
                }
                let found = env.all(Kind::CustomerNeed)?.into_iter().find(|n| s(n, "id").is_some_and(|i| i.replace('-', "").starts_with(h)));
                return found.map(|n| Some(Out::One(Kind::CustomerNeed.wrap(n)))).ok_or_else(|| not_found("CustomerNeed"));
            }
            one(Kind::CustomerNeed)
        }
        "customerTiers" => Ok(Some(Out::One(list(env, Kind::CustomerTier, args, Scope::All)?))),
        "customerTier" => one(Kind::CustomerTier),
        "customerStatuses" => Ok(Some(Out::One(list(env, Kind::CustomerStatus, args, Scope::All)?))),
        "customerStatus" => one(Kind::CustomerStatus),
        _ => Ok(None),
    }
}

// ---- writes -------------------------------------------------------------------------------

const CUSTOMER_FIELDS: &[(&str, &str)] = &[
    ("name", "name"),
    ("domains", "domains"),
    ("externalIds", "external_ids"),
    ("logoUrl", "logo_url"),
    ("ownerId", "owner_id"),
    ("revenue", "revenue"),
    ("size", "size"),
    ("statusId", "status_id"),
    ("tierId", "tier_id"),
];

/// Fields Linear has that Tangent does not store: refused with a reason when given a value.
fn refuse_unstored(op: &str, i: &Map<String, Json>) -> Result<()> {
    for (k, why) in [("mainSourceId", "Tangent has no synced attribute source yet (CUST-14)"), ("slackChannelId", "customers are not linked to Slack channels yet (CUST-16)")] {
        if i.get(k).is_some_and(|v| !v.is_null()) {
            return Err(unsupported(format!("`{op}`: {why}; leave `{k}` out")));
        }
    }
    Ok(())
}

fn need_customer_write(env: &Env) -> Result<()> {
    super::app_scopes::need_write(env, "customer")
}

fn customer_create(env: &Env, args: &Map<String, Json>) -> Result<Out> {
    need_customer_write(env)?;
    let i = input(args)?;
    refuse_unstored("customerCreate", i)?;
    let mut fields = CUSTOMER_FIELDS.to_vec();
    fields.push(("id", "id"));
    let mut data = translate("customerCreate", i, &fields, &["mainSourceId", "slackChannelId"])?;
    let id = data.remove("id").and_then(|v| v.as_str().map(str::to_string)).unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    create_customer(env, &id, data)
}

fn create_customer(env: &Env, id: &str, mut data: Map<String, Json>) -> Result<Out> {
    data.retain(|_, v| !v.is_null());
    if data.get("status_id").is_none()
        && let Some(st) = first_status(env)?
    {
        data.insert("status_id".into(), st["id"].clone());
    }
    let seq = apply(env, &[mutation("customers", id, "create", data)])?;
    payload(env, seq, Kind::Customer, id)
}

fn existing_customer(env: &Env, r: &str) -> Result<String> {
    customer_ref(env, r)?.and_then(|c| s(&c, "id").map(str::to_string)).ok_or_else(|| not_found("Customer"))
}

fn customer_update(env: &Env, args: &Map<String, Json>) -> Result<Out> {
    need_customer_write(env)?;
    let id = existing_customer(env, id_arg(args)?)?;
    let i = input(args)?;
    refuse_unstored("customerUpdate", i)?;
    // Explicit nulls clear (`ownerId: null` removes the owner), so keep them.
    let mut data = Map::new();
    for (k, v) in i {
        match CUSTOMER_FIELDS.iter().find(|(name, _)| name == k) {
            Some((_, col)) => {
                data.insert(col.to_string(), v.clone());
            }
            None if v.is_null() || matches!(k.as_str(), "mainSourceId" | "slackChannelId") => {}
            None => return Err(unsupported(format!("`customerUpdate`: Tangent does not support the input field `{k}` yet"))),
        }
    }
    let seq = apply(env, &[mutation("customers", &id, "update", data)])?;
    payload(env, seq, Kind::Customer, &id)
}

/// `tierName`: an existing tier of that name, else a new one (admins only, as in the apps).
fn tier_by_name(env: &Env, name: &str) -> Result<String> {
    let name = name.trim();
    if let Some(t) = env.all(Kind::CustomerTier)?.into_iter().find(|t| s(t, "name").is_some_and(|n| n.eq_ignore_ascii_case(name))) {
        return Ok(s(&t, "id").unwrap_or_default().to_string());
    }
    let id = uuid::Uuid::new_v4().to_string();
    let mut data = Map::new();
    data.insert("name".into(), json!(name));
    apply(env, &[mutation("customer_tiers", &id, "create", data)])?;
    Ok(id)
}

fn customer_upsert(env: &Env, args: &Map<String, Json>) -> Result<Out> {
    need_customer_write(env)?;
    let i = input(args)?;
    refuse_unstored("customerUpsert", i)?;
    if i.get("tierId").is_some_and(|v| !v.is_null()) && i.get("tierName").is_some_and(|v| !v.is_null()) {
        return Err(invalid("`tierId` and `tierName` cannot be combined"));
    }
    let given_id = i.get("id").and_then(Json::as_str);
    let external = i.get("externalId").and_then(Json::as_str).map(str::trim).filter(|e| !e.is_empty());
    let domains: Vec<String> = i.get("domains").map(strings).unwrap_or_default();
    // Match by id, then external ID, then any of the domains.
    let mut found = match given_id {
        Some(id) => env.row(Kind::Customer, id)?,
        None => None,
    };
    if found.is_none()
        && let Some(e) = external
    {
        found = customer_by_external(env, e)?;
    }
    if found.is_none() && !domains.is_empty() {
        let wanted: Vec<String> = domains.iter().filter_map(|d| crate::customers::normalize_domain(d)).collect();
        found = env.all(Kind::Customer)?.into_iter().find(|c| strings(&c["domains"]).iter().any(|d| wanted.contains(d)));
    }
    let mut data = Map::new();
    for (k, v) in i {
        match CUSTOMER_FIELDS.iter().find(|(name, _)| name == k) {
            Some((_, col)) if *col != "external_ids" => {
                data.insert(col.to_string(), v.clone());
            }
            _ => match k.as_str() {
                "id" | "externalId" | "tierName" | "mainSourceId" | "slackChannelId" => {}
                _ if v.is_null() => {}
                other => return Err(unsupported(format!("`customerUpsert`: Tangent does not support the input field `{other}` yet"))),
            },
        }
    }
    if let Some(t) = i.get("tierName").and_then(Json::as_str).filter(|t| !t.trim().is_empty()) {
        data.insert("tier_id".into(), json!(tier_by_name(env, t)?));
    }
    match found {
        Some(c) => {
            let id = s(&c, "id").unwrap_or_default().to_string();
            // Matched by id or domain: the given external ID is recorded too, so the CRM's
            // next upsert by external ID alone finds this customer instead of making another.
            if let Some(e) = external {
                let mut ids = strings(&c["external_ids"]);
                if !ids.iter().any(|x| x == e) {
                    ids.push(e.to_string());
                    data.insert("external_ids".into(), json!(ids));
                }
            }
            let seq = apply(env, &[mutation("customers", &id, "update", data)])?;
            payload(env, seq, Kind::Customer, &id)
        }
        None => {
            if data.get("name").and_then(Json::as_str).is_none_or(|n| n.trim().is_empty()) {
                return Err(invalid("`name` is required to create a customer"));
            }
            if let Some(e) = external {
                data.insert("external_ids".into(), json!([e]));
            }
            let id = given_id.map(str::to_string).unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
            create_customer(env, &id, data)
        }
    }
}

fn delete_row(env: &Env, kind: Kind, id: &str) -> Result<Out> {
    need_customer_write(env)?;
    let entity = kind.entity().ok_or_else(|| invalid("not writable"))?;
    env.row(kind, id)?.ok_or_else(|| not_found(kind.linear_name()))?;
    let seq = apply(env, &[mutation(entity.name, id, "delete", Map::new())])?;
    Ok(deleted(seq, id))
}

/// `customerId` or `customerExternalId` (not both) to a customer id.
fn need_customer(env: &Env, i: &Map<String, Json>) -> Result<Option<String>> {
    let by_id = i.get("customerId").and_then(Json::as_str);
    let by_ext = i.get("customerExternalId").and_then(Json::as_str);
    match (by_id, by_ext) {
        (Some(_), Some(_)) => Err(invalid("pass `customerId` or `customerExternalId`, not both")),
        (Some(c), None) => Ok(Some(existing_customer(env, c)?)),
        (None, Some(e)) => customer_by_external(env, e)?.and_then(|c| s(&c, "id").map(str::to_string)).map(Some).ok_or_else(|| not_found("Customer (customerExternalId)")),
        (None, None) => Ok(None),
    }
}

fn web_url(u: &str) -> Result<String> {
    let u = u.trim();
    if u.starts_with("https://") || u.starts_with("http://") { Ok(u.to_string()) } else { Err(invalid("`attachmentUrl` must be an http(s) URL")) }
}

fn need_create(env: &Env, args: &Map<String, Json>) -> Result<Out> {
    need_customer_write(env)?;
    let i = input(args)?;
    for (k, why) in [("commentId", "requests are not tied to comments in Tangent"), ("createdAt", "a request's time is when it reaches Tangent")] {
        if i.get(k).is_some_and(|v| !v.is_null()) {
            return Err(unsupported(format!("`customerNeedCreate`: {why}; leave `{k}` out")));
        }
    }
    let created_as = super::apps::created_as(env, i)?;
    let mut data = Map::new();
    if let Some(c) = need_customer(env, i)? {
        data.insert("customer_id".into(), json!(c));
    }
    let mut issue = match i.get("issueId").and_then(Json::as_str) {
        Some(r) => Some(env.issue_ref(r)?.ok_or_else(|| not_found("Issue"))?),
        None => None,
    };
    if let Some(a) = i.get("attachmentId").and_then(Json::as_str) {
        let att = env.row(Kind::Attachment, a)?.ok_or_else(|| not_found("Attachment"))?;
        if issue.is_none() {
            issue = s(&att, "issue_id").map(|x| env.issue_ref(x)).transpose()?.flatten();
        }
        data.insert("source_url".into(), att["url"].clone());
    }
    let Some(issue) = issue else { return Err(unsupported("`customerNeedCreate`: Tangent links every customer request to an issue; pass `issueId`")) };
    data.insert("issue_id".into(), issue["id"].clone());
    if let Some(u) = i.get("attachmentUrl").and_then(Json::as_str) {
        data.insert("source_url".into(), json!(web_url(u)?));
    }
    if let Some(b) = i.get("body").and_then(Json::as_str) {
        data.insert("body".into(), json!(b));
    }
    if let Some(p) = i.get("priority").and_then(Json::as_f64) {
        data.insert("important".into(), json!(p >= 1.0));
    }
    if let Some(c) = &created_as {
        data.insert("requester_name".into(), c["name"].clone());
    }
    let id = i.get("id").and_then(Json::as_str).map(str::to_string).unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let seq = apply(env, &[mutation("customer_requests", &id, "create", data)])?;
    payload(env, seq, Kind::CustomerNeed, &id)
}

fn need_update(env: &Env, args: &Map<String, Json>) -> Result<Out> {
    need_customer_write(env)?;
    let id = id_arg(args)?.to_string();
    let row = env.row(Kind::CustomerNeed, &id)?.ok_or_else(|| not_found("CustomerNeed"))?;
    let i = input(args)?;
    let mut data = translate("customerNeedUpdate", i, &[("body", "body")], &["id", "applyPriorityToRelatedNeeds", "priority", "issueId", "customerId", "customerExternalId", "attachmentUrl"])?;
    if i.get("body").is_some_and(Json::is_null) {
        data.insert("body".into(), json!(""));
    }
    if let Some(c) = need_customer(env, i)? {
        data.insert("customer_id".into(), json!(c));
    }
    if let Some(r) = i.get("issueId").and_then(Json::as_str) {
        let issue = env.issue_ref(r)?.ok_or_else(|| not_found("Issue"))?;
        data.insert("issue_id".into(), issue["id"].clone());
        data.insert("project_id".into(), Json::Null);
    }
    if let Some(u) = i.get("attachmentUrl").and_then(Json::as_str) {
        data.insert("source_url".into(), json!(web_url(u)?));
    }
    let mut muts = vec![];
    if let Some(p) = i.get("priority").and_then(Json::as_f64) {
        let important = p >= 1.0;
        data.insert("important".into(), json!(important));
        if i.get("applyPriorityToRelatedNeeds").and_then(Json::as_bool) == Some(true) {
            // The same customer's other requests on the same issue or project.
            let (col, target) = match s(&row, "issue_id") {
                Some(x) => ("issue_id", x.to_string()),
                None => ("project_id", s(&row, "project_id").unwrap_or_default().to_string()),
            };
            let cust = s(&row, "customer_id").unwrap_or_default().to_string();
            let found = env.db(|c| super::db::rows(c, &crate::customers::CUSTOMER_REQUESTS, &format!("WHERE {col} = ?1 AND customer_id = ?2 AND id != ?3"), [&target, &cust, &id]))?;
            for other in env.visible(Kind::CustomerNeed, found)? {
                let mut d = Map::new();
                d.insert("important".into(), json!(important));
                muts.push(mutation("customer_requests", s(&other, "id").unwrap_or_default(), "update", d));
            }
        }
    }
    muts.insert(0, mutation("customer_requests", &id, "update", data));
    let seq = apply(env, &muts)?;
    payload(env, seq, Kind::CustomerNeed, &id)
}

/// `updatedRelatedNeeds` of `customerNeedUpdate`: the same customer's other requests on the same
/// issue or project that now carry this request's priority (what `applyPriorityToRelatedNeeds`
/// changes). Without that flag they are listed only when they already matched.
pub fn updated_related(env: &Env, need: Option<&str>) -> Result<Out> {
    let Some(row) = need.map(|n| env.row(Kind::CustomerNeed, n)).transpose()?.flatten() else { return Ok(Out::Many(vec![])) };
    let (col, target) = match s(&row, "issue_id") {
        Some(x) => ("issue_id", x.to_string()),
        None => ("project_id", s(&row, "project_id").unwrap_or_default().to_string()),
    };
    let id = s(&row, "id").unwrap_or_default().to_string();
    let cust = s(&row, "customer_id").unwrap_or_default().to_string();
    let found = env.db(|c| super::db::rows(c, &crate::customers::CUSTOMER_REQUESTS, &format!("WHERE {col} = ?1 AND customer_id = ?2 AND id != ?3"), [&target, &cust, &id]))?;
    let flag = |r: &Json| r["important"].as_bool().unwrap_or_else(|| r["important"].as_i64() == Some(1));
    let mine = flag(&row);
    Ok(Out::Many(env.visible(Kind::CustomerNeed, found)?.into_iter().filter(|r| flag(r) == mine).map(|r| Kind::CustomerNeed.wrap(r)).collect()))
}

pub fn mutation_root(env: &Env, args: &Map<String, Json>, field: &str) -> Result<Option<Out>> {
    Ok(Some(match field {
        "customerCreate" => customer_create(env, args)?,
        "customerUpdate" => customer_update(env, args)?,
        "customerUpsert" => customer_upsert(env, args)?,
        "customerDelete" => {
            let id = existing_customer(env, id_arg(args)?)?;
            delete_row(env, Kind::Customer, &id)?
        }
        "customerNeedCreate" => need_create(env, args)?,
        "customerNeedUpdate" => need_update(env, args)?,
        "customerNeedDelete" => delete_row(env, Kind::CustomerNeed, id_arg(args)?)?,
        _ => return Ok(None),
    }))
}
