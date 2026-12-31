# Agent Access Threat Model

> Status: Design position, 2026-11-19, revised 2026-11-30 for writable grants and writable thin mounts. Required before the agent MCP endpoint listens on any address other than loopback.
> Companions: `docs/core/design/shares-and-remote-libraries.md` (the grant record), `docs/core/design/mounts.md` (the loopback share), `docs/cli/mcp.mdx` (`sd mcp` over stdio)

An agent grant lets a program you do not run reach one folder on one node for
a limited time, to read it or, with a writable grant, to change it. This
document names who can reach each daemon surface today, what each surface
trusts, where a write can come from, and what the HTTP MCP endpoint has to do
before it may bind beyond loopback. It ends with the checklist that endpoint
must pass.

Scope is every grant: list, stat, read, glob, grep, search and content search
inside a grant root, and the write tools (`write_file`, `make_dir`, `move`,
`delete`, `set_mode`) that a writable grant adds. The write path itself is
specified in `agent-writes.md`. Writable thin mounts (`sd mount`) are in scope
because every mount write becomes one of those tool calls (F8).

## Actors

| Actor | What it can do | Trust |
| --- | --- | --- |
| Local user | Owns the OS account the daemon runs as. | Full. |
| Local process as that user | Anything the user can do, including connect to every loopback port and read the data directory. A coding agent with a shell is one of these. | Full. A grant does not constrain it. |
| Other OS account or container on the host | Connect to loopback ports. On a NAS or shared Linux host this is a real actor. | Should be none. Today it gets full access (F1). |
| Web page in the user's browser | Send HTTP to any loopback port, rebind its own DNS name to 127.0.0.1. Cannot read responses without CORS or a rebind. | None. |
| Paired device | Run registered ops on this daemon over remote ops, and read every attached source over byterange. Authenticated by its Iroh node key. It cannot mint, extend or revoke a grant, undo or restore a change, restore or delete a library, reset all data, supervise processes, install software, or write through a grant unless the owner opted that device in (F9). | High. Pairing is the trust boundary, and it does not lend this device's grants. |
| Agent holding a grant | Call the curated MCP tools with a bearer token. Assume its prompt can be steered by the files it reads and that its token can leak. | Only the grant: one subtree, read or read and write, until expiry or revocation. |
| Network attacker | Reach any non-loopback listener, observe plaintext, replay what it observes, flood. | None. |

The line that matters: a grant constrains an agent that holds only the token.
It does not constrain an agent that runs on the same account with a shell,
because that agent can call RPC on 6969 or run `sd mcp` and get the whole
registry. Docs and the app must not present grants as a sandbox for local
agents.

## What each surface trusts today

| Surface | Bind | Authentication | Reach |
| --- | --- | --- | --- |
| RPC (`core/src/infra/daemon/rpc.rs`) | TCP `127.0.0.1:6969`; named instances on 6970 to 7969 | Per-daemon secret from `rpc.secret` in the data directory, first line of every connection | Every op in the registry, `Shutdown`, and remote ops on every paired device through the `device` field |
| `sd mcp` (`apps/cli/src/domains/mcp.rs`) | stdio, forwards to RPC | None of its own | The whole registry as tools, destructive actions included |
| WebDAV share (`core/src/service/mounts/webdav.rs`) | `127.0.0.1:7764` or ephemeral | None; Host must be a loopback authority, CORS only for Tauri and loopback origins | Read access to every attached source, local and replicated |
| SMB share (`core/src/service/mounts/smb.rs`) | `127.0.0.1`, ephemeral port | One user, random password per start, or `SD_MOUNT_SMB_PASSWORD` | Same as WebDAV |
| NFS mount (`core/src/service/mounts/nfs/`) | `127.0.0.1`, two ephemeral ports per mount (the front and nfsserve behind it) | A random export path per mount, honored for one MOUNT, and file handles tagged with a per-mount key | Read access to what the mount shows: every source, or the one folder a grant lends. A writable thin mount (F8) also takes writes, which it sends to the node as write tool calls |
| Agent HTTP endpoint (`core/src/service/agent_mcp/`) | Off by default; `127.0.0.1` when on, or one explicit address with TLS | Grant token from `Authorization: Bearer` | The curated tools under `/mcp` and the REST routes under `/v1/spaces`, limited to the grant. Writes only for a direct local request (see "Where a write can come from") |
| Thin mount client (`sd mount`, `core/src/service/mounts/client/`) | A local FUSE or NFS mount of a remote space, reached over the agent HTTP endpoint | The grant token it was given | What the grant lends. Writes only when the node is on loopback and offers them (F8) |
| byterange (`core/src/service/network/protocol/byterange.rs`) | Iroh QUIC | Paired node key | Stat, ranged reads (8 MiB per request), snapshots and database exports of attached sources. Paths in Spacedrive's own folders are not served |
| remote ops (`core/src/service/network/protocol/remote_ops.rs`) | Iroh QUIC | Paired node key | The actions the peer policy lists as allowed, every query outside its guarded prefixes (F9), and the log stream |
| `sd-server` (`apps/server/src/main.rs`) | `127.0.0.1:8080` by default; `SD_HOST` widens it | HTTP Basic from `SD_AUTH`; release builds refuse to start without it unless set to `disabled` | `/rpc` proxies the whole registry, plus sidecars, thumbnails, extension bundles and the share |

