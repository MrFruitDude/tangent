//! `GET /api/graphql-support`: which fields of Linear's schema Tangent answers.
//!
//! The schema is Linear's, so it lists fields Tangent has no data for. Some of those return an
//! empty value (an empty list, `null`, `false`), the rest fail with "feature not accessible".
//! A client that selects every field of a type (the Tangent TypeScript SDK's generator does)
//! needs to know which is which. For each object type this reports:
//!
//! - `answered`: fields Tangent resolves;
//! - `empty`: fields that always return an empty value.
//!
//! Any other field of the type fails. It is worked out by running each field's resolver on an
//! empty record, which only reads. Types Tangent has no records for are left out.

use super::model::{Kind, Obj};
use super::{CompatState, Env, authenticate};
use async_graphql::parser::parse_schema;
use async_graphql::parser::types::{TypeKind, TypeSystemDefinition};
use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{Map, Value as Json_, json};
use std::sync::LazyLock;

const KINDS: [Kind; 28] = [
    Kind::Issue,
    Kind::Team,
    Kind::User,
    Kind::State,
    Kind::Label,
    Kind::Comment,
    Kind::Webhook,
    Kind::Project,
    Kind::Cycle,
    Kind::Milestone,
    Kind::Relation,
    Kind::View,
    Kind::Notification,
    Kind::Favorite,
    Kind::Attachment,
    Kind::ProjectLink,
    Kind::ProjectLabel,
    Kind::Membership,
    Kind::ProjectUpdate,
    Kind::Initiative,
    Kind::InitiativeUpdate,
    Kind::InitiativeRelation,
    Kind::Document,
    Kind::ProjectStatus,
    Kind::ReleasePipeline,
    Kind::ReleaseStage,
    Kind::Release,
    Kind::ReleaseNote,
];

/// Object types and their field names, from the vendored schema.
static OBJECTS: LazyLock<Vec<(String, Vec<String>)>> = LazyLock::new(|| {
    let Ok(doc) = parse_schema(super::schema::LINEAR_SDL) else { return vec![] };
    doc.definitions
        .into_iter()
        .filter_map(|d| match d {
            TypeSystemDefinition::Type(t) => match &t.node.kind {
                TypeKind::Object(o) => Some((t.node.name.node.to_string(), o.fields.iter().map(|f| f.node.name.node.to_string()).collect())),
                _ => None,
            },
            _ => None,
        })
        .collect()
});

fn sample(ty: &str) -> Option<Obj> {
    if ty == "Organization" {
        return Some(Obj::Organization);
    }
    let kind = KINDS.iter().find(|k| k.linear_name() == ty)?;
    Some(Obj::Row(*kind, json!({ "id": "00000000-0000-0000-0000-000000000000" })))
}

fn is_unsupported(e: &async_graphql::Error) -> bool {
    e.extensions.as_ref().and_then(|x| x.get("type")).is_some_and(|t| *t == async_graphql::Value::from("feature not accessible"))
}

/// The report for every type Tangent has records for.
pub fn report(env: &Env) -> Json_ {
    let args = Map::new();
    let mut types = Map::new();
    for (ty, fields) in OBJECTS.iter() {
        let Some(obj) = sample(ty) else { continue };
        let (mut answered, mut empty) = (vec![], vec![]);
        for field in fields {
            match super::model::field(env, &args, &obj, field) {
                Ok(Some(_)) => answered.push(field.clone()),
                Err(e) if !is_unsupported(&e) => answered.push(field.clone()),
                _ if super::resolve::not_applicable(ty, field) => empty.push(field.clone()),
                _ => {}
            }
        }
        types.insert(ty.clone(), json!({ "answered": answered, "empty": empty }));
    }
    json!({ "types": types })
}

pub async fn handler(State(st): State<CompatState>, headers: HeaderMap) -> Response {
    let Some(caller) = authenticate(&st.store, &headers) else {
        return (StatusCode::UNAUTHORIZED, Json(json!({ "error": { "message": "send an API key or OAuth token" } }))).into_response();
    };
    let access = match caller.access(&st.store) {
        Ok(a) => a,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": { "message": e.to_string() } }))).into_response(),
    };
    let env = Env { store: st.store.clone(), config: st.config.clone(), caller, access, file_url_ttl: None, cache: super::RequestCache::per_request() };
    Json(report(&env)).into_response()
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_schema_has_object_types() {
        assert!(super::OBJECTS.iter().any(|(t, f)| t == "Issue" && f.iter().any(|f| f == "title")));
    }
}
