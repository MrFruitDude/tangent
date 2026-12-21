// The plugin against a mocked Tangent API: every request it sends is recorded and checked,
// and the mock answers as Tangent's /graphql does. Run: `node --test test/` (Node 23.6+).

import assert from "node:assert/strict";
import test from "node:test";
import { Tangent, issuesFor, linkable, linkedNode, linkTitle, nodeUrl, view, DEFAULT_FILTERS, type Fetch, type Issue } from "../src/core.ts";

const KEY = "AbCdEfGhIj1234567890";

function issue(n: number, over: Partial<Issue> = {}): Issue {
  return {
    id: `i${n}`, identifier: `TNG-${n}`, title: `Issue ${n}`, description: null, url: `https://t.example/issue/TNG-${n}`,
    priority: 0, priorityLabel: "No priority", createdAt: `2026-12-0${n}T00:00:00.000Z`,
    team: { id: "team", key: "TNG", name: "Tangent" },
    state: { id: "s-todo", name: "Todo", type: "unstarted", color: "#999", position: 1 },
    assignee: null, creator: { id: "ada", name: "Ada" }, project: null, attachments: { nodes: [] }, ...over,
  };
}

interface Call { url: string; auth: string; query: string; variables: any }

/** A mock /graphql that answers by operation name. */
function mock(answer: (op: string, variables: any) => any, status = 200) {
  const calls: Call[] = [];
  const fetcher: Fetch = async (url, init) => {
    const body = JSON.parse(init.body);
    calls.push({ url, auth: init.headers.authorization, query: body.query, variables: body.variables });
    const op = body.query.match(/(?:query|mutation) (\w+)/)?.[1] ?? "";
    return { ok: status < 300, status, json: async () => ({ data: answer(op, body.variables) }) };
  };
  return { calls, fetcher };
}

test("links: node URLs, titles and parsing back", () => {
  const frame = { id: "12:34", name: "Checkout / Pay", type: "FRAME" };
  const url = nodeUrl(KEY, "Mobile app", frame);
  assert.equal(url, `https://www.figma.com/design/${KEY}/Mobile-app?node-id=12-34`);
  assert.equal(linkTitle("Mobile app", frame), "Frame “Checkout / Pay” in Mobile app");
  assert.equal(linkTitle("Mobile app", { id: "0:1", name: "Flows", type: "PAGE" }), "Page “Flows” in Mobile app");
  assert.equal(linkedNode(url, KEY), "12:34");
  assert.equal(linkedNode(url, "OtherFile12345"), null, "another file's link is not this file's");
  assert.equal(linkedNode("https://evil.example/design/" + KEY + "/x?node-id=1-2", KEY), null);
  assert.throws(() => nodeUrl("short", "x", frame), /shareable key/);
});

test("selection: layers count as their frame or section; frames inside frames as the top frame", () => {
  const page = { id: "0:1", name: "Page", type: "PAGE" };
  const section = { id: "1:1", name: "Onboarding", type: "SECTION", parent: page };
  const outer = { id: "2:1", name: "Welcome", type: "FRAME", parent: section };
  const inner = { id: "2:2", name: "Card", type: "FRAME", parent: outer };
  const text = { id: "3:1", name: "Label", type: "TEXT", parent: inner };
  assert.deepEqual(linkable([text, inner, section] as any).map((n) => n.id), ["2:1", "1:1"]);
});

test("filters and sorts: hide completed/canceled, mine, created by me; status, priority, name, created", () => {
  const list = [
    issue(1, { title: "Zebra", priority: 3, state: { id: "d", name: "Done", type: "completed", color: "#0a0", position: 5 } }),
    issue(2, { title: "Apple", priority: 1, assignee: { id: "me", name: "Me" }, state: { id: "p", name: "In Progress", type: "started", color: "#fa0", position: 3 } }),
    issue(3, { title: "Mango", priority: 0, creator: { id: "me", name: "Me" }, state: { id: "c", name: "Canceled", type: "canceled", color: "#888", position: 6 } }),
    issue(4, { title: "Kiwi", priority: 2 }),
  ];
  const ids = (xs: Issue[]) => xs.map((i) => i.identifier);
  assert.deepEqual(ids(view([...list], DEFAULT_FILTERS, "status", "me")), ["TNG-2", "TNG-4", "TNG-1", "TNG-3"]);
  assert.deepEqual(ids(view([...list], DEFAULT_FILTERS, "priority", "me")), ["TNG-2", "TNG-4", "TNG-1", "TNG-3"]);
  assert.deepEqual(ids(view([...list], DEFAULT_FILTERS, "name", "me")), ["TNG-2", "TNG-4", "TNG-3", "TNG-1"]);
  assert.deepEqual(ids(view([...list], DEFAULT_FILTERS, "created", "me")), ["TNG-4", "TNG-3", "TNG-2", "TNG-1"]);
  assert.deepEqual(ids(view([...list], { ...DEFAULT_FILTERS, hideCompleted: true, hideCanceled: true }, "status", "me")), ["TNG-2", "TNG-4"]);
  assert.deepEqual(ids(view([...list], { ...DEFAULT_FILTERS, mine: true }, "status", "me")), ["TNG-2"]);
  assert.deepEqual(ids(view([...list], { ...DEFAULT_FILTERS, createdByMe: true }, "status", "me")), ["TNG-3"]);
});

