# Listing an integration in the directory

Settings › Integrations opens with a directory of the integrations that work with Tangent:
Tangent's own connectors (first party) and products built by others (third party). Each listing
has a name, a category, its publisher, a one-line summary, how to set it up, and its health on
your server. The server combines the checked-in catalog in `docs/integrations/catalog.json`
with approved OAuth apps at `GET /api/integrations/directory`. For a catalog entry with a
`docs` destination, the API returns a `setup` destination at `/integrations/{id}`. Members
can copy this link or follow setup instructions in Settings.

Anyone can ask for a listing to be added, changed or removed by opening a pull request against
the catalog. A maintainer reviews the pull request. Automated checks run
first, so most problems are caught before anyone reads it.

## What a listing needs

A third-party entry in the checked-in catalog must point to a passing conformance scenario. The scenario is a test in `server/tests/directory/` that acts as your product
against a real Tangent server: your API calls, your webhook receiver, or your form or alert
payloads. It uses local fixtures only, never your live service. `docs/integrations/directory.md`
explains how to write one. The listing names that scenario's row in
`docs/integrations/directory.json` (`"dir": "DIR-nnn"`), and the row must be `have`.

Entry fields:

| Field | Rule |
|---|---|
| `id` | Lower-case letters, digits and dashes, at most 40, unique |
| `name` | Your product's name, as on its DIR row |
| `category` | One of the `categories` ids at the top of the file |
| `party` | `third` for your product. `first` is only for Tangent's own connectors |
| `publisher` | Your company or project. `Tangent` only on first-party listings |
| `summary` | One plain sentence about what it does with issues, at most 160 characters |
| `mode` | `client` (your product calls Tangent) or `connector` (Tangent runs code for you, such as an inbound adapter) |
| `via` | How it connects: `github-app`, `mcp`, `api-key`, `oauth`, `webhook`, `inbound`, `email`, `links` (only page addresses such as `/issue/<KEY>` and `/team/<KEY>/new`, no API calls) |
| `install` | Where setup starts. `{"kind": "settings", "target": "inbound"}` (or `github`, `mcp`) for a section of Settings › Integrations; `{"kind": "docs", "target": "docs/…md"}` for a setup page in this repository; `{"kind": "url", "target": "https://…"}` for your own install page |
| `docs` | The page in this repository that explains the connection, optionally with `#heading` |
| `health` | Which health the directory shows: `inbound`, `email`, `api`, `mcp`, `webhooks` or `github`. Pick the connection method your product uses. `links` (with `via: ["links"]` only) for a product that just builds links to Tangent: it reads "Nothing to connect" |
| `clients` | Optional, for OAuth and MCP clients that register under another name than the listing's: `{"names": ["Attio"], "redirects": ["https://app.attio.com/oauth/mcp/"]}`. `names` are the client names it registers with (used only when no other listing has that name); `redirects` are prefixes of its OAuth redirect URIs. When the redirects are known they decide, so the directory reads "Authorized by you" on the right listing |
| `dir` | The DIR row of your scenario (`null` only on first-party listings without one) |
| `website` | Optional: your product's https home page |

Keep logos, screenshots and marketing copy out of the catalog file.

## Publish an OAuth app on your server

Open **Settings › API › OAuth apps**. Choose **Submit listing** on a public app.
Leave the publisher install page blank to use the workspace directory alone.
Add up to six screenshot URLs, one per line. An admin can then choose **Review**
to check the publisher, callbacks, scopes, catalog entry and images and publish
or decline the app. If the publisher edits the listing during review, reload
API settings and review the new values. **Manage** lets the owner update or
withdraw a published listing.

The same flow is available through the API.

1. Register a public app with a description, an icon URL, the required permissions and
   your callback URL. The first registered callback receives the authorization code.
