# Tangent source for Airbyte

An Airbyte source that loads a Tangent workspace into a warehouse, lake or database. It is a
declarative manifest (`manifest.yaml`) over Tangent's GraphQL API, so it runs
in Airbyte Open Source without a custom image.

1. In Tangent, an owner opens Settings › Integrations › Airbyte and turns it on. Copy the API key
   (shown once).
2. In Airbyte, open Builder › Import a YAML and pick `manifest.yaml`, then Publish it to your
   workspace.
3. Create a connection from the published source: the server URL (`https://tangent.example.com`),
   the key, and optionally a page size (50 by default). Pick the streams, a destination and a
   schedule.

Streams and what each holds: `docs/integrations/data-export.md#airbyte`. Every stream is a full
refresh of its table.

`manifest.yaml` is generated: edit the stream table in `generate.py` and run
`python3 -I integrations/airbyte/generate.py`. `server/tests/airbyte.rs` runs each generated
stream against a test server with an owner-issued key; run it with
`cd server && cargo test --release --test airbyte`.

Licensed MIT OR Apache-2.0, like the rest of Tangent.
