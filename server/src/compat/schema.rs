//! Builds Linear's GraphQL schema at runtime from the vendored SDL, so every type, argument,
//! nullability and enum spelling matches Linear's exactly. Every output field gets the same
//! generic resolver; `resolve.rs` decides per (type, field) what Tangent answers.

use async_graphql::dynamic::{
    Enum, Field, FieldFuture, InputObject, InputValue, Interface, InterfaceField, Object, Scalar, Schema, Subscription, SubscriptionField, TypeRef, Union,
};
use async_graphql::parser::parse_schema;
use async_graphql::parser::types::{BaseType, FieldDefinition, Type, TypeKind, TypeSystemDefinition};
use std::sync::LazyLock;

/// Linear's public schema, vendored under its MIT licence (see `compat/linear-schema/`).
pub const LINEAR_SDL: &str = include_str!("../../compat/linear-schema/schema.graphql");

/// Fields Tangent adds to Linear's types, for its own apps. Each is merged into the type of the
/// same name; nothing of Linear's is changed.
pub const TANGENT_SDL: &str = r#"
type Webhook {
  "Deliveries in a row that failed every attempt; a success or re-enabling resets it."
  consecutiveFailures: Int!
  "Deliveries that failed every attempt since the webhook was made."
  totalFailures: Int!
  "A member's REST hook (`/api/hooks`): it delivers what its creator can see (their teams), not what all public teams see."
  followsCreator: Boolean!
}
"#;

/// What a resolver needs to know about the field it serves.
#[derive(Debug)]
pub struct FieldMeta {
    pub ty: &'static str,
    pub field: &'static str,
    /// The declared return type, e.g. `[String!]!`.
    pub ret: Shape,
    /// The return type (or its list element) is an interface, so objects must name their type.
    pub iface: bool,
}

/// The parts of a return type that decide a "not applicable" default.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    Nullable,
    List,
    Bool,
    Number,
    JsonObject,
    /// Non-null string, enum or object: needs an explicit value.
    Other,
}

fn shape(t: &Type) -> Shape {
    if t.nullable {
        return Shape::Nullable;
    }
    match &t.base {
        BaseType::List(_) => Shape::List,
        BaseType::Named(n) => match n.as_str() {
            "Boolean" => Shape::Bool,
            "Int" | "Float" => Shape::Number,
            "JSONObject" | "JSON" => Shape::JsonObject,
            _ => Shape::Other,
        },
    }
}

fn type_ref(t: &Type) -> TypeRef {
    let base = match &t.base {
        BaseType::Named(n) => TypeRef::Named(n.to_string().into()),
        BaseType::List(inner) => TypeRef::List(Box::new(type_ref(inner))),
    };
    if t.nullable { base } else { TypeRef::NonNull(Box::new(base)) }
}

fn leak(s: &str) -> &'static str {
    Box::leak(s.to_string().into_boxed_str())
}

fn deprecation(directives: &[async_graphql::Positioned<async_graphql::parser::types::ConstDirective>]) -> Option<Option<String>> {
    directives.iter().find(|d| d.node.name.node == "deprecated").map(|d| {
        d.node.get_argument("reason").and_then(|v| match &v.node {
            async_graphql::Value::String(s) => Some(s.clone()),
            _ => None,
        })
    })
}

fn input_value(def: &async_graphql::parser::types::InputValueDefinition) -> InputValue {
    let mut v = InputValue::new(def.name.node.to_string(), type_ref(&def.ty.node));
    if let Some(d) = &def.default_value {
        v = v.default_value(d.node.clone());
    }
    v
}

fn base_name(t: &Type) -> &str {
    match &t.base {
        BaseType::Named(n) => n.as_str(),
        BaseType::List(inner) => base_name(inner),
    }
}

fn output_field(ty: &'static str, def: &FieldDefinition, interfaces: &std::collections::HashSet<String>) -> Field {
    let iface = interfaces.contains(base_name(&def.ty.node));
    let meta: &'static FieldMeta = Box::leak(Box::new(FieldMeta { ty, field: leak(&def.name.node), ret: shape(&def.ty.node), iface }));
    let mut f = Field::new(meta.field, type_ref(&def.ty.node), move |ctx| FieldFuture::new(async move { super::resolve::field(&ctx, meta) }));
    for arg in &def.arguments {
        f = f.argument(input_value(&arg.node));
    }
    if let Some(reason) = deprecation(&def.directives) {
        f = f.deprecation(reason.as_deref());
    }
    f
}