2. As the app owner, send a POST to `/api/oauth/apps/{clientId}/listing` with your
   submission. Include up to six image URLs in `showcase`. To appear on an existing
   third-party OAuth entry, include its `catalogId` on each submission. For example,
   `{"catalogId":"n8n","showcase":["https://example.org/preview.png"]}`.
   Omit the ID to appear separately in Published apps.
3. A workspace admin reviews the app and association, then posts `{"approve":true,"ifRevision":"…"}`
   to `/api/oauth/apps/{clientId}/listing/review`. Use the `listingRevision` returned
   by the management API. A stale revision returns 409. Older API callers may omit it.
   Verify the publisher, callback and permissions before approving. A matching name alone cannot attach an Install button to an entry.
4. Share `/apps/{clientId}` on this server. Members can also find the app in Settings ›
   Integrations. Install opens consent at `/apps/{clientId}/install`. After authorization,
   refresh the directory to check the connection.

Changing the app’s identity, permissions or callbacks can return a listing to review.
To remove it, post `{"withdraw":true}` to the listing endpoint. This disables the install
link. Existing grants can be revoked separately.

## Publish to a shared marketplace

Any Tangent server can host the [public marketplace](../self-hosting.md#shared-app-marketplace).
Register your app on the directory host. Include the HTTPS address of your publisher
install page in `marketplaceInstallUrl` when submitting. It must use the same origin
as a registered callback and have no credentials, query string or fragment. For example,
an app with a callback at `https://relay.example/return` could use
`https://relay.example/install`. Include the address on each resubmission.

After approval, share `/marketplace/{clientId}` on the directory host. This page and
`/marketplace` show the publisher’s destination and offer Install. Your install page
must let the member select a supported workspace. Register an OAuth client on each
supported server and start authorization with that server's client ID, callback and
requested scopes. Check the returned state and exchange the code with the same server.
Keep credentials for each workspace separate. The directory does not register clients
in other workspaces or grant them access.

## Submit a listing

1. Fork the repository and create a branch.
2. If your product has no DIR row yet, ask for one in an issue first. Rows come from the
   feature ledger.
3. Write the scenario for your DIR row as `async fn dir_<n>_<name>()` in a module of
   `server/tests/directory/`. Set the row's `mode`, `via`, `needs`, `test` and
   `"status": "have"` in `docs/integrations/directory.json`.
4. Add your entry to `entries` in `docs/integrations/catalog.json`. Put it next to the other
   listings in its category.
5. Run the checks locally:
   `cd server && cargo test --release --test all integrations:: && cargo test --release --test directory`.
6. Open the pull request with the title `Directory: add <name>`. In the description, say who
   maintains the integration and how users reach you for support.

## Update a listing

Change your entry in place in a pull request titled `Directory: update <name>`. Keep the `id`,
because it identifies the listing and the health tied to it. If your product's behaviour
changed, update its scenario in the same pull request. The listing must describe what the
scenario proves. Run the same checks as above.

## Remove a listing

Open a pull request titled `Directory: remove <name>` that deletes the entry from
`catalog.json`. Publishers may remove their own listings at any time. A maintainer also removes
a listing when its scenario stops passing and nobody fixes it, or when the product is
discontinued. The DIR row and its scenario can stay; the row describes the product, not the
listing.

## What the checks verify

`catalog_entries_are_valid` and `the_schema_rejects_broken_listings` in `server/tests/integrations.rs`
check every entry with `integrations::validate` (`server/src/integrations.rs`) and against the
repository. They check that:

- every field follows the rules in the table above, with no unknown fields and no duplicate ids;
- the `docs` and `install` pages exist in this repository, and any `#heading` is a real heading;
- a third-party listing names a DIR row that is `have`, with a test, under the same name;
- `submit.md` (this page) still covers submitting, updating and removing.

The directory suite (`cargo test --release --test directory`) runs every scenario. Its manifest
check fails when a `have` row has no passing test. A listing therefore cannot stay in the
directory once its scenario fails.