test("creating an issue files it in the team and links every selected node", async () => {
  const created = issue(7);
  const linked = issue(7, { attachments: { nodes: [{ id: "a1", url: nodeUrl(KEY, "App", { id: "1:2", name: "Pay", type: "FRAME" }), title: "x" }] } });
  const { calls, fetcher } = mock((op) => ({
    TangentPluginCreate: { issueCreate: { success: true, issue: created } },
    TangentPluginLink: { attachmentLinkURL: { success: true, attachment: { id: "a", url: "u", title: "t" } } },
    TangentPluginLinked: { issues: { nodes: [linked] } },
  })[op]);
  const api = new Tangent("https://tangent.example.com/", "tng_api_key", fetcher);
  const nodes = [{ id: "1:2", name: "Pay", type: "FRAME" }, { id: "5:0", name: "Flows", type: "SECTION" }];
  const out = await api.create({ teamId: "team", title: "Fix the pay button", description: "", assigneeId: undefined }, KEY, "App", nodes);
  assert.equal(out.attachments.nodes.length, 1);
  assert.deepEqual(calls.map((c) => c.query.match(/(?:query|mutation) (\w+)/)![1]), ["TangentPluginCreate", "TangentPluginLink", "TangentPluginLink", "TangentPluginLinked"]);
  assert.ok(calls.every((c) => c.url === "https://tangent.example.com/graphql" && c.auth === "tng_api_key"), "a personal key, sent bare");
  assert.deepEqual(calls[0].variables, { input: { teamId: "team", title: "Fix the pay button" } }, "empty fields are left out");
  assert.deepEqual(calls[1].variables, { issueId: "i7", url: `https://www.figma.com/design/${KEY}/App?node-id=1-2`, title: "Frame “Pay” in App" });
  assert.equal(calls[2].variables.url, `https://www.figma.com/design/${KEY}/App?node-id=5-0`);
  assert.deepEqual(calls[3].variables, { fileKey: KEY });
});

test("listing, linking, editing and unlinking go through the compat API", async () => {
  const a = { id: "a1", url: `https://www.figma.com/design/${KEY}/App?node-id=1-2`, title: "Frame" };
  const b = { id: "a2", url: `https://www.figma.com/design/${KEY}/App?node-id=9-9`, title: "Frame" };
  const listed = [issue(1, { attachments: { nodes: [a] } }), issue(2, { attachments: { nodes: [b, a] } }), issue(3, { attachments: { nodes: [b] } })];
  const { calls, fetcher } = mock((op, v) => ({
    TangentPluginLinked: { issues: { nodes: listed } },
    TangentPluginSearch: { searchIssues: { nodes: [issue(9)] } },
    TangentPluginLink: { attachmentLinkURL: { success: true, attachment: a } },
    TangentPluginUpdate: op === "TangentPluginUpdate" && { issueUpdate: { success: true, issue: issue(1, { state: { id: v.input.stateId, name: "In Progress", type: "started", color: "#fa0", position: 2 } }) } },
    TangentPluginUnlink: { attachmentDelete: { success: true } },
    TangentPluginTeam: { team: { id: "team", key: "TNG", name: "Tangent", states: { nodes: [] }, members: { nodes: [] }, projects: { nodes: [] } } },
  })[op]);
  const api = new Tangent("https://t.example", "k", fetcher);
  const issues = await api.linked(KEY);
  assert.deepEqual(issuesFor(issues, KEY, ["1:2"]).map((i) => i.identifier), ["TNG-1", "TNG-2"], "several issues on one frame");
  assert.deepEqual(issuesFor(issues, KEY, ["9:9"]).map((i) => i.identifier), ["TNG-2", "TNG-3"]);
  assert.equal((await api.search("pay")).length, 1);
  assert.deepEqual(calls.at(-1)!.variables, { term: "pay" });
  await api.link("i9", KEY, "App", { id: "1:2", name: "Pay", type: "FRAME" });
  const updated = await api.update("i1", { stateId: "s-prog", assigneeId: "sam", projectId: null, teamId: "team" });
  assert.equal(updated.state.type, "started");
  assert.deepEqual(calls.at(-1)!.variables, { id: "i1", input: { stateId: "s-prog", assigneeId: "sam", projectId: null, teamId: "team" } });
  assert.equal(await api.unlink("a1"), true);
  await api.team("team");
  assert.ok(calls.at(-1)!.query.includes("states { nodes"));
});

test("errors read plainly", async () => {
  await assert.rejects(new Tangent("https://t.example", "bad", mock(() => null, 401).fetcher).viewer(), /refused the API key/);
  await assert.rejects(new Tangent("https://t.example", "k", mock(() => null, 502).fetcher).viewer(), /HTTP 502/);
  const errs: Fetch = async () => ({ ok: true, status: 200, json: async () => ({ errors: [{ message: "Entity not found" }] }) });
  await assert.rejects(new Tangent("https://t.example", "k", errs).search("x"), /Entity not found/);
});
