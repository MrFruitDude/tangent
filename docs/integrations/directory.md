# Directory conformance suite

The integration directory lists third-party
products that work with the tracker. Tangent proves each one with a scenario test that plays the
product's side against a real Tangent server, using local fixtures and mock services only.

- **Manifest:** `docs/integrations/directory.json` has one entry per DIR row:
  `{id, name, mode, via, needs, test, status}`. `mode` is `client` (the product calls Tangent's
  GraphQL API, MCP endpoint or an inbound address) or `connector` (Tangent runs code for it, such
  as an inbound adapter). `needs` lists the API features it relies on. `test` is
  `module::function` in the suite; `null` until a package builds the row.
- **Suite:** `server/tests/directory/` is one test binary (`cargo test --release --test directory`).
  `kit.rs` is the reusable client kit: `Server::start()` (a server on a real port with the webhook
  dispatcher, file storage and email intake on), `ApiKeyClient` (GraphQL with a personal key),
  `OAuthApp` (`authorize_pkce` for public clients, `authorize_confidential` for server-side apps),
  `WebhookReceiver` (verifies `Linear-Signature` and the timestamp on every delivery), `McpClient`
  and `InboundClient` (generic body, vendor adapters, email intake), plus `multipart` and `hmac`
  helpers. `intake.rs`, `announce.rs` and `clients.rs` hold the scenarios.
- **Check:** `manifest.rs` fails when a row is listed twice, when
  a row marked `have` names no test, when a named test is missing
  or `#[ignore]`d, or when two rows share a test.
  That a named test passes is enforced by the same run: all of them are in this binary.

To add a row: write `async fn dir_<n>_<name>()` with `#[tokio::test]` in a module of the suite,
set its `mode`, `via`, `needs`, `test` and `status: "have"` in the manifest, and run the suite.

Every DIR package must put its row tests in this directory (`server/tests/directory/<module>.rs`,
registered in `main.rs`). A row that becomes `have` with its test
anywhere else fails `manifest::every_have_row_has_a_passing_test`.

Project and Cycle webhook events (added for DIR-129 and DIR-294) reach only webhooks whose
resource types include `Project` or `Cycle`; hooks subscribed to `Issue`, `Comment` or
`IssueLabel` get exactly the deliveries they got before.
