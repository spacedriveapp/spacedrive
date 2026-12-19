# @spacedrive/core-types

TypeScript types for the Spacedrive core API, generated from the Rust source by
`generate_typescript_types` and published by the `types.yml` workflow in
[spacedriveapp/spacedrive](https://github.com/spacedriveapp/spacedrive).

```ts
import { WIRE_METHODS, CORE_VERSION, CORE_SHA } from "@spacedrive/core-types";
import type { LibraryInfo } from "@spacedrive/core-types";
```

- `WIRE_METHODS` maps each operation to its JSON-RPC method string.
- `CORE_VERSION` and `CORE_SHA` name the core build the types came from, so a
  client can warn when the daemon it talks to differs.
- `@spacedrive/core-types/fixtures/backend_events.json` holds real event and
  query payloads captured from the daemon, for normalized cache tests.

Pin an exact version.

| Source | Version | Dist-tag |
| --- | --- | --- |
| manual publish dispatched on `main` | `0.0.0-main.<yyyymmddhhmm>.g<sha>` | `main` |

Pushes to `main` and pull requests build the package but do not publish. A
publish needs a manual `workflow_dispatch` on `main`, the `NPM_PUBLISH_ENABLED`
repository variable set to `true`, and the `npm-publish` environment. The
environment's required reviewers, admin-bypass and branch restrictions, and the
matching npm trusted-publisher setup, are prerequisites that the workflow file
does not enforce or verify.
