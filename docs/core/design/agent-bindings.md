# Bindings

A binding is the set of folders a registered client works in, such as the
worktrees an agent harness runs a task in. The client declares it under its
own idempotency key, and can then inspect it, follow the changes inside it,
and release it. Bindings need a registered client (`agent-clients.md`) and are
off with the rest of that feature until you turn on `agent_bindings.enabled`.

## Declaring

`bindings.declare` takes a key and a list of entries. Each entry names an
existing folder, a mode (`read` or `read_write`) and its policy: `backup`,
`handoff`, `git`, and the `scratch` and `carry` globs. An entry may carry a
`ref`, a stable name inside the binding.

- The key names the binding. The same key with the same entries changes
  nothing and answers the same handle with `created: false`. A changed list
  updates the binding in place, keeps its handle, and answers what was added,
  removed and changed.
- An entry continues an earlier one by `ref`, or by path when neither has a
  `ref`. A worktree that moves keeps its entry id by sending the same `ref`
  with the new path.
- Keys are per client. Two clients using one key get two bindings.
- Every check runs before anything is written. A declare that fails leaves no
  binding, entry, space or source behind.

Paths must be absolute folders. Single files are refused until copy-in for
bindings exists. `backup: "cloud"` and `handoff: true` are refused with
`cloud_required` until Cloud backup exists; `handoff` without Cloud backup is
`invalid`.

## Consent and write claims

Every entry must sit under a root you approved for the client at its mode or
above, or the declare stops at `consent_required` with a prompt
(`agent-clients.md`).

A `read_write` entry is a write claim on its folder. Another binding, from any
client, cannot claim the same folder, a folder that holds it, or one inside
it. The refusal is `path_claimed` and names only the holding client.
`read` entries claim nothing. One lock covers the check and the write, so of
many declares racing for a path exactly one wins.

Claims compare folders, not strings. Paths are canonicalized, so a symlink and
its target are one folder. Each folder's device and inode is compared with
those of every folder above the other, so a macOS firmlink or a case alias of
an ancestor still counts as that ancestor.

Claims constrain bindings only. A task or standing grant can still lend
write access to a claimed folder; whether claims should bound grants waits for
binding grants and authority epochs.

## The space behind an entry

Every entry stands on a space, because spaces are what record changes:

1. A folder inside an existing space reuses the innermost such space. Its
   settings and its visibility do not change. The space lists the client
   under `used_by`.
2. A folder in a source with no space around it gets a new hidden space in
   that source.
3. A folder no source covers gets a hidden source, tracked for it, and a
   hidden space in it.

A folder that holds existing spaces gets one hidden space of its own. The
spaces inside it keep their settings, and changes inside them still reach the
binding.

A hidden space reads file contents exactly as its source already did, so a
declare never changes what your library indexes or finds. A hidden source
reads no contents at all: it is walked and watched, so changes can be
recorded, and nothing else runs over it. A hidden space keeps changes for the
default 30 days, like any new space.

### What hidden means

Hidden spaces are left out of `spaces.list` and the sidebar, and hidden
sources out of `sources.list`. Hidden is never secret. `include_hidden: true`
lists them (`sd space list --all`, `sd source list --all`), and the
Connected apps page shows every binding (`bindings.list_all`). A space keeps
its `origin`, either `user` or the client and binding that declared it, and
its `visibility` in the source store, so both travel with the source. Stores
from before this read every space as the user's and visible.

Making a space yourself on a folder in a hidden source makes the source
visible. Tracking the folder yourself does the same.

An exported `.sdspace` carries neither origin nor visibility. An import makes
a space you own in another library, where the client and its binding do not
exist.

Agent tools leave hidden spaces below the folder they were asked about out
of `search`, `search_content`, `search_semantic`, `search_clips`, `glob`,
`grep` and `list_dir`, unless the grant is for that space. An agent lent your
home folder does not search the worktrees another client declared there. The
innermost space holding a file decides: a space of yours inside a hidden one
stays searchable, and a hidden space inside that is left out again. A path the
agent names inside a hidden space is searched, less the hidden spaces below
it. The indexed searches leave these folders out of the store query, so they
are never scored and a page is never short. `list_dir` does not list a hidden
space's folder unless a space of yours sits inside it. The REST listing that
mounts read is unchanged, so a mount still shows every folder. Your own
searches are unchanged too.

## Following changes

`bindings.events` answers the changes under a binding's entries, with paths
relative to the entry and a cursor across every entry. A change outside every
entry never reaches the binding, even inside a wider space it reuses.

- A cursor reads `<log>-<seq>`. One from another binding, from a sequence
  this binding never reached, or older than what is kept answers `reset:
  true` and the current position.
- No cursor starts at the current position with no replay.
- `wait_ms`, up to 60 seconds, holds the call until the first event or the
  timeout. The CLI's `--follow` loops on it.
- Events are kept for the shortest of 30 days and the retention of every
  space behind the binding, and at most 10,000 per binding.

## Releasing

`bindings.release` drops the binding's claims and stops its events. A hidden
space it made is removed once no other binding stands on it. A hidden source
it tracked is removed from the library once nothing stands in it. Its catalog
stays on disk, so a later declare of the folder reopens it. Files are never
touched. Releasing twice succeeds. Revoking a client, or one of its roots,
releases the bindings under what was revoked.

## Status

`bindings.status` answers the binding's state, entries and change flag. Until
authority and Cloud backup exist the epoch is 0, authority is this device, the
only backend is local, and handoff is not ready (`cloud_backup_off`).

## Errors

A refusal reads `<code>: <message>`. One that carries data ends with ` data=`
and a JSON object.

| Code | When | Data |
| --- | --- | --- |
| `invalid` | Bad shape, key, ref, glob, mode combination or library | `field` |
| `path_not_found` | The folder does not exist | `path` as sent |
| `path_claimed` | Another binding holds a write claim | `holder` |
| `cloud_required` | Cloud fields set | `fields` |
| `consent_required` | A root is not approved | `prompt_id` |
| `consent_denied`, `consent_busy`, `client_revoked` | From consent | none |
| `binding_not_found` | No such binding for this client | none |
| `limited` | More than 64 live bindings | `limit` |
| `client_required`, `unavailable` | No credential, or the feature is off | none |

## Storage

Bindings, entries and events live in the library database of the client's
library, beside the client tables. A write claim is an active `read_write`
entry of an active binding, not a row of its own, so it cannot outlive its
entry. `space.origin` and `space.visibility` live in the source store (store
schema 8).

## CLI

```
sd binding declare --key <key> [--actor <label>] --entry path=/p,mode=read_write[,ref=wt,git=auto]...
sd binding declare --key <key> --from-file <entries.json|->
sd binding release <binding>
sd binding status <binding>
sd binding events <binding> [--cursor <c>] [--follow] [--limit N]
sd binding list [--all]
```

The credential comes from the file named by `--client-token-file` or
`SD_CLIENT_TOKEN_FILE`, never from an argument.
