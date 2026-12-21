// A typed, signature-checking webhook listener for Node and Bun servers (API-18). One handler
// works as a Node `http` request listener, as Express/Connect middleware and as a Fetch-style
// handler (`Bun.serve`, Hono, Next.js route handlers, Deno). It checks the HMAC-SHA256
// signature over the exact body bytes and the delivery's timestamp before any listener runs.
//
//   const webhooks = new TangentWebhookClient(process.env.TANGENT_WEBHOOK_SECRET!);
//   const handler = webhooks.createHandler();
//   handler.on("Issue", (e) => console.log(e.action, e.data.identifier, e.updatedFrom));
//   handler.on("*", (e) => console.log(e.type));
//   http.createServer(handler).listen(3000);           // Node
//   Bun.serve({ port: 3000, fetch: handler });          // Bun
//
// No dependencies: it uses the Web Crypto API that Node 20+, Bun and Deno provide.

// ---- payloads ------------------------------------------------------------------------------

export type WebhookAction = "create" | "update" | "remove";

/** Fields every delivery carries. */
export interface WebhookBase {
  type: string;
  createdAt: string;
  organizationId: string;
  /** Epoch milliseconds when this attempt was signed. */
  webhookTimestamp: number;
  webhookId?: string;
}

export interface UserRef { id: string; name: string; email?: string | null }
export interface IssueRef { id: string; title: string; identifier?: string | null; url?: string | null }
export interface TeamRef { id: string; key: string; name: string }

export interface IssueData {
  id: string; identifier: string; title: string; description?: string | null; number: number; priority: number; priorityLabel: string;
  teamId: string; stateId: string; assigneeId?: string | null; url: string; team?: TeamRef; labels: { id: string; name: string; color: string }[];
  state?: { id: string; name: string; color: string; type: string }; assignee?: UserRef; [field: string]: unknown;
}
export interface CommentData { id: string; body: string; issueId?: string | null; userId?: string | null; issue?: IssueRef; user?: UserRef; [field: string]: unknown }
export interface IssueLabelData { id: string; name: string; color?: string | null; teamId?: string | null; [field: string]: unknown }
export interface ProjectData { id: string; name: string; state?: string | null; url: string; lead?: UserRef; teams: TeamRef[]; [field: string]: unknown }
export interface CycleData { id: string; number: number; teamId: string; team?: TeamRef; [field: string]: unknown }
export interface ProjectUpdateData { id: string; body?: string | null; health?: string | null; url: string; project?: { id: string; name: string; url: string }; user?: UserRef; [field: string]: unknown }
export interface DocumentData { id: string; title: string; content?: string | null; url: string; creator?: UserRef; [field: string]: unknown }
export interface UserData { id: string; name: string; displayName: string; email?: string | null; active: boolean; admin: boolean; guest: boolean; url: string; [field: string]: unknown }
export interface AttachmentData { id: string; title?: string | null; url?: string | null; issueId: string; issue?: IssueRef; sourceType?: string | null; [field: string]: unknown }
export interface ReactionData { id: string; emoji: string; user?: UserRef; issue?: IssueRef; comment?: { id: string; body: string; issueId?: string | null }; [field: string]: unknown }
export interface InitiativeData { id: string; name: string; url: string; owner?: UserRef; [field: string]: unknown }
export interface InitiativeUpdateData { id: string; body?: string | null; health?: string | null; initiative?: { id: string; name: string }; user?: UserRef; [field: string]: unknown }
export interface ProjectLabelData { id: string; name: string; color?: string | null; [field: string]: unknown }

/** A create, update or remove of one record. `updatedFrom` holds the changed fields' old values. */
export interface EntityWebhook<T extends string, D> extends WebhookBase {
  type: T;
  action: WebhookAction;
  data: D;
  url?: string;
  updatedFrom?: Partial<D> & Record<string, unknown>;
  actor?: { id: string; type: "user"; name: string; email?: string | null };
}

