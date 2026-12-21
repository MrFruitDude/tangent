// The hand-written runtime of the Tangent TypeScript SDK: the HTTP client, typed errors, paging
// and the base class every generated model extends. `generated.ts` (from
// `scripts/generate.mjs`) adds one class per record type and one method per root field.

export type Variables = Record<string, unknown>;

export interface ClientOptions {
  /** A personal API key (`tangent_api_…`), sent as `Authorization: <key>`. */
  apiKey?: string;
  /** An OAuth access token, sent as `Authorization: Bearer <token>`. */
  accessToken?: string;
  /** The server's GraphQL endpoint, e.g. `https://tangent.example.com/graphql`. */
  apiUrl: string;
  /** Extra headers on every request, e.g. `{ "public-file-urls-expire-in": "300" }`. */
  headers?: Record<string, string>;
  /** A `fetch` to use instead of the global one. */
  fetch?: typeof fetch;
}

export interface GraphQLErrorEntry {
  message: string;
  path?: (string | number)[];
  extensions?: { type?: string; code?: string; userPresentableMessage?: string; [k: string]: unknown };
}

export interface RawResponse<T> {
  status: number;
  headers: Headers;
  data?: T;
  errors?: GraphQLErrorEntry[];
}

// ---- errors -------------------------------------------------------------------------------

/** Any failed request. `type` is the server's error type, e.g. `invalid input`. */
export class TangentError extends Error {
  type: string;
  errors: GraphQLErrorEntry[];
  status: number;
  query?: string;
  variables?: Variables;

  constructor(message: string, type: string, errors: GraphQLErrorEntry[], status: number, query?: string, variables?: Variables) {
    super(message);
    this.name = new.target.name;
    this.type = type;
    this.errors = errors;
    this.status = status;
    this.query = query;
    this.variables = variables;
  }
}

/** The key or token is missing, wrong or revoked. */
export class AuthenticationError extends TangentError {}
/** The caller may not do this (role, team access or token scope). */
export class ForbiddenError extends TangentError {}
/** The request was understood but its input is wrong, or a record was not found. */
export class InvalidInputError extends TangentError {}
/** Tangent does not have this field, filter or feature. */
export class FeatureNotAccessibleError extends TangentError {}
/** The server failed. */
export class InternalError extends TangentError {}
/** The server could not be reached, or did not answer with JSON. */
export class NetworkError extends TangentError {}
/** The query is malformed or does not match the schema. */
export class GraphQLValidationError extends TangentError {}

/** Over a request or complexity budget. The numbers come from the response headers. */
export class RatelimitedError extends TangentError {
  retryAfter?: number;
  requestsLimit?: number;
  requestsRemaining?: number;
  requestsResetAt?: number;
  complexityLimit?: number;
  complexityRemaining?: number;
  complexityResetAt?: number;
  complexity?: number;
}

const ERROR_TYPES: Record<string, typeof TangentError> = {
  "authentication error": AuthenticationError,
  forbidden: ForbiddenError,
  "invalid input": InvalidInputError,
  "feature not accessible": FeatureNotAccessibleError,
  ratelimited: RatelimitedError,
  "internal error": InternalError,
};

const num = (h: Headers, k: string): number | undefined => {
  const v = h.get(k);
  return v == null || v === "" || Number.isNaN(Number(v)) ? undefined : Number(v);
};

/** Turn a failed response into the matching error class. */
export function parseError(status: number, headers: Headers, errors: GraphQLErrorEntry[], query?: string, variables?: Variables): TangentError {
  const first = errors[0];
  let type = first?.extensions?.type;
  if (!type) {
    if (status === 429) type = "ratelimited";
    else if (status === 401) type = "authentication error";
    else if (status === 403) type = "forbidden";
    else if (status >= 500) type = "internal error";
    else if (first) type = "graphql error";
    else type = "unknown";
  }
  const Cls = ERROR_TYPES[type] ?? (type === "graphql error" ? GraphQLValidationError : TangentError);
  const message = first?.extensions?.userPresentableMessage ?? first?.message ?? `request failed with HTTP ${status}`;
  const error = new Cls(message, type, errors, status, query, variables);
  if (error instanceof RatelimitedError) {
    error.retryAfter = num(headers, "retry-after");
    error.requestsLimit = num(headers, "x-ratelimit-requests-limit");
    error.requestsRemaining = num(headers, "x-ratelimit-requests-remaining");
    error.requestsResetAt = num(headers, "x-ratelimit-requests-reset");
    error.complexityLimit = num(headers, "x-ratelimit-complexity-limit");
    error.complexityRemaining = num(headers, "x-ratelimit-complexity-remaining");
    error.complexityResetAt = num(headers, "x-ratelimit-complexity-reset");
    error.complexity = num(headers, "x-complexity");
  }
  return error;
}

// ---- client -------------------------------------------------------------------------------

export class TangentClient {
  readonly apiUrl: string;
  private readonly headers: Record<string, string>;
  private readonly fetcher: typeof fetch;

