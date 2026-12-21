// The plugin window: settings, the linked-issue list with its filters and sort, the create
// form, finding and linking an existing issue, and editing an issue's team, status, assignee
// and project. Talks to Tangent through core.ts and to Figma through postMessage.

import { DEFAULT_FILTERS, Tangent, issuesFor, linkedNode, view, type DesignNode, type Filters, type Issue, type Sort, type TeamOptions, type Viewer } from "./core.ts";

interface Settings { server: string; key: string; filters: Filters; sort: Sort }

let settings: Settings = { server: "", key: "", filters: { ...DEFAULT_FILTERS }, sort: "status" };
let api: Tangent | null = null;
let me: Viewer | null = null;
let fileKey: string | null = null;
let fileName = "Untitled";
let selection: DesignNode[] = [];
let issues: Issue[] = [];
let screen: "settings" | "list" | "create" | "link" | "file" = "list";
let editing: string | null = null;
let teamCache = new Map<string, TeamOptions>();
let message = "";

const root = document.getElementById("app")!;
const post = (m: unknown) => parent.postMessage({ pluginMessage: m }, "*");

function h(tag: string, attrs: Record<string, any> = {}, ...kids: (Node | string | null | false)[]): HTMLElement {
  const el = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs)) {
    if (k.startsWith("on")) el.addEventListener(k.slice(2), v);
    else if (v === true) el.setAttribute(k, "");
    else if (v !== false && v != null) el.setAttribute(k, String(v));
  }
  for (const k of kids) if (k) el.append(k);
  return el;
}

async function run(task: () => Promise<void>) {
  message = "";
  try { await task(); } catch (e) { message = (e as Error).message; }
  render();
}

async function refresh() {
  if (!api || !fileKey) return;
  issues = await api.linked(fileKey);
}

async function connect() {
  api = settings.server && settings.key ? new Tangent(settings.server, settings.key, (u, i) => fetch(u, i)) : null;
  if (!api) { screen = "settings"; return; }
  me = await api.viewer();
  screen = fileKey ? "list" : "file";
  await refresh();
}

async function team(id: string) {
  if (!teamCache.has(id)) teamCache.set(id, await api!.team(id));
  return teamCache.get(id)!;
}

// ---- screens ----------------------------------------------------------------------------------

function settingsScreen() {
  const server = h("input", { value: settings.server, placeholder: "https://tangent.example.com" }) as HTMLInputElement;
  const key = h("input", { value: settings.key, placeholder: "tng_api_…", type: "password" }) as HTMLInputElement;
  return h("form", { class: "card", onsubmit: (e: Event) => { e.preventDefault(); settings = { ...settings, server: server.value.trim(), key: key.value.trim() }; post({ type: "save-settings", settings }); run(connect); } },
    h("h2", {}, "Connect to Tangent"),
    h("label", {}, "Server address", server),
    h("label", {}, "Personal API key", key),
    h("p", { class: "hint" }, "Make a key in Tangent under Settings › API. It stays on this computer."),
    h("button", { class: "primary" }, "Connect"));
}

function fileScreen() {
  const link = h("input", { placeholder: "https://www.figma.com/design/…" }) as HTMLInputElement;
  return h("form", { class: "card", onsubmit: (e: Event) => {
    e.preventDefault();
    const m = link.value.match(/figma\.com\/(?:file|design|proto|board)\/([A-Za-z0-9]{10,128})/);
    if (!m) { message = "That isn't a link to a Figma file."; render(); return; }
    post({ type: "set-file-key", fileKey: m[1] });
  } },
    h("h2", {}, "Which file is this?"),
    h("p", { class: "hint" }, "Figma doesn't tell Community plugins the file's address. Paste this file's link (Share › Copy link) once."),
    link, h("button", { class: "primary" }, "Save"));
}

function issueRow(i: Issue) {
  const nodes = i.attachments.nodes.map((a) => ({ a, node: linkedNode(a.url, fileKey ?? "") })).filter((x) => x.node);
  const open = editing === i.id;
  return h("li", { class: "issue" + (open ? " open" : ""), "data-id": i.identifier },
    h("button", { class: "row", onclick: () => { if (nodes[0]) post({ type: "go-to", nodeId: nodes[0].node }); editing = open ? null : i.id; render(); } },
      h("span", { class: "dot", style: `background:${i.state.color}` }),
      h("span", { class: "ident" }, i.identifier),
      h("span", { class: "title" }, i.title),
      h("span", { class: "who" }, i.assignee?.name ?? "")),
    open && h("div", { class: "detail" },
      i.description ? h("p", { class: "desc" }, i.description.slice(0, 240)) : null,
      ...nodes.map(({ a, node }) => h("button", { class: "link", onclick: () => post({ type: "go-to", nodeId: node }) }, a.title ?? a.url)),
      editor(i),
      h("a", { href: i.url, target: "_blank" }, "Open in Tangent")));
}

