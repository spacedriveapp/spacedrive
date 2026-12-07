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

Pin an exact version. A release of the desktop app pins the version published
for the same tag as the `sd-daemon` it bundles.

| Source | Version | Dist-tag |
| --- | --- | --- |
| push to `main` | `0.0.0-main.<yyyymmddhhmm>.g<sha>` | `main` |
| tag `v2.0.0-beta.2` | `2.0.0-beta.2` | `beta` |
| tag `v2.0.0` | `2.0.0` | `latest` |
