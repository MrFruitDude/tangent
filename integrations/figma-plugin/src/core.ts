// The plugin's logic, free of Figma and the DOM so it runs under `node --test`: the API client,
// the Figma links a selection becomes, which links belong to which nodes, and the list's
// filters and sort orders (hide completed or
// canceled, only mine, only created by me; sort by status, priority, name or created date).

import { CREATE_ISSUE, LINK, LINKED_ISSUES, SEARCH, TEAM_OPTIONS, UNLINK, UPDATE_ISSUE, VIEWER } from "./queries.ts";

export interface Ref { id: string; name: string }
export interface Team { id: string; key: string; name: string }
export interface State { id: string; name: string; type: string; color: string; position: number }
export interface Attachment { id: string; url: string; title: string | null }
export interface Issue {
  id: string; identifier: string; title: string; description: string | null; url: string;
  priority: number; priorityLabel: string; createdAt: string;
  team: Team; state: State; assignee: Ref | null; creator: Ref | null; project: Ref | null;
  attachments: { nodes: Attachment[] };
}
export interface Viewer { id: string; name: string; email: string; teams: { nodes: Team[] } }
export interface TeamOptions extends Team { states: { nodes: State[] }; members: { nodes: Ref[] }; projects: { nodes: Ref[] } }

/** A design node the plugin links: a page, frame or section. */
export interface DesignNode { id: string; name: string; type: "PAGE" | "FRAME" | "SECTION" | string }

export type Fetch = (url: string, init: { method: string; headers: Record<string, string>; body: string }) => Promise<{ ok: boolean; status: number; json(): Promise<any> }>;

export class ApiError extends Error {
  status?: number;
  constructor(message: string, status?: number) { super(message); this.status = status; }
}

/** GraphQL against a Tangent server with a personal API key (sent bare). */
export class Tangent {
  readonly endpoint: string;
  private key: string;
  private fetcher: Fetch;
  constructor(server: string, key: string, fetcher: Fetch) {
    this.endpoint = server.replace(/\/+$/, "") + "/graphql";
    this.key = key;
    this.fetcher = fetcher;
  }

  async gql<T = any>(query: string, variables: Record<string, unknown> = {}): Promise<T> {
    const res = await this.fetcher(this.endpoint, {
      method: "POST",
      headers: { "content-type": "application/json", authorization: this.key },
      body: JSON.stringify({ query, variables }),
    });
    if (res.status === 401) throw new ApiError("Tangent refused the API key. Paste a new one in the plugin's settings.", 401);
    if (!res.ok) throw new ApiError(`Tangent answered HTTP ${res.status}.`, res.status);
    const body = await res.json();
    if (body.errors?.length) throw new ApiError(body.errors.map((e: { message: string }) => e.message).join("; "));
    return body.data as T;
  }

  async viewer(): Promise<Viewer> { return (await this.gql(VIEWER)).viewer; }
  async linked(fileKey: string): Promise<Issue[]> { return (await this.gql(LINKED_ISSUES, { fileKey })).issues.nodes; }
  async search(term: string): Promise<Issue[]> { return (await this.gql(SEARCH, { term })).searchIssues.nodes; }
  async team(id: string): Promise<TeamOptions> { return (await this.gql(TEAM_OPTIONS, { id })).team; }

  /** File an issue in `teamId` linked to every selected node. */
  async create(input: { teamId: string; title: string; description?: string; assigneeId?: string | null; stateId?: string; projectId?: string | null },
               fileKey: string, fileName: string, nodes: DesignNode[]): Promise<Issue> {
    const clean = Object.fromEntries(Object.entries(input).filter(([, v]) => v !== undefined && v !== ""));
    const issue: Issue = (await this.gql(CREATE_ISSUE, { input: clean })).issueCreate.issue;
    for (const n of nodes) await this.link(issue.id, fileKey, fileName, n);
    return (await this.linked(fileKey)).find((i) => i.id === issue.id) ?? issue;
  }

  /** Link one node to an existing issue. */
  async link(issueId: string, fileKey: string, fileName: string, node: DesignNode) {
    return (await this.gql(LINK, { issueId, url: nodeUrl(fileKey, fileName, node), title: linkTitle(fileName, node) })).attachmentLinkURL;
  }

  async update(id: string, input: { teamId?: string; stateId?: string; assigneeId?: string | null; projectId?: string | null }): Promise<Issue> {
    return (await this.gql(UPDATE_ISSUE, { id, input })).issueUpdate.issue;
  }