### Findings

- F1. RPC trusts any process that can open a TCP connection to loopback, on any
  OS account. There is no Unix socket and no per-connection secret, although
  `AGENTS.md` describes the transport as Unix domain sockets. Because the
  request envelope carries `device`, a local process on one node can also run
  ops on every paired node.
  Fixed: at start the daemon writes 32 random bytes, hex encoded, to
  `rpc.secret` in its data directory with mode `0600` (on Windows the file
  inherits the data directory's ACL), and serves a connection only after its
  first line is `{"auth":"<secret>"}`. Anything else gets one `SecurityError`
  line and the connection closes. The secret changes on every start, and
  clients read the file for each connection. `core/src/infra/daemon/auth.rs`
  holds it; `core/tests/rpc_security_test.rs` checks that a request without
  it, with a wrong one, or an unauthenticated `Shutdown` is refused.
- F2. When a request line fails to parse, `rpc.rs` logs the raw line at error
  level. Anything secret sent on a malformed line ends up in `daemon.log`.
  Fixed: the daemon logs the error's kind, position and the line's length,
  never the line, and the desktop app logs a proxied request's kind and method
  only. `core/tests/rpc_security_test.rs` checks the log after malformed lines
  that carry a token and a password.
- F3. byterange's `authorize_path` rejects `..` and checks `starts_with` on
  the raw path, then calls `File::open`, which follows symlinks. A symlink
  inside a source that points outside it is read through. Today only paired
  devices can send these requests, so this is a containment gap, not an open
  hole. A grant check built the same way would be an open hole. Fixed: every
  peer path now opens through `common::contain::open_beneath`, which resolves
  it beneath the source root's handle (`openat2` with `RESOLVE_BENEATH` on
  Linux) and refuses a link that leaves the root, and reads go through that
  handle. Thumbnail asks are checked the same way, but the bake reopens by path.
- F4. The SMB mount URL, password included, is logged at info on every start.
  The password is also accepted from an environment variable, which other
  processes of the same user can read. Fixed: the daemon logs the share
  address with its login masked, and its log writer masks the login of any
  URL a record carries. `mounts.status` hands the login only to a client that
  presents the RPC secret. The environment variable stays: a process of the
  same user can already read the data directory, `rpc.secret` included.
  `core/tests/rpc_security_test.rs` checks the log after the share starts.
  Job records mask credential fields of the action input that started them,
  and no log record carries the string a cookie key is derived from.
- F5. `sd-server` listens on all interfaces by default over plain HTTP. Basic
  credentials cross the network on every request, and failed logins are not
  rate limited. It is the one surface already exposed to a network, and it
  exposes more than any grant would. Fixed: `sd-server` binds `127.0.0.1`
  unless `SD_HOST` or `--host` says otherwise and warns when it binds beyond
  loopback. `apps/server/src/login_limit.rs` answers 429 with `Retry-After` for
  5 minutes after 20 failed logins per TCP peer address (IPv6 per /64) in a
  minute, correct credentials included.
- F6. The RPC line protocol happens to refuse browsers: an HTTP request's first
  line is not JSON, so the connection closes before dispatch. Nothing tests
  this, and nothing keeps a future change from adding an HTTP mode. Now
  tested: an HTTP request is refused by the secret check before any dispatch
  (`rpc_security_test`).
