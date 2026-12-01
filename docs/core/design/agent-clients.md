# Registered clients and consent to roots

A registered client is a program that drives the daemon for you, such as an
agent harness. It registers once, holds its own credential, and presents it on
every connection to the daemon socket. You approve each folder it may use, one
root at a time, and you can revoke a root or the whole client.

The feature is off until you turn on `agent_bindings.enabled`
(`sd config set agent_bindings.enabled true`, or
`config.app.update { agent_bindings_enabled: true }`). With it off the daemon
refuses every client credential and every `clients.*` op answers
`unavailable`.

## What a credential proves and what it does not

The daemon's RPC secret (`rpc.secret`, threat model F1) proves a connection
runs as the daemon's OS user. A client credential says which program is
asking, on top of that. It does not make the daemon safe from a hostile
process of the same user: such a process can read `rpc.secret` and connect as
the owner, with no credential at all, and run any op it could before. What the
credential adds:

- A program that registered as a client is held to the client ops on every
  connection that presents its credential. It cannot register other clients,
  approve its own prompts, mint grants or call the rest of the registry.
- The client ops cannot run without a credential, so every request for a
  folder names a client you can see and revoke.
- Revoking a client stops it at once: its next connection is refused and its
  open streams close.

Whether every caller other than the app should eventually need a credential is
an open decision. Today a connection with no credential keeps the access it
had.

## The credential

`sdc_` followed by 64 hex characters, 32 bytes from the OS random source. The
daemon stores only its SHA-256, in the `client` table of the library the
client registered in, and returns the credential once, from
`clients.register`. Logs, job records and error text replace any `sdc_`,
`sdg_` or `sdr_` secret with its prefix and `***`.

A client sends it on the first line, next to the daemon's secret:

```json
{"auth":{"secret":"<contents of rpc.secret>","client":"sdc_..."}}
```

The secret moves into an object instead of gaining a sibling field so that a
daemon built before registered clients refuses the line, rather than serving
the connection with the credential ignored. The daemon parses the line
strictly: an unknown field is a refusal. An unknown, revoked or malformed
credential gets the same refusal as a wrong secret.

`sd_core::infra::daemon::auth::connect_as`, the `client_credential` option of
`sd-client`'s broker and the third argument of the TypeScript
`TcpSocketTransport` all send this line. A client can call `clients.whoami`
once to confirm the daemon took its credential.

## What a client may call

`ops::clients::gate::admit` decides on every request, by op name:

| Caller | May call |
| --- | --- |
| Client credential | `clients.whoami`, `clients.prompts.get`, every `bindings.*` op except `bindings.list_all`, and the reads `core.status`, `libraries.list`, `bindings.protocol`. Anything else answers `forbidden`. |
| No credential (the app, `sd` as you) | Everything it could before, except the client ops above, which answer `client_required`. |
| Paired device over remote ops | No `clients.*` or `bindings.*` op at all (threat model F9). |

A client works in the library it registered in unless it names another, and
cannot target another device with the `device` field. It cannot read daemon
logs or shut the daemon down. Its event subscription carries only events about
that client, such as its own consent prompts and its revocation, plus the
refetch signal.

## Consent

A root is approved per client, per exact path, with a mode (`read` or
`read_write`) and a Cloud flag. It covers the path and everything beneath it,
by whole path components, so `/a` covers `/a/b` and not `/ab`. Paths are
canonicalized before the comparison, so a symlink inside an approved root that
points outside it is judged by its target. `read_write` covers `read`. A
request that asks for Cloud backup needs a root approved with Cloud.

`ops::clients::gate::check` is the one function an op calls before it acts on
folders for a client. When a root is not covered it creates nothing, opens one
prompt for every uncovered root in the request, raises
`ClientConsentRequested` for the app, and fails with `consent_required` and the
prompt id. A retry of the same request while the prompt waits gets the same
id. `clients.prompts.get` lets the client poll it.

You answer with `clients.prompts.decide`, root by root, in the app or with
`sd client approve <prompt_id>` and `sd client deny <prompt_id>`. A verdict is
final. To take back an approval, revoke the root with `clients.roots.revoke`.
Limits:

- A prompt waits 10 minutes, then expires.
- A client may have at most 5 prompts waiting.
- A root you denied is refused without a new prompt for 60 seconds, counted
  from your latest decision on that prompt, even if other roots on it still
  wait.

Nothing turns prompting off. There is no "always allow" setting, flag or
variable.

### Approval at registration

`clients.register` takes `preapprove`, a list of exact roots approved
read-write without Cloud. `sd client add --preapprove <path>` and
`sd client approve` refuse unless stdin is a terminal and you type `yes`.
These checks live in the CLI. A process that holds `rpc.secret` can call
`clients.register` or `clients.prompts.decide` directly, which is the same
reach it already has over every op. Every registration raises
`ClientRegistered`, so the app can tell you about it.

## Revocation

`clients.revoke` sets the client's revocation time, revokes its roots, and
raises `ClientRevoked`. The daemon closes every open connection of that
client when it sees the event, and refuses the credential from then on.
`clients.roots.revoke` withdraws one root; the next request under it prompts
again. Both release the client's bindings under what was withdrawn
(`agent-bindings.md`). They also call a grant hook that does nothing until
binding grants exist.

## Ops

| Op | Kind | Caller |
| --- | --- | --- |
| `clients.register` | library action | owner |
| `clients.list` | library query | owner |
| `clients.revoke` | library action | owner |
| `clients.roots.revoke` | library action | owner |
| `clients.prompts.list` | library query | owner |
| `clients.prompts.decide` | library action | owner |
| `clients.prompts.get` | library query | owner, or the client for its own prompts |
| `clients.whoami` | library query | client |

## Storage

Library migration `m20261129_000002_create_clients` adds three tables to
`library.db`: `client` (name, harness, credential hash, registration,
last use, revocation), `client_root` (client, canonical path, mode, Cloud flag,
`install` or `prompt`, revocation) and `consent_prompt` (client, the roots as
JSON with their verdicts, state, expiry). `m20261129_000003` renames the grant
audit's `client` column, which holds a network address, to `client_addr`.

## Tests

- `core/tests/client_auth_test.rs`: the feature switch, registration, the
  credential on the connection, `forbidden` and `client_required`, refusal of
  wrong, malformed and sibling-field lines, revocation closing an open stream,
  and no credential in the log.
- `core/tests/client_consent_test.rs`: pre-approved roots, one prompt per
  request, partial approval and the denial backoff, mode and Cloud coverage,
  whole components and symlinks, prompt visibility per client, withdrawing a
  root, the prompt cap, and a revoked client.