  constructor(options: ClientOptions) {
    if (!options.apiUrl) throw new Error("apiUrl is required, e.g. https://tangent.example.com/graphql");
    this.apiUrl = options.apiUrl;
    const auth = options.accessToken ? `Bearer ${options.accessToken}` : options.apiKey;
    this.headers = { "content-type": "application/json", ...(auth ? { authorization: auth } : {}), ...(options.headers ?? {}) };
    this.fetcher = options.fetch ?? fetch;
  }

  /** Send any GraphQL document. Never throws for GraphQL errors: they are in `errors`. */
  async rawRequest<T = Record<string, unknown>>(query: string, variables?: Variables): Promise<RawResponse<T>> {
    let res: Response;
    try {
      res = await this.fetcher(this.apiUrl, { method: "POST", headers: this.headers, body: JSON.stringify({ query, variables }) });
    } catch (e) {
      throw new NetworkError(`could not reach ${this.apiUrl}: ${(e as Error).message}`, "network error", [], 0, query, variables);
    }
    let body: { data?: T; errors?: GraphQLErrorEntry[] };
    try {
      body = await res.json();
    } catch {
      throw new NetworkError(`the server answered HTTP ${res.status} without JSON`, "network error", [], res.status, query, variables);
    }
    return { status: res.status, headers: res.headers, data: body.data ?? undefined, errors: body.errors };
  }

  /** Send a GraphQL document and return its data, or throw the matching `TangentError`. */
  async request<T = Record<string, unknown>>(query: string, variables?: Variables): Promise<T> {
    const res = await this.rawRequest<T>(query, variables);
    if (res.errors?.length || res.status >= 400 || res.data === undefined) {
      throw parseError(res.status, res.headers, res.errors ?? [], query, variables);
    }
    return res.data;
  }
}

// ---- paging -------------------------------------------------------------------------------

export interface PageInfo {
  hasNextPage: boolean;
  hasPreviousPage: boolean;
  startCursor?: string | null;
  endCursor?: string | null;
}

export const PAGE_INFO = "pageInfo { hasNextPage hasPreviousPage startCursor endCursor }";

/** One page of a list. `fetchNext()` gets the following page; iterate to walk every page. */
export class Connection<T> {
  readonly nodes: T[];
  readonly pageInfo: PageInfo;
  private readonly load: (after: string) => Promise<Connection<T>>;

  constructor(nodes: T[], pageInfo: PageInfo, load: (after: string) => Promise<Connection<T>>) {
    this.nodes = nodes;
    this.pageInfo = pageInfo;
    this.load = load;
  }

  /** The next page, or `undefined` after the last one. */
  async fetchNext(): Promise<Connection<T> | undefined> {
    if (!this.pageInfo.hasNextPage || !this.pageInfo.endCursor) return undefined;
    return this.load(this.pageInfo.endCursor);
  }

  /** Every node from this page to the last. */
  async fetchAll(): Promise<T[]> {
    const all: T[] = [];
    for await (const node of this) all.push(node);
    return all;
  }

  async *[Symbol.asyncIterator](): AsyncIterator<T> {
    let page: Connection<T> | undefined = this;
    while (page) {
      yield* page.nodes;
      page = await page.fetchNext();
    }
  }
}

// ---- models -------------------------------------------------------------------------------

/** What the generator records about each model class. */
export interface ModelClass<M extends Model = Model> {
  new (client: SdkClient, raw: Record<string, any>): M;
  readonly typename: string;
  /** The fields fetched for this model: its scalars, and `{ id }` of each related record. */
  readonly selection: string;
  /** The root query that loads one by id (e.g. `issue`), if there is one. */
  readonly root?: string;
  /** For each connection field, its argument types for variable declarations. */
  readonly connections: Record<string, Record<string, string>>;
  /** Fields that hold related records (`{ id }` in `raw`), reached through getters. */
  readonly relations: readonly string[];
}

/** A client that can also load models (the generated `TangentSdk`). */
export interface SdkClient {
  request<T = Record<string, unknown>>(query: string, variables?: Variables): Promise<T>;
}

const declare = (args: Record<string, string>, given: Variables) =>
  Object.keys(args).filter((k) => given[k] !== undefined);

/** Load one page of connection `path` (a field of root `parent(id)`, or a root field). */
export async function loadConnection<T extends Model>(
  client: SdkClient,
  Cls: ModelClass<T>,
  root: { field: string; args: Record<string, string>; parentId?: { root: string } & { id: string } },
  variables: Variables,
): Promise<Connection<T>> {
  const used = declare(root.args, variables);
  const defs = used.map((k) => `$${k}: ${root.args[k]}`);
  const call = used.length ? `(${used.map((k) => `${k}: $${k}`).join(", ")})` : "";
  const inner = `${root.field}${call} { nodes { ${Cls.selection} } ${PAGE_INFO} }`;
  let query: string;
  let vars: Variables = Object.fromEntries(used.map((k) => [k, variables[k]]));
  if (root.parentId) {
    query = `query(${["$__id: String!", ...defs].join(", ")}) { ${root.parentId.root}(id: $__id) { ${inner} } }`;
    vars = { ...vars, __id: root.parentId.id };
  } else {
    query = `query${defs.length ? `(${defs.join(", ")})` : ""} { ${inner} }`;
  }
  const data = await client.request<Record<string, any>>(query, vars);
  const conn = root.parentId ? data[root.parentId.root]?.[root.field] : data[root.field];
  const nodes = (conn?.nodes ?? []).map((n: Record<string, any>) => new Cls(client, n));
  return new Connection<T>(nodes, conn?.pageInfo ?? { hasNextPage: false, hasPreviousPage: false }, (after) =>
    loadConnection(client, Cls, root, { ...variables, after }),
  );
}