/// The schema, built once per process (a few hundred milliseconds in debug builds).
pub static SCHEMA: LazyLock<Schema> = LazyLock::new(|| build().expect("vendored Linear schema must build"));

pub fn build() -> anyhow::Result<Schema> {
    let doc = parse_schema(LINEAR_SDL)?;
    let interfaces: std::collections::HashSet<String> = doc
        .definitions
        .iter()
        .filter_map(|d| match d {
            TypeSystemDefinition::Type(t) if matches!(t.node.kind, TypeKind::Interface(_)) => Some(t.node.name.node.to_string()),
            _ => None,
        })
        .collect();
    let mut extra: std::collections::HashMap<String, Vec<FieldDefinition>> = std::collections::HashMap::new();
    for def in parse_schema(TANGENT_SDL)?.definitions {
        if let TypeSystemDefinition::Type(t) = def
            && let TypeKind::Object(o) = t.node.kind
        {
            extra.entry(t.node.name.node.to_string()).or_default().extend(o.fields.into_iter().map(|f| f.node));
        }
    }
    let mut builder = Schema::build("Query", Some("Mutation"), Some("Subscription"));
    for def in doc.definitions {
        let TypeSystemDefinition::Type(t) = def else { continue };
        let t = t.node;
        let name = t.name.node.to_string();
        builder = match t.kind {
            // Live events over the `/graphql` WebSocket (`subscriptions.rs`).
            TypeKind::Object(o) if name == "Subscription" => {
                let mut sub = Subscription::new(name);
                for f in &o.fields {
                    let field_name = leak(&f.node.name.node);
                    let iface = interfaces.contains(base_name(&f.node.ty.node));
                    let mut field = SubscriptionField::new(field_name, type_ref(&f.node.ty.node), move |ctx| super::subscriptions::resolve(ctx, field_name, iface));
                    for arg in &f.node.arguments {
                        field = field.argument(input_value(&arg.node));
                    }
                    sub = sub.field(field);
                }
                builder.register(sub)
            }
            TypeKind::Scalar => builder.register(Scalar::new(name)),
            TypeKind::Object(o) => {
                let ty = leak(&name);
                let mut obj = Object::new(name);
                for i in &o.implements {
                    obj = obj.implement(i.node.to_string());
                }
                for f in &o.fields {
                    obj = obj.field(output_field(ty, &f.node, &interfaces));
                }
                for f in extra.get(ty).into_iter().flatten() {
                    obj = obj.field(output_field(ty, f, &interfaces));
                }
                builder.register(obj)
            }
            TypeKind::Interface(i) => {
                let mut iface = Interface::new(name);
                for imp in &i.implements {
                    iface = iface.implement(imp.node.to_string());
                }
                for f in &i.fields {
                    let mut field = InterfaceField::new(f.node.name.node.to_string(), type_ref(&f.node.ty.node));
                    for arg in &f.node.arguments {
                        field = field.argument(input_value(&arg.node));
                    }
                    iface = iface.field(field);
                }
                builder.register(iface)
            }
            TypeKind::Union(u) => {
                let mut union = Union::new(name);
                for m in &u.members {
                    union = union.possible_type(m.node.to_string());
                }
                builder.register(union)
            }
            TypeKind::Enum(e) => {
                let en = Enum::new(name).items(e.values.iter().map(|v| v.node.value.node.to_string()));
                builder.register(en)
            }
            TypeKind::InputObject(io) => {
                let mut input = InputObject::new(name);
                if t.directives.iter().any(|d| d.node.name.node == "oneOf") {
                    input = input.oneof();
                }
                for f in &io.fields {
                    input = input.field(input_value(&f.node));
                }
                builder.register(input)
            }
        };
    }
    Ok(builder.limit_depth(24).limit_complexity(50_000).finish()?)
}
