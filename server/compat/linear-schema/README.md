# Vendored Linear GraphQL schema

`schema.graphql` is Linear's public GraphQL schema, copied unchanged from
[`linear/linear`](https://github.com/linear/linear) at the tag `@linear/sdk@104.1.0`
(`packages/sdk/src/schema.graphql`). It is MIT-licensed; the licence and copyright notice are
in `LICENSE` beside it and must stay with the file.

Tangent's compatible API (`server/src/compat/`) loads this file so that every type, field,
argument, nullability and enum spelling it serves matches Linear's. Tangent resolves only a
subset of it; see `docs/integrations/linear-compat.md`.

To update: replace `schema.graphql` with the file from a newer SDK tag, bump the version above
and in `../sdk-check/package.json`, then run `cargo test` and the SDK check.