export interface DataWebhooks {
  Issue: EntityWebhook<"Issue", IssueData>;
  Comment: EntityWebhook<"Comment", CommentData>;
  IssueLabel: EntityWebhook<"IssueLabel", IssueLabelData>;
  Project: EntityWebhook<"Project", ProjectData>;
  Cycle: EntityWebhook<"Cycle", CycleData>;
  ProjectUpdate: EntityWebhook<"ProjectUpdate", ProjectUpdateData>;
  Document: EntityWebhook<"Document", DocumentData>;
  User: EntityWebhook<"User", UserData>;
  Attachment: EntityWebhook<"Attachment", AttachmentData>;
  Reaction: EntityWebhook<"Reaction", ReactionData>;
  Initiative: EntityWebhook<"Initiative", InitiativeData>;
  InitiativeUpdate: EntityWebhook<"InitiativeUpdate", InitiativeUpdateData>;
  ProjectLabel: EntityWebhook<"ProjectLabel", ProjectLabelData>;
}

/** An issue's SLA was set, is at high risk, or was breached. */
export interface IssueSlaWebhook extends WebhookBase { type: "IssueSLA"; action: "set" | "highRisk" | "breached"; issueData: IssueData; url: string }
/** An installed app was uninstalled or deleted. */
export interface OAuthAppWebhook extends WebhookBase { type: "OAuthApp"; action: "revoked"; oauthClientId: string }
/** An admin changed which private teams an installed app reaches. */
export interface PermissionChangeWebhook extends WebhookBase {
  type: "PermissionChange"; action: "teamAccessChanged"; oauthClientId: string; appUserId: string;
  addedTeamIds: string[]; removedTeamIds: string[]; canAccessAllPublicTeams: boolean;
}
export type AppUserNotificationAction = "issueAssignedToYou" | "issueUnassignedFromYou" | "issueStatusChanged" | "issueNewComment" | "issueCommentMention";
/** Something for an installed app's user's inbox. */
export interface AppUserNotificationWebhook extends WebhookBase {
  type: "AppUserNotification"; action: AppUserNotificationAction; oauthClientId: string; appUserId: string;
  notification: { id: string; type: AppUserNotificationAction; createdAt: string; issueId: string; issue?: IssueRef; actor?: UserRef; commentId?: string; comment?: { id: string; body: string; userId?: string | null } };
}

export interface WebhookEvents extends DataWebhooks {
  IssueSLA: IssueSlaWebhook;
  OAuthApp: OAuthAppWebhook;
  PermissionChange: PermissionChangeWebhook;
  AppUserNotification: AppUserNotificationWebhook;
}

export type WebhookType = keyof WebhookEvents;
export type WebhookPayload = WebhookEvents[WebhookType];

// ---- verification --------------------------------------------------------------------------

/** The headers Tangent sends with every delivery (spelled so existing receivers work). */
export const SIGNATURE_HEADER = "linear-signature";
export const EVENT_HEADER = "linear-event";
export const DELIVERY_HEADER = "linear-delivery";
export const TIMESTAMP_HEADER = "linear-timestamp";

/** A delivery that failed the signature or timestamp check, or was not JSON. */
export class TangentWebhookVerificationError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "TangentWebhookVerificationError";
  }
}

export interface WebhookClientOptions {
  /** How old a delivery's `webhookTimestamp` may be, in ms. Default 60 000; 0 turns the check off. */
  toleranceMs?: number;
  /** "Now" in epoch ms, for tests. */
  now?: () => number;
}

type Bytes = Uint8Array | ArrayBuffer | string;

const encoder = new TextEncoder();
const toBytes = (b: Bytes): Uint8Array => (typeof b === "string" ? encoder.encode(b) : b instanceof Uint8Array ? b : new Uint8Array(b));
const hex = (buf: ArrayBuffer) => Array.from(new Uint8Array(buf), (x) => x.toString(16).padStart(2, "0")).join("");