/** Load a model through any root field that returns one (`viewer`, `issue(id:)`, …). */
export async function loadRoot<T extends Model>(client: SdkClient, Cls: ModelClass<T>, field: string, args: Record<string, string>, variables: Variables): Promise<T | undefined> {
  const used = declare(args, variables);
  const defs = used.map((k) => `$${k}: ${args[k]}`);
  const call = used.length ? `(${used.map((k) => `${k}: $${k}`).join(", ")})` : "";
  const query = `query${defs.length ? `(${defs.join(", ")})` : ""} { ${field}${call} { ${Cls.selection} } }`;
  const data = await client.request<Record<string, any>>(query, Object.fromEntries(used.map((k) => [k, variables[k]])));
  const raw = data[field];
  return raw ? new Cls(client, raw) : undefined;
}

/** Load one model by id through its root query. */
export async function loadModel<T extends Model>(client: SdkClient, Cls: ModelClass<T>, id: string): Promise<T | undefined> {
  if (!Cls.root) throw new Error(`${Cls.typename} cannot be loaded by id`);
  const data = await client.request<Record<string, any>>(`query($id: String!) { ${Cls.root}(id: $id) { ${Cls.selection} } }`, { id });
  const raw = data[Cls.root];
  return raw ? new Cls(client, raw) : undefined;
}

/** A mutation's result: whether it worked, the sync position, and the record it touched. */
export interface Payload<T> {
  success: boolean;
  lastSyncId?: number;
  entity?: T;
  raw: Record<string, unknown>;
}

/** Base of every generated model: its fields as properties, plus lazy relations. */
export class Model {
  protected readonly client: SdkClient;
  /** The record as the server returned it. */
  readonly raw: Record<string, any>;

  constructor(client: SdkClient, raw: Record<string, any>) {
    this.client = client;
    this.raw = raw;
    const relations = (this.constructor as ModelClass).relations ?? [];
    for (const [k, v] of Object.entries(raw)) {
      // Related records are reached through their getters, not copied as `{ id }`.
      if (!relations.includes(k)) (this as any)[k] = v;
    }
  }

  /** A related record, loaded when first asked for. */
  protected async one<T extends Model>(field: string, Cls: ModelClass<T>): Promise<T | undefined> {
    const ref = this.raw[field];
    if (!ref?.id) return undefined;
    if (Cls.root) return loadModel(this.client, Cls, ref.id);
    const self = this.constructor as ModelClass;
    if (!self.root) return undefined;
    const data = await this.client.request<Record<string, any>>(`query($id: String!) { ${self.root}(id: $id) { ${field} { ${Cls.selection} } } }`, { id: this.raw.id });
    const raw = data[self.root]?.[field];
    return raw ? new Cls(this.client, raw) : undefined;
  }

  /** A list of related records, one page at a time. */
  protected many<T extends Model>(field: string, Cls: ModelClass<T>, variables: Variables = {}): Promise<Connection<T>> {
    const self = this.constructor as ModelClass;
    if (!self.root) throw new Error(`${self.typename}.${field} needs ${self.typename} to be loadable by id`);
    return loadConnection(this.client, Cls, { field, args: self.connections[field] ?? {}, parentId: { root: self.root, id: this.raw.id } }, variables);
  }
}

/** Run a mutation and wrap its record (field `entityField` of the payload) as a model. */
export async function runMutation<T extends Model>(
  client: SdkClient,
  name: string,
  args: Record<string, string>,
  variables: Variables,
  entity?: { field: string; Cls: ModelClass<T> },
  extra: string[] = [],
): Promise<Payload<T>> {
  const used = declare(args, variables);
  const defs = used.map((k) => `$${k}: ${args[k]}`);
  const call = used.length ? `(${used.map((k) => `${k}: $${k}`).join(", ")})` : "";
  const fields = ["success", ...extra, ...(entity ? [`${entity.field} { ${entity.Cls.selection} }`] : [])].join(" ");
  const query = `mutation${defs.length ? `(${defs.join(", ")})` : ""} { ${name}${call} { ${fields} } }`;
  const data = await client.request<Record<string, any>>(query, Object.fromEntries(used.map((k) => [k, variables[k]])));
  const raw = data[name] ?? {};
  return {
    success: raw.success === true,
    lastSyncId: raw.lastSyncId,
    entity: entity && raw[entity.field] ? new entity.Cls(client, raw[entity.field]) : undefined,
    raw,
  };
}
