// Drives the official @linear/sdk against a Tangent server through its `apiUrl` option and
// reports which operations work. By default it starts its own throwaway server (temp database,
// free port) from ../../target/debug/tangent-server; run `cargo build` first (or set
// TANGENT_BIN). Then it generates Tangent's own TypeScript SDK (sdk/typescript) from that
// server's introspection and checks it the same way.
//
//   npm install && npm run check
//   TANGENT_URL=http://127.0.0.1:9000 TANGENT_API_KEY=tangent_api_… npm run check   # existing server
//
// It never contacts api.linear.app.

import { LinearClient } from "@linear/sdk";
import { LinearWebhookClient } from "@linear/sdk/webhooks";
import { spawn, execFileSync } from "node:child_process";
import { mkdtempSync, existsSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";
import http from "node:http";
import net from "node:net";

const here = dirname(fileURLToPath(import.meta.url));
const results = [];
let server;

async function step(name, fn) {
  try {
    const note = await fn();
    results.push({ name, ok: true, note });
    console.log(`  ok    ${name}${note ? `  (${note})` : ""}`);
  } catch (e) {
    results.push({ name, ok: false, note: e.message });
    console.log(`  FAIL  ${name}: ${e.message}`);
  }
}

function assert(cond, message) {
  if (!cond) throw new Error(message);
}

const freePort = () =>
  new Promise((resolve) => {
    const s = net.createServer().listen(0, "127.0.0.1", () => {
      const { port } = s.address();
      s.close(() => resolve(port));
    });
  });

async function startServer() {
  const bin = process.env.TANGENT_BIN ?? join(here, "../../target/debug/tangent-server");
  if (!existsSync(bin)) throw new Error(`no server binary at ${bin}; run \`cargo build\` in server/ first`);
  const db = join(mkdtempSync(join(tmpdir(), "tangent-sdk-check-")), "tangent.db");
  const port = await freePort();
  if (port === 7878) throw new Error("refusing to use port 7878");
  const url = `http://127.0.0.1:${port}`;
  server = spawn(bin, ["serve", "--db", db, "--addr", `127.0.0.1:${port}`, "--demo"], {
    // The webhook checks receive on loopback, which a throwaway server may allow.
    env: { ...process.env, TANGENT_TOKEN: "", TANGENT_PUBLIC_URL: url, RUST_LOG: "warn", TANGENT_ALLOW_PRIVATE_OUTBOUND: "1" },
    stdio: ["ignore", "ignore", "inherit"],
  });
  for (let i = 0; i < 100; i++) {
    try {
      if ((await fetch(`${url}/api/health`)).ok) break;
    } catch {}
    await new Promise((r) => setTimeout(r, 100));
  }
  const apiKey = execFileSync(bin, ["api-key", "--db", db, "--label", "sdk-check"], { encoding: "utf8" }).trim();
  return { url, apiKey };
}

async function main() {
  const { url, apiKey } = process.env.TANGENT_URL
    ? { url: process.env.TANGENT_URL, apiKey: process.env.TANGENT_API_KEY }
    : await startServer();
  console.log(`Tangent at ${url}, @linear/sdk via apiUrl ${url}/graphql\n`);
  const linear = new LinearClient({ apiKey, apiUrl: `${url}/graphql` });

  let viewer, team, states, label, issue, created = [];

  await step("viewer", async () => {
    viewer = await linear.viewer;
    assert(viewer.id && viewer.isMe === true, "viewer.isMe should be true");
    return viewer.name;
  });
  await step("organization", async () => {
    const org = await linear.organization;
    assert(org.id && org.name, "organization needs id and name");
    return `${org.name}, ${org.userCount} users`;
  });
  await step("teams()", async () => {
    const teams = await linear.teams();
    assert(teams.nodes.length > 0, "no teams");
    team = teams.nodes.find((t) => t.key === "TNG") ?? teams.nodes[0];
    return teams.nodes.map((t) => t.key).join(", ");
  });
  await step("team(id) and team.states()", async () => {
    const t = await linear.team(team.id);
    states = (await t.states()).nodes;
    assert(states.some((s) => s.type === "started"), "no started state");
    return `${states.length} states`;
  });
  await step("team.labels() / issueLabels()", async () => {
    const labels = await linear.issueLabels();
    const teamLabels = await team.labels();
    return `${labels.nodes.length} workspace+team labels, ${teamLabels.nodes.length} on ${team.key}`;
  });
  await step("users() / team.members()", async () => {
    const users = await linear.users();
    const members = await team.members();
    assert(users.nodes.length >= 1 && members.nodes.length >= 1, "no users");
    return `${users.nodes.length} users`;
  });
  await step("createIssueLabel", async () => {
    const res = await linear.createIssueLabel({ name: `sdk-check ${Date.now()}`, color: "#5e6ad2", teamId: team.id });
    assert(res.success, "not successful");
    label = await res.issueLabel;
    return label.name;
  });
  await step("createIssue", async () => {
    const res = await linear.createIssue({
      teamId: team.id,
      title: "Created by @linear/sdk",
      description: "From the conformance check",
      priority: 2,
      labelIds: [label.id],
    });
    assert(res.success && res.lastSyncId > 0, "payload should report success and lastSyncId");
    issue = await res.issue;
    assert(issue.identifier.startsWith(`${team.key}-`), `identifier ${issue.identifier}`);
    assert(issue.priorityLabel === "High", `priorityLabel ${issue.priorityLabel}`);
    return issue.identifier;
  });
  await step("issue(identifier) and lazy relations", async () => {
    const byKey = await linear.issue(issue.identifier);
    assert(byKey.id === issue.id, "identifier lookup returned another issue");
    const [t, s, labels] = await Promise.all([byKey.team, byKey.state, byKey.labels()]);
    assert(t.id === team.id, "issue.team");
    assert(s && s.name, "issue.state");
    assert(labels.nodes.some((l) => l.id === label.id), "issue.labels()");
    return `${byKey.identifier} in ${s.name}`;
  });
  await step("updateIssue (state, assignee, title)", async () => {
    const started = states.find((s) => s.type === "started");
    const res = await linear.updateIssue(issue.id, { stateId: started.id, assigneeId: viewer.id, title: "Updated by @linear/sdk" });
    assert(res.success, "not successful");
    const updated = await res.issue;
    const [s, a] = await Promise.all([updated.state, updated.assignee]);
    assert(s.id === started.id && a.id === viewer.id && updated.startedAt, "state/assignee/startedAt not applied");
    return `${updated.title} → ${s.name}`;
  });
  await step("updateIssue unassign with null", async () => {
    const res = await linear.updateIssue(issue.id, { assigneeId: null });
    const updated = await res.issue;
    assert(!updated.assigneeId && !(await updated.assignee), "assignee should be cleared");
  });
  await step("createComment and issue.comments()", async () => {
    const res = await linear.createComment({ issueId: issue.id, body: "Comment from @linear/sdk" });
    assert(res.success, "not successful");
    const comment = await res.comment;
    const comments = await (await linear.issue(issue.id)).comments();
    assert(comments.nodes.some((c) => c.id === comment.id), "comment not listed");
    const user = await comment.user;
    assert(user.id === viewer.id, "comment.user");
    return `${comments.nodes.length} comment(s)`;
  });
  await step("issues() pagination (first: 2, fetchNext)", async () => {
    for (let i = 0; i < 5; i++) {
      const res = await linear.createIssue({ teamId: team.id, title: `Page item ${i}` });
      created.push((await res.issue).id);
    }
    let page = await linear.issues({ first: 2, filter: { team: { id: { eq: team.id } } } });
    const seen = new Set(page.nodes.map((n) => n.id));
    let pages = 1;
    while (page.pageInfo.hasNextPage) {
      page = await page.fetchNext();
      pages++;
      assert(pages < 500, "pagination does not terminate");
    }
    for (const n of page.nodes) seen.add(n.id);
    const all = await linear.issues({ first: 250, filter: { team: { id: { eq: team.id } } } });
    assert(page.nodes.length === all.nodes.length, `fetchNext collected ${page.nodes.length}, expected ${all.nodes.length}`);
    assert(created.every((id) => page.nodes.some((n) => n.id === id)), "created issues missing from pages");
    return `${all.nodes.length} issues over ${pages} pages`;
  });
  await step("issues() filters (priority, state type, labels, updatedAt, number)", async () => {
    const byPriority = await linear.issues({ filter: { priority: { eq: 2 }, team: { key: { eq: team.key } } } });
    assert(byPriority.nodes.some((n) => n.id === issue.id), "priority filter");
    const started = await linear.issues({ filter: { state: { type: { eq: "started" } }, id: { eq: issue.id } } });
    assert(started.nodes.length === 1, "state.type filter");
    const byLabel = await linear.issues({ filter: { labels: { some: { id: { eq: label.id } } } } });
    assert(byLabel.nodes.length === 1, "labels.some filter");
    const recent = await linear.issues({ filter: { updatedAt: { gt: "-P1D" } }, first: 250 });
    assert(recent.nodes.some((n) => n.id === issue.id), "updatedAt duration filter");
    const byNumber = await linear.issues({ filter: { number: { eq: issue.number }, team: { key: { eq: team.key } } } });
    assert(byNumber.nodes.length === 1 && byNumber.nodes[0].id === issue.id, "number filter");
    const unassigned = await linear.issues({ filter: { assignee: { null: true }, id: { in: created } } });
    assert(unassigned.nodes.length === created.length, "assignee null filter");
    return "6 filter forms";
  });
  await step("searchIssues(term)", async () => {
    const res = await linear.searchIssues("Updated by @linear");
    assert(res.nodes.some((n) => n.id === issue.id), "search did not find the issue");
    return `${res.totalCount} hit(s)`;
  });
  await step("unsupported filter is an error, not ignored", async () => {
    try {
      await linear.issues({ filter: { customerCount: { gt: 0 } } });
    } catch (e) {
      assert(/customerCount/.test(e.message), e.message);
      return e.type;
    }
    throw new Error("expected an error");
  });

  // Webhooks, verified with the SDK's own signature checker.
  let receiver, deliveries = [];
  await step("createWebhook + signed delivery verified by LinearWebhookClient", async () => {
    const port = await freePort();
    let verifier;
    const handler = (req, res) => verifier(req, res);
    receiver = http.createServer(handler).listen(port, "127.0.0.1");
    const res = await linear.createWebhook({ url: `http://127.0.0.1:${port}/hook`, resourceTypes: ["Issue", "Comment"], allPublicTeams: true, label: "sdk-check" });
    assert(res.success, "not successful");
    const hook = await res.webhook;
    const sdkHandler = new LinearWebhookClient(hook.secret).createHandler();
    sdkHandler.on("*", (payload) => deliveries.push(payload));
    verifier = sdkHandler;
    await linear.updateIssue(issue.id, { priority: 1 });
    for (let i = 0; i < 50 && !deliveries.some((d) => d.type === "Issue" && d.action === "update"); i++) {
      await new Promise((r) => setTimeout(r, 100));
    }
    const d = deliveries.find((d) => d.type === "Issue" && d.action === "update");
    assert(d, "no verified Issue update delivery within 5s");
    assert(d.data.id === issue.id && d.updatedFrom && d.updatedFrom.priority === 2, "payload shape / updatedFrom");
    assert(d.webhookId === hook.id && d.organizationId, "webhookId / organizationId");
    const hooks = await linear.webhooks();
    assert(hooks.nodes.some((h) => h.id === hook.id), "webhooks() list");
    const del = await linear.deleteWebhook(hook.id);
    assert(del.success, "deleteWebhook");
    return `${deliveries.length} verified deliveries`;
  });
  receiver?.close();

  await step("archiveIssue hides the issue unless includeArchived", async () => {
    const res = await linear.archiveIssue(issue.id);
    assert(res.success, "not successful");
    const hidden = await linear.issues({ filter: { id: { eq: issue.id } } });
    const shown = await linear.issues({ filter: { id: { eq: issue.id } }, includeArchived: true });
    assert(hidden.nodes.length === 0 && shown.nodes.length === 1 && shown.nodes[0].archivedAt, "archive visibility");
    const un = await linear.unarchiveIssue(issue.id);
    assert(un.success, "unarchive");
  });
  await step("bad API key is an authentication error", async () => {
    try {
      await new LinearClient({ apiKey: "tangent_api_nope", apiUrl: `${url}/graphql` }).viewer;
    } catch (e) {
      assert(e.type === "AuthenticationError", `got ${e.type}`);
      return e.type;
    }
    throw new Error("expected an error");
  });

  await tangentSdk(url, apiKey);

  const failed = results.filter((r) => !r.ok);
  console.log(`\n${results.length - failed.length}/${results.length} checks passed`);
  return failed.length === 0;
}

// ---- Tangent's own SDK ------------------------------------------------------------------

async function tangentSdk(url, apiKey) {
  console.log("\nTangent SDK (sdk/typescript), generated from this server's introspection\n");
  const root = join(here, "../../../sdk/typescript");
  let sdk, team, issue;
  await step("generate the SDK from introspection", async () => {
    const { introspect, generate } = await import(join(root, "scripts/generate.mjs"));
    const { writeFileSync } = await import("node:fs");
    const { source, models, methods } = generate(await introspect(`${url}/graphql`, apiKey));
    assert(!/linear\.app|@linear\/sdk/i.test(source), "generated code must not reference Linear's SDK or servers");
    writeFileSync(join(root, "src/generated.ts"), source);
    return `${models} models, ${methods} client methods`;
  });
  const T = await import(join(root, "src/index.ts"));
  sdk = new T.TangentSdk({ apiKey, apiUrl: `${url}/graphql` });

  await step("sdk: viewer and organization", async () => {
    const [me, org] = await Promise.all([sdk.viewer(), sdk.organization()]);
    assert(me instanceof T.User && me.isMe === true, "viewer is a User model");
    return `${me.name} in ${org.name}`;
  });
  await step("sdk: teams() model list and lazy team.states()", async () => {
    const teams = await sdk.teams();
    team = teams.nodes.find((t) => t.key === "TNG") ?? teams.nodes[0];
    assert(team instanceof T.Team, "Team model");
    const states = await team.states();
    assert(states.nodes.every((s) => s instanceof T.WorkflowState), "WorkflowState models");
    return `${teams.nodes.length} teams, ${states.nodes.length} states`;
  });
  await step("sdk: issueCreate returns a model with lazy relations", async () => {
    const res = await sdk.issueCreate({ input: { teamId: team.id, title: "Created by the Tangent SDK", priority: 3 } });
    assert(res.success && res.lastSyncId > 0, "payload success and lastSyncId");
    issue = res.entity;
    assert(issue instanceof T.Issue && issue.identifier.startsWith(`${team.key}-`), "Issue model");
    const [t, s] = await Promise.all([issue.team, issue.state]);
    assert(t.id === team.id && s instanceof T.WorkflowState, "issue.team / issue.state");
    return issue.identifier;
  });
  await step("sdk: model update() and archive() helpers", async () => {
    const up = await issue.update({ title: "Updated by the Tangent SDK" });
    assert(up.success && up.entity.title === "Updated by the Tangent SDK", "update");
    const ar = await issue.archive();
    assert(ar.success, "archive");
    const hidden = await sdk.issues({ filter: { id: { eq: issue.id } } });
    const shown = await sdk.issues({ filter: { id: { eq: issue.id } }, includeArchived: true });
    assert(hidden.nodes.length === 0 && shown.nodes.length === 1 && shown.nodes[0].archivedAt, "includeArchived");
    assert((await issue.unarchive()).success, "unarchive");
  });
  await step("sdk: paging with fetchNext() and async iteration", async () => {
    const all = await sdk.issues({ first: 250, filter: { team: { id: { eq: team.id } } } });
    let page = await sdk.issues({ first: 2, filter: { team: { id: { eq: team.id } } } });
    let pages = 1;
    const seen = [...page.nodes];
    while ((page = await page.fetchNext())) {
      seen.push(...page.nodes);
      pages++;
    }
    let iterated = 0;
    for await (const n of await sdk.issues({ first: 3, filter: { team: { id: { eq: team.id } } } })) iterated += n instanceof T.Issue ? 1 : 0;
    assert(seen.length === all.nodes.length && iterated === all.nodes.length, `paged ${seen.length}, iterated ${iterated}, expected ${all.nodes.length}`);
    assert(new Set(seen.map((n) => n.id)).size === seen.length, "no node twice");
    return `${seen.length} issues over ${pages} pages`;
  });
  await step("sdk: fetchAll() walks every page", async () => {
    const all = await sdk.issues({ first: 250, filter: { team: { id: { eq: team.id } } } });
    const fetched = await (await sdk.issues({ first: 2, filter: { team: { id: { eq: team.id } } } })).fetchAll();
    assert(fetched.length === all.nodes.length && fetched.length > 2, `fetchAll gave ${fetched.length}, expected ${all.nodes.length}`);
    assert(fetched.every((n) => n instanceof T.Issue), "Issue models");
    assert(fetched.map((n) => n.id).join() === all.nodes.map((n) => n.id).join(), "same order as one big page");
    return `${fetched.length} issues`;
  });
  await step("sdk: model delete() helper", async () => {
    const created = await sdk.commentCreate({ input: { issueId: issue.id, body: "Delete me" } });
    const comment = created.entity;
    assert(comment instanceof T.Comment, "Comment model");
    const before = await sdk.comments({ filter: { id: { eq: comment.id } } });
    assert(before.nodes.length === 1, "the comment exists");
    const del = await comment.delete();
    assert(del.success && del.lastSyncId > created.lastSyncId, "delete payload");
    const after = await sdk.comments({ filter: { id: { eq: comment.id } } });
    assert(after.nodes.length === 0, "the comment is gone");
    try {
      await sdk.comment({ id: comment.id });
      throw new Error("expected not found");
    } catch (e) {
      assert(e instanceof T.TangentError && /not found/i.test(e.message), `got ${e.message}`);
    }
    return comment.id;
  });
  await step("sdk: rawRequest returns data and rate-limit headers", async () => {
    const res = await sdk.rawRequest("query($id: String!) { issue(id: $id) { identifier } }", { id: issue.id });
    assert(res.data.issue.identifier === issue.identifier, "raw data");
    assert(Number(res.headers.get("x-ratelimit-requests-remaining")) >= 0 && Number(res.headers.get("x-complexity")) >= 1, "rate-limit headers");
    return `complexity ${res.headers.get("x-complexity")}, ${res.headers.get("x-ratelimit-requests-remaining")} requests left`;
  });
  await step("sdk: TangentWebhookClient handler verifies deliveries (Node http and Fetch)", async () => {
    const res = await sdk.webhookCreate({ input: { url: "http://127.0.0.1:1/unused", resourceTypes: ["Issue"], allPublicTeams: true, label: "sdk listener" } });
    const hook = res.entity;
    const port = await freePort();
    const got = [];
    const errors = [];
    const handler = new T.TangentWebhookClient(hook.secret).createHandler();
    handler.on("Issue", (e) => got.push(`${e.type}:${e.action}:${e.data.identifier}`)).on("*", (e) => got.push(`*:${e.type}`)).onError((e) => errors.push(e.message));
    const listener = http.createServer(handler).listen(port, "127.0.0.1");
    try {
      // A real delivery from the server, to the Node listener.
      const upd = await sdk.webhookUpdate({ id: hook.id, input: { url: `http://127.0.0.1:${port}/hook` } });
      assert(upd.success, "webhookUpdate");
      await issue.update({ priority: 1 });
      for (let i = 0; i < 50 && !got.some((g) => g.startsWith("Issue:update")); i++) await new Promise((r) => setTimeout(r, 100));
      assert(got.includes(`Issue:update:${issue.identifier}`) && got.includes("*:Issue"), `got ${JSON.stringify(got)}`);
      // A forged body is answered 401 and reaches no listener.
      const before = got.length;
      const forged = await fetch(`http://127.0.0.1:${port}/hook`, { method: "POST", headers: { "linear-signature": "00".repeat(32) }, body: JSON.stringify({ type: "Issue", action: "remove", webhookTimestamp: Date.now(), data: {} }) });
      assert(forged.status === 401 && got.length === before && errors.length === 1, `forged: ${forged.status}`);
      // The same handler as a Fetch handler (Bun.serve / Hono / Next.js), with a stale timestamp refused.
      const client = new T.TangentWebhookClient(hook.secret);
      const fresh = JSON.stringify({ type: "Comment", action: "create", webhookTimestamp: Date.now(), organizationId: "o", createdAt: "", data: { id: "c", body: "hi" } });
      const ok = await handler(new Request("http://x/hook", { method: "POST", headers: { "linear-signature": await client.sign(fresh) }, body: fresh }));
      const stale = JSON.stringify({ type: "Comment", action: "create", webhookTimestamp: Date.now() - 120_000, data: {} });
      const old = await handler(new Request("http://x/hook", { method: "POST", headers: { "linear-signature": await client.sign(stale) }, body: stale }));
      assert(ok.status === 200 && got.includes("*:Comment") && old.status === 401, `fetch: ${ok.status}/${old.status}`);
      // Rotation: the old secret stops verifying.
      const rot = await sdk.request("mutation($id: String!) { webhookRotateSecret(id: $id) { success secret } }", { id: hook.id });
      const rotated = rot.webhookRotateSecret.secret;
      assert(rotated && rotated !== hook.secret, "rotated secret");
      const signedNew = await new T.TangentWebhookClient(rotated).sign(fresh);
      assert(!(await client.verify(fresh, signedNew)) && (await new T.TangentWebhookClient(rotated).verify(fresh, signedNew)), "verify with rotated secret");
      return `${got.length} listener calls, forged and stale deliveries refused`;
    } finally {
      listener.close();
      await sdk.webhookDelete({ id: hook.id }).catch(() => {});
    }
  });
  await step("sdk: errors are parsed into classes", async () => {
    const expect = async (Cls, fn) => {
      try {
        await fn();
      } catch (e) {
        assert(e instanceof Cls && e instanceof T.TangentError, `expected ${Cls.name}, got ${e.constructor.name}: ${e.message}`);
        return e;
      }
      throw new Error(`expected ${Cls.name}`);
    };
    await expect(T.AuthenticationError, () => new T.TangentSdk({ apiKey: "tangent_api_nope", apiUrl: `${url}/graphql` }).viewer());
    await expect(T.InvalidInputError, () => sdk.issueCreate({ input: { teamId: "00000000-0000-0000-0000-000000000000", title: "x" } }));
    await expect(T.FeatureNotAccessibleError, () => sdk.issues({ filter: { customerCount: { gt: 0 } } }));
    await expect(T.GraphQLValidationError, () => sdk.request("{ viewer { noSuchField } }"));
    const rl = await expect(T.RatelimitedError, () => sdk.request("{ issues(first: 250) { nodes { id children(first: 250) { nodes { id title } } } } }"));
    assert(rl.complexity > 25000 && rl.requestsLimit > 0, "rate-limit numbers from headers");
    return "Authentication, InvalidInput, FeatureNotAccessible, GraphQLValidation, Ratelimited";
  });
}

main()
  .then((ok) => {
    server?.kill();
    process.exit(ok ? 0 : 1);
  })
  .catch((e) => {
    console.error(e);
    server?.kill();
    process.exit(1);
  });