/** Compare two strings in time that depends only on their length. */
function sameText(a: string, b: string): boolean {
  if (a.length !== b.length) return false;
  let diff = 0;
  for (let i = 0; i < a.length; i++) diff |= a.charCodeAt(i) ^ b.charCodeAt(i);
  return diff === 0;
}

export class TangentWebhookClient {
  #key: Promise<CryptoKey>;
  #tolerance: number;
  #now: () => number;

  /** `secret` is the webhook's signing secret (`webhook { secret }`, or the one `webhookRotateSecret` returned). */
  constructor(secret: string, options: WebhookClientOptions = {}) {
    if (!secret) throw new TypeError("a webhook signing secret is required");
    this.#key = crypto.subtle.importKey("raw", encoder.encode(secret), { name: "HMAC", hash: "SHA-256" }, false, ["sign"]);
    this.#tolerance = options.toleranceMs ?? 60_000;
    this.#now = options.now ?? Date.now;
  }

  /** The hex HMAC-SHA256 of `body` with this secret, as the signature header carries it. */
  async sign(body: Bytes): Promise<string> {
    return hex(await crypto.subtle.sign("HMAC", await this.#key, toBytes(body) as BufferSource));
  }

  /** Whether `signature` matches `body` (the exact bytes received, before any JSON parsing). */
  async verify(body: Bytes, signature: string | null | undefined): Promise<boolean> {
    if (!signature) return false;
    return sameText(await this.sign(body), signature.trim().toLowerCase());
  }

  /** Check the signature and timestamp, then parse. Throws `TangentWebhookVerificationError`. */
  async parseData(body: Bytes, signature: string | null | undefined): Promise<WebhookPayload> {
    if (!(await this.verify(body, signature))) throw new TangentWebhookVerificationError("invalid webhook signature");
    let payload: WebhookPayload;
    try {
      payload = JSON.parse(typeof body === "string" ? body : new TextDecoder().decode(toBytes(body)));
    } catch {
      throw new TangentWebhookVerificationError("the webhook body is not JSON");
    }
    if (this.#tolerance > 0) {
      const age = this.#now() - Number(payload.webhookTimestamp);
      if (!Number.isFinite(age) || Math.abs(age) > this.#tolerance) throw new TangentWebhookVerificationError("the webhook timestamp is too old or in the future");
    }
    return payload;
  }

  /** A handler for Node `http`, Express/Connect and Fetch-style servers; add listeners with `on`. */
  createHandler(): WebhookHandler {
    return makeHandler(this);
  }
}

// ---- the handler ---------------------------------------------------------------------------

type Listener<T> = (payload: T) => void | Promise<void>;

/** The parts of Node's `IncomingMessage` the handler uses (no `@types/node` needed). */
export interface NodeRequestLike {
  method?: string;
  headers: Record<string, string | string[] | undefined>;
  /** A body a framework already read (Express `raw()` gives a Buffer; a string works too). */
  body?: unknown;
  rawBody?: unknown;
  on(event: string, listener: (...args: any[]) => void): unknown;
}
/** The parts of Node's `ServerResponse` the handler uses. */
export interface NodeResponseLike {
  statusCode: number;
  setHeader(name: string, value: string): unknown;
  end(body?: string): unknown;
}

export interface WebhookHandler {
  /** Fetch style: `Bun.serve({ fetch: handler })`, Hono `app.post("/hooks", (c) => handler(c.req.raw))`. */
  (request: Request): Promise<Response>;
  /** Node `http.createServer(handler)`, or Express `app.post("/hooks", handler)`. */
  (req: NodeRequestLike, res: NodeResponseLike, next?: (err?: unknown) => void): Promise<void>;
  /** Run `listener` for each verified delivery of `type` (`"*"`: every delivery). */
  on<T extends WebhookType>(type: T, listener: Listener<WebhookEvents[T]>): WebhookHandler;
  on(type: "*", listener: Listener<WebhookPayload>): WebhookHandler;
  off(type: WebhookType | "*", listener: Listener<any>): WebhookHandler;
  /** Called with a delivery that failed verification (it is answered 401 either way). */
  onError(listener: (error: Error) => void): WebhookHandler;
}

function header(h: NodeRequestLike["headers"], name: string): string | undefined {
  const v = h[name] ?? h[name.toLowerCase()];
  return Array.isArray(v) ? v[0] : v;
}

async function readNodeBody(req: NodeRequestLike): Promise<Bytes> {
  for (const b of [req.rawBody, req.body]) {
    if (typeof b === "string" || b instanceof Uint8Array) return b;
  }
  if (req.body !== undefined && req.body !== null && typeof req.body === "object" && !(req.body instanceof Uint8Array)) {
    // A JSON body parser already ran: the exact bytes are gone, so the signature can't be checked.
    throw new TangentWebhookVerificationError("the request body was already parsed as JSON; mount the handler before any JSON body parser (or use express.raw())");
  }
  return new Promise((resolve, reject) => {
    const chunks: Uint8Array[] = [];
    req.on("data", (c: Uint8Array | string) => chunks.push(typeof c === "string" ? encoder.encode(c) : c));
    req.on("end", () => {
      const out = new Uint8Array(chunks.reduce((n, c) => n + c.length, 0));
      let at = 0;
      for (const c of chunks) {
        out.set(c, at);
        at += c.length;
      }
      resolve(out);
    });
    req.on("error", reject);
  });
}

function makeHandler(client: TangentWebhookClient): WebhookHandler {
  const listeners = new Map<string, Set<Listener<any>>>();
  const errorListeners = new Set<(e: Error) => void>();

  async function emit(payload: WebhookPayload) {
    for (const key of [payload.type, "*"]) {
      for (const l of listeners.get(key) ?? []) await l(payload);
    }
  }

  /** Verify and dispatch; the HTTP status to answer with. */
  async function handle(body: Bytes, signature: string | undefined): Promise<[number, string]> {
    let payload: WebhookPayload;
    try {
      payload = await client.parseData(body, signature);
    } catch (e) {
      for (const l of errorListeners) l(e as Error);
      return [e instanceof TangentWebhookVerificationError ? 401 : 400, (e as Error).message];
    }
    await emit(payload);
    return [200, "ok"];
  }

  const handler = (async (a: Request | NodeRequestLike, res?: NodeResponseLike, next?: (err?: unknown) => void): Promise<Response | void> => {
    if (typeof Request !== "undefined" && a instanceof Request) {
      if (a.method !== "POST") return new Response("method not allowed", { status: 405 });
      try {
        const [status, text] = await handle(new Uint8Array(await a.arrayBuffer()), a.headers.get(SIGNATURE_HEADER) ?? undefined);
        return new Response(text, { status });
      } catch {
        return new Response("the webhook listener failed", { status: 500 });
      }
    }
    const req = a as NodeRequestLike;
    const reply = (status: number, text: string) => {
      res!.statusCode = status;
      res!.setHeader("content-type", "text/plain; charset=utf-8");
      res!.end(text);
    };
    try {
      if (req.method && req.method !== "POST") return reply(405, "method not allowed");
      const [status, text] = await handle(await readNodeBody(req), header(req.headers, SIGNATURE_HEADER));
      reply(status, text);
    } catch (e) {
      if (e instanceof TangentWebhookVerificationError) {
        for (const l of errorListeners) l(e);
        return reply(400, e.message);
      }
      if (next) return next(e);
      reply(500, "the webhook listener failed");
    }
  }) as WebhookHandler;

  handler.on = ((type: string, listener: Listener<any>) => {
    if (!listeners.has(type)) listeners.set(type, new Set());
    listeners.get(type)!.add(listener);
    return handler;
  }) as WebhookHandler["on"];
  handler.off = (type, listener) => {
    listeners.get(type)?.delete(listener);
    return handler;
  };
  handler.onError = (listener) => {
    errorListeners.add(listener);
    return handler;
  };
  return handler;
}