- F7. NFSv3 has no authentication. The server believes whatever user id a
  call claims, and the mount table that every local user can read shows the
  mount's source. With the export at `/` and nfsserve's handles (a generation
  number from the start time and the file id, with the root always id 1), any
  local user could MOUNT the port, or forge the root handle without asking,
  and read what an `sd mount` or `sd-cli nfs mount` shows.
  Fixed: each mount's server takes a random 128-bit export path, used only in
  the mount command and never logged. The front port answers the MOUNT program
  itself, so nfsserve never sees the path. MNT returns the root handle for the
  first call that names the path and refuses every later one, so the path that
  stays in the mount table is spent. EXPORT and DUMP list nothing. Every file
  handle is the file id followed by a 16-byte BLAKE3 tag keyed with a
  per-mount secret. A handle with a wrong tag gets `NFS3ERR_STALE`, and one of
  the wrong shape gets `NFS3ERR_BADHANDLE`, on both the front port and the
  nfsserve port behind it. That port is reachable on loopback too, and
  nfsserve's EXPORT there names its export, so the adapter refuses every path
  nfsserve's own MNT asks for. Both ports are picked by the OS, and the
  server stops when the mount ends.
  `core/tests/nfs_mount_test.rs` checks that a MOUNT for a wrong or reused
  export is refused, that MNT on the internal port is refused, that untagged and forged handles are refused, and that
  the export path reaches no log at trace level.
  What is left: the path is in the mount command's arguments while
  `mount_nfs` runs, so a local user who polls the process list in that
  window could MOUNT first. The real mount then fails and `sd mount` exits
  with an error, but that user holds the root handle until the server
  stops. A user with root on the machine can read everything anyway.
  Checking the peer's user id cannot close this gap. The kernel's NFS client
  opens the TCP connection, not the user's process, and the user id inside
  each call is whatever the client claims. macOS `LOCAL_PEERCRED` works only
  on Unix domain sockets, and `mount_nfs` speaks TCP or UDP.
  On a writable thin mount (F8) the same window grants write, not only read.
  A user who wins the race can change the granted folder through the stolen
  root handle until the server stops. Those writes still pass through the
  node's write tools, so the grant, protected files, the journal, undo and
  the authority fence all apply, but the node records them under the grant
  with nothing to tell them apart from the mounting user's own writes. This
  window was accepted for writable loopback mounts on 2026-11-29. A machine
  with local users you do not trust keeps `agent_mcp.mount_writes` off, or
  mounts over FUSE where the platform has it.
- F8. A writable thin mount (`sd mount` with `agent_mcp.mount_writes` on)
  turns ordinary file calls into agent writes. Any program of the mounting
  user can then change the granted folder through the mount, without an
  agent client, and a mount that wrote without the write tools would skip the
  grant check, protected files and the journal.
  Mitigated: mount writes are off by default. The node offers them only when
  the key is on, the grant can write, and the request is a direct local
  request: a loopback bind, a loopback Host and no proxy header, the test
  writes over the network already use. The client writes only when its URL
  names loopback and the node offers writes. A mount of a node on another
  machine stays read-only. Every mount write is a `write_file`, `make_dir`,
  `move`, `delete` or `set_mode` call on the node, so it is authorized,
  refused for protected files, journaled under the grant and undoable. File
  bytes travel through `PUT /v1/spaces/<id>/files/<path>`, which needs the
  mount header and the same checks, is capped at 64 MiB, and names the
  content hash it replaces, so a stale send cannot overwrite a newer version;
  it lands as a conflict copy instead. A create sends `If-None-Match: *`, so
  a name taken on the node in the meantime is refused, not copied. Bytes
  waiting to be sent sit in a temporary file readable only by the mounting
  user.
  The mount also writes against the space's authority epoch. It records the
  epoch `GET /v1/spaces` reports when it mounts and sends it with every
  write: as the `epoch` argument of a tool call and as `X-Spacedrive-Epoch`
  on an upload. Once authority has moved, the node refuses the write with
  409 `stale_epoch`, and from then on the mount refuses every write itself
  without asking the node: `EROFS` on FUSE and `NFS3ERR_ROFS` on NFS, as if
  remounted read-only. Reads go on. Unsent bytes a fence refused are moved
  out of the mount into the client's cache directory and kept for 24 hours,
  listed when `sd mount` exits, and never sent.
  `core/tests/agent_rest_test.rs` checks that the node refuses a mount
  upload and a mount write tool call carrying a proxy header or a foreign
  Host, and that an upload naming an old epoch is refused
  (`a_mount_upload_naming_an_old_epoch_is_refused`).
  `core/tests/mount_client_test.rs` checks that a mount is read-only while
  the key is off, that protected files are refused, that a stale write keeps
  both versions, that a mount write can be undone, and that a mount made
  under an old epoch refuses writes and keeps the unsent bytes
  (`a_mount_made_under_an_old_authority_epoch_cannot_write`).
  What is left:
  - While the key is on, any process of the mounting user that can reach the
    mount writes with the grant's authority. That user can already read the
    grant token wherever the mount got it: a token file only that user can
    read, or the environment of the mount command (`SD_GRANT_TOKEN`). The mount adds no reach a local process of that user
    lacks.
  - The fence is checked when a write is authorized, not again inside the
    write turn. A write already queued on the node when authority moves can
    still land under the old epoch.
  - The epoch is optional on the node. A mount always sends one, but any
    other caller that names none is not fenced (F10).
  - On NFS, F7's race window now reaches write.
