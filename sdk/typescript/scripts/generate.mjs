#!/usr/bin/env node
// Generates src/generated.ts for the Tangent TypeScript SDK from a Tangent server's own
// introspection: one class per record type (its fields, lazy relations, paged lists and
// update/archive/delete helpers), input and enum types, and one method per root query and
// mutation on `TangentSdk`. Schema descriptions are not copied.
//
// The schema lists fields Tangent has no data for. The server's
// `/api/graphql-support` report says which fields it answers; models select only those, and
// types Tangent has no records for get no model class.
//
//   node scripts/generate.mjs --url http://127.0.0.1:7830/graphql --key tangent_api_…
//   node scripts/generate.mjs --introspection introspection.json

import { readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));

const INTROSPECTION = `query {
  __schema {
    queryType { name } mutationType { name }
    types {
      kind name
      fields(includeDeprecated: false) { name args { name type { ...T } } type { ...T } }
      inputFields { name type { ...T } }
      enumValues(includeDeprecated: false) { name }
    }
  }
}
fragment T on __Type { kind name ofType { kind name ofType { kind name ofType { kind name ofType { kind name } } } } }`;

function arg(name) {
  const i = process.argv.indexOf(`--${name}`);
  return i > 0 ? process.argv[i + 1] : undefined;
}

export async function introspect(url, key) {
  const res = await fetch(url, { method: "POST", headers: { "content-type": "application/json", authorization: key }, body: JSON.stringify({ query: INTROSPECTION }) });
  const body = await res.json();
  if (body.errors?.length) throw new Error(`introspection failed: ${body.errors[0].message}`);
  const support = await fetch(url.replace(/\/graphql\/?$/, "/api/graphql-support"), { headers: { authorization: key } });
  if (!support.ok) throw new Error(`the support report failed with HTTP ${support.status}`);
  return { ...body.data, support: await support.json() };
}

const SCALARS = {
  ID: "string",
  String: "string",
  Int: "number",
  Float: "number",
  Boolean: "boolean",
  DateTime: "string",
  DateTimeOrDuration: "string",
  TimelessDate: "string",
  TimelessDateOrDuration: "string",
  Duration: "string",
  UUID: "string",
  JSON: "unknown",
  JSONObject: "Record<string, unknown>",
};
/** Names the runtime exports; generated types must not shadow them. */
const RUNTIME = new Set(["Model", "Connection", "PageInfo", "Payload", "TangentClient", "TangentError", "Variables", "ClientOptions", "TangentSdk"]);