/** Team, status, assignee and project, from the issue's team. */
function editor(i: Issue) {
  const box = h("div", { class: "edit" }, "Loading…");
  run0(async () => {
    const t = await team(i.team.id);
    const select = (label: string, value: string | null, options: { id: string; name: string }[], none: string | null, change: (v: string | null) => Promise<void>) =>
      h("label", {}, label, h("select", { onchange: (e: Event) => run(() => change((e.target as HTMLSelectElement).value || null)) },
        ...(none ? [h("option", { value: "" }, none)] : []),
        ...options.map((o) => h("option", { value: o.id, selected: o.id === value }, o.name))));
    const update = async (input: Record<string, string | null>) => { await api!.update(i.id, input); await refresh(); };
    box.replaceChildren(
      select("Team", i.team.id, me!.teams.nodes, null, (v) => update({ teamId: v })),
      select("Status", i.state.id, [...t.states.nodes].sort((a, b) => a.position - b.position), null, (v) => update({ stateId: v })),
      select("Assignee", i.assignee?.id ?? null, t.members.nodes, "No assignee", (v) => update({ assigneeId: v })),
      select("Project", i.project?.id ?? null, t.projects.nodes, "No project", (v) => update({ projectId: v })));
  });
  return box;
}

function run0(task: () => Promise<void>) { task().catch((e) => { message = (e as Error).message; render(); }); }

function listScreen() {
  const f = settings.filters;
  const toggle = (k: keyof Filters, label: string) => h("label", { class: "chip" },
    h("input", { type: "checkbox", checked: f[k], onchange: () => { settings.filters = { ...f, [k]: !f[k] }; post({ type: "save-settings", settings }); render(); } }), label);
  const sort = h("select", { onchange: (e: Event) => { settings.sort = (e.target as HTMLSelectElement).value as Sort; post({ type: "save-settings", settings }); render(); } },
    ...(["status", "priority", "name", "created"] as Sort[]).map((s) => h("option", { value: s, selected: s === settings.sort }, { status: "Status", priority: "Priority", name: "Name", created: "Created" }[s])));
  const here = issuesFor(issues, fileKey ?? "", selection.map((s) => s.id));
  const shown = view(issues, f, settings.sort, me?.id ?? "");
  return h("div", {},
    h("div", { class: "bar" },
      h("strong", {}, "Linked issues"),
      h("button", { title: "Link an existing issue", onclick: () => { screen = "link"; render(); } }, "Link"),
      h("button", { class: "primary", title: "New issue from the selection", onclick: () => { screen = "create"; render(); } }, "+")),
    h("div", { class: "filters" }, toggle("hideCompleted", "Hide completed"), toggle("hideCanceled", "Hide canceled"), toggle("mine", "Assigned to me"), toggle("createdByMe", "Created by me"), h("label", {}, "Sort ", sort)),
    h("p", { class: "hint" }, `Selection: ${selection.map((s) => s.name).join(", ") || "—"} · ${here.length} linked`),
    shown.length ? h("ul", {}, ...shown.map(issueRow)) : h("p", { class: "empty" }, "No issues are linked to this file yet. Select a frame and press +."));
}

function createScreen() {
  const title = h("input", { placeholder: "Issue title", required: true }) as HTMLInputElement;
  const desc = h("textarea", { placeholder: "Add description…" }) as HTMLTextAreaElement;
  const teamSel = h("select", {}, ...me!.teams.nodes.map((t) => h("option", { value: t.id }, `${t.key} · ${t.name}`))) as HTMLSelectElement;
  return h("form", { class: "card", onsubmit: (e: Event) => { e.preventDefault(); run(async () => {
    await api!.create({ teamId: teamSel.value, title: title.value.trim(), description: desc.value.trim() || undefined }, fileKey!, fileName, selection);
    await refresh(); screen = "list"; post({ type: "notify", text: "Issue created" });
  }); } },
    h("h2", {}, "New issue"),
    h("p", { class: "hint" }, `Links ${selection.map((s) => s.name).join(", ")}`),
    h("label", {}, "Team", teamSel), title, desc,
    h("div", { class: "bar" }, h("button", { type: "button", onclick: () => { screen = "list"; render(); } }, "Cancel"), h("button", { class: "primary" }, "Create issue")));
}

let found: Issue[] = [];
function linkScreen() {
  const term = h("input", { placeholder: "Search by ID, title or description" }) as HTMLInputElement;
  return h("div", { class: "card" },
    h("h2", {}, "Link to an existing issue"),
    h("form", { onsubmit: (e: Event) => { e.preventDefault(); run(async () => { found = await api!.search(term.value.trim()); }); } }, term),
    h("ul", {}, ...found.map((i) => h("li", { class: "issue" }, h("button", { class: "row", onclick: () => run(async () => {
      for (const n of selection) await api!.link(i.id, fileKey!, fileName, n);
      await refresh(); screen = "list"; found = [];
    }) }, h("span", { class: "ident" }, i.identifier), h("span", { class: "title" }, i.title))))),
    h("button", { onclick: () => { screen = "list"; found = []; render(); } }, "Back"));
}

function render() {
  const body = screen === "settings" ? settingsScreen() : screen === "file" ? fileScreen() : screen === "create" ? createScreen() : screen === "link" ? linkScreen() : listScreen();
  root.replaceChildren(
    message ? h("p", { class: "error" }, message) : "",
    body,
    screen !== "settings" ? h("button", { class: "quiet", onclick: () => { screen = "settings"; render(); } }, "Settings") : "");
}

onmessage = (e: MessageEvent) => {
  const m = e.data.pluginMessage;
  if (!m) return;
  if (m.type === "init") {
    fileKey = m.fileKey; fileName = m.fileName; selection = m.selection;
    if (m.settings) settings = { ...settings, ...m.settings };
    run(connect);
  } else if (m.type === "selection") {
    selection = m.selection;
    render();
  }
};
render();