- F9. Remote ops served a paired device every op in the registry, so a
  peer could mint a read-write grant here with `grants.create` and then write
  with it through `agent.write_file`. The HTTP endpoint's direct-local test
  never applied to this path, so "remote agent access is read-only" held for
  the endpoint and not for the node.
  Fixed: remote ops classify each method before it runs
  (`peer_access` in `remote_ops.rs`). Every action is listed there as open,
  limited, opt-in or refused, and an unlisted action is refused. Refused are
  the actions that mint, extend or revoke a grant, write with no grant
  (`files.undo`, `spaces.restore`), or administer the device rather than its
  files: libraries and their backups, settings, pairing, backup drives, mounts, processes and
  installed software. Limited actions work on the user's files and are
  refused when a path they name is in the data directory, a library folder or
  a catalog kept on a source's drive (`peer_paths.rs`). Their validate and
  preview handlers, and the queries that open a file they name, get the same
  check. Content searches refuse a scope in those folders and leave them out of
  a wider one, and a source's thumbnail sidecars are sent without theirs, and not at all while
  the source is unavailable. The agent write ops run only for a
  device the owner
  opted in under Settings, Privacy, and still need a writable grant this
  node accepts: an opaque grant minted here, or a signed grant whose issuer
  key the space's store publishes, which may have been minted on another
  device of the library (P9). Any other `agent.*`, `grants.*` or
  `processes.*` query is refused unless it is listed as a read. A peer's call runs with a session that names the peer, and the
  grant audit records its device id. `core/tests/peer_policy_test.rs` checks
  the refusals, the opt-in and the audit row; a unit test in `remote_ops.rs`
  fails when any action, or a query under those prefixes, is registered
  without a decision, and one in `byterange.rs` fails to compile when a request
  is added without being marked read-only.
  What is left: file work on the user's own files, including deletes, moves
  and copies, still runs for a paired device under pairing trust. The serving
  device enforces the policy, so a device is covered once it is upgraded.
- F10. The authority fence is opt-in for the writer. `authorize` checks the
  epoch only when the request names one, and only signed grants are retired
  when the space's epoch moves. A device that lost authority and still holds
  an opaque grant, or that writes without naming an epoch, is not fenced.
  Thin mounts always send the epoch (F8), so this gap is in the other
  callers: agent tool calls, uploads without `X-Spacedrive-Epoch`, and
  writes from a peer the owner opted in (F9). Handoff between machines depends on closing it.
  Open. The fix is a fence the node enforces: a write that names no epoch on
  a space with authority is refused, and every grant format retires when the
  epoch moves. A mount upload with no epoch is then refused too.
- F11. `sd mount` took the grant token as a command argument, `--token`,
  which other local users can read with `ps`. That broke the rule under
  "Where it must never appear" below.
  Fixed: `--token` is gone and passing it is a parse error. The token comes
  from `--token-file <path>` or from standard input with `--token-file -`.
  On Unix a token file that its group or other users can read or write is
  refused, and the mode is read from the opened file. The `SD_GRANT_TOKEN`
  environment variable still works when no file is given; only the same
  user can read a process's environment. `apps/cli/tests/mount_token_test.rs`
  checks that `--token` fails to parse, that a token file others can read is
  refused, that the environment still carries a token, and, on Linux, that a
  token piped through `--token-file -` never appears in the process
  arguments (`the_token_never_reaches_the_process_arguments`).

The WebDAV `loopback_only` middleware is the pattern to reuse: it refuses a
non-loopback Host, which stops DNS rebinding, and answers CORS only for local
origins.

## Where a write can come from

Every agent write ends in `core/src/ops/agent_write/ops.rs`, which authorizes
the call against a writable grant and takes the write lock. The question for
each surface is whether a request that did not start on this machine can get
there. A direct local request below means a loopback bind, a loopback Host
with the bound port, and none of `Forwarded`, `X-Forwarded-For`,
`X-Forwarded-Host` or `X-Real-IP`. The endpoint checks it after the grant
check, so a refused attempt is still audited, and before the tool runs.

