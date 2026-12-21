# Tangent for Figma

File issues from selected frames, sections and pages, and list, link, edit and filter the issues
linked to a design. Talks to a Tangent server's GraphQL API with a personal API key.
Full guide: [docs/integrations/embeds.md](../../docs/integrations/embeds.md#figma-plugin).

```sh
bun build.mjs        # dist/code.js and dist/ui.html for Figma
node --test test/    # unit tests against a mocked API (Node 23.6+)
```

- `src/core.ts`: the API client, link building and parsing, filters and sorting (no Figma or DOM).
- `src/queries.ts`: the GraphQL documents; the server's suite runs them against a real server.
- `src/code.ts`: Figma's main thread (selection, settings, going to a node).
- `src/ui.ts`, `src/ui.html`: the plugin window.