export function generate(schema) {
  const types = new Map(schema.__schema.types.filter((t) => !t.name.startsWith("__")).map((t) => [t.name, t]));
  // Without a support report every field is assumed answered.
  const support = schema.support?.types;
  const answered = (type, field) => !support || (support[type]?.answered ?? []).includes(field);
  const typeName = (n) => (RUNTIME.has(n) ? `${n}Type` : n);
  const unwrap = (t) => {
    let list = false;
    while (t.ofType) {
      if (t.kind === "LIST") list = true;
      t = t.ofType;
    }
    return { name: t.name, kind: t.kind, list };
  };
  const gql = (t) => (t.kind === "NON_NULL" ? `${gql(t.ofType)}!` : t.kind === "LIST" ? `[${gql(t.ofType)}]` : t.name);
  const ts = (t) => (t.kind === "NON_NULL" ? tsInner(t.ofType) : `${tsInner(t)} | null`);
  const tsInner = (t) => {
    if (t.kind === "LIST") return `Array<${ts(t.ofType)}>`;
    if (t.kind === "SCALAR") return SCALARS[t.name] ?? "unknown";
    return typeName(t.name);
  };
  const requiredArgs = (f) => f.args.filter((a) => a.type.kind === "NON_NULL");
  const fieldsOf = (n) => types.get(n)?.fields ?? [];
  const isModel = (n) => {
    const t = types.get(n);
    if (!t || t.kind !== "OBJECT" || /(Connection|Edge|Payload)$/.test(n) || ["Query", "Mutation", "Subscription"].includes(n)) return false;
    if (support && !support[n]) return false;
    const id = t.fields.find((f) => f.name === "id");
    return !!id && unwrap(id.type).name === "ID" && id.type.kind === "NON_NULL";
  };
  const connectionOf = (n) => {
    const t = types.get(n);
    if (!t || t.kind !== "OBJECT" || !n.endsWith("Connection")) return undefined;
    const nodes = t.fields.find((f) => f.name === "nodes");
    const inner = nodes && unwrap(nodes.type);
    return inner?.list && isModel(inner.name) ? inner.name : undefined;
  };
  const argTypes = (f) => Object.fromEntries(f.args.map((a) => [a.name, gql(a.type)]));
  const argsTs = (f, omit = []) => {
    const parts = f.args.filter((a) => !omit.includes(a.name)).map((a) => `${JSON.stringify(a.name)}${a.type.kind === "NON_NULL" ? "" : "?"}: ${ts(a.type)}`);
    return `{ ${parts.join("; ")} }`;
  };
  const lower = (s) => s[0].toLowerCase() + s.slice(1);

  const query = types.get(schema.__schema.queryType.name);
  const mutation = schema.__schema.mutationType && types.get(schema.__schema.mutationType.name);
  const roots = new Map();
  for (const f of query.fields) {
    const r = unwrap(f.type);
    const req = requiredArgs(f).map((a) => a.name);
    // `issue(id: String!)`, and roots such as `comment(id: String, hash: String)` whose `id` is
    // optional because another argument can stand in for it.
    const byId = (req.length === 1 && req[0] === "id") || (req.length === 0 && f.args.some((a) => a.name === "id"));
    if (!r.list && isModel(r.name) && f.name === lower(r.name) && byId) roots.set(r.name, f.name);
  }
  const mutations = new Map((mutation?.fields ?? []).map((f) => [f.name, f]));

  const out = [];
  out.push("// Generated by scripts/generate.mjs from a Tangent server's introspection. Do not edit.");
  out.push('import { Model, TangentClient, loadConnection, loadRoot, runMutation } from "./client.ts";');
  out.push('import type { Connection, Payload } from "./client.ts";');
  out.push("");

  const sorted = [...types.values()].sort((a, b) => a.name.localeCompare(b.name));
  for (const t of sorted) {
    if (t.kind === "ENUM") out.push(`export type ${typeName(t.name)} = ${t.enumValues.map((v) => JSON.stringify(v.name)).join(" | ") || "never"};`);
  }
  out.push("");
  for (const t of sorted) {
    if (t.kind !== "INPUT_OBJECT") continue;
    out.push(`export interface ${typeName(t.name)} {`);
    for (const f of t.inputFields) out.push(`  ${JSON.stringify(f.name)}${f.type.kind === "NON_NULL" ? "" : "?"}: ${ts(f.type)};`);
    out.push("}");
  }
  out.push("");

  let models = 0;
  for (const t of sorted) {
    if (!isModel(t.name)) continue;
    models++;
    const name = typeName(t.name);
    const usable = t.fields.filter((f) => requiredArgs(f).length === 0 && answered(t.name, f.name));
    const scalars = usable.filter((f) => ["SCALAR", "ENUM"].includes(unwrap(f.type).kind));
    const relations = usable.filter((f) => {
      const u = unwrap(f.type);
      return !u.list && isModel(u.name) && f.args.length === 0;
    });
    const lists = usable.map((f) => [f, connectionOf(unwrap(f.type).name)]).filter(([, m]) => m);
    const taken = new Set(t.fields.map((f) => f.name));
    const selection = [...scalars.map((f) => f.name), ...relations.map((f) => `${f.name} { id }`)].join(" ");
    out.push(`export interface ${name}Fields {`);
    for (const f of scalars) out.push(`  ${JSON.stringify(f.name)}: ${ts(f.type)};`);
    out.push("}");
    out.push(`export interface ${name} extends ${name}Fields {}`);
    out.push(`export class ${name} extends Model {`);
    out.push(`  static readonly typename = ${JSON.stringify(t.name)};`);
    out.push(`  static readonly selection = ${JSON.stringify(selection)};`);
    out.push(`  static readonly root: string | undefined = ${JSON.stringify(roots.get(t.name))};`);
    out.push(`  static readonly relations: readonly string[] = ${JSON.stringify(relations.map((f) => f.name))};`);
    out.push(`  static readonly connections: Record<string, Record<string, string>> = ${JSON.stringify(Object.fromEntries(lists.map(([f]) => [f.name, argTypes(f)])))};`);
    for (const f of relations) {
      const R = typeName(unwrap(f.type).name);
      out.push(`  get ${f.name}(): Promise<${R} | undefined> { return this.one(${JSON.stringify(f.name)}, ${R}); }`);
    }
    for (const [f, m] of lists) {
      out.push(`  ${f.name}(variables: ${argsTs(f)} = {}): Promise<Connection<${typeName(m)}>> { return this.many(${JSON.stringify(f.name)}, ${typeName(m)}, variables); }`);
    }
    if (roots.has(t.name)) {
      const base = lower(t.name);
      const helper = (verb, method) => {
        const m = mutations.get(`${base}${verb}`);
        if (!m || taken.has(method) || !m.args.some((a) => a.name === "id")) return;
        const payload = unwrap(m.type).name;
        const entity = fieldsOf(payload).find((pf) => unwrap(pf.type).name === t.name && !unwrap(pf.type).list);
        const extra = fieldsOf(payload).some((pf) => pf.name === "lastSyncId") ? ["lastSyncId"] : [];
        const ent = entity ? `{ field: ${JSON.stringify(entity.name)}, Cls: ${name} }` : "undefined";
        const rest = m.args.filter((a) => a.name !== "id");
        const onlyInput = rest.length === 1 && rest[0].name === "input";
        const optional = rest.every((a) => a.type.kind !== "NON_NULL");
        const param = onlyInput ? `input: ${tsInner(rest[0].type.kind === "NON_NULL" ? rest[0].type.ofType : rest[0].type)}` : `variables: ${argsTs(m, ["id"])}${optional ? " = {}" : ""}`;
        const vars = onlyInput ? "{ id: this.raw.id, input }" : "{ ...variables, id: this.raw.id }";
        out.push(`  ${method}(${param}): Promise<Payload<${name}>> { return runMutation(this.client, ${JSON.stringify(m.name)}, ${JSON.stringify(argTypes(m))}, ${vars}, ${ent}, ${JSON.stringify(extra)}); }`);
      };
      helper("Update", "update");
      helper("Archive", "archive");
      helper("Unarchive", "unarchive");
      helper("Delete", "delete");
    }
    out.push("}");
    out.push("");
  }

  out.push("/** The Tangent API client: `request`/`rawRequest` for any query, and one method per root field. */");
  out.push("export class TangentSdk extends TangentClient {");
  let methods = 0;
  for (const f of query.fields) {
    const r = unwrap(f.type);
    const req = requiredArgs(f).map((a) => a.name);
    const conn = connectionOf(r.name);
    if (conn) {
      out.push(`  ${f.name}(variables: ${argsTs(f)}${req.length ? "" : " = {}"}): Promise<Connection<${typeName(conn)}>> { return loadConnection(this, ${typeName(conn)}, { field: ${JSON.stringify(f.name)}, args: ${JSON.stringify(argTypes(f))} }, variables); }`);
      methods++;
    } else if (!r.list && isModel(r.name)) {
      const M = typeName(r.name);
      if (req.length === 1 && req[0] === "id") {
        out.push(`  ${f.name}(id: string, variables: ${argsTs(f, ["id"])} = {}): Promise<${M} | undefined> { return loadRoot(this, ${M}, ${JSON.stringify(f.name)}, ${JSON.stringify(argTypes(f))}, { ...variables, id }); }`);
      } else {
        out.push(`  ${f.name}(variables: ${argsTs(f)}${req.length ? "" : " = {}"}): Promise<${M} | undefined> { return loadRoot(this, ${M}, ${JSON.stringify(f.name)}, ${JSON.stringify(argTypes(f))}, variables); }`);
      }
      methods++;
    }
  }
  for (const m of mutation?.fields ?? []) {
    const payload = types.get(unwrap(m.type).name);
    if (!payload?.fields?.some((pf) => pf.name === "success")) continue;
    const entity = payload.fields.find((pf) => !unwrap(pf.type).list && isModel(unwrap(pf.type).name));
    const extra = payload.fields.some((pf) => pf.name === "lastSyncId") ? ["lastSyncId"] : [];
    const M = entity ? typeName(unwrap(entity.type).name) : "Model";
    const ent = entity ? `{ field: ${JSON.stringify(entity.name)}, Cls: ${M} }` : "undefined";
    out.push(`  ${m.name}(variables: ${argsTs(m)}${requiredArgs(m).length ? "" : " = {}"}): Promise<Payload<${M}>> { return runMutation(this, ${JSON.stringify(m.name)}, ${JSON.stringify(argTypes(m))}, variables, ${ent}, ${JSON.stringify(extra)}); }`);
    methods++;
  }
  out.push("}");
  out.push("");
  out.push(`export const generatedFrom = ${JSON.stringify({ models, methods })};`);
  return { source: out.join("\n") + "\n", models, methods };
}

if (import.meta.url === `file://${process.argv[1]}`) {
  const file = arg("introspection");
  const schema = file ? (JSON.parse(readFileSync(file, "utf8")).data ?? JSON.parse(readFileSync(file, "utf8"))) : await introspect(arg("url"), arg("key"));
  const { source, models, methods } = generate(schema);
  const target = arg("out") ?? join(here, "../src/generated.ts");
  writeFileSync(target, source);
  console.log(`wrote ${target}: ${models} models, ${methods} client methods`);
}