| # | Path | Can a request from another machine write through it? | Status |
| --- | --- | --- | --- |
| P1 | MCP tool call on the agent HTTP endpoint (`agent_mcp/http.rs`) | No. A write tool answers 403 unless the request is direct local. | Held. The proxy check reads headers, so a proxy on the same host that strips them passes it. |
| P2 | REST tool call under `/v1/spaces` (`agent_mcp/rest.rs`) | No. Same check as P1. | Held. |
| P3 | Remote ops call over Iroh (`network/protocol/remote_ops.rs`) to an agent write op | Only from a paired device the owner opted in, with a writable grant this node accepts: an opaque grant minted here or a signed grant its space's store vouches for (P9). Every other peer is refused. | Fixed (F9). |
| P4 | Remote ops call to `grants.create`, `grants.extend` or `grants.revoke` | No. A peer can never call them, opted in or not. | Fixed (F9). |
| P5 | Daemon RPC with the `device` field | Only for a local process holding `rpc.secret`. It is the sending side of P3. | Held for the local boundary (F1). |
| P6 | Remote ops call to any other action (file delete, move, copy) | Yes, for a paired device, on the user's files. Spacedrive's own folders and the refused set in F9 are closed. Not specific to agents. | Pairing trust, as stated in the Actors table. |
| P7 | byterange | No. Its requests are stat, ranged reads, listings, summaries, snapshots, tiles, sidecars and database exports. | Held. A request added without being marked read-only does not compile (F9). |
| P8 | Library sync | Not through the write path. A synced record can still change grants (P9). | Held for the write path. |
| P9 | A space's store merged from another device, then a signed token used on it | A device that can write the store can publish an issuer key and mint tokens. The token works only on a node that holds the space's source root. | Held while replicas hold no source root. Merges must come only from devices of the library. |
| P10a | Mounts the daemon serves itself: FUSE and NFS of the library tree, WebDAV, SMB | No. All refuse writes. | Held. |
| P10b | Thin mount (`sd mount`) of a node on the same machine | Not from another machine. Local programs write through it when `agent_mcp.mount_writes` is on and the grant can write; each write becomes a P2 tool call or a P11 upload. | Held (F8). F7's NFS race reaches write. |
| P10c | Thin mount of a node on another machine | No. The client writes only when its URL names loopback, and the node offers mount writes only to a direct local request. | Held. Read-only. |
| P11 | Mount upload, `PUT /v1/spaces/<id>/files/<path>` | No. It needs `X-Spacedrive-Mount`, a direct local request and `agent_mcp.mount_writes` on before the body is read. It then runs as a `write_file` call, which checks the grant. | Held. A direct-local HTTP surface like P1 and P2, fenced by `X-Spacedrive-Epoch` when sent (F10). The grant is checked only after the body is read, so a local caller with a bad or read-only token can make the node buffer up to 64 MiB before the refusal. |
| P12 | `sd-server` `/rpc` proxy | Yes, for anyone with its Basic credentials. It proxies the whole registry, the agent write actions and grant ops included. | Not a peer path. Exceeds the HTTP endpoint's write rule; keep it on loopback (F5). |
| P13 | Footage exporter (`agent_mcp/footage.rs`) | Only through P1, the MCP tool that calls it, with the caller's own grant. | Held. |
| P14 | Bucket source writes (`agent_write/bucket.rs`) | Same callers as above, with conditional requests on the bucket. | No separate entry. |

A peer reaches the agent write path only through P3, and only after the
owner opts that device in. Every other remote write in this table is either
refused or runs under pairing trust (P6).

## Token theft, replay and leakage

A grant token is a bearer secret. Whoever holds it can use it until it expires
or is revoked, from anywhere that can reach the endpoint. The controls below
keep it short-lived, out of places it can leak, and useless to a passive
observer.

Format and storage:

- 32 bytes from the OS CSPRNG, base64url, with a fixed `sdg_` prefix so secret
  scanners and log filters can match it.
- The record stores SHA-256 of the token, never the token. A 256-bit random
  secret needs no slow hash. Lookup is by hash, so there is no string
  comparison to time.
- The token is shown once, in the output of `grants.create`. Every other op
  (list, extend, revoke, audit) names the grant by id. No op accepts a token as
  input except the endpoint's own verifier.

Signed tokens (`sdg_s.`, see `agent-grants.md`) differ in what a stolen copy
of a store yields and in who can check them:

- The claims are readable by anyone who holds the token: the space, the
  granted subtree, the caps and the expiry. They hold no secret. A leaked
  signed token is as dangerous as a leaked opaque one, and no more.
- The signature is Ed25519 over a domain label and the exact claims bytes,
  with a key derived from the device master key and never stored. Changing
  any byte, signing with another key, or naming a space whose store never
  published the issuer's key reads as an unknown token. Claims with unknown
  fields or another version are refused, and tokens over 4,096 bytes are
  refused before decoding.
- The space's store holds the grant, its revocation and the issuer's public
  key, never a token or a hash of one. A copy of the store lets you list the
  grants on a space but use none of them.
- Any node holding the store can verify, so the set of nodes that honour a
  token is the set holding the space's store. A replica trusts the issuer keys
  its store publishes; writing that store is already enough to change grants,
  so merges must only come from devices of the library.
- A signed token cannot be extended, since its expiry is signed. A standing
  grant lives up to 30 days and only on a workspace space, which bounds what a
  long-lived token reaches to a folder made for the agent.

Where it must never appear:

- URLs. The endpoint reads `Authorization: Bearer` only and refuses a token in
  the query string with 400, because URLs end up in proxy logs, shell history
  and browser history.
- Process arguments. `sd grant create` prints to stdout. No Spacedrive command
  takes a token as an argument, since arguments are visible to other users in
  `ps` on most systems.
- Logs. The HTTP layer must not log request headers or query strings. F2 must be
  fixed before grants ship, by logging the parse error and the line length, not
  the line. A test asserts that `daemon.log` contains no `sdg_` string after a
  create, a call and a failed call.
- MCP client configs, where possible. `--print-mcp-config` writes a config that
  reads the token from an environment variable by default, for clients that
  support that, and writes the literal token only with `--inline-token`. The
  connect docs (M2) warn that a project-level MCP config with a literal token
  is one commit away from a public repository.