  async unlink(attachmentId: string): Promise<boolean> { return (await this.gql(UNLINK, { id: attachmentId })).attachmentDelete.success; }
}

// ---- links ------------------------------------------------------------------------------------

/** Figma's URL form of a node id: `12:34` → `12-34`. */
export const urlNodeId = (id: string) => id.replace(/:/g, "-");

function slug(name: string) {
  return encodeURIComponent(name.trim().replace(/\s+/g, "-").slice(0, 80) || "Untitled");
}

/** The address a node opens at; Tangent shows a frame or section address as a snapshot. */
export function nodeUrl(fileKey: string, fileName: string, node: DesignNode): string {
  if (!/^[A-Za-z0-9]{10,128}$/.test(fileKey)) throw new ApiError("This Figma file has no shareable key yet. Save it to your drafts or a project first.");
  return `https://www.figma.com/design/${fileKey}/${slug(fileName)}?node-id=${encodeURIComponent(urlNodeId(node.id))}`;
}

const KIND: Record<string, string> = { PAGE: "Page", FRAME: "Frame", SECTION: "Section" };

export function linkTitle(fileName: string, node: DesignNode): string {
  return `${KIND[node.type] ?? "Layer"} “${node.name}” in ${fileName}`;
}

/** The node a link points at (`node-id=12-34` → `12:34`), when it is in `fileKey`. */
export function linkedNode(url: string, fileKey: string): string | null {
  let u: URL;
  try { u = new URL(url); } catch { return null; }
  if (!/(^|\.)figma\.com$/.test(u.hostname)) return null;
  const parts = u.pathname.split("/").filter(Boolean);
  if (parts[1] !== fileKey) return null;
  const raw = u.searchParams.get("node-id");
  return raw && /^\d+[-:]\d+$/.test(raw) ? raw.replace("-", ":") : null;
}

/** The selection the plugin links: pages, frames and sections; anything inside a frame or
 *  section counts as that frame or section: it links containers, not layers. */
export function linkable(nodes: (DesignNode & { parent?: DesignNode & { parent?: any } })[]): DesignNode[] {
  const out = new Map<string, DesignNode>();
  for (let n of nodes) {
    let cur: any = n;
    while (cur && !["PAGE", "FRAME", "SECTION"].includes(cur.type)) cur = cur.parent;
    if (!cur) continue;
    // A frame inside a frame: link the top frame below its page or section.
    while (cur.type === "FRAME" && cur.parent && cur.parent.type === "FRAME") cur = cur.parent;
    out.set(cur.id, { id: cur.id, name: cur.name, type: cur.type });
  }
  return [...out.values()];
}

/** The issues linked to `nodeId` (any of the selection), from the linked list. */
export function issuesFor(issues: Issue[], fileKey: string, nodeIds: string[]): Issue[] {
  return issues.filter((i) => i.attachments.nodes.some((a) => nodeIds.includes(linkedNode(a.url, fileKey) ?? "")));
}

// ---- list -------------------------------------------------------------------------------------

export interface Filters { hideCompleted: boolean; hideCanceled: boolean; mine: boolean; createdByMe: boolean }
export type Sort = "status" | "priority" | "name" | "created";
export const DEFAULT_FILTERS: Filters = { hideCompleted: false, hideCanceled: false, mine: false, createdByMe: false };

/** Status order: in progress first, as an issue list groups them. */
const STATE_ORDER: Record<string, number> = { triage: 0, started: 1, unstarted: 2, backlog: 3, completed: 4, canceled: 5 };
/** Urgent first, no priority last. */
const prio = (p: number) => (p === 0 ? 5 : p);

export function view(issues: Issue[], f: Filters, sort: Sort, me: string): Issue[] {
  const shown = issues.filter((i) =>
    !(f.hideCompleted && i.state.type === "completed") &&
    !(f.hideCanceled && i.state.type === "canceled") &&
    !(f.mine && i.assignee?.id !== me) &&
    !(f.createdByMe && i.creator?.id !== me));
  const by: Record<Sort, (a: Issue, b: Issue) => number> = {
    status: (a, b) => (STATE_ORDER[a.state.type] ?? 9) - (STATE_ORDER[b.state.type] ?? 9) || a.state.position - b.state.position,
    priority: (a, b) => prio(a.priority) - prio(b.priority),
    name: (a, b) => a.title.localeCompare(b.title),
    created: (a, b) => b.createdAt.localeCompare(a.createdAt),
  };
  return shown.sort((a, b) => by[sort](a, b) || a.identifier.localeCompare(b.identifier, undefined, { numeric: true }));
}
