# Tangent TypeScript SDK

A typed client for Tangent's GraphQL API. The record classes and client methods are generated from a Tangent server's own introspection and its `/api/graphql-support` report. Each model selects only the fields Tangent answers. The runtime (`src/client.ts`) is hand-written. It has no dependencies and runs on Node 23.6 or later, which loads TypeScript directly.

```sh
node scripts/generate.mjs --url http://127.0.0.1:7878/graphql --key tangent_api_…   # writes src/generated.ts
```

```ts
import { TangentSdk, RatelimitedError } from "./src/index.ts";

const tangent = new TangentSdk({ apiKey: process.env.TANGENT_API_KEY, apiUrl: "https://tangent.example.com/graphql" });

const me = await tangent.viewer();
const teams = await tangent.teams();
const states = await teams.nodes[0].states();          // paged lists on models
const { entity: issue } = await tangent.issueCreate({ input: { teamId: teams.nodes[0].id, title: "Hello" } });
const team = await issue.team;                          // related records load lazily
await issue.update({ priority: 2 });                    // update / archive / unarchive / delete helpers

for await (const i of await tangent.issues({ first: 50 })) console.log(i.identifier);  // every page

const raw = await tangent.rawRequest("{ viewer { id } }");                             // any query, with headers
try { await tangent.request("{ issues(first: 250) { nodes { id } } }"); }
catch (e) { if (e instanceof RatelimitedError) console.log(e.retryAfter, e.complexity); }
```

Errors are classes keyed on the server's error type: `AuthenticationError`, `ForbiddenError`, `InvalidInputError`, `FeatureNotAccessibleError`, `RatelimitedError` (with the rate-limit header values), `InternalError`, `NetworkError` and `GraphQLValidationError`. All extend `TangentError`.

`server/compat/sdk-check/check.mjs` generates the SDK from a throwaway server and exercises it. Node only strips the types at run time; `npm run typecheck` checks the runtime and the generated file with `tsc --strict`.

## Receiving webhooks

`TangentWebhookClient` (also exported from `./webhooks`) checks each delivery's HMAC-SHA256 signature over the exact body and its timestamp (60 seconds by default) before your listeners run. One handler works with Node `http`, Express (mount it before any JSON body parser, or use `express.raw()`) and Fetch-style servers such as `Bun.serve`, Hono and Next.js route handlers. Payloads are typed by `type`.

```ts
import { TangentWebhookClient } from "./src/webhooks.ts";

const handler = new TangentWebhookClient(process.env.TANGENT_WEBHOOK_SECRET!).createHandler();
handler.on("Issue", (e) => console.log(e.action, e.data.identifier, e.updatedFrom));
handler.on("IssueSLA", (e) => console.log(e.action, e.issueData.identifier));
handler.on("*", (e) => console.log(e.type));

http.createServer(handler).listen(3000);   // Node
Bun.serve({ port: 3000, fetch: handler });  // Bun
```

Forged or stale deliveries get a 401 and reach no listener. After rotating a webhook's secret (`webhookRotateSecret`), construct the client with the new one.