Replay: a bearer token can be replayed by anyone who observes it. Over loopback
only local processes can observe it, and they already have more access than
the grant. Off loopback, the channel must be encrypted (see TLS below), so
observation needs a compromised endpoint. Lifetime is 5 minutes to 12 hours,
default 1 hour, and an extension sets a new expiry no more than 12 hours ahead.
A grant may also carry an optional allowlist of client address ranges; the
endpoint checks the TCP peer address against it. Sender-constrained tokens are
out of scope for v1; the verifier interface leaves room for them.

Revocation and expiry take effect on the next request. The verifier reads the
grant row's revocation and, for a grant in a space, the revocation assertion in
the space's store on every request, so a revocation merged from another device
is honoured as soon as the store holds it. Revocations are monotonic: no merge
order brings a revoked grant back. A tool call already
running when its grant is revoked or expires is cancelled within one second,
and an open SSE stream for that grant is closed.

## Path escape

The grant root is a source id plus a subtree inside it. Every path an agent
sends is relative to that root, and every path the endpoint returns is too.

Input rules, applied before touching the filesystem:

- Reject absolute paths, empty components, `.` and `..` components, NUL, and
  any component longer than 255 bytes.
- On Windows also reject `:` (alternate data streams), `\`, components that
  end in a dot or space, and reserved device names (`CON`, `NUL`, `COM1`).

Containment, applied after resolution:

- Never decide containment by comparing strings the agent sent. Open the root
  once per request and resolve the target beneath it, then check the real path
  of the opened handle: `openat2` with `RESOLVE_BENEATH` on Linux, `F_GETPATH`
  on macOS, `GetFinalPathNameByHandleW` on Windows. Read only through that
  handle. This closes the window where a symlink is swapped
  between the check and the open.
- Compare the handle's real path with the root's real path, both taken from the
  OS the same way. That makes case-insensitive volumes, Unicode normalization
  and macOS firmlinks (`/Users` against `/System/Volumes/Data/Users`) compare
  correctly, because both sides come back in the same spelling.
- A symlink, junction or reparse point whose target is inside the root works. One
  whose target is outside is listed as a link, refused on read, and never
  followed by stat, glob or grep.
- Walkers for list, glob and grep do not follow links and run every yielded path
  through the same check.
- Search answers from the index. Results are filtered on the record's current
  path under the grant root at query time, and a record whose path left the root
  is not returned.

Accepted risks: a hard link inside the root to a file outside it is readable,
since creating one needs write access inside the root; a volume mounted inside
the root is readable, since it is under the folder the user chose.

byterange and the grant verifier share one containment function,
`core/src/common/contain.rs`.

## Untrusted content

Every file in the grant is input to the agent, and some files will try to steer
it. Spacedrive cannot stop that. It bounds the result: a read-only grant can
disclose the subtree and nothing else, and a writable grant can also change
files in the subtree, outside protected names, with each change journaled and
undoable. No tool output carries instructions
from Spacedrive except `get_skill`. The skill text is compiled into the
binary, never read from the grant subtree. Tool descriptions are static.

## Resource exhaustion

An agent loops, retries and fans out. A grant must not be able to starve the
node, other grants or the user's own work. These are the defaults M1 adopts.
A grant may set lower limits at creation; nothing may set higher ones without a
code change.

| Limit | Default |
| --- | --- |
| Live grants per node | 64 |
| MCP sessions per grant | 4 |
| Tool calls in flight per grant | 4 |
| Tool calls in flight, whole endpoint | 32 |
| Request rate per grant | 10 per second, burst 30 |
| Request body | 64 KiB |
| Request headers | 16 KiB |
| Tool call wall clock | 30 s, then cancelled |
| `read` per call | 64 KiB or 2,000 lines by default, 1 MiB maximum |
| Bytes returned per grant | 256 MiB per hour |
| Block-read bytes per grant | 8 GiB per hour |
| `list_dir` and `glob` page | 1,000 entries |
| `glob` entries visited per call | 100,000 |
| `grep` pattern length | 1 KiB |
| `grep` compiled regex size | 1 MiB |
| `grep` text scanned per file | 1 MiB, as in X1 |
| `grep` bytes scanned per call | 1 GiB |
| `grep` matches per page | 1,000 |
| `grep` calls in flight per grant | 1 |
| `search` results per page | 100 |
| `search_content` query length | 1 KiB |
| `search_content` results per page | 200 |
| `search_semantic` query length | 1 KiB |
| `search_semantic` results per page | 100 |
| Failed authentications per client address | 20 per minute, then 429 for 5 minutes |
| Event stream | heartbeat every 15 s; closed when a write fails or stalls for 30 s, when the grant ends, or when the grant opens a fifth stream (oldest closes) |
| Idle MCP session | closed after 30 min |

The block-read budget applies only to the space endpoint's block reads
(`docs/core/design/space-endpoint.md`). Block reads count against it and
nothing else; tools, `stat`, `list` and the event stream count against the
256 MiB budget.

Exceeding a rate or byte budget answers 429 with `Retry-After`. Exceeding a
size or page limit answers a truncated result that says it was truncated and how
to continue. The regex engine is the `regex` crate, which matches in linear
time, so the size limit is the only regex control needed.

## Audit

Every request that presents a grant token is recorded in `library.db`, beside
the grant records, with: time, grant id, grant label, client address, MCP
session id, tool, grant-relative path, grep or glob pattern (first 256 bytes),
bytes returned, result (ok, denied, limited, error) and duration.

- Never recorded: the token, file contents, match text.
- Requests with an unknown token are recorded per client address as one row
  per minute with a count, so a flood cannot fill the table.
- Rate-limited requests are aggregated the same way per grant.
- The write happens before the response is sent. If it fails, the request
  answers 503. An unaudited read is not served.
- Retention is 30 days or 1 million rows, whichever comes first.
- `sd grant list` shows last use and request count; `sd grant log <id>` shows
  the rows.

## The HTTP MCP endpoint

The endpoint is a separate listener inside the daemon. It never proxies to
RPC on 6969 and has no route into the op registry, so a grant cannot reach
remote ops, the `device` field or any action.

Bind:

- Off by default. When enabled with no address it binds `127.0.0.1` only.
- `--listen <addr>` binds one explicit address. Wildcards (`0.0.0.0`, `::`)
  are refused.
- Nothing is granted by address. A request from loopback still needs a token.
  This matters when a reverse proxy on the same host forwards remote traffic to
  loopback.

TLS:

- Loopback: plain HTTP.
- Any other address: the daemon starts only with `--tls-cert` and `--tls-key`
  and serves TLS from them. Without both it refuses the address and logs why.
- Non-loopback listening is Linux and macOS only for now. On Windows, grep and
  directory listings still open by pathname rather than through contained
  handles, so the daemon refuses any non-loopback address there.
- 2026-11-27: the `--plaintext` opt-in for networks that are already
  encrypted was dropped. A WireGuard or Tailscale address needs TLS like any
  other non-loopback address.
- The documented remote setup is the endpoint on loopback behind a TLS reverse
  proxy the user already runs, such as `tailscale serve`.

Host, Origin and CORS:

- On loopback, the Host header must be `127.0.0.1`, `localhost` or `[::1]`
  with the bound port; otherwise 403. This stops DNS rebinding.
- On another address, Host must be that address or a name passed with
  `--host-name`, for reverse proxies.
- A request with an Origin header is refused with 403 unless that origin is in
  an allowlist, which is empty by default. MCP clients outside a browser send
  no Origin.
- The endpoint sends no CORS headers and answers OPTIONS with 403.
- No cookies and no Basic auth, so a browser never attaches a credential on its
  own.

Sessions and errors:

- An MCP session is bound to the grant that opened it. A session id presented
  with any other token answers 404. A session id alone authorizes nothing.
- Unknown, expired and revoked tokens get the same 401 body and a
  `WWW-Authenticate: Bearer` header.
- Error messages never include absolute host paths.

## OAuth on the HTTP endpoint

The endpoint also runs the MCP authorization flow (`docs/cli/mcp-oauth.mdx`)
so a client can connect with only the URL. The daemon is its own authorization
server. What it adds to the attack surface, and how each part is held:

- The access token is the grant token. OAuth adds no second credential that
  reaches `/mcp`, so every rule above applies to it unchanged.
- A web page cannot drive the flow. Metadata, registration, token and
  revocation requests that carry any Origin answer 403, and no CORS headers are
  sent. The consent form accepts a post only with the daemon's own Origin and
  a 256-bit request id that only the page itself holds. The page sends
  `frame-ancestors 'none'` and `X-Frame-Options: DENY`.
- The consent page is the only place a grant is minted, and only by a person
  pressing Allow. A malicious client can register and open the page, but the
  page shows its self-chosen name as unverified, shows where the browser will
  return, and needs the user to pick the folder.
- Code interception is covered by required PKCE S256, single-use codes that
  live 60 seconds, exact redirect matching (any port for a loopback redirect,
  RFC 8252), and revocation of the grant on a reused code or a wrong verifier.
- Refresh tokens are bound to their client, stored as SHA-256 and rotated on
  every use. Every spent hash is kept while its grant lives, so a replay of any
  rotated refresh token revokes the grant.
- The consent page sends `Referrer-Policy: same-origin`. With `no-referrer` a
  browser would send `Origin: null` on the form post, which the form refuses.
- Refresh never extends a grant past the lifetime the owner picked.
- Registration is unauthenticated, as RFC 7591 allows, and capped at 100
  clients with the oldest dropped first. A local process could churn it; local
  processes can already reach RPC (F1), so this adds nothing they lack.
- Logs carry client ids and grant ids, never tokens, codes or verifiers.
- Issuer and resource URLs are built from the Host header, which is already
  limited to loopback with the bound port.
- OAuth is offered on loopback listeners only. The consent page does not
  authenticate the owner, so on any other address whoever reaches it could
  mint a grant. A non-loopback listener answers 404 on every OAuth route, TLS
  or not, and remote clients use a token from `sd grant create`.

## Should RPC on 6969 stay loopback-trusted?

Yes for this release, with the trust stated correctly. It is not a blocker for
M1, because M1 does not expose RPC and grants cannot reach it. What 6969 trusts
today is every process on every account that can reach loopback, not the local
user (F1). On a single-user desktop those are close. On a NAS, a shared Linux
host or a host-networked container they are not.

Follow-up work, in order:

1. Fix F2 now, since it is small and grants make it matter. Done.
2. Add a test that an HTTP request to 6969 closes the connection without
   dispatch, so F6 stays true. Done.
3. Require a per-daemon secret on RPC: a random cookie written to a `0600` file
   in the data directory at start and sent as the first line of every
   connection. It keeps TCP, works on every platform and limits RPC to the
   daemon's own OS account. This should land before Spacedrive documents
   running a daemon on a multi-user host. Done (F1).

## Registered clients on RPC

A program that drives the daemon, such as an agent harness, can register as a
client and present an `sdc_` credential next to the RPC secret
(`agent-clients.md`). It is off by default. A credential narrows the
connection that presents it to the client ops, and those ops need one, so
every request for a folder names a client the owner approved and can revoke.
It does not narrow a connection without a credential: a process that can read
`rpc.secret` still has the whole registry, so the trust stated in the
"Actors" table is unchanged. Approval checks that need a person at a terminal
live in the CLI and are not enforced by the daemon.

## What blocks network exposure

Off by default stays the rule. Two levels of exposure need different bars.

Opt-in listening beyond loopback (`--listen`) is blocked until every M1
checklist item below passes, F2 is fixed, and this document is merged.

As of 2026-11-27 the M1 items are met, F2 is fixed, and opt-in listening is
on: a non-loopback address starts with TLS. That listening is read-only.
Writes need a direct local request, the same test OAuth uses: a loopback bind,
a loopback Host with the bound port, and no proxy header. Every other request
that needs a writable grant answers 403, after the grant check records it and
before the tool runs, until the outside security review below passes. That
covers a non-loopback listener and a loopback listener behind a proxy alike.

Exposure by default (an endpoint that listens beyond loopback without the user
choosing an address, a toggle that is on by default in the app, or relay
serving that makes a node reachable from the internet) is blocked until:

- an outside security review covers the grant verifier, the path containment
  function on all three platforms, the HTTP endpoint and the limits;
- F1 has its per-daemon secret, so a shared host is not one local hop from
  every paired device;
- F5 is resolved: `sd-server` binds loopback by default and rate limits failed
  logins.

The outside review is not required for opt-in listening on loopback or a
user-chosen overlay address with a read-only grant, because the reachable set is
the user's own devices. It is required before the first of default exposure,
relay serving, writable grants over the network, or writable mounts of a node
on another machine. Writable mounts of a node on the same machine (F8) do not
wait for it, because every write is a direct local request. The review covers
the writable mount and the upload route as well as the endpoint.

## M1 checklist

Each item needs a test or a recorded manual check in the M1 PR.

1. The endpoint is off by default, binds `127.0.0.1` when enabled without an
   address, and refuses wildcard binds.
2. A non-loopback bind starts only with `--tls-cert` and `--tls-key`.
3. The endpoint has no route into the op registry and does not connect to RPC.
4. Tokens are 32 random bytes with the `sdg_` prefix, stored as SHA-256,
   shown once, and accepted only from `Authorization: Bearer`. A token in the
   query string answers 400.
5. Unknown, expired and revoked tokens answer the same 401. A revoked or
   expired grant fails its next call, an in-flight call is cancelled within one
   second, and its SSE stream closes.
6. `daemon.log` contains no `sdg_` string after create, use, a failed call and
   a malformed RPC line (F2 fixed).
7. Host validation answers 403 to a rebinding Host on loopback; any Origin not
   in the allowlist answers 403; no CORS headers are sent; OPTIONS answers 403.
8. MCP sessions are bound to their grant; a session id with another token
   answers 404.
9. Path containment uses the handle-based check, with tests for `..`, absolute
   paths, a symlink and a directory symlink out of the root, a symlink swapped
   during a read, case-only aliases on a case-insensitive volume, a firmlink
   spelling on macOS, and Windows junctions, alternate data streams and device
   names.
10. list, glob and grep do not follow links and filter every yielded path; search
    and search_content filter by current path under the root.
11. Every limit in the table is enforced with the default value, answers 429 or
    a marked truncation, and has a test.
12. Every token-bearing request writes an audit row before responding; an audit
    write failure answers 503; tokens, contents and match text never appear in
    audit rows.
13. `get_skill` returns text compiled into the binary.
14. `--print-mcp-config` references an environment variable by default and
    writes a literal token only with `--inline-token`.
15. The connect docs say that a grant does not constrain an agent running on the
    same account with a shell.
