# Data and wire API

Part of the [React UI reference](README.md). How the client talks to the daemon, the master table of every wire method the UI calls, the ops and fields each surface reads, how media is fetched over HTTP, the events the UI listens to, and the platform calls GPUI must provide natively. This is the API surface GPUI keeps.

Replicate items are numbered `R-DATA-n` and known gaps `G-DATA-n`. Cite them in GPUI pull requests and tick the page in [PARITY.md](PARITY.md).

In the master table the hook column uses these codes: LQ useLibraryQuery, CQ useCoreQuery, NQ useNormalizedQuery, LM useLibraryMutation, CM useCoreMutation, LV useLibraryValidate, LP useLibraryPreview, EX a direct client.execute call.


## 1. Transport, envelope, auth, library selection

### Looks

The data layer itself draws nothing. It drives these visible states:

- Tauri, daemon not reachable: the whole Shell is replaced by DaemonStartupOverlay (first start) or DaemonDisconnectedOverlay (later loss). Nothing else renders and no query runs (packages/interface/src/Shell.tsx:114-150@723724b).
- Tauri, client not yet built: a full-screen "Initializing client..." pulse on bg-gray-950 (apps/tauri/src/App.tsx:227-241@723724b); a client constructor failure shows a red "Error" screen (apps/tauri/src/App.tsx:215-225@723724b).
- Web: no daemon gate. The Shell renders at once and assumes it is connected (packages/interface/src/Shell.tsx:160-178@723724b, packages/interface/src/hooks/useDaemonStatus.ts:14-21@723724b). An unreachable daemon shows up only as failed queries (HTTP 503 from /rpc, see below).

### Behavior

#### 1.1 One request becomes one JSON-RPC line

Every query, action, validate and preview goes through SpacedriveClient.execute (packages/ts-client/src/client.ts:222-270@723724b):

1. The method string decides the envelope. A string starting with "action:" is an action. "query:", "validate:" and "preview:" are reads. Anything else throws "Invalid wire method" (packages/ts-client/src/client.ts:225-232@723724b).
2. The request is a serde externally tagged enum:

~~~json
{ "Action": { "method": "action:files.copy.input", "library_id": "<uuid or null>", "payload": { ... } } }
{ "Query":  { "method": "query:files.directory_listing", "library_id": "<uuid or null>", "payload": { ... } } }
~~~

   validate: and preview: calls travel inside the Query envelope (packages/ts-client/src/client.ts:234-248@723724b). library_id is a sibling of payload, never inside it, and it is the client's current library even for core ops (packages/ts-client/src/client.ts:238, 245@723724b). The daemon ignores it for core ops (core/src/infra/daemon/rpc.rs:810-826@723724b).
3. The Rust side of the envelope is DaemonRequest in crates/sd-core-types/src/protocol.rs:10-53@723724b. It also has an optional "device" field (crates/sd-core-types/src/protocol.rs:16-23, 29-30@723724b) that forwards a call to a paired device. The React UI never sets it.
4. The response is a DaemonResponse (crates/sd-core-types/src/protocol.rs:165-183@723724b). The client accepts {"JsonOk": value} or {"json": value} as success, and {"Error": ...} or {"error": ...} as failure (packages/ts-client/src/client.ts:253-269@723724b). Daemon failures arrive as {"Error": {"OperationFailed": "<message>"}} (core/src/infra/daemon/rpc.rs:549-553, 565-568@723724b).
5. A refusal is an OperationFailed message that starts with "refused:" followed by a Validation JSON. The client throws RefusedError carrying that Validation, with message = the error-severity findings joined by "; " (packages/ts-client/src/client.ts:7-41, 260-263@723724b). Any other error throws Error("Action failed: <json>") or Error("Query failed: <json>") (packages/ts-client/src/client.ts:264-266@723724b).
6. Ping: the bare string "Ping" gets "Pong" (packages/ts-client/src/client.ts:312-322@723724b).

Method string rules, from the Rust macros (core/src/infra/wire/registry.rs:427-439@723724b):

| Rust macro | Wire string | Example |
|---|---|---|
| register_library_query! / register_core_query! | query:<name> | query:files.directory_listing |
| register_library_action! / register_core_action! | action:<name>.input | action:files.copy.input |
| register_validate! | validate:<name> | validate:files.copy |
| register_preview! | preview:<name> | preview:files.copy |

~~~rust
macro_rules! action_method { ($name:literal) => { concat!("action:", $name, ".input") }; }
macro_rules! query_method  { ($name:literal) => { concat!("query:", $name, "") }; }
~~~

The generated map WIRE_METHODS (packages/ts-client/src/generated/types.ts:9516-9822@723724b) holds the same strings in six groups: coreActions (9517), libraryActions (9569), coreQueries (9669), libraryQueries (9711), libraryValidates (9792), libraryPreviews (9807). Every entry follows the rule above (checked mechanically for all 287 entries).

Daemon dispatch order for a method (core/src/infra/daemon/rpc.rs:782-829@723724b): validate and preview tables first (they require library_id, error "Library ID required for preflight"), then library queries (require library_id), core queries, library actions (require library_id), core actions, else "Unknown method: <m>".

Payload decoding is plain serde_json::from_value of the op's Input type (core/src/infra/wire/registry.rs:32, 63, 105, 140@723724b). Unit inputs must be JSON null. Several React call sites send {} instead (see Known gaps).

#### 1.2 Transports

| Transport | Used by | Request path | Event path | Code |
|---|---|---|---|---|
| HttpTransport | web (apps/web/src/main.tsx:18@723724b) | POST {base}/rpc, JSON body = the envelope, response JSON = DaemonResponse | one shared EventSource on GET {base}/events | packages/ts-client/src/transport.ts:272-384@723724b |
| TauriTransport | desktop (apps/tauri/src/App.tsx:98-100@723724b) | invoke("daemon_request", {request}) | invoke("subscribe_to_events", {channel, eventTypes, filter}) then Tauri events on that channel | packages/ts-client/src/transport.ts:35-99@723724b |
| TcpSocketTransport | Bun/Node scripts | TCP line protocol with auth line | Subscribe line on its own TCP connection | packages/ts-client/src/transport.ts:116-262@723724b |
| UnixSocketTransport | legacy Bun | unix socket line | Subscribe line | packages/ts-client/src/transport.ts:390-468@723724b |

HttpTransport details:

- baseUrl defaults to "" so requests go to the page origin; a trailing slash is stripped (packages/ts-client/src/transport.ts:282-285@723724b).
- A non-2xx HTTP status throws Error("RPC <status> <statusText>: <body>") (packages/ts-client/src/transport.ts:294-299@723724b).
- sd-server proxies each POST /rpc to the daemon over a fresh authenticated TCP connection, writes one line, reads one line, and returns it unchanged. Daemon unreachable gives 503 "Daemon not available: ..." (apps/server/src/main.rs:523-571@723724b).

TauriTransport details:

- daemon_request opens a fresh authenticated TCP connection per call, writes the JSON line, reads one line, closes, and returns the parsed value (apps/tauri/src-tauri/src/main.rs:596-658@723724b). Errors come back as rejected invoke promises with a string.

TCP line protocol (the native client will speak this directly, like the Tauri shell does):

1. Connect to the daemon RPC address. Default 127.0.0.1:6969 (apps/server/src/main.rs:651@723724b); named instances use sd_core::infra::daemon::addr::daemon_socket_addr (apps/server/src/main.rs:644-649@723724b).
2. First line authenticates: {"auth":"<secret>"} where the secret is the trimmed contents of rpc.secret in the daemon data directory. A registered client sends {"auth":{"secret":"<secret>","client":"sdc_..."}} (packages/ts-client/src/transport.ts:129-137@723724b, core/src/infra/daemon/auth.rs:1-20@723724b). The secret changes every daemon start, so read the file for every connection (core/src/infra/daemon/auth.rs:11-12@723724b). The Rust helper is sd_client::auth::connect, re-exported at core/src/infra/daemon/auth.rs:41@723724b.
3. Then one request line, then read one response line.

#### 1.3 Library selection

- The client holds one currentLibraryId (packages/ts-client/src/client.ts:90@723724b). setCurrentLibrary(id, emitEvent=true) stores it and emits the local "library-changed" event unless emitEvent is false (packages/ts-client/src/client.ts:151-158@723724b).
- useLibraryQuery reads the id on every render, keys the cache by it, re-renders on "library-changed", and is disabled while no library is set (packages/ts-client/src/hooks/useQuery.ts:62-98@723724b). useNormalizedQuery keeps its own copy updated by "library-changed" (packages/ts-client/src/hooks/useNormalizedQuery.ts:104-118@723724b). useLibraryMutation throws "No library selected" if none (packages/ts-client/src/hooks/useMutation.ts:88-92@723724b).
- Who picks the library:
  - Tauri, Shell: DesktopStartupCoordinator takes client id, else platform.getCurrentLibraryId() (Rust app state, persisted in <data_dir>/current_library_id.txt), else the first of libraries.list. It sets it without an event, then fires action:indexing.startup.input with {force:false} once per library (packages/interface/src/Shell.tsx:43-97@723724b; apps/tauri/src-tauri/src/main.rs:391-454@723724b).
  - Tauri, popout windows: App reads platform.getCurrentLibraryId() and listens to the Tauri "library-changed" event, applying it with emit (apps/tauri/src/App.tsx:102-121@723724b).
  - Sidebar (both platforms): if libraries.list has entries and no library is current, it selects libraries[0], through platform.setCurrentLibraryId when it exists (Tauri: persists, broadcasts to every window), else client.setCurrentLibrary (packages/interface/src/components/Sidebar/index.tsx:278-292@723724b). The switcher uses the same path (packages/interface/src/components/Sidebar/index.tsx:294-305@723724b).
  - Web: nothing persists the choice. A reload falls back to libraries[0] via the Sidebar. The Settings tab is opened as /settings/<page>?library=<id> and applies it with no event (apps/web/src/main.tsx:22-47@723724b).
  - Tauri auto-switch: on a LibraryCreated event whose source is "Sync", and when the persisted store spacedrive-sync-preferences.autoSwitchOnSync (default true) is on, the app switches to it (apps/tauri/src/App.tsx:123-160@723724b; packages/ts-client/src/stores/syncPreferences.ts:12-23@723724b).
  - Tauri "no library": the shell emits library-changed with "" when the persisted library no longer exists (apps/tauri/src-tauri/src/main.rs:545-561@723724b); queries then stay disabled because "" is falsy.

#### 1.4 Cache defaults (TanStack Query)

One shared QueryClient (packages/ts-client/src/hooks/useClient.tsx:9-19@723724b): staleTime 30000 ms, gcTime 300000 ms, retry 1, refetchOnWindowFocus true, refetchOnReconnect true.

Query keys, which matter for every manual invalidation:

| Hook | Key | Code |
|---|---|---|
| useCoreQuery | [type, input] | packages/ts-client/src/hooks/useQuery.ts:34@723724b |
| useLibraryQuery | [type, libraryId, input] | packages/ts-client/src/hooks/useQuery.ts:86@723724b |
| useNormalizedQuery | ["query:" + type, libraryId, input] | packages/ts-client/src/hooks/useNormalizedQuery.ts:126-129@723724b |
| useLibraryValidate / useLibraryPreview | ["validate" or "preview", type, libraryId, input] | packages/ts-client/src/hooks/usePreflight.ts:56@723724b |

Mutations never invalidate anything by themselves (packages/ts-client/src/hooks/useMutation.ts:41-43@723724b). Every refresh after an action is either an explicit onSuccess refetch at the call site, or a daemon event.

### Source

| Part | Citation |
|---|---|
| execute, envelope, response, RefusedError | packages/ts-client/src/client.ts:7-41, 222-270@723724b |
| Library context | packages/ts-client/src/client.ts:140-214@723724b |
| subscribe / subscribeFiltered | packages/ts-client/src/client.ts:275-300@723724b |
| Transports | packages/ts-client/src/transport.ts:35-468@723724b |
| Envelope enums (Rust) | crates/sd-core-types/src/protocol.rs:10-183@723724b |
| Daemon dispatch | core/src/infra/daemon/rpc.rs:519-605, 748-829@723724b |
| Method string macros | core/src/infra/wire/registry.rs:427-439, 474-700@723724b |
| RPC secret | core/src/infra/daemon/auth.rs:1-120@723724b |
| Web client and Settings tab | apps/web/src/main.tsx:16-54@723724b |
| Tauri client | apps/tauri/src/App.tsx:94-178@723724b |
| Tauri daemon_request | apps/tauri/src-tauri/src/main.rs:595-658@723724b |
| sd-server /rpc | apps/server/src/main.rs:522-571@723724b |
| Query hooks | packages/ts-client/src/hooks/useQuery.ts@723724b, useMutation.ts, usePreflight.ts |
| QueryClient defaults | packages/ts-client/src/hooks/useClient.tsx:9-19@723724b |

### Wire ops

| Wire string | Where | Notes |
|---|---|---|
| query:libraries.list (core) | packages/interface/src/hooks/useLibraries.ts:7-12@723724b; also inside client.switchToLibrary (packages/ts-client/src/client.ts:173-176@723724b) | input {include_stats}; reads [].id, name |
| action:indexing.startup.input (library) | packages/interface/src/Shell.tsx:47-48, 83@723724b | input {force:false}; once per library on Tauri start |
| query:core.status (core, unit input) | sd-server and Tauri shell use it to learn the daemon data directory (apps/server/src/main.rs:284-300@723724b; apps/tauri/src-tauri/src/server.rs:67-82@723724b) | reads system.data_directory |
| query:mounts.status (core) | sd-server to find the share origin (apps/server/src/main.rs:263-279@723724b) | reads base_url, strips "/dav" |

### Replicate

- [ ] **R-DATA-1** Send every call as one JSON line {"Query"|"Action": {method, library_id, payload}} with library_id as a sibling of payload (section 1.1).
- [ ] **R-DATA-2** Route validate: and preview: through the Query envelope (section 1.1).
- [ ] **R-DATA-3** Build method strings exactly as query:<name>, action:<name>.input, validate:<name>, preview:<name> (section 1.1).
- [ ] **R-DATA-4** Accept JsonOk or json as success; map Error.OperationFailed starting with "refused:" to a typed refusal carrying the Validation (section 1.1).
- [ ] **R-DATA-5** Authenticate each TCP connection with {"auth":"<rpc.secret>"} read fresh per connection (section 1.2).
- [ ] **R-DATA-6** Keep one current library id; send it on every call; disable library calls while it is unset (section 1.3).
- [ ] **R-DATA-7** Pick the library in this order: already selected, persisted current_library_id.txt, first of libraries.list (section 1.3).
- [ ] **R-DATA-8** Persist the selection to <data_dir>/current_library_id.txt and broadcast it to every native window (section 1.3).
- [ ] **R-DATA-9** Fire action:indexing.startup.input {force:false} once per library after connecting (section 1.3).
- [ ] **R-DATA-10** Gate the whole UI on daemon connection; show startup vs disconnected states (section 1.1 Looks).
- [ ] **R-DATA-11** Treat a client's cache as stale after 30 s, refetch on focus and reconnect, retry a failed query once (section 1.4).
- [ ] **R-DATA-12** Never assume an action refreshes anything; do the per-site refetch or rely on events (section 1.4).

### Known gaps

- **G-DATA-1** Unit-input queries get {} from several call sites: core.status at packages/interface/src/Settings/pages/GeneralSettings.tsx:155@723724b and packages/interface/src/routes/settings/index.tsx:94@723724b; the TS type for its input is Empty = Record<string, never> (packages/ts-client/src/generated/types.ts:5, 9371@723724b). The Rust input is () (core/src/ops/core/status/query.rs:22@723724b) and decoding is serde_json::from_value (core/src/infra/wire/registry.rs:63@723724b), which accepts only null for (). Checked against the demo daemon at 723724b: `{"Query":{"method":"query:core.status","library_id":null,"payload":{}}}` returns `{"Error":{"OperationFailed":"invalid type: map, expected unit"}}`, and the same request with `"payload":null` succeeds. Those two screens get the error and render nothing for device info. GPUI sends null for unit inputs.
- **G-DATA-2** useLibraryQuery spreads options after its own enabled, so a caller passing enabled:true overrides the "no library" guard and the query throws "No library selected" (packages/ts-client/src/hooks/useQuery.ts:96-97@723724b). Do not replicate.
- **G-DATA-3** Web never persists the selected library; reload always lands on libraries[0] (packages/interface/src/components/Sidebar/index.tsx:278-292@723724b). Desktop persists. GPUI is desktop: persist.
- **G-DATA-4** get_daemon_status returns socket_addr but the Platform type expects socket_path (apps/tauri/src-tauri/src/main.rs:894-899@723724b vs packages/interface/src/contexts/PlatformContext.tsx:107-112@723724b). Harmless; nothing reads it.
- **G-DATA-5** The Tauri error and loading screens use bg-gray-950 and text-white, not theme tokens (apps/tauri/src/App.tsx:215-241@723724b). Visual area should decide.

### States to compare in the React app

- Web, daemon stopped: open / with sd-server running but the daemon killed. Shows the failed-query state (no gate on web).
- Web Settings tab: click the Settings gear in the sidebar; URL becomes /settings/general?library=<id>.


## 2. Event stream: subscription, filtering, normalized cache, reconnection

### Looks

No direct visuals. Events drive live list updates (rows appear, change, vanish), job progress bars, hot thumbnails swapping from icon to image, and the consent dialog popping up.

### Behavior

#### 2.1 Subscribe protocol

A subscription is a TCP connection whose first request line (after auth) is:

~~~json
{ "Subscribe": { "event_types": ["ResourceChanged", "ResourceChangedBatch", "ResourceDeleted", "Refresh"],
                 "filter": { "library_id": "<uuid>", "resource_type": "file",
                             "path_scope": { "Physical": { "device_slug": "...", "path": "/Users/me/Photos" } },
                             "include_descendants": false } } }
~~~

The daemon answers "Subscribed", then streams {"Event": <Event>} lines (crates/sd-core-types/src/protocol.rs:32-38, 57-71, 165-183@723724b). Empty event_types means every variant (core/src/infra/daemon/rpc.rs:290-298@723724b). To stop, the client writes "Unsubscribe" (apps/tauri/src-tauri/src/main.rs:805-820@723724b).

On Subscribe the daemon first replays buffered events that match the filter, then registers the connection for live events (core/src/infra/daemon/rpc.rs:572-605@723724b). The buffer keeps the last 5 seconds, at most 100 events (core/src/infra/daemon/event_buffer.rs:27-38@723724b). This is why every client listens before it subscribes (packages/ts-client/src/transport.ts:72-77@723724b; packages/ts-client/src/subscriptionManager.ts:89-91, 118-126@723724b).

Daemon-side filter rules (core/src/infra/daemon/rpc.rs:285-348@723724b):

1. event_types is an inclusion list by variant name.
2. "Refresh" passes every other filter.
3. resource_type must equal the event's resource_type; a non-resource event is dropped when resource_type is set.
4. path_scope uses Event::affects_path over metadata.affected_paths. Events with no metadata or an empty list pass (core/src/infra/event/mod.rs:357-375@723724b). include_descendants false means direct children only.
5. job_id narrows Job* events. library_id narrows only LibraryCreated, LibraryOpened and LibraryClosed. Resource events are not narrowed by library_id.
6. If the daemon's 1024-event bus lags, every connection that takes Refresh (or all variants) gets the bare string event "Refresh" (core/src/infra/daemon/rpc.rs:191-219@723724b).

#### 2.2 Event variants

The full union is Event at packages/ts-client/src/generated/types.ts:2425-2513@723724b. Unit variants arrive as bare JSON strings ("CoreStarted", "CoreShutdown", "Refresh"); every other variant is {"<Variant>": {...}}. Payloads use snake_case field names (core/src/infra/event/mod.rs:86@723724b).

| Variant | Payload fields |
|---|---|
| CoreStarted, CoreShutdown, Refresh | none (bare string) |
| LibraryCreated | id, name, path, source? ("Manual" / "Sync" / cloud import) |
| LibraryOpened | id, name, path |
| LibraryClosed | id, name |
| LibraryDeleted | id, name, deleted_data |
| LibraryLoadFailed | id, path, error, error_type |
| LibraryStatisticsUpdated | library_id, statistics |
| VolumeAdded | Volume |
| VolumeRemoved | fingerprint |
| VolumeUpdated | fingerprint, old_info, new_info |
| VolumeSpeedTested | fingerprint, read_speed_mbps, write_speed_mbps |
| VolumeMountChanged | fingerprint, is_mounted, state? |
| VolumeError | fingerprint, error |
| JobQueued, JobStarted | job_id, job_type, device_id |
| JobProgress | job_id, job_type, device_id, progress (0..1), message, generic_progress |
| JobCompleted | job_id, job_type, device_id, output |
| JobFailed | job_id, job_type, device_id, error |
| JobCancelled | job_id, job_type, device_id |
| JobPaused, JobResumed | job_id, device_id |
| DeviceConnected | device_id, device_name |
| DeviceDisconnected | device_id |
| SyncStateChanged | library_id, previous_state, new_state, timestamp |
| SyncActivity | library_id, peer_device_id, activity_type ({type, data}), model_type, count, timestamp |
| SyncConnectionChanged | library_id, peer_device_id, peer_name, connected, timestamp |
| SyncError | library_id, peer_device_id, error_type, message, timestamp |
| ResourceChanged | resource_type, resource, metadata? {no_merge_fields, alternate_ids, affected_paths?} |
| ResourceChangedBatch | resource_type, resources (array), metadata? |
| ResourceDeleted | resource_type, resource_id |
| ConfigChanged | field |
| ReplicationProgress | transfer |
| ClientRegistered | library_id, client_id, name |
| ClientConsentRequested | library_id, prompt_id, client_id, client_name, roots |
| ClientRevoked | library_id, client_id |
| ProxyPairingConfirmationRequired, ProxyPairingVouchingReady, Custom | see types.ts |

Resource types the daemon emits through the Identifiable registry: file, volume, device, library, layout, layout_group, layout_item, sidebar_layout, thumbnail, thumbstrip, process, navigation_focus (core/src/domain/file.rs:476@723724b, core/src/domain/volume.rs:787@723724b, core/src/domain/device.rs:1372@723724b, core/src/domain/library.rs:92@723724b, core/src/domain/layout.rs:767-772@723724b, core/src/service/thumbs/service.rs:141, 171@723724b, core/src/ops/processes/resource.rs:45@723724b, core/src/ops/navigation/focus.rs:87@723724b). I found no emitter for the "tag" or "content_kind" resource types the UI subscribes to (see Known gaps).

#### 2.3 Per-transport delivery

- Tauri: each subscribe() picks a fresh channel name core-event:<uuid>, listens on it first, then invokes subscribe_to_events with {channel, eventTypes, filter} (packages/ts-client/src/transport.ts:58-85@723724b). The Rust side opens one TCP connection per subscription, sends Subscribe with exactly those types and filter (or a default list when eventTypes is absent, apps/tauri/src-tauri/src/main.rs:29-63, 719-734@723724b), and forwards only {"Event": ...} lines to the calling window on that channel (apps/tauri/src-tauri/src/main.rs:774-784@723724b). LogMessage lines are not forwarded. Cleanup calls unsubscribe_from_events({subscriptionId}) (packages/ts-client/src/transport.ts:88-97@723724b; apps/tauri/src-tauri/src/main.rs:830-846@723724b). On window unload, cleanup_all_connections cancels every subscription (apps/tauri/src/App.tsx:173-177@723724b; apps/tauri/src-tauri/src/main.rs:848-855@723724b). Filtering is therefore server-side.
- Web: the browser opens a single EventSource on /events and shares it across every subscription to stay under the six-connection limit (packages/ts-client/src/transport.ts:272-280, 337-383@723724b). sd-server bridges it to one daemon subscription with event_types [] and filter null, i.e. everything (apps/server/src/main.rs:441-520@723724b), with a 15 s "keep-alive" comment line (apps/server/src/main.rs:457-461@723724b). HttpTransport filters client-side by variant and resource_type only (packages/ts-client/src/transport.ts:304-335@723724b). library_id, path_scope and include_descendants are not applied. The EventSource closes when the last subscriber leaves (packages/ts-client/src/transport.ts:328-334@723724b).
- TCP/Bun: one TCP connection per subscription; Subscribed acks are skipped (packages/ts-client/src/transport.ts:184-261@723724b).

#### 2.4 SubscriptionManager (multiplexing)

client.subscribeFiltered(filter, cb) goes through a per-client SubscriptionManager (packages/ts-client/src/client.ts:289-300@723724b):

- Key = JSON of {library_id, resource_type, path_scope, include_descendants (default false), event_types (default [])} (packages/ts-client/src/subscriptionManager.ts:48-56@723724b). Same key, same backend subscription, reference counted (packages/ts-client/src/subscriptionManager.ts:63-104, 151-172@723724b).
- When event_types is not given, it subscribes to ["ResourceChanged","ResourceChangedBatch","ResourceDeleted","Refresh"] (packages/ts-client/src/subscriptionManager.ts:111-116@723724b).
- The first listener is attached before transport.subscribe so replayed events are not lost (packages/ts-client/src/subscriptionManager.ts:118-126@723724b).

client.subscribe(cb) (no filter) uses DEFAULT_EVENT_SUBSCRIPTION, which lists Core, Library, Volume, Job, Device and Resource variants but not Refresh, Sync*, Config or Client* (packages/ts-client/src/event-filter.ts:32-65@723724b).

#### 2.5 useNormalizedQuery: the live cache

packages/ts-client/src/hooks/useNormalizedQuery.ts@723724b. A TanStack query plus one filtered subscription that patches the cached result in place.

Inputs: query (short name, "query:" is prepended, actions are rejected, :394-407), input, resourceType, optional pathScope, includeDescendants (default false), resourceId, enabled, select (:36-55).

Rules, in order:

1. The query is disabled until a library is set (:132-140).
2. No subscription at all when resourceType is "file" and there is no pathScope (:165-170). Library-wide file queries (recents, tag, collection, filtered, source media, search in library scope, files.alternate_instances, QuickPreview's files.by_id) are therefore never live; they rely on staleTime and focus refetch.
3. Subscribe with {resource_type, path_scope, library_id, include_descendants} and the default four variants (:209-218). An event that arrives after pathScope changed is dropped (:185-194).
4. "Refresh": schedule one invalidateQueries() for the whole cache 100 ms after the last Refresh copy (REFRESH_SETTLE_MS, :261-284, :302-311). Other string events are ignored (:314-316).
5. ResourceChanged with matching resource_type: run the resource through filterBatchResources. If it is filtered out, delete it from the cache by id (it moved out of scope). Otherwise merge (:319-342, :511-560).
6. ResourceChangedBatch with matching type: filter; if nothing survives, delete every incoming id from the cache; else merge. If the query has no data yet, seed it as {files, total_count, has_more:false} (:345-372, :567-630).
7. ResourceDeleted with matching type: remove the item whose id equals resource_id (:375-391, :637-666).

filterBatchResources (:435-502): with resourceId, keep only r.id === resourceId. With pathScope, resourceType "file" and exact mode, keep only resources whose physical path (first Physical in alternate_paths, else sd_path.Physical) has a parent directory equal to the scope path. Backslashes become "/", trailing slashes are trimmed, and the comparison lowercases both sides only when the scope looks like a Windows path (/^[a-zA-Z]:\// or "//?/").

Merging (:673-845):

- Array results: update by id, append new ones.
- Object results: if the object itself has a matching id (single-resource query such as files.by_id) deep-merge it; else take the first array field (files, volumes, tags, layouts...) and update or append by id.
- A resource whose sd_path is Content (content identification) merges into the existing row whose physical path matches its alternate_paths Physical entry. A Content resource with no alternate_paths is skipped; one with paths but no matching row is appended.
- safeMerge (:858-902): incoming wins for primitives; arrays are replaced, never concatenated; nested objects deep-merge; fields named in metadata.no_merge_fields are replaced wholesale.

#### 2.6 What each listener refreshes

| Listener | Subscribes to | Reads | Effect | Code |
|---|---|---|---|---|
| Every useNormalizedQuery | resource_type R (+path) | resource fields, resource_id | patch, delete, or full invalidate on Refresh | packages/ts-client/src/hooks/useNormalizedQuery.ts:162-254@723724b |
| useJobs (JobsProvider) | JobQueued, JobStarted, JobProgress, JobCompleted, JobFailed, JobPaused, JobResumed, JobCancelled | job_id, job_type, progress, generic_progress.{phase,current_path,message,performance.rate} | Progress patches the row in memory; state changes trigger one jobs.list refetch per 250 ms; JobCompleted sets progress to 1.0 | packages/ts-client/src/hooks/useJobs.ts:132-274@723724b |
| useJobs desktop wrapper | (same) | job_type | On completion invalidates every query keyed "media.footage.summaries"; plays a sound (copy jobs: copy sound) at most once per 5 s | packages/interface/src/components/JobManager/hooks/useJobsDesktop.ts:21-45@723724b |
| useHotThumb | resource_type "thumbnail" | rows {id, ok, source_id, version} | Updates the tile version and bumps a bake epoch so cells reload | packages/interface/src/routes/explorer/hooks/useHotThumb.ts:80-134@723724b |
| useHotThumbstrip | resource_type "thumbstrip" | ResourceChanged.resource {id, source_id, version, ok} | Marks the sheet ready | packages/interface/src/routes/explorer/hooks/useHotThumbstrip.ts:42-62@723724b |
| useSidebarLayout | resource_type "layout_item", library_id | ResourceDeleted.resource_id | Removes the item from the cached layouts.get_sidebar result | packages/interface/src/components/Sidebar/hooks/useLayouts.ts:38-110@723724b |
| useTheme | ConfigChanged | field === "theme" | Refetches config.app.get and applies preferences.theme | packages/interface/src/hooks/useTheme.ts:66-100@723724b |
| useClientEvents (Connected Apps page, ClientConsentWatcher) | ClientRegistered, ClientConsentRequested, ClientRevoked | library_id, prompt_id, client_name, roots | Invalidates clients.list, clients.prompts.list, clients.prompts.get; opens the consent dialog once per prompt_id for the current library | packages/interface/src/hooks/useClientEvents.ts:6-54@723724b; packages/interface/src/components/modals/ClientConsentModal.tsx:39-64@723724b |
| useSyncMonitor | SyncStateChanged, SyncActivity, SyncConnectionChanged, SyncError | (camelCase names, see gaps) | Activity feed state | packages/interface/src/components/SyncMonitor/hooks/useSyncMonitor.ts:78-171@723724b |
| VolumeBar | JobProgress, JobCompleted, JobFailed, JobCancelled | generic_progress, job_id | Per-volume indexing progress bar | packages/interface/src/routes/overview/VolumeBar.tsx:55-136@723724b |
| CreateLibraryModal | client.subscribe (default list) | LibraryCreated.id | Closes the dialog when the created library is announced | packages/interface/src/components/modals/CreateLibraryModal.tsx:117-140@723724b |
| Tauri App | client.subscribe | LibraryCreated.source, id | Auto-switch to a synced library | apps/tauri/src/App.tsx:123-160@723724b |

Explicit refetches outside events:

| Trigger | Refetch | Code |
|---|---|---|
| Any tag apply/unapply/create | refetchQueries for keys "query:files.directory_listing", "query:files.by_tag", "query:files.by_id", "query:tags.search" (type all) | packages/interface/src/hooks/useRefetchTagQueries.ts:12-15@723724b |
| libraries.create | invalidate "libraries.list", "core.status" | packages/interface/src/components/modals/CreateLibraryModal.tsx:161-163@723724b |
| Sidebar DnD reorder | setQueryData on ["query:layouts.get_sidebar", libraryId, {layout_id}] optimistically, revert on error | packages/interface/src/components/DndProvider.tsx:120-235@723724b |
| Folder awaiting permission | refetch files.directory_listing every 5000 ms | packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:418-430@723724b |
| PathBar popover open | paths.context refetchInterval 1000 ms | packages/interface/src/routes/explorer/components/PathBar.tsx:190-199@723724b |
| Activity feed | spaces.list and spaces.changes every 10000 ms | packages/interface/src/components/Activity/ActivityFeed.tsx:7, 43-66@723724b |
| Space history section | spaces.history every 10000 ms | packages/interface/src/components/Spaces/SpaceHistorySection.tsx:33-39@723724b |
| Pairing modal open | network.pair.status refetched every 1000 ms | packages/interface/src/components/modals/PairingModal.tsx:33-48@723724b |
| Most settings mutations | onSuccess: refetch of the page's query | packages/interface/src/Settings/useConfig.ts:20-57@723724b and the Settings pages listed in the master table |

#### 2.7 Connection state and reconnection

- Tauri connection state is pushed by the shell: "daemon-connected", "daemon-disconnected" and "daemon-starting" Tauri events (apps/tauri/src-tauri/src/main.rs:130, 143, 166, 922, 1032@723724b), plus get_daemon_status polling every 3000 ms (packages/interface/src/hooks/useDaemonStatus.ts:148-150@723724b). While disconnected the Shell unmounts everything (packages/interface/src/Shell.tsx:118-147@723724b), which tears down every subscription; reconnecting remounts and resubscribes. An individual Tauri subscription whose TCP stream closes just ends; it does not reconnect or tell the frontend (apps/tauri/src-tauri/src/main.rs:764-767, 791-794@723724b).
- Web: EventSource reconnects on its own; onerror only logs (packages/ts-client/src/transport.ts:375-380@723724b). The sd-server bridge makes a new daemon subscription per SSE connection, so the 5 s replay buffer covers short gaps. Nothing triggers a refetch after a reconnect except TanStack's refetchOnReconnect and refetchOnWindowFocus.
- ServerContext re-reads daemon status (server_url) on each "daemon-connected" (packages/interface/src/contexts/ServerContext.tsx:152-168@723724b).

### Source

| Part | Citation |
|---|---|
| Subscribe envelope and filter struct | crates/sd-core-types/src/protocol.rs:32-71@723724b |
| Daemon replay and filter | core/src/infra/daemon/rpc.rs:191-348, 572-605@723724b; core/src/infra/daemon/event_buffer.rs:18-45@723724b |
| Event union | packages/ts-client/src/generated/types.ts:2425-2513@723724b |
| Default variant list | packages/ts-client/src/event-filter.ts:32-65@723724b |
| SubscriptionManager | packages/ts-client/src/subscriptionManager.ts:35-200@723724b |
| Normalized cache | packages/ts-client/src/hooks/useNormalizedQuery.ts:99-902@723724b |
| Jobs hook | packages/ts-client/src/hooks/useJobs.ts:45-328@723724b |
| Tauri subscribe commands | apps/tauri/src-tauri/src/main.rs:660-861@723724b |
| SSE bridge | apps/server/src/main.rs:432-520@723724b |
| Daemon status hook | packages/interface/src/hooks/useDaemonStatus.ts:12-197@723724b |

### Wire ops

Events are not ops. The subscription request itself is the Subscribe line in 2.1. Web uses GET /events (SSE); Tauri uses the subscribe_to_events and unsubscribe_from_events commands; native uses the TCP Subscribe line directly.

### Replicate

- [ ] **R-DATA-13** Listen before subscribing and accept replayed events that arrive before "Subscribed" (section 2.1).
- [ ] **R-DATA-14** One backend subscription per distinct filter key, reference counted (section 2.4).
- [ ] **R-DATA-15** For every live list: subscribe {resource_type, path_scope, library_id, include_descendants:false} with the four resource variants plus Refresh (section 2.5).
- [ ] **R-DATA-16** Do not subscribe library-wide for file resources (no path scope) (section 2.5 rule 2).
- [ ] **R-DATA-17** On Refresh, refetch every active query once, 100 ms after the last Refresh (section 2.5 rule 4).
- [ ] **R-DATA-18** Apply the exact-mode parent-directory filter to file events and remove rows that move out of scope (section 2.5).
- [ ] **R-DATA-19** Merge by id; replace arrays; deep-merge objects; honour no_merge_fields; fold Content-path resources into the matching physical row (section 2.5).
- [ ] **R-DATA-20** Jobs: patch progress from JobProgress in memory; coalesce state-change refetches of jobs.list to one per 250 ms; force progress 1.0 on JobCompleted (section 2.6).
- [ ] **R-DATA-21** After any tag change, refetch directory listings, files.by_tag, files.by_id and tags.search (section 2.6).
- [ ] **R-DATA-22** Open the client consent dialog on ClientConsentRequested for the current library, once per prompt_id (section 2.6).
- [ ] **R-DATA-23** Apply theme on ConfigChanged{field:"theme"} by re-reading config.app.get (section 2.6).
- [ ] **R-DATA-24** Rebuild subscriptions after a daemon reconnect (section 2.7).

### Known gaps

- **G-DATA-6** Web drops Refresh for every normalized query: HttpTransport rejects any event whose body has no matching resource_type, and Refresh is a bare string with no body (packages/ts-client/src/transport.ts:316-322@723724b). Desktop gets it. Bug; GPUI should honour Refresh.
- **G-DATA-7** Web ignores library_id and path_scope (packages/ts-client/src/transport.ts:308-313@723724b), so every live list on web sees every file event in the daemon and depends on the client-side parent filter. Native should filter server-side like Tauri.
- **G-DATA-8** library_id never narrows resource events on the daemon either (core/src/infra/daemon/rpc.rs:326-344@723724b), so a volume or device event from another open library can merge into the current list. Known gap.
- **G-DATA-9** No "tag" or "content_kind" resource emitter exists in core (searched every Identifiable impl and register_resource! call). The subscriptions in packages/interface/src/components/Sidebar/index.tsx:248-255@723724b, packages/interface/src/components/Tags/TagSelector.tsx:49-56@723724b, packages/interface/src/routes/explorer/TagAssignmentMode.tsx:32-39@723724b and packages/interface/src/routes/file-kinds/index.tsx:72-79@723724b never receive data events. Tags stay fresh only through useRefetchTagQueries. Replicate the explicit refetch.
- **G-DATA-10** useSyncMonitor reads camelCase fields (newState, peerDeviceId, peerName, activityType) and tests 'BroadcastSent' in activityType, but the events carry snake_case fields and activity_type is {type, data} (packages/interface/src/components/SyncMonitor/hooks/useSyncMonitor.ts:79-157@723724b vs packages/ts-client/src/generated/types.ts:7827@723724b and core/src/infra/event/mod.rs:86@723724b). The live sync feed shows undefined values. Bug; do not replicate.
- **G-DATA-11** useTheme's handler does 'ConfigChanged' in event without a string guard (packages/interface/src/hooks/useTheme.ts:73-74@723724b). It only works because the filter excludes bare-string events.
- **G-DATA-12** A Tauri event subscription that loses its TCP stream ends silently (apps/tauri/src-tauri/src/main.rs:764-767@723724b). It recovers only because a daemon loss also unmounts the Shell.
- **G-DATA-13** SubscriptionManager logs every subscribe and cleanup with console.log (packages/ts-client/src/subscriptionManager.ts:72, 81, 92, 99, 158, 164, 167@723724b). Noise only.

### States to compare in the React app

- None specific. Live-update behavior is better captured as a short screen recording: open Documents, create a folder from a terminal, watch it appear.


## 3. Master table of wire methods the UI calls

### Looks

Not applicable.

### Behavior

163 distinct method strings are called from packages/interface/src and packages/ts-client/src/hooks (apps/web/src and apps/tauri/src call none directly beyond what the interface does). Every one resolves to a Rust registration; the Rust column cites the macro call. I re-read the registration line for the 34 most used methods (devices.list, files.directory_listing, sources.list, files.by_id, search.files, tags.search, volumes.list, tags.apply, tags.unapply, adapters.list, core.status, extensions.list, files.by_path, paths.context, validate/preview/action files.copy, clients.prompts.decide, config.app.update, config.library.update, files.createFolder, layouts.add_item, layouts.delete_item, sources.sync, sources.track, spaces.restore, thumbs.generate, volumes.index, and the archive, delete, extract, flatten, merge, organize previews). The rest come from the same mechanical scan of register_*! calls.

Method strings are built by the hooks from WIRE_METHODS (packages/ts-client/src/hooks/useQuery.ts:31, 70@723724b; packages/ts-client/src/hooks/useMutation.ts:39, 84@723724b; packages/ts-client/src/hooks/usePreflight.ts:30, 51@723724b) or prefixed by useNormalizedQuery (packages/ts-client/src/hooks/useNormalizedQuery.ts:394-407@723724b). Two call sites hardcode the string: action:thumbs.request.input (packages/interface/src/routes/explorer/hooks/useHotThumb.ts:58@723724b) and action:thumbstrips.request.input (packages/interface/src/routes/explorer/hooks/useHotThumbstrip.ts:84@723724b).

Input and output type names are the ts-client names in the unions at packages/ts-client/src/generated/types.ts:9209-9512@723724b. "[T]" means a JSON array of T.

Registered but not in the generated types: action:media.transcribe.input, action:media.proxies.generate.input, action:media.shots.detect.input, action:media.timeline.export.input, query:media.clips.search, query:media.footage.read, query:media.shots.list, action:files.duplicate_detection.input, action:files.validation.input. These sit behind cargo features (speech-to-text, video-shots, ...; for example core/src/ops/transcription/mod.rs:36-42@723724b, core/src/ops/media/shots/mod.rs:36-48@723724b) or are otherwise absent from the generated file; the UI does not call them. probe.preflight is test-only (core/src/infra/action/preflight.rs:321-323@723724b).

### Source

| Part | Citation |
|---|---|
| Unions | packages/ts-client/src/generated/types.ts:9209-9512@723724b |
| WIRE_METHODS | packages/ts-client/src/generated/types.ts:9516-9822@723724b |

### Wire ops

| Wire method (exact string sent) | Kind | Input type | Output type | Rust registration | Call sites (hook, path:line) |
|---|---|---|---|---|---|
| `query:actors.me` | library query | `ActorsMeInput` | `ActorsMeOutput` | `core/src/ops/actors/mod.rs:325@723724b` | LQ `packages/interface/src/components/Activity/ActivityFeed.tsx:19@723724b` |
| `query:adapters.config` | library query | `GetAdapterConfigInput` | `[AdapterConfigField]` | `core/src/ops/adapters/config/query.rs:91@723724b` | LQ `packages/interface/src/routes/sources/Adapters.tsx:201@723724b` |
| `query:adapters.list` | library query | `ListAdaptersInput` | `[AdapterInfo]` | `core/src/ops/adapters/list/query.rs:83@723724b` | LQ `packages/interface/src/hooks/useAdapterIcons.ts:9@723724b`<br>LQ `packages/interface/src/routes/sources/Adapters.tsx:20@723724b`<br>LQ `packages/interface/src/routes/sources/SourceDetail.tsx:83@723724b` |
| `query:ai.providers.list` | library query | `ListProvidersInput` | `ListProvidersOutput` | `core/src/ops/ai/ops.rs:147@723724b` | LQ `packages/interface/src/Settings/pages/ModelsSettings.tsx:400@723724b`<br>LQ `packages/interface/src/components/Footage/FootageSection.tsx:52@723724b` |
| `query:clients.list` | library query | `ListClientsInput` | `ListClientsOutput` | `core/src/ops/clients/list.rs:63@723724b` | LQ `packages/interface/src/Settings/pages/ConnectedAppsSettings.tsx:90@723724b` |
| `query:clients.prompts.get` | library query | `GetPromptInput` | `Prompt` | `core/src/ops/clients/prompts.rs:89@723724b` | LQ `packages/interface/src/components/modals/ClientConsentModal.tsx:72@723724b` |
| `query:clients.prompts.list` | library query | `ListPromptsInput` | `ListPromptsOutput` | `core/src/ops/clients/prompts.rs:145@723724b` | LQ `packages/interface/src/Settings/pages/ConnectedAppsSettings.tsx:91@723724b` |
| `query:config.library.get` | library query | `GetLibraryConfigQueryInput` | `LibrarySettingsOutput` | `core/src/ops/config/library/get.rs:132@723724b` | LQ `packages/interface/src/Settings/useConfig.ts:49@723724b`<br>LQ `packages/interface/src/routes/explorer/components/AddToLibraryModal.tsx:356@723724b` |
| `query:devices.list` | library query | `ListLibraryDevicesInput` | `[Device]` | `core/src/ops/devices/list/query.rs:250@723724b` | NQ `packages/interface/src/components/Inspector/variants/FileInspector.tsx:1112@723724b`<br>NQ `packages/interface/src/components/JobManager/renderers/FileCopyRenderer.tsx:126@723724b`<br>NQ `packages/interface/src/components/Sidebar/index.tsx:228@723724b`<br>NQ `packages/interface/src/components/TabManager/TabDefaultsSync.tsx:16@723724b`<br>LQ `packages/interface/src/routes/explorer/components/AddToLibraryModal.tsx:374@723724b`<br>NQ `packages/interface/src/routes/explorer/context.tsx:738@723724b`<br>NQ `packages/interface/src/routes/explorer/hooks/useVirtualListing.ts:60@723724b`<br>NQ `packages/interface/src/routes/overview/DevicePanel.tsx:86@723724b`<br>NQ `packages/interface/src/routes/sources/index.tsx:44@723724b` |
| `query:extensions.models` | library query | `ExtensionModelsInput` | `ExtensionModelsOutput` | `core/src/ops/extensions/models.rs:124@723724b` | EX `packages/interface/src/routes/extension/index.tsx:82@723724b` |
| `query:files.alternate_instances` | library query | `AlternateInstancesInput` | `AlternateInstancesOutput` | `core/src/ops/files/query/alternate_instances.rs:102@723724b` | NQ `packages/interface/src/components/Inspector/variants/FileInspector.tsx:1099@723724b` |
| `query:files.by_id` | library query | `FileByIdQuery` | `File` | `core/src/ops/files/query/file_by_id.rs:68@723724b` | LQ `packages/interface/src/components/Inspector/Inspector.tsx:204@723724b`<br>NQ `packages/interface/src/components/Inspector/variants/FileInspector.tsx:95@723724b`<br>NQ `packages/interface/src/components/QuickPreview/QuickPreview.tsx:91@723724b`<br>NQ `packages/interface/src/components/QuickPreview/QuickPreviewFullscreen.tsx:64@723724b`<br>LQ `packages/interface/src/components/QuickPreview/QuickPreviewModal.tsx:27@723724b`<br>NQ `packages/interface/src/components/QuickPreview/QuickPreviewOverlay.tsx:27@723724b` |
| `query:files.by_path` | library query | `FileByPathQuery` | `File` | `core/src/ops/files/query/file_by_path.rs:82@723724b` | LQ `packages/interface/src/components/modals/FileOperationModal.tsx:98@723724b`<br>LQ `packages/interface/src/components/modals/FileOperationModal.tsx:108@723724b`<br>EX `packages/interface/src/routes/explorer/views/SearchView/ContentHits.tsx:195@723724b` |
| `query:files.by_tag` | library query | `GetFilesByTagInput` | `GetFilesByTagOutput` | `core/src/ops/tags/files_by_tag.rs:128@723724b` | NQ `packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:253@723724b`<br>EX `packages/interface/src/routes/extension/index.tsx:98@723724b` |
| `query:files.content_kind_stats` | library query | `ContentKindStatsInput` | `ContentKindStatsOutput` | `core/src/ops/files/query/content_kind_stats.rs:104@723724b` | NQ `packages/interface/src/routes/file-kinds/index.tsx:72@723724b` |
| `query:files.directory_listing` | library query | `DirectoryListingInput` | `DirectoryListingOutput` | `core/src/ops/files/query/directory_listing.rs:807@723724b` | NQ `packages/interface/src/components/QuickPreview/DirectoryPreview.tsx:12@723724b`<br>NQ `packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:293@723724b`<br>NQ `packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:58@723724b`<br>NQ `packages/interface/src/routes/explorer/views/ColumnView/Column.tsx:134@723724b`<br>NQ `packages/interface/src/routes/explorer/views/ColumnView/ColumnView.tsx:188@723724b`<br>NQ `packages/interface/src/routes/explorer/views/ColumnView/ColumnView.tsx:239@723724b`<br>NQ `packages/interface/src/routes/explorer/views/KnowledgeView.tsx:90@723724b`<br>NQ `packages/interface/src/routes/explorer/views/SizeView/SizeView.tsx:344@723724b` |
| `query:files.media_listing` | library query | `MediaListingInput` | `MediaListingOutput` | `core/src/ops/files/query/media_listing.rs:214@723724b` | NQ `packages/interface/src/routes/explorer/views/MediaView/MediaView.tsx:71@723724b` |
| `query:files.sidecars` | library query | `FileSidecarsInput` | `FileSidecarsOutput` | `core/src/ops/files/query/sidecars.rs:184@723724b` | LQ `packages/interface/src/components/Inspector/variants/FileInspector.tsx:923@723724b`<br>LQ `packages/interface/src/components/QuickPreview/ContentRenderer.tsx:77@723724b` |
| `query:files.trash_list` | library query | `TrashListInput` | `TrashListOutput` | `core/src/ops/files/trash_view/list.rs:116@723724b` | LQ `packages/interface/src/routes/trash/index.tsx:20@723724b` |
| `query:grants.list` | library query | `ListGrantsInput` | `ListGrantsOutput` | `core/src/ops/grants/list.rs:70@723724b` | LQ `packages/interface/src/components/modals/GiveToAgentModal.tsx:98@723724b` |
| `query:jobs.get_copy_metadata` | library query | `CopyMetadataQueryInput` | `CopyMetadataOutput` | `core/src/ops/jobs/copy_metadata/query.rs:105@723724b` | LQ `packages/interface/src/components/JobManager/components/CopyJobDetails.tsx:25@723724b` |
| `query:jobs.list` | library query | `JobListInput` | `JobListOutput` | `core/src/ops/jobs/list/query.rs:79@723724b` | EX `packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:219@723724b`<br>LQ `packages/ts-client/src/hooks/useJobs.ts:96@723724b` |
| `query:layouts.get_sidebar` | library query | `SidebarLayoutQueryInput` | `SidebarLayout` | `core/src/ops/layouts/get_sidebar/query.rs:193@723724b` | NQ `packages/interface/src/components/Sidebar/hooks/useLayouts.ts:26@723724b` |
| `query:layouts.list` | library query | `LayoutsListQueryInput` | `LayoutsListOutput` | `core/src/ops/layouts/list/query.rs:64@723724b` | NQ `packages/interface/src/components/Sidebar/hooks/useLayouts.ts:14@723724b` |
| `query:libraries.info` | library query | `LibraryInfoQueryInput` | `Library` | `core/src/ops/libraries/info/query.rs:149@723724b` | NQ `packages/interface/src/routes/overview/index.tsx:19@723724b` |
| `query:media.footage.capabilities` | library query | `FootageCapabilitiesInput` | `FootageCapabilities` | `core/src/ops/media/footage/capabilities.rs:72@723724b` | LQ `packages/interface/src/components/Footage/useFootage.ts:48@723724b` |
| `query:media.footage.status` | library query | `FootageStatusInput` | `FootageStatusOutput` | `core/src/ops/media/footage/status.rs:102@723724b` | LQ `packages/interface/src/components/Footage/FootageSection.tsx:43@723724b` |
| `query:media.footage.summaries` | library query | `FootageSummariesInput` | `FootageSummariesOutput` | `core/src/ops/media/footage/summaries.rs:175@723724b` | EX `packages/interface/src/components/Footage/useFootage.ts:178@723724b` |
| `query:media.sidecars` | library query | `MediaSidecarsInput` | `MediaSidecarsOutput` | `core/src/ops/media/sidecars.rs:161@723724b` | LQ `packages/interface/src/components/Footage/FootageSection.tsx:48@723724b`<br>LQ `packages/interface/src/components/QuickPreview/useMediaSidecars.ts:13@723724b` |
| `query:paths.context` | library query | `PathContextInput` | `PathContextOutput` | `core/src/ops/paths/mod.rs:379@723724b` | LQ `packages/interface/src/routes/explorer/SearchToolbar.tsx:71@723724b`<br>LQ `packages/interface/src/routes/explorer/components/PathBar.tsx:190@723724b`<br>LQ `packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:63@723724b` |
| `query:paths.system_folders` | library query | `SystemFoldersInput` | `SystemFoldersOutput` | `core/src/ops/paths/mod.rs:380@723724b` | LQ `packages/interface/src/components/Sidebar/index.tsx:216@723724b`<br>LQ `packages/interface/src/routes/explorer/components/AddToLibraryPicker.tsx:88@723724b` |
| `query:redundancy.summary` | library query | `RedundancySummaryInput` | `RedundancySummaryOutput` | `core/src/ops/redundancy/summary/query.rs:41@723724b` | LQ `packages/interface/src/routes/redundancy/compare.tsx:52@723724b`<br>LQ `packages/interface/src/routes/redundancy/index.tsx:27@723724b` |
| `query:search.content` | library query | `ContentSearchInput` | `ContentSearchOutput` | `core/src/ops/search/content/query.rs:164@723724b` | EX `packages/interface/src/routes/explorer/hooks/useContentSearch.ts:122@723724b` |
| `query:search.files` | library query | `FileSearchInput` | `FileSearchOutput` | `core/src/ops/search/query.rs:123@723724b` | NQ `packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:209@723724b`<br>NQ `packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:221@723724b`<br>NQ `packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:232@723724b`<br>EX `packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:469@723724b`<br>NQ `packages/ts-client/src/hooks/useSearchFiles.ts:144@723724b` |
| `query:search.semantic` | library query | `SemanticSearchInput` | `SemanticSearchOutput` | `core/src/ops/search/semantic/query.rs:188@723724b` | EX `packages/interface/src/routes/explorer/hooks/useSemanticSearch.ts:100@723724b` |
| `query:search.semantic.status` | library query | `SemanticStatusInput` | `SemanticStatusOutput` | `core/src/ops/search/semantic/status.rs:73@723724b` | EX `packages/interface/src/routes/explorer/hooks/useSemanticSearch.ts:39@723724b` |
| `query:sources.get` | library query | `GetSourceInput` | `SourceInfo` | `core/src/ops/sources/get/query.rs:93@723724b` | LQ `packages/interface/src/routes/sources/SourceDetail.tsx:56@723724b` |
| `query:sources.list` | library query | `ListSourcesInput` | `[SourceInfo]` | `core/src/ops/sources/list/query.rs:197@723724b` | LQ `packages/interface/src/components/Sidebar/index.tsx:222@723724b`<br>LQ `packages/interface/src/routes/explorer/components/AddToLibraryModal.tsx:357@723724b`<br>LQ `packages/interface/src/routes/explorer/components/AddToLibraryPicker.tsx:92@723724b`<br>LQ `packages/interface/src/routes/explorer/hooks/useContentSearch.ts:64@723724b`<br>LQ `packages/interface/src/routes/explorer/hooks/useVirtualListing.ts:44@723724b`<br>LQ `packages/interface/src/routes/overview/DevicePanel.tsx:109@723724b`<br>LQ `packages/interface/src/routes/sources/index.tsx:23@723724b` |
| `query:sources.list_items` | library query | `ListSourceItemsInput` | `[SourceItem]` | `core/src/ops/sources/list_items/query.rs:105@723724b` | LQ `packages/interface/src/routes/sources/SourceDetail.tsx:62@723724b`<br>LQ `packages/interface/src/routes/sources/SourceDetail.tsx:147@723724b` |
| `query:sources.media_listing` | library query | `SourceMediaListingInput` | `SourceMediaListingOutput` | `core/src/ops/sources/media_listing/query.rs:239@723724b` | NQ `packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:279@723724b` |
| `query:sources.validate_path` | library query | `ValidateSourcePathInput` | `ValidateSourcePathOutput` | `core/src/ops/sources/validate_path/query.rs:225@723724b` | LQ `packages/interface/src/routes/explorer/components/AddToLibraryModal.tsx:365@723724b` |
| `query:spaces.changes` | library query | `SpaceChangesInput` | `SpaceChangesOutput` | `core/src/ops/spaces/changes/query.rs:250@723724b` | LQ `packages/interface/src/components/Activity/ActivityFeed.tsx:56@723724b` |
| `query:spaces.history` | library query | `SpaceHistoryInput` | `SpaceHistoryOutput` | `core/src/ops/spaces/history/query.rs:146@723724b` | LQ `packages/interface/src/components/Spaces/SpaceHistorySection.tsx:33@723724b`<br>LQ `packages/interface/src/components/Spaces/SpaceVersioning.tsx:32@723724b` |
| `query:spaces.list` | library query | `SpacesListQueryInput` | `SpacesListQueryOutput` | `core/src/ops/spaces/list/query.rs:80@723724b` | LQ `packages/interface/src/components/Activity/ActivityFeed.tsx:43@723724b`<br>LQ `packages/interface/src/components/Spaces/useSpaces.ts:6@723724b` |
| `query:spaces.snapshot.list` | library query | `SpaceSnapshotListInput` | `SpaceSnapshotListOutput` | `core/src/ops/spaces/snapshot/mod.rs:212@723724b` | LQ `packages/interface/src/components/Spaces/SpaceVersioning.tsx:36@723724b` |
| `query:sync.activity` | library query | `GetSyncActivityInput` | `GetSyncActivityOutput` | `core/src/ops/sync/get_activity/action.rs:116@723724b` | LQ `packages/interface/src/components/SyncMonitor/hooks/useSyncCount.ts:8@723724b`<br>LQ `packages/interface/src/components/SyncMonitor/hooks/useSyncMonitor.ts:24@723724b` |
| `query:tags.search` | library query | `SearchTagsInput` | `SearchTagsOutput` | `core/src/ops/tags/search/query.rs:60@723724b` | NQ `packages/interface/src/components/Sidebar/index.tsx:248@723724b`<br>NQ `packages/interface/src/components/Tags/TagSelector.tsx:49@723724b`<br>LQ `packages/interface/src/routes/explorer/SearchToolbar.tsx:249@723724b`<br>NQ `packages/interface/src/routes/explorer/TagAssignmentMode.tsx:32@723724b`<br>EX `packages/interface/src/routes/extension/index.tsx:91@723724b` |
| `query:volumes.list` | library query | `VolumeListQueryInput` | `VolumeListOutput` | `core/src/ops/volumes/list/query.rs:227@723724b` | LQ `packages/interface/src/routes/explorer/components/AddToLibraryModal.tsx:361@723724b`<br>LQ `packages/interface/src/routes/explorer/components/AddToLibraryPicker.tsx:201@723724b`<br>NQ `packages/interface/src/routes/explorer/hooks/useVirtualListing.ts:50@723724b`<br>NQ `packages/interface/src/routes/overview/DevicePanel.tsx:76@723724b`<br>LQ `packages/interface/src/routes/sources/SourceDetail.tsx:89@723724b` |
| `query:cli.status` | core query | `CliStatusInput` | `CliInstallStatus` | `core/src/ops/cli/query.rs:37@723724b` | CQ `packages/interface/src/Settings/pages/GeneralSettings.tsx:71@723724b` |
| `query:config.app.get` | core query | `GetAppConfigQueryInput` | `AppConfigOutput` | `core/src/ops/config/app/get.rs:235@723724b` | CQ `packages/interface/src/Settings/useConfig.ts:20@723724b`<br>CQ `packages/interface/src/hooks/useTheme.ts:57@723724b` |
| `query:core.index_status` | core query | `IndexStatusInput` | `IndexStatus` | `core/src/ops/core/index_status/query.rs:211@723724b` | CQ `packages/interface/src/routes/analyzer/index.tsx:32@723724b`<br>CQ `packages/interface/src/routes/sources/index.tsx:39@723724b` |
| `query:core.status` | core query | `Empty` | `CoreStatus` | `core/src/ops/core/status/query.rs:172@723724b` | CQ `packages/interface/src/Settings/pages/GeneralSettings.tsx:155@723724b`<br>CQ `packages/interface/src/components/modals/SyncSetupModal.tsx:45@723724b`<br>CQ `packages/interface/src/routes/settings/index.tsx:94@723724b` |
| `query:extensions.list` | core query | `ListExtensionsInput` | `ListExtensionsOutput` | `core/src/ops/extensions/list.rs:200@723724b` | CQ `packages/interface/src/components/Sidebar/index.tsx:258@723724b`<br>CQ `packages/interface/src/hooks/useExtensionKinds.ts:14@723724b`<br>CQ `packages/interface/src/routes/extension/index.tsx:59@723724b` |
| `query:files.collection_listing` | core query | `CollectionListingInput` | `CollectionListingOutput` | `core/src/ops/files/query/collection_listing.rs:161@723724b` | NQ `packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:266@723724b` |
| `query:files.duplicates` | core query | `DuplicatesInput` | `DuplicatesOutput` | `core/src/ops/files/query/duplicates.rs:162@723724b` | CQ `packages/interface/src/routes/redundancy/duplicates.tsx:33@723724b` |
| `query:files.local_path` | core query | `LocalPathInput` | `LocalPathOutput` | `core/src/ops/files/query/local_path.rs:74@723724b` | EX `packages/interface/src/hooks/useOpenWith.ts:48@723724b` |
| `query:files.size_tree` | core query | `SizeTreeInput` | `SizeTreeOutput` | `core/src/ops/files/query/size_tree.rs:190@723724b` | CQ `packages/interface/src/routes/analyzer/index.tsx:82@723724b`<br>CQ `packages/interface/src/routes/analyzer/index.tsx:139@723724b` |
| `query:files.stream_url` | core query | `StreamUrlInput` | `StreamUrlOutput` | `core/src/ops/files/query/stream_url.rs:60@723724b` | CQ `packages/interface/src/components/QuickPreview/useOriginalUrl.ts:41@723724b` |
| `query:grants.setup` | core query | `GrantSetupInput` | `GrantSetupOutput` | `core/src/ops/grants/setup.rs:104@723724b` | CQ `packages/interface/src/components/modals/GiveToAgentModal.tsx:91@723724b` |
| `query:jobs.remote.all_devices` | core query | `RemoteJobsAllDevicesInput` | `RemoteJobsAllDevicesOutput` | `core/src/ops/jobs/remote_list/query.rs:73@723724b` | CQ `packages/interface/src/routes/overview/DevicePanel.tsx:103@723724b` |
| `query:libraries.list` | core query | `ListLibrariesInput` | `[LibraryInfo]` | `core/src/ops/libraries/list/query.rs:74@723724b` | CQ `packages/interface/src/hooks/useLibraries.ts:7@723724b` |
| `query:models.whisper.list` | core query | `ListWhisperModelsInput` | `ListWhisperModelsOutput` | `core/src/ops/models/query.rs:56@723724b` | CQ `packages/interface/src/Settings/pages/ModelsSettings.tsx:404@723724b` |
| `query:network.devices.list` | core query | `ListPairedDevicesInput` | `ListPairedDevicesOutput` | `core/src/ops/network/devices/query.rs:116@723724b` | CQ `packages/interface/src/Settings/pages/PrivacySettings.tsx:56@723724b`<br>CQ `packages/interface/src/components/modals/SyncSetupModal.tsx:62@723724b` |
| `query:network.pair.status` | core query | `PairStatusQueryInput` | `PairStatusOutput` | `core/src/ops/network/pair/status/query.rs:45@723724b` | CQ `packages/interface/src/components/modals/PairingModal.tsx:33@723724b` |
| `query:network.sync_setup.discover` | core query | `DiscoverRemoteLibrariesInput` | `DiscoverRemoteLibrariesOutput` | `core/src/ops/network/sync_setup/discovery/query.rs:146@723724b` | CQ `packages/interface/src/components/modals/SyncSetupModal.tsx:68@723724b` |
| `query:tools.list` | core query | `ToolListInput` | `ToolListOutput` | `core/src/ops/tools/list.rs:41@723724b` | CQ `packages/interface/src/Settings/pages/ServicesSettings.tsx:158@723724b` |
| `action:adapters.update.input` | library action | `UpdateAdapterInput` | `UpdateAdapterOutput` | `core/src/ops/adapters/update/action.rs:73@723724b` | LM `packages/interface/src/routes/sources/SourceDetail.tsx:104@723724b` |
| `action:ai.cloud_caption.configure.input` | library action | `ConfigureCloudCaptionInput` | `CloudCaptionStatus` | `core/src/ops/ai/ops.rs:360@723724b` | LM `packages/interface/src/Settings/pages/ModelsSettings.tsx:282@723724b` |
| `action:ai.models.delete.input` | library action | `DeleteModelInput` | `DeleteModelOutput` | `core/src/ops/ai/ops.rs:282@723724b` | LM `packages/interface/src/Settings/pages/ModelsSettings.tsx:416@723724b` |
| `action:ai.models.download.input` | library action | `DownloadModelInput` | `DownloadModelOutput` | `core/src/ops/ai/ops.rs:234@723724b` | LM `packages/interface/src/Settings/pages/ModelsSettings.tsx:415@723724b` |
| `action:clients.prompts.decide.input` | library action | `DecidePromptInput` | `Prompt` | `core/src/ops/clients/decide.rs:150@723724b` | LM `packages/interface/src/Settings/pages/ConnectedAppsSettings.tsx:138@723724b`<br>LM `packages/interface/src/components/modals/ClientConsentModal.tsx:76@723724b` |
| `action:clients.revoke.input` | library action | `RevokeClientInput` | `RevokeClientOutput` | `core/src/ops/clients/revoke.rs:105@723724b` | LM `packages/interface/src/Settings/pages/ConnectedAppsSettings.tsx:350@723724b` |
| `action:clients.roots.revoke.input` | library action | `RevokeClientRootInput` | `RevokeClientRootOutput` | `core/src/ops/clients/roots.rs:91@723724b` | LM `packages/interface/src/Settings/pages/ConnectedAppsSettings.tsx:232@723724b` |
| `action:config.library.update.input` | library action | `UpdateLibraryConfigInput` | `UpdateLibraryConfigOutput` | `core/src/ops/config/library/update.rs:266@723724b` | LM `packages/interface/src/Settings/useConfig.ts:53@723724b`<br>LM `packages/interface/src/routes/explorer/components/AddToLibraryModal.tsx:380@723724b` |
| `action:extensions.run_job.input` | library action | `RunExtensionJobInput` | `RunExtensionJobOutput` | `core/src/ops/extensions/run_job.rs:88@723724b` | LM `packages/interface/src/routes/extension/index.tsx:66@723724b` |
| `action:files.archive.input` | library action | `FileArchiveInput` | `JobReceipt` | `core/src/ops/files/archive/action.rs:48@723724b` | LM `packages/interface/src/components/modals/ArchiveModal.tsx:74@723724b` |
| `action:files.copy.input` | library action | `FileCopyInput` | `JobReceipt` | `core/src/ops/files/copy/action.rs:288@723724b` | LM `packages/interface/src/components/modals/FileOperationModal.tsx:87@723724b`<br>LM `packages/interface/src/routes/explorer/hooks/useDuplicateFiles.ts:16@723724b` |
| `action:files.createFolder.input` | library action | `CreateFolderInput` | `CreateFolderOutput` | `core/src/ops/files/create_folder/action.rs:144@723724b` | LM `packages/interface/src/routes/explorer/hooks/useEmptySpaceContextMenu.ts:11@723724b`<br>LM `packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:85@723724b` |
| `action:files.delete.input` | library action | `FileDeleteInput` | `JobReceipt` | `core/src/ops/files/delete/action.rs:58@723724b` | LM `packages/interface/src/components/modals/DeleteModal.tsx:85@723724b` |
| `action:files.extract.input` | library action | `FileExtractInput` | `JobReceipt` | `core/src/ops/files/archive/action.rs:80@723724b` | LM `packages/interface/src/components/modals/ArchiveModal.tsx:205@723724b` |
| `action:files.flatten.input` | library action | `FileFlattenInput` | `JobReceipt` | `core/src/ops/files/organize/action.rs:79@723724b` | LM `packages/interface/src/components/modals/RearrangeModal.tsx:210@723724b` |
| `action:files.link.input` | library action | `FileLinkInput` | `JobReceipt` | `core/src/ops/files/link/action.rs:62@723724b` | LM `packages/interface/src/routes/explorer/hooks/useMakeLink.ts:14@723724b` |
| `action:files.merge.input` | library action | `FileMergeInput` | `JobReceipt` | `core/src/ops/files/merge/action.rs:77@723724b` | LM `packages/interface/src/components/modals/MergeFoldersModal.tsx:76@723724b` |
| `action:files.organize.input` | library action | `FileOrganizeInput` | `JobReceipt` | `core/src/ops/files/organize/action.rs:47@723724b` | LM `packages/interface/src/components/modals/RearrangeModal.tsx:74@723724b` |
| `action:files.rename.input` | library action | `FileRenameInput` | `JobReceipt` | `core/src/ops/files/rename/action.rs:67@723724b` | LM `packages/interface/src/routes/explorer/SelectionContext.tsx:62@723724b` |
| `action:files.rename_batch.input` | library action | `FileRenameBatchInput` | `JobReceipt` | `core/src/ops/files/rename/action.rs:105@723724b` | LM `packages/interface/src/components/modals/RenameModal.tsx:86@723724b` |
| `action:files.set_attributes.input` | library action | `FileSetAttributesInput` | `JobReceipt` | `core/src/ops/files/attributes_action/action.rs:77@723724b` | LM `packages/interface/src/components/modals/AttributesModal.tsx:72@723724b` |
| `action:files.trash_empty.input` | library action | `FileTrashEmptyInput` | `TrashEmptyOutput` | `core/src/ops/files/trash_view/empty.rs:106@723724b` | LM `packages/interface/src/routes/trash/index.tsx:24@723724b` |
| `action:files.undo.input` | library action | `FileUndoInput` | `JobReceipt` | `core/src/ops/files/undo/action.rs:47@723724b` | LM `packages/interface/src/components/modals/UndoModal.tsx:57@723724b` |
| `action:grants.create.input` | library action | `CreateGrantInput` | `CreateGrantOutput` | `core/src/ops/grants/create.rs:482@723724b` | LM `packages/interface/src/components/modals/GiveToAgentModal.tsx:102@723724b` |
| `action:grants.extend.input` | library action | `ExtendGrantInput` | `ExtendGrantOutput` | `core/src/ops/grants/extend.rs:206@723724b` | LM `packages/interface/src/components/modals/GiveToAgentModal.tsx:415@723724b` |
| `action:grants.revoke.input` | library action | `RevokeGrantInput` | `RevokeGrantOutput` | `core/src/ops/grants/revoke.rs:88@723724b` | LM `packages/interface/src/components/modals/GiveToAgentModal.tsx:418@723724b` |
| `action:indexing.startup.input` | library action | `StartupIndexingInput` | `StartupIndexingOutput` | `core/src/ops/indexing/startup.rs:143@723724b` | LM `packages/interface/src/Shell.tsx:48@723724b` |
| `action:jobs.cancel.input` | library action | `JobCancelInput` | `JobCancelOutput` | `core/src/ops/jobs/control/cancel.rs:79@723724b` | LM `packages/ts-client/src/hooks/useJobs.ts:103@723724b` |
| `action:jobs.pause.input` | library action | `JobPauseInput` | `JobPauseOutput` | `core/src/ops/jobs/control/pause.rs:79@723724b` | LM `packages/ts-client/src/hooks/useJobs.ts:101@723724b` |
| `action:jobs.resume.input` | library action | `JobResumeInput` | `JobResumeOutput` | `core/src/ops/jobs/control/resume.rs:79@723724b` | LM `packages/ts-client/src/hooks/useJobs.ts:102@723724b` |
| `action:layouts.add_item.input` | library action | `AddItemInput` | `AddItemOutput` | `core/src/ops/layouts/add_item/action.rs:145@723724b` | LM `packages/interface/src/components/DndProvider.tsx:57@723724b`<br>LM `packages/interface/src/routes/explorer/components/PathBar.tsx:216@723724b` |
| `action:layouts.create.input` | library action | `LayoutCreateInput` | `LayoutCreateOutput` | `core/src/ops/layouts/create/action.rs:109@723724b` | LM `packages/interface/src/components/Sidebar/CreateLayoutModal.tsx:52@723724b` |
| `action:layouts.delete_item.input` | library action | `DeleteItemInput` | `DeleteItemOutput` | `core/src/ops/layouts/delete_item/action.rs:67@723724b` | LM `packages/interface/src/components/Sidebar/hooks/useLayoutItemContextMenu.ts:42@723724b`<br>LM `packages/interface/src/routes/explorer/components/PathBar.tsx:217@723724b` |
| `action:layouts.reorder_groups.input` | library action | `ReorderGroupsInput` | `ReorderOutput` | `core/src/ops/layouts/reorder/action.rs:101@723724b` | LM `packages/interface/src/components/DndProvider.tsx:59@723724b` |
| `action:layouts.reorder_items.input` | library action | `ReorderItemsInput` | `ReorderOutput` | `core/src/ops/layouts/reorder/action.rs:102@723724b` | LM `packages/interface/src/components/DndProvider.tsx:58@723724b` |
| `action:layouts.update_group.input` | library action | `UpdateGroupInput` | `UpdateGroupOutput` | `core/src/ops/layouts/update_group/action.rs:106@723724b` | LM `packages/interface/src/components/Sidebar/index.tsx:167@723724b` |
| `action:media.footage.export.input` | library action | `FootageExportInput` | `FootageExportOutput` | `core/src/ops/media/footage/export.rs:79@723724b` | LM `packages/interface/src/components/Footage/useFootage.ts:58@723724b` |
| `action:media.footage.run.input` | library action | `FootageRunInput` | `FootageRunOutput` | `core/src/ops/media/footage/run.rs:81@723724b` | LM `packages/interface/src/components/Footage/useFootage.ts:57@723724b` |
| `action:models.whisper.download.input` | library action | `DownloadWhisperModelInput` | `DownloadWhisperModelOutput` | `core/src/ops/models/action.rs:88@723724b` | LM `packages/interface/src/Settings/pages/ModelsSettings.tsx:419@723724b` |
| `action:sources.create.input` | library action | `CreateSourceInput` | `CreateSourceOutput` | `core/src/ops/sources/create/action.rs:87@723724b` | LM `packages/interface/src/routes/sources/Adapters.tsx:206@723724b` |
| `action:sources.delete.input` | library action | `DeleteSourceInput` | `DeleteSourceOutput` | `core/src/ops/sources/delete/action.rs:178@723724b` | LM `packages/interface/src/routes/sources/SourceDetail.tsx:103@723724b` |
| `action:sources.sync.input` | library action | `SyncSourceInput` | `JobReceipt` | `core/src/ops/sources/sync/action.rs:66@723724b` | LM `packages/interface/src/routes/sources/Adapters.tsx:207@723724b`<br>LM `packages/interface/src/routes/sources/SourceDetail.tsx:102@723724b` |
| `action:sources.track.input` | library action | `TrackSourceInput` | `TrackSourceOutput` | `core/src/ops/sources/track/action.rs:117@723724b` | LM `packages/interface/src/routes/explorer/components/AddToLibraryModal.tsx:378@723724b`<br>LM `packages/interface/src/routes/explorer/components/PathBar.tsx:204@723724b` |
| `action:spaces.create.input` | library action | `SpaceCreateInput` | `SpaceCreateOutput` | `core/src/ops/spaces/create/action.rs:112@723724b` | LM `packages/interface/src/components/Spaces/SpaceDialogs.tsx:78@723724b` |
| `action:spaces.delete.input` | library action | `SpaceDeleteInput` | `SpaceDeleteOutput` | `core/src/ops/spaces/delete/action.rs:92@723724b` | LM `packages/interface/src/components/Spaces/SpaceDialogs.tsx:171@723724b` |
| `action:spaces.history.purge.input` | library action | `SpaceHistoryPurgeInput` | `SpaceHistoryPurgeOutput` | `core/src/ops/spaces/history/purge.rs:61@723724b` | LM `packages/interface/src/components/Spaces/SpaceVersioning.tsx:250@723724b` |
| `action:spaces.restore.input` | library action | `SpaceRestoreInput` | `SpaceRestoreOutput` | `core/src/ops/spaces/restore/action.rs:260@723724b` | LM `packages/interface/src/components/Spaces/SpaceHistorySection.tsx:40@723724b`<br>LM `packages/interface/src/components/Spaces/SpaceVersioning.tsx:122@723724b` |
| `action:spaces.snapshot.create.input` | library action | `SpaceSnapshotCreateInput` | `SpaceSnapshotCreateOutput` | `core/src/ops/spaces/snapshot/mod.rs:142@723724b` | LM `packages/interface/src/components/Spaces/SpaceVersioning.tsx:120@723724b` |
| `action:spaces.snapshot.delete.input` | library action | `SpaceSnapshotDeleteInput` | `SpaceSnapshotDeleteOutput` | `core/src/ops/spaces/snapshot/mod.rs:258@723724b` | LM `packages/interface/src/components/Spaces/SpaceVersioning.tsx:121@723724b` |
| `action:spaces.update.input` | library action | `SpaceUpdateInput` | `SpaceUpdateOutput` | `core/src/ops/spaces/update/action.rs:155@723724b` | LM `packages/interface/src/components/Spaces/SpaceDialogs.tsx:168@723724b` |
| `action:tags.apply.input` | library action | `ApplyTagsInput` | `ApplyTagsOutput` | `core/src/ops/tags/apply/action.rs:132@723724b` | LM `packages/interface/src/components/Inspector/variants/FileInspector.tsx:563@723724b`<br>LM `packages/interface/src/components/Tags/TagSelector.tsx:45@723724b`<br>LM `packages/interface/src/routes/explorer/TagAssignmentMode.tsx:27@723724b` |
| `action:tags.create.input` | library action | `CreateTagInput` | `CreateTagOutput` | `core/src/ops/tags/create/action.rs:83@723724b` | LM `packages/interface/src/components/Tags/TagSelector.tsx:42@723724b` |
| `action:tags.unapply.input` | library action | `UnapplyTagsInput` | `UnapplyTagsOutput` | `core/src/ops/tags/unapply/action.rs:120@723724b` | LM `packages/interface/src/components/Inspector/variants/FileInspector.tsx:564@723724b`<br>LM `packages/interface/src/routes/explorer/TagAssignmentMode.tsx:28@723724b`<br>LM `packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:82@723724b` |
| `action:thumbs.generate.input` | library action | `ThumbnailGenerateInput` | `JobReceipt` | `core/src/ops/thumbs/generate.rs:124@723724b` | LM `packages/interface/src/routes/explorer/hooks/useEmptySpaceContextMenu.ts:12@723724b`<br>LM `packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:87@723724b` |
| `action:volumes.add_cloud.input` | library action | `VolumeAddCloudInput` | `VolumeAddCloudOutput` | `core/src/ops/volumes/add_cloud/action.rs:508@723724b` | LM `packages/interface/src/routes/explorer/components/CloudStorageSteps.tsx:172@723724b` |
| `action:volumes.eject.input` | library action | `VolumeEjectInput` | `VolumeEjectOutput` | `core/src/ops/volumes/eject/action.rs:20@723724b` | LM `packages/interface/src/components/Sidebar/hooks/useVolumeContextMenu.ts:38@723724b` |
| `action:volumes.index.input` | library action | `IndexVolumeInput` | `IndexVolumeOutput` | `core/src/ops/volumes/mod.rs:32@723724b` | LM `packages/interface/src/components/Sidebar/hooks/useLayoutItemContextMenu.ts:43@723724b`<br>LM `packages/interface/src/components/Sidebar/hooks/useVolumeContextMenu.ts:37@723724b` |
| `action:volumes.speed_test.input` | library action | `VolumeSpeedTestInput` | `VolumeSpeedTestOutput` | `core/src/ops/volumes/speed_test/action.rs:113@723724b` | LM `packages/interface/src/components/Sidebar/hooks/useVolumeContextMenu.ts:36@723724b` |
| `action:volumes.track.input` | library action | `VolumeTrackInput` | `VolumeTrackOutput` | `core/src/ops/volumes/track/action.rs:32@723724b` | LM `packages/interface/src/routes/explorer/components/AddToLibraryModal.tsx:379@723724b` |
| `action:volumes.untrack.input` | library action | `VolumeUntrackInput` | `VolumeUntrackOutput` | `core/src/ops/volumes/untrack/action.rs:24@723724b` | LM `packages/interface/src/components/Sidebar/hooks/useVolumeContextMenu.ts:35@723724b` |
| `action:cli.install.input` | core action | `CliInstallInput` | `CliInstallOutput` | `core/src/ops/cli/action.rs:52@723724b` | CM `packages/interface/src/Settings/pages/GeneralSettings.tsx:72@723724b` |
| `action:cli.uninstall.input` | core action | `CliUninstallInput` | `CliInstallStatus` | `core/src/ops/cli/action.rs:77@723724b` | CM `packages/interface/src/Settings/pages/GeneralSettings.tsx:77@723724b` |
| `action:config.app.update.input` | core action | `UpdateAppConfigInput` | `UpdateAppConfigOutput` | `core/src/ops/config/app/update.rs:503@723724b` | CM `packages/interface/src/Settings/useConfig.ts:21@723724b`<br>CM `packages/interface/src/components/modals/GiveToAgentModal.tsx:363@723724b` |
| `action:core.reset.input` | core action | `ResetDataInput` | `ResetDataOutput` | `core/src/ops/core/reset/action.rs:111@723724b` | CM `packages/interface/src/Settings/pages/GeneralSettings.tsx:162@723724b` |
| `action:device.update.input` | core action | `UpdateDeviceInput` | `UpdateDeviceOutput` | `core/src/ops/devices/update.rs:112@723724b` | CM `packages/interface/src/Settings/pages/GeneralSettings.tsx:157@723724b` |
| `action:libraries.create.input` | core action | `LibraryCreateInput` | `LibraryCreateOutput` | `core/src/ops/libraries/create/action.rs:60@723724b` | CM `packages/interface/src/components/modals/CreateLibraryModal.tsx:63@723724b` |
| `action:models.whisper.delete.input` | core action | `DeleteWhisperModelInput` | `DeleteWhisperModelOutput` | `core/src/ops/models/action.rs:137@723724b` | CM `packages/interface/src/Settings/pages/ModelsSettings.tsx:420@723724b` |
| `action:navigation.set_focus.input` | core action | `SetNavigationFocusInput` | `SetNavigationFocusOutput` | `core/src/ops/navigation/set.rs:89@723724b` | CM `packages/interface/src/routes/explorer/hooks/useNavigationFocus.ts:31@723724b` |
| `action:network.device.agent_writes.input` | core action | `DeviceAgentWritesInput` | `DeviceAgentWritesOutput` | `core/src/ops/network/agent_writes/action.rs:57@723724b` | CM `packages/interface/src/Settings/pages/PrivacySettings.tsx:60@723724b` |
| `action:network.pair.cancel.input` | core action | `PairCancelInput` | `PairCancelOutput` | `core/src/ops/network/pair/cancel/action.rs:50@723724b` | CM `packages/interface/src/components/modals/PairingModal.tsx:31@723724b` |
| `action:network.pair.generate.input` | core action | `PairGenerateInput` | `PairGenerateOutput` | `core/src/ops/network/pair/generate/action.rs:54@723724b` | CM `packages/interface/src/components/modals/PairingModal.tsx:29@723724b` |
| `action:network.pair.join.input` | core action | `PairJoinInput` | `PairJoinOutput` | `core/src/ops/network/pair/join/action.rs:82@723724b` | CM `packages/interface/src/components/modals/PairingModal.tsx:30@723724b` |
| `action:network.sync_setup.input` | core action | `LibrarySyncSetupInput` | `LibrarySyncSetupOutput` | `core/src/ops/network/sync_setup/action.rs:491@723724b` | CM `packages/interface/src/components/modals/SyncSetupModal.tsx:79@723724b` |
| `action:thumbs.request.input` | core action | `ThumbRequestInput` | `ThumbRequestOutput` | `core/src/ops/thumbs/request.rs:135@723724b` | EX `packages/interface/src/routes/explorer/hooks/useHotThumb.ts:57@723724b` |
| `action:thumbstrips.request.input` | core action | `ThumbstripRequestInput` | `ThumbstripRequestOutput` | `core/src/ops/thumbs/thumbstrip.rs:58@723724b` | EX `packages/interface/src/routes/explorer/hooks/useHotThumbstrip.ts:83@723724b` |
| `action:tools.install.input` | core action | `ToolInstallInput` | `ToolInstallOutput` | `core/src/ops/tools/install.rs:66@723724b` | CM `packages/interface/src/Settings/pages/ServicesSettings.tsx:159@723724b` |
| `validate:files.archive` | library validate | `FileArchiveInput` | `Validation` | `core/src/ops/files/archive/preflight.rs:351@723724b` | LV `packages/interface/src/components/modals/ArchiveModal.tsx:72@723724b` |
| `validate:files.copy` | library validate | `FileCopyInput` | `Validation` | `core/src/ops/files/copy/preflight.rs:62@723724b` | LV `packages/interface/src/components/modals/FileOperationModal.tsx:85@723724b`<br>EX `packages/interface/src/routes/explorer/hooks/useDuplicateFiles.ts:45@723724b`<br>LV `packages/interface/src/routes/explorer/views/GridView/FileCard.tsx:143@723724b` |
| `validate:files.delete` | library validate | `FileDeleteInput` | `Validation` | `core/src/ops/files/delete/preflight.rs:73@723724b` | LV `packages/interface/src/components/modals/DeleteModal.tsx:83@723724b` |
| `validate:files.extract` | library validate | `FileExtractInput` | `Validation` | `core/src/ops/files/archive/preflight.rs:353@723724b` | LV `packages/interface/src/components/modals/ArchiveModal.tsx:203@723724b` |
| `validate:files.flatten` | library validate | `FileFlattenInput` | `Validation` | `core/src/ops/files/organize/preflight.rs:83@723724b` | LV `packages/interface/src/components/modals/RearrangeModal.tsx:208@723724b` |
| `validate:files.link` | library validate | `FileLinkInput` | `Validation` | `core/src/ops/files/link/preflight.rs:132@723724b` | EX `packages/interface/src/routes/explorer/hooks/useMakeLink.ts:30@723724b` |
| `validate:files.merge` | library validate | `FileMergeInput` | `Validation` | `core/src/ops/files/merge/action.rs:78@723724b` | LV `packages/interface/src/components/modals/MergeFoldersModal.tsx:74@723724b` |
| `validate:files.organize` | library validate | `FileOrganizeInput` | `Validation` | `core/src/ops/files/organize/preflight.rs:81@723724b` | LV `packages/interface/src/components/modals/RearrangeModal.tsx:72@723724b` |
| `validate:files.rename_batch` | library validate | `FileRenameBatchInput` | `Validation` | `core/src/ops/files/rename/preflight.rs:72@723724b` | LV `packages/interface/src/components/modals/RenameModal.tsx:84@723724b` |
| `validate:files.set_attributes` | library validate | `FileSetAttributesInput` | `Validation` | `core/src/ops/files/attributes_action/preflight.rs:112@723724b` | LV `packages/interface/src/components/modals/AttributesModal.tsx:67@723724b` |
| `validate:files.undo` | library validate | `FileUndoInput` | `Validation` | `core/src/ops/files/undo/preflight.rs:191@723724b` | LV `packages/interface/src/components/modals/UndoModal.tsx:55@723724b` |
| `preview:files.archive` | library preview | `FileArchiveInput` | `FsPlan` | `core/src/ops/files/archive/preflight.rs:352@723724b` | LP `packages/interface/src/components/modals/ArchiveModal.tsx:73@723724b`<br>EX `packages/interface/src/routes/explorer/hooks/usePlanPreview.ts:56@723724b (rebuild, dynamic)` |
| `preview:files.copy` | library preview | `FileCopyInput` | `FsPlan` | `core/src/ops/files/copy/preflight.rs:63@723724b` | LP `packages/interface/src/components/modals/FileOperationModal.tsx:86@723724b`<br>EX `packages/interface/src/routes/explorer/hooks/usePlanPreview.ts:56@723724b (rebuild, dynamic)` |
| `preview:files.delete` | library preview | `FileDeleteInput` | `FsPlan` | `core/src/ops/files/delete/preflight.rs:74@723724b` | LP `packages/interface/src/components/modals/DeleteModal.tsx:84@723724b`<br>EX `packages/interface/src/routes/explorer/hooks/usePlanPreview.ts:56@723724b (rebuild, dynamic)` |
| `preview:files.extract` | library preview | `FileExtractInput` | `FsPlan` | `core/src/ops/files/archive/preflight.rs:354@723724b` | LP `packages/interface/src/components/modals/ArchiveModal.tsx:204@723724b`<br>EX `packages/interface/src/routes/explorer/hooks/usePlanPreview.ts:56@723724b (rebuild, dynamic)` |
| `preview:files.flatten` | library preview | `FileFlattenInput` | `FsPlan` | `core/src/ops/files/organize/preflight.rs:84@723724b` | LP `packages/interface/src/components/modals/RearrangeModal.tsx:209@723724b`<br>EX `packages/interface/src/routes/explorer/hooks/usePlanPreview.ts:56@723724b (rebuild, dynamic)` |
| `preview:files.merge` | library preview | `FileMergeInput` | `FsPlan` | `core/src/ops/files/merge/action.rs:79@723724b` | LP `packages/interface/src/components/modals/MergeFoldersModal.tsx:75@723724b`<br>EX `packages/interface/src/routes/explorer/hooks/usePlanPreview.ts:56@723724b (rebuild, dynamic)` |
| `preview:files.organize` | library preview | `FileOrganizeInput` | `FsPlan` | `core/src/ops/files/organize/preflight.rs:82@723724b` | LP `packages/interface/src/components/modals/RearrangeModal.tsx:73@723724b`<br>EX `packages/interface/src/routes/explorer/hooks/usePlanPreview.ts:56@723724b (rebuild, dynamic)` |
| `preview:files.rename_batch` | library preview | `FileRenameBatchInput` | `FsPlan` | `core/src/ops/files/rename/preflight.rs:73@723724b` | LP `packages/interface/src/components/modals/RenameModal.tsx:85@723724b`<br>EX `packages/interface/src/routes/explorer/hooks/usePlanPreview.ts:56@723724b (rebuild, dynamic)` |
| `preview:files.set_attributes` | library preview | `FileSetAttributesInput` | `FsPlan` | `core/src/ops/files/attributes_action/preflight.rs:113@723724b` | LP `packages/interface/src/components/modals/AttributesModal.tsx:71@723724b`<br>EX `packages/interface/src/routes/explorer/hooks/usePlanPreview.ts:56@723724b (rebuild, dynamic)` |
| `preview:files.undo` | library preview | `FileUndoInput` | `FsPlan` | `core/src/ops/files/undo/preflight.rs:192@723724b` | LP `packages/interface/src/components/modals/UndoModal.tsx:56@723724b`<br>EX `packages/interface/src/routes/explorer/hooks/usePlanPreview.ts:56@723724b (rebuild, dynamic)` |

### Replicate

- [ ] **R-DATA-25** Every method in this table keeps its exact string, input shape and output shape. GPUI adds no new methods and renames none (section 3).

### Known gaps

- **G-DATA-14** None in the table itself. Gaps of individual call sites are listed in sections 1, 2, 4 and 5.

### States to compare in the React app

- None.


## 4. Ops per surface, with the output fields the UI reads

### Looks

Not applicable; see each surface's own study. This section lists data only.

### Behavior

#### 4.1 Explorer listing

The explorer chooses one data source per mode (packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:124-447@723724b). Priority as coded: filtered, source media, collection, tag, recents, search, virtual, directory (:334-348).

| Mode | Wire method | Input as sent | Live? | Reads |
|---|---|---|---|---|
| Directory (default) | query:files.directory_listing | {path: currentPath, limit: null, include_hidden: false, sort_by, folders_first: viewSettings.foldersFirst, overlay: plan handle or null} (:293-316) | yes, pathScope = currentPath, exact | files[], overlay[] {name, change}, awaiting_permission |
| Search | query:search.files | FileSearchInput {query, scope "Library" or {Path:{path}}, filters, mode "Normal", sort {field from searchSortField(sortBy), direction "Desc"}, pagination {limit 1000, offset 0}} (:56-111, :209-218) | only in folder scope | files[], total_found, facets |
| Search, source scope | query:paths.context first, for source.root (:62-79) | {path: currentPath} | no | source.root |
| Recents | query:search.files | query "", scope "Library", all filters null, mode "Fast", sort IndexedAt Desc, limit 100 (:176-206, :221-226) | no | files[] |
| Filtered (redundancy and saved filters) | query:search.files | query "", scope "Library", filters from mode, mode "Fast", sort Size Desc by default (name→Name, size→Size, modified→ModifiedAt, type→Size), limit 1000 (:142-173, :232-237) | no | files[] |
| Filtered with footage filter | query:search.files paged by 1000 until a short page, then query:media.footage.summaries in chunks of 5000 paths (:457-494; packages/interface/src/components/Footage/useFootage.ts:148, 170-190@723724b) | as above with offset | no | files[], then summary per footageKey |
| Tag | query:files.by_tag | {tag_id, include_children: true} (:245-258) | no (file, no pathScope) | files[] |
| Collection | query:files.collection_listing | {slug, limit: null} (:261-271) | no | files[] |
| Source media | query:sources.media_listing | {source_id, limit: 2000, offset: 0} (:274-284) | no | files[] |
| Virtual ?view=devices | query:devices.list (NQ, resourceType device) | {include_offline: true, include_details: false} | yes | id, name, slug, is_current, os fields for icon |
| Virtual ?view=device&id= | query:sources.list + query:volumes.list {filter "All"} + query:devices.list | (packages/interface/src/routes/explorer/hooks/useVirtualListing.ts:35-142@723724b) | volumes and devices yes | sources: data_type, root, device_id, total_bytes, name; volumes: device_id, mount_point, display_name, name, total_capacity, fingerprint |
| Media view | query:files.media_listing | {path, include_descendants: true, media_types: null, limit: 10000, sort_by} (packages/interface/src/routes/explorer/views/MediaView/MediaView.tsx:71-86@723724b) | yes, recursive | files[] |
| Column view | query:files.directory_listing per column (packages/interface/src/routes/explorer/views/ColumnView/Column.tsx:134-143@723724b; packages/interface/src/routes/explorer/views/ColumnView/ColumnView.tsx:188-197, 239-248@723724b) | same shape | yes | files[] |
| Size view, Knowledge view | query:files.directory_listing (packages/interface/src/routes/explorer/views/SizeView/SizeView.tsx:344-353@723724b; packages/interface/src/routes/explorer/views/KnowledgeView.tsx:90-99@723724b) | no overlay | yes | files[], size |
| Keyboard typeahead | query:files.directory_listing without folders_first and overlay (packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:58-71@723724b) | | yes | files[] |

Virtual rows are synthesized File objects with ids virtual:source:<id>, virtual:volume:<fingerprint>, virtual:device:<id>, kind "Directory", and a _virtual {type, data, iconUrl} field (packages/ts-client/src/virtualFiles.ts:29-160@723724b).

The File fields every view reads (packages/ts-client/src/generated/types.ts:2680-2740@723724b): id, sd_path, kind ("File" | "Directory" | "Symlink"), name, extension, size, content_identity {uuid, kind, content_hash, text_content, ...}, alternate_paths, tags [{id, path, name, color, icon}], image/video/audio_media_data, created_at, modified_at, accessed_at, content_kind, content_kind_name, is_local, duration_seconds, thumbnail_path. Kind resolution for icons: content_identity.kind, else content_kind, else extension (packages/ts-client/src/fileUtils.ts:7-35@723724b).

Explorer actions and their inputs:

| Action | Wire | Input as sent | Code |
|---|---|---|---|
| Rename inline | action:files.rename.input | {target: file.sd_path, new_name} | packages/interface/src/routes/explorer/SelectionContext.tsx:62, 269-272@723724b |
| New folder (empty space) | action:files.createFolder.input | {parent: currentPath, name: "Untitled Folder", items: []} | packages/interface/src/routes/explorer/hooks/useEmptySpaceContextMenu.ts:44-48@723724b |
| New folder with selection | action:files.createFolder.input | {parent, name: "New Folder", items: selected sd_paths} | packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:427-431@723724b |
| Regenerate thumbnails | action:thumbs.generate.input | {scope, recursive: true for folders/empty space, mode: "force"} | packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:164-168@723724b; packages/interface/src/routes/explorer/hooks/useEmptySpaceContextMenu.ts:25-29@723724b |
| Remove tag (tag mode) | action:tags.unapply.input | {targets: {type: "File", ids}, tag_ids: [tagId]} | packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:591-594@723724b |
| Duplicate | validate:files.copy then action:files.copy.input per parent | FileCopyInput, destination = parent | packages/interface/src/routes/explorer/hooks/useDuplicateFiles.ts:16-60@723724b |
| Make link | validate:files.link then action:files.link.input | FileLinkInput | packages/interface/src/routes/explorer/hooks/useMakeLink.ts:14-40@723724b |
| Drop on folder hover check | validate:files.copy (LV) | {sources: {paths}, destination: folder sd_path, overwrite false, verify_checksum false, preserve_timestamps true, move_files false, ...} | packages/interface/src/routes/explorer/views/GridView/FileCard.tsx:143-160@723724b |
| Undo (keybind) | query:jobs.list {status: null} then the Undo dialog | reads jobs[].completed_at, name, action_type via canUndo | packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:218-230@723724b |
| Publish focus for other windows | action:navigation.set_focus.input (core) | | packages/interface/src/routes/explorer/hooks/useNavigationFocus.ts:31-40@723724b |
| Pin folder | action:layouts.add_item.input {layout_id, group_id: null, item_type: {Path: {sd_path}}} / action:layouts.delete_item.input {item_id} | | packages/interface/src/routes/explorer/components/PathBar.tsx:216-217, 504-515@723724b |
| Re-index source | action:sources.track.input {path: sourceRoot, name: null} | | packages/interface/src/routes/explorer/components/PathBar.tsx:204-206, 564-567@723724b |
| Path explanation | query:paths.context {path} | reads canonical_path, availability, map_state, watcher_state, source.root, volume, storage | packages/interface/src/routes/explorer/components/PathBar.tsx:190-199@723724b |

#### 4.2 File operation dialogs (preflight pattern)

Each dialog runs the same three calls over one input object (packages/ts-client/src/hooks/usePreflight.ts@723724b):

1. useLibraryValidate (validate:<op>), re-run on every input change; the confirm button is disabled when any finding has severity "error" (hasErrors).
2. useLibraryPreview (preview:<op>) for the summary line and for "Preview" mode, which stores the plan in usePlanPreviewStore. In preview mode every directory listing sends overlay = plan.handle and marks rows from the listing's overlay[] (packages/interface/src/routes/explorer/hooks/usePlanPreview.ts:28-66@723724b; packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:286-331@723724b). A lapsed handle triggers a rebuild with the same input (packages/interface/src/routes/explorer/hooks/usePlanPreview.ts:53-65@723724b).
3. useLibraryMutation (action:<op>.input) on confirm. Output JobReceipt {id, job_name}.

| Dialog | Ops | Code |
|---|---|---|
| Copy / Move | files.copy (+ files.by_path for up to 3 sources and the destination; FOLDER_COLLISION finding offers Merge) | packages/interface/src/components/modals/FileOperationModal.tsx:85-117@723724b |
| Merge folders | files.merge | packages/interface/src/components/modals/MergeFoldersModal.tsx:74-85@723724b |
| Delete / Trash | files.delete (summary.deletes.files) | packages/interface/src/components/modals/DeleteModal.tsx:83-94@723724b |
| Batch rename | files.rename_batch (summary.moves.files) | packages/interface/src/components/modals/RenameModal.tsx:84-126@723724b |
| Organize / Flatten | files.organize, files.flatten (summary.moves.files) | packages/interface/src/components/modals/RearrangeModal.tsx:72-80, 208-216@723724b |
| Archive / Extract | files.archive, files.extract | packages/interface/src/components/modals/ArchiveModal.tsx:72-83, 203-214@723724b |
| Attributes | files.set_attributes | packages/interface/src/components/modals/AttributesModal.tsx:67-80@723724b |
| Undo | files.undo {job, effects?} | packages/interface/src/components/modals/UndoModal.tsx:55-66@723724b |

Validation shape: {findings: [{severity, code, message, path}], facts} (packages/ts-client/src/generated/types.ts:8673, 3081@723724b). FsPlan: {handle, basis, roots, summary, changes, truncated} (packages/ts-client/src/generated/types.ts:3254@723724b).

#### 4.3 Thumbnails

See section 5 for URLs. Ops: action:thumbs.request.input (batched once per animation frame, input {paths: SdPath[]}, output {sources, tiles: (TileIdentity|null)[]} in input order) and action:thumbstrips.request.input ({path}, output {thumbstrip: {source_id, uuid, version, columns, rows, ready, pending, available} | null}) (packages/interface/src/routes/explorer/hooks/useHotThumb.ts:51-70@723724b; packages/interface/src/routes/explorer/hooks/useHotThumbstrip.ts:75-109@723724b). Both are core actions. Events: resource_type "thumbnail" and "thumbstrip" (section 2.6).

#### 4.4 Sidebar

| Data | Wire | Input | Reads | Code |
|---|---|---|---|---|
| Libraries (switcher) | query:libraries.list | {include_stats: false} (useLibraries(includeStats = false)) | id, name | packages/interface/src/hooks/useLibraries.ts:7-12@723724b |
| System folders (Places) | query:paths.system_folders | null | folders[].sd_path, name | packages/interface/src/components/Sidebar/index.tsx:216-220@723724b |
| Sources | query:sources.list | {data_type: null} | SourceInfo fields | packages/interface/src/components/Sidebar/index.tsx:222-226@723724b |
| Devices | query:devices.list (NQ device) | {include_offline: true, include_details: false, show_paired: true} | id, slug, is_current, name | packages/interface/src/components/Sidebar/index.tsx:228-245@723724b |
| Tags | query:tags.search (NQ tag) | {query: "", limit: null} | tags[] | packages/interface/src/components/Sidebar/index.tsx:248-256@723724b |
| Extension pages | query:extensions.list (CQ, staleTime 30 s) | {} | extensions[].views[] | packages/interface/src/components/Sidebar/index.tsx:258-265@723724b |
| Layouts | query:layouts.list (NQ layout) | null | layouts[] | packages/interface/src/components/Sidebar/hooks/useLayouts.ts:13-19@723724b |
| Current layout | query:layouts.get_sidebar (NQ sidebar_layout, resourceId) | {layout_id} | layout, layout_items, groups[].items | packages/interface/src/components/Sidebar/hooks/useLayouts.ts:21-34@723724b |
| Group collapse | action:layouts.update_group.input | {group_id, name: null, is_collapsed} optimistic | | packages/interface/src/components/Sidebar/index.tsx:167-177@723724b |
| New layout | action:layouts.create.input | {name, icon, color} | | packages/interface/src/components/Sidebar/CreateLayoutModal.tsx:52-61@723724b |
| DnD into sidebar | action:layouts.add_item.input, action:layouts.reorder_items.input, action:layouts.reorder_groups.input | {layout_id, group_id, item_type} | | packages/interface/src/components/DndProvider.tsx:57-59, 120-410@723724b |
| Item context menu | action:layouts.delete_item.input, action:volumes.index.input {fingerprint, scope: "Recursive"} | | | packages/interface/src/components/Sidebar/hooks/useLayoutItemContextMenu.ts:42-76@723724b |
| Volume context menu | volumes.untrack {volume_id}, volumes.speed_test {fingerprint}, volumes.index {fingerprint, scope "Recursive"}, volumes.eject {fingerprint} | | result.success, message | packages/interface/src/components/Sidebar/hooks/useVolumeContextMenu.ts:35-118@723724b |
| Job counts | useJobs via JobsProvider | | activeJobCount, hasRunningJobs | packages/interface/src/components/JobManager/hooks/JobsContext.tsx:26-33@723724b |
| Sync badge | query:sync.activity | {} | peers[].isOnline | packages/interface/src/components/SyncMonitor/hooks/useSyncCount.ts:8-17@723724b |

#### 4.5 Inspector

| Data | Wire | Input | Reads | Code |
|---|---|---|---|---|
| Popout inspector file | query:files.by_id (LQ) | {file_id: first selected id} | File | packages/interface/src/components/Inspector/Inspector.tsx:204-212@723724b |
| Inspected file | query:files.by_id (NQ file, resourceId, pathScope = parent dir) | {file_id} | File | packages/interface/src/components/Inspector/variants/FileInspector.tsx:95-103@723724b |
| Tag edits | action:tags.apply.input / action:tags.unapply.input, then useRefetchTagQueries | {targets, tag_ids} | | packages/interface/src/components/Inspector/variants/FileInspector.tsx:563-564@723724b |
| Sidecars list | query:files.sidecars | {path: sd_path}, only is_local | content_uuid, sidecars[] {kind, variant, format, size, producer, address, path} | packages/interface/src/components/Inspector/variants/FileInspector.tsx:923-928@723724b |
| Other copies | query:files.alternate_instances (NQ file) | {entry_uuid: file.id}, only with content_identity | instances[], total_count | packages/interface/src/components/Inspector/variants/FileInspector.tsx:1099-1107@723724b |
| Device names | query:devices.list (NQ) | {include_offline, include_details: false, show_paired: true} | id, name, slug | packages/interface/src/components/Inspector/variants/FileInspector.tsx:1112-1120@723724b |
| Footage panel | query:media.footage.status {path}, query:media.sidecars {path}, query:ai.providers.list {}, query:media.footage.capabilities {}, action:media.footage.run.input {path, job}, action:media.footage.export.input | | job_ids | packages/interface/src/components/Footage/FootageSection.tsx:43-55@723724b; packages/interface/src/components/Footage/useFootage.ts:47-117@723724b |
| Activity | query:actors.me {}, query:spaces.list {source_id: null}, query:spaces.changes {id, order: "newest", path, limit} | | actor.id; spaces[]; changes | packages/interface/src/components/Activity/ActivityFeed.tsx:19-66@723724b |
| Space history | query:spaces.history {id, path, limit: 20}, action:spaces.restore.input | | versions | packages/interface/src/components/Spaces/SpaceHistorySection.tsx:33-40@723724b |

#### 4.6 Quick Preview

| Data | Wire | Input | Reads | Code |
|---|---|---|---|---|
| File | query:files.by_id (NQ in QuickPreview, QuickPreviewOverlay, QuickPreviewFullscreen; LQ in QuickPreviewModal) | {file_id} | File | packages/interface/src/components/QuickPreview/QuickPreview.tsx:91-97@723724b; packages/interface/src/components/QuickPreview/QuickPreviewOverlay.tsx:27-33@723724b; packages/interface/src/components/QuickPreview/QuickPreviewFullscreen.tsx:64-70@723724b; packages/interface/src/components/QuickPreview/QuickPreviewModal.tsx:27-35@723724b |
| Original bytes, remote or web | query:files.stream_url (core) | {path: sd_path} | url | packages/interface/src/components/QuickPreview/useOriginalUrl.ts:41-44@723724b |
| Transcript, proxy, shots | query:media.sidecars | {path}, only is_local | content_uuid, transcript, proxy {variant, format, version}, shots, descriptions | packages/interface/src/components/QuickPreview/useMediaSidecars.ts:12-33@723724b |
| Splat / sidecar files | query:files.sidecars | {path} | sidecars[] with kind "gaussian_splat", format "ply" | packages/interface/src/components/QuickPreview/ContentRenderer.tsx:77-92@723724b |
| Folder preview | query:files.directory_listing | {path, limit: null, include_hidden: false, sort_by: "modified", folders_first: true} | files[] | packages/interface/src/components/QuickPreview/DirectoryPreview.tsx:12-21@723724b |
| Content hit open | query:files.by_path | {path} | id | packages/interface/src/routes/explorer/views/SearchView/ContentHits.tsx:195-203@723724b |

#### 4.7 Search

| Data | Wire | Input | Code |
|---|---|---|---|
| File results | query:search.files | see 4.1 | packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:56-111, 209-218@723724b |
| Tag filter list | query:tags.search (LQ) | {query: "", limit: null}, enabled when the popover is open or a tag is selected | packages/interface/src/routes/explorer/SearchToolbar.tsx:249-253@723724b |
| Scope label | query:paths.context | {path: currentPath} | packages/interface/src/routes/explorer/SearchToolbar.tsx:71-80@723724b |
| Content hits | query:search.content per scope (useQueries, retry false) | {scope, query, kinds: ["transcript","scene","caption"], max_results: 50, cursor: null} | packages/interface/src/routes/explorer/hooks/useContentSearch.ts:16-19, 105-130@723724b |
| Semantic availability | query:search.semantic.status per scope (staleTime 30 s) | {scope} | packages/interface/src/routes/explorer/hooks/useSemanticSearch.ts:29-47@723724b |
| Semantic hits | query:search.semantic per scope | {scope, query, kinds: [], max_results: 50, cursor: null} | packages/interface/src/routes/explorer/hooks/useSemanticSearch.ts:84-107@723724b |

Library scope for content and semantic search expands to one query per filesystem source with device_id null, attached, root set and identify_content not false, addressed as {Physical: {device_slug: "local", path: root}} (packages/interface/src/routes/explorer/hooks/useContentSearch.ts:55-93@723724b).

#### 4.8 Jobs

| Data | Wire | Input | Code |
|---|---|---|---|
| Job list | query:jobs.list | {status: null, limit: 200} | packages/ts-client/src/hooks/useJobs.ts:50, 94-99@723724b |
| Pause / resume / cancel | action:jobs.pause.input, action:jobs.resume.input, action:jobs.cancel.input | {job_id}; output {success} | packages/ts-client/src/hooks/useJobs.ts:101-103, 276-307@723724b |
| Copy job details | query:jobs.get_copy_metadata | {job_id}; reads metadata.files, metadata.file_objects | packages/interface/src/components/JobManager/components/CopyJobDetails.tsx:25-31@723724b |
| Copy job device names | query:devices.list (NQ) | | packages/interface/src/components/JobManager/renderers/FileCopyRenderer.tsx:126-130@723724b |
| Remote jobs (overview) | query:jobs.remote.all_devices (core) | {}; reads jobs_by_device | packages/interface/src/routes/overview/DevicePanel.tsx:103-120@723724b |

JobListItem fields read: id, name, device_id, status ("queued"|"running"|"paused"|"completed"|"failed"|"cancelled"), progress, action_type, action_context, created_at, started_at, completed_at, journal (packages/ts-client/src/generated/types.ts:4174, 4262@723724b). useJobs exposes activeJobCount = running + paused and hasRunningJobs (packages/ts-client/src/hooks/useJobs.ts:309-327@723724b).

#### 4.9 Settings (window or /settings tab)

| Page | Ops | Code |
|---|---|---|
| Any app setting | query:config.app.get (null), action:config.app.update.input (patch), refetch on success | packages/interface/src/Settings/useConfig.ts:19-43@723724b |
| Any library setting (Library, Indexer) | query:config.library.get (null), action:config.library.update.input | packages/interface/src/Settings/useConfig.ts:45-70@723724b |
| General | query:cli.status {}, cli.install, cli.uninstall; query:core.status {}; action:device.update.input; action:core.reset.input (after platform.confirm) | packages/interface/src/Settings/pages/GeneralSettings.tsx:71-81, 155-175@723724b |
| Models | query:ai.providers.list {}, query:models.whisper.list {}, ai.models.download, ai.models.delete, models.whisper.download (library action), models.whisper.delete (core action), ai.cloud_caption.configure; useJobs to refetch on job end | packages/interface/src/Settings/pages/ModelsSettings.tsx:282, 400-422@723724b |
| Privacy | query:network.devices.list {connectedOnly: false}, action:network.device.agent_writes.input | packages/interface/src/Settings/pages/PrivacySettings.tsx:56-66@723724b |
| Services | query:tools.list {}, action:tools.install.input | packages/interface/src/Settings/pages/ServicesSettings.tsx:158-161@723724b |
| Connected apps | query:clients.list {}, query:clients.prompts.list {}, clients.prompts.decide, clients.roots.revoke, clients.revoke; ClientEvents | packages/interface/src/Settings/pages/ConnectedAppsSettings.tsx:90-94, 138, 232, 350@723724b |
| Settings route header | query:core.status {} | packages/interface/src/routes/settings/index.tsx:94@723724b |
| Theme | query:config.app.get (null), ConfigChanged | packages/interface/src/hooks/useTheme.ts:57-63@723724b |

#### 4.10 Sources

| Data | Wire | Code |
|---|---|---|
| Source list | query:sources.list {data_type: null} (non-filesystem shown as adapter sources), query:core.index_status {} (sources[] are local drive sources), query:devices.list (NQ, show_paired true) | packages/interface/src/routes/sources/index.tsx:20-53@723724b |
| Source detail | query:sources.get {source_id}; query:sources.list_items {source_id, limit: PAGE_SIZE, offset} paged; query:adapters.list {}; query:volumes.list {filter: "All"} for filesystem; actions sources.sync, sources.delete, adapters.update | packages/interface/src/routes/sources/SourceDetail.tsx:56-160@723724b |
| Adapters | query:adapters.list {}, query:adapters.config {adapter_id}, actions sources.create, sources.sync | packages/interface/src/routes/sources/Adapters.tsx:20-207@723724b |
| Adapter icons | query:adapters.list; icon_svg | packages/interface/src/hooks/useAdapterIcons.ts:9-18@723724b |
| Add to library | query:config.library.get, sources.list, volumes.list {filter "All"}, sources.validate_path {path: {Physical: {device_slug: "local", path}}}, devices.list {show_paired false}; actions sources.track, volumes.track, config.library.update | packages/interface/src/routes/explorer/components/AddToLibraryModal.tsx:356-389@723724b |
| Add picker | query:paths.system_folders, sources.list, volumes.list {filter: "UntrackedOnly"} (is_mounted only) | packages/interface/src/routes/explorer/components/AddToLibraryPicker.tsx:88-205@723724b |
| Cloud volume | action:volumes.add_cloud.input {service, display_name, config} | packages/interface/src/routes/explorer/components/CloudStorageSteps.tsx:172-181@723724b |

#### 4.11 Spaces

query:spaces.list {source_id: null} (packages/interface/src/components/Spaces/useSpaces.ts:6@723724b); spaces.create, spaces.update, spaces.delete with refetch (packages/interface/src/components/Spaces/SpaceDialogs.tsx:78-80, 168-173@723724b); query:spaces.history {id, path: null, limit: 1}, query:spaces.snapshot.list {id}, spaces.snapshot.create {id, name}, spaces.snapshot.delete, spaces.restore, spaces.history.purge {id} (packages/interface/src/components/Spaces/SpaceVersioning.tsx:32-40, 120-127, 250-256@723724b).

#### 4.12 Tags

query:tags.search {query: "", limit: null} (Sidebar, TagSelector, TagAssignmentMode NQ; SearchToolbar LQ); action:tags.create.input {path, color, icon} then tags.apply with {targets, tag_ids: [new id]} (packages/interface/src/components/Tags/TagSelector.tsx:42-57, 129-132@723724b); TagAssignmentMode uses the first 10 tags as its palette (packages/interface/src/routes/explorer/TagAssignmentMode.tsx:27-41@723724b). Tag targets are {type: "File", ids} or {type: "Content", ids} (packages/ts-client/src/generated/types.ts:7981@723724b).

#### 4.13 Sync, devices, pairing

query:sync.activity {} (currentState, peers[] {deviceId, deviceName, isOnline, lastSeen, ...}, errorCount; camelCase output, packages/ts-client/src/generated/types.ts:3396, 5888@723724b) (packages/interface/src/components/SyncMonitor/hooks/useSyncMonitor.ts:24-27@723724b). Pairing: network.pair.generate {}, network.pair.join, network.pair.cancel, query:network.pair.status null polled 1000 ms while open, reads sessions[0] (packages/interface/src/components/modals/PairingModal.tsx:29-50@723724b). Sync setup: query:core.status null, network.devices.list {connectedOnly: false}, network.sync_setup.discover {deviceId}, action:network.sync_setup.input {localLibraryId, ...} (packages/interface/src/components/modals/SyncSetupModal.tsx:45-150@723724b).

#### 4.14 Volumes

volumes.list {filter} with VolumeFilter "TrackedOnly" | "UntrackedOnly" | "All" (packages/ts-client/src/generated/types.ts:8879@723724b); actions in 4.4 and 4.10. Volume fields read include id, fingerprint, name, display_name, mount_point, mount_type ("External" enables Eject), device_id, is_mounted, total_capacity.

#### 4.15 Trash

query:files.trash_list {limit: 500} reads items[] {job, sequence, ...}; restore opens the Undo dialog with {job: item.job, effects: [item.sequence]}; action:files.trash_empty.input (packages/interface/src/routes/trash/index.tsx:20-36@723724b).

#### 4.16 Redundancy

query:redundancy.summary {} reads library_totals.replication_score (shown as round(score*100)%), volumes[] {volume_uuid, display_name} (packages/interface/src/routes/redundancy/index.tsx:27-35@723724b; packages/interface/src/routes/redundancy/compare.tsx:52-61@723724b). query:files.duplicates (core) {min_size, limit: 200, source: null} reads groups[] {content, copies[] {path}} (packages/interface/src/routes/redundancy/duplicates.tsx:33-40@723724b). The at-risk route reads at_risk and volume filters from its URL and enters explorer filtered mode, which runs search.files (packages/interface/src/routes/redundancy/at-risk.tsx:34-58@723724b).

#### 4.17 Overview

query:libraries.info (NQ library, input null) reads Library (packages/interface/src/routes/overview/index.tsx:19-23@723724b). DevicePanel: volumes.list {filter: "All"} (NQ), devices.list {show_paired: true} (NQ), jobs.remote.all_devices {}, sources.list {data_type: null} (packages/interface/src/routes/overview/DevicePanel.tsx:76-112@723724b). VolumeBar listens to job events (section 2.6).

#### 4.18 Analyzer and file kinds

Analyzer: query:core.index_status {} reads sources[] (IndexSourceInfo); query:files.size_tree (core) {path: source.root, depth: 2, top: 8} per card and {path, depth: 3, top: 16} for the drill-in, reads root (packages/interface/src/routes/analyzer/index.tsx:32-36, 82-86, 139-144@723724b). File kinds: query:files.content_kind_stats (NQ content_kind) {} reads stats[] (packages/interface/src/routes/file-kinds/index.tsx:72-81@723724b).

#### 4.19 Extensions and connected clients

Extension page: query:extensions.list {} finds the view's bundle; the bundle gets a host object whose calls map to query:extensions.models {extension_id, model, limit}, action:extensions.run_job.input {job: "<extId>:<job>", state}, query:tags.search, query:files.by_tag {tag_id, include_children: true}, and buildSidecarUrl (packages/interface/src/routes/extension/index.tsx:58-105@723724b). Extension kinds index: query:extensions.list staleTime 30 s (packages/interface/src/hooks/useExtensionKinds.ts:14-18@723724b). Give to agent: query:grants.setup (core), query:grants.list {include_inactive: false}, grants.create / extend / revoke, config.app.update {agent_mcp_enabled: true} (packages/interface/src/components/modals/GiveToAgentModal.tsx:91-104, 363-420@723724b). Client consent: query:clients.prompts.get {prompt_id}, clients.prompts.decide (packages/interface/src/components/modals/ClientConsentModal.tsx:72-81@723724b).

#### 4.20 Libraries

action:libraries.create.input {name, path} (core) (packages/interface/src/components/modals/CreateLibraryModal.tsx:63, 152-171@723724b). The UI has no call to libraries.delete, libraries.rename, libraries.open or libraries.backup.

### Source

Every row above carries its citation. The master table in section 3 lists every call site per method.

### Wire ops

See the tables above and section 3.

### Replicate

- [ ] **R-DATA-26** Use the same op and the same input shape per explorer mode, including limits 1000/100/2000/10000 and sort defaults (section 4.1).
- [ ] **R-DATA-27** Send overlay = plan handle on every directory listing while a plan preview is active; rebuild on a lapsed handle (sections 4.1, 4.2).
- [ ] **R-DATA-28** Gate dialog confirm buttons on validate:<op> error findings and show preview summary counts (section 4.2).
- [ ] **R-DATA-29** Synthesize virtual device/volume/source rows with the same id scheme (section 4.1).
- [ ] **R-DATA-30** Page footage-filtered searches by 1000 and summary lookups by 5000 (section 4.1).
- [ ] **R-DATA-31** Fan content and semantic search out per eligible source, 50 hits each (section 4.7).
- [ ] **R-DATA-32** Jobs list limit 200 (section 4.8).
- [ ] **R-DATA-33** Settings pages refetch their query after each successful update (section 4.9).

### Known gaps

- **G-DATA-15** The keyboard hook keeps its own files.directory_listing query without folders_first and overlay, so typeahead and arrow navigation index into a list that can be ordered differently from the one on screen when foldersFirst is on, and it runs even in search and virtual modes (packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:58-71@723724b). Cross-area: explorer behavior. Likely a bug; do not replicate the second fetch.
- **G-DATA-16** Undo fetches the entire job history with {status: null} and no limit (packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:219-222@723724b) while the jobs panel caps at 200. Performance gap.
- **G-DATA-17** files.by_id is cached twice for one file when the popout inspector (LQ key) and FileInspector (NQ key) both mount (packages/interface/src/components/Inspector/Inspector.tsx:204@723724b vs packages/interface/src/components/Inspector/variants/FileInspector.tsx:95@723724b). Duplicate fetch only.
- **G-DATA-18** The tag filter in the search toolbar uses an LQ key ("tags.search"), which useRefetchTagQueries ("query:tags.search") does not refresh (packages/interface/src/routes/explorer/SearchToolbar.tsx:249@723724b; packages/interface/src/hooks/useRefetchTagQueries.ts:15@723724b). Its tag list can go stale for 30 s after a tag is created.
- **G-DATA-19** Filtered mode maps sort "type" to Size (packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:147-156@723724b). Product decision or bug; keep visible behavior.
- **G-DATA-20** The comment in useExplorerFiles lists a priority order (filtered > tag > recents > search > virtual > directory) that omits source and collection modes, which the code checks second and third (packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:113-123@723724b vs 333-348). Code wins.
- **G-DATA-21** AddToLibraryModal validates paths with device_slug "local" (packages/interface/src/routes/explorer/components/AddToLibraryModal.tsx:365-369@723724b) and content search addresses sources the same way (packages/interface/src/routes/explorer/hooks/useContentSearch.ts:83-86@723724b). Keep the literal.
- **G-DATA-22** The React app never calls libraries.delete or libraries.rename; the Library settings page has only config.library.* (section 4.20). Missing feature, not a GPUI task.

### States to compare in the React app

- Directory listing with a plan preview overlay: Documents, select files, Delete, choose Preview.
- Recents: sidebar Recents.
- Tag mode: click a tag in the sidebar.
- Virtual devices view: /explorer?view=devices.
- Content search hits: search "test" in Code/sqlite with library scope.


## 5. Fetching thumbnails, sidecars and original files over HTTP

### Looks

Grid cells always draw the kind icon first and fade the image in on load; a failed load keeps the icon (packages/interface/src/routes/explorer/File/Thumb.tsx:67-75, 133-171@723724b). Details of the cell belong to the explorer views study.

### Behavior

#### 5.1 Base URL

ServerContext exposes serverUrl and URL builders (packages/interface/src/contexts/ServerContext.tsx:19-66@723724b).

- serverUrl comes from platform.getDaemonStatus().server_url, refreshed on every "daemon-connected" (packages/interface/src/contexts/ServerContext.tsx:90-107, 152-168@723724b).
- Web: server_url = window.location.origin, so everything is same-origin with sd-server (apps/web/src/platform.ts:19-26@723724b).
- Tauri: the shell starts an axum server on 127.0.0.1 with a random port and returns its URL (apps/tauri/src-tauri/src/server.rs:356-384@723724b; apps/tauri/src-tauri/src/main.rs:2299-2304@723724b).
- Native GPUI: needs no HTTP hop for local reads, but must resolve the same files the routes below resolve (the Tauri server comment notes the native client maps thumbs.pvcache directly, apps/tauri/src-tauri/src/server.rs:7-11@723724b).

#### 5.2 URL shapes and routes

| Builder | URL | Route (sd-server) | Route (Tauri) | Resolves to | Cache headers |
|---|---|---|---|---|---|
| buildSidecarUrl(contentUuid, kind, variant, format, version?) | {server}/sidecar/{libraryId}/{contentUuid}/{kind}/{variant}.{format}[?v={version}] (packages/interface/src/contexts/ServerContext.tsx:170-182@723724b) | apps/server/src/main.rs:710-713@723724b, handler 128-192 | apps/tauri/src-tauri/src/server.rs:325-351@723724b, handler 125-178 | first match of <data_dir>/sources/<source>/derived/{h0}/{h1}/{content_uuid}/{kind_dir}/{variant}.{ext} over the library's sources (sorted), then <library>.sdlibrary/sidecars/content/... | 200: public, max-age=31536000, immutable; ACAO *; byte ranges via ServeFile |
| buildHotThumbUrl(sourceId, recordUuid, version) | {server}/hot-thumb/{sourceId}/{recordUuid}/{version} (packages/interface/src/contexts/ServerContext.tsx:186-195@723724b); the cell appends ?b={bakeEpoch} once a bake event was seen (packages/interface/src/routes/explorer/hooks/useHotThumb.ts:213-214@723724b) | apps/server/src/main.rs:714-717, 303-339@723724b | apps/tauri/src-tauri/src/server.rs:196-228@723724b | tile read from <data_dir>/volumes/{source_id simple hex}/thumbs.pvcache, converted BGRA to RGBA PNG at the tile's own frame size | image/png, no-cache, ACAO * |
| buildHotThumbstripUrl(sourceId, recordUuid, version) | {server}/hot-thumbstrip/{sourceId}/{recordUuid}/{version} (packages/interface/src/contexts/ServerContext.tsx:197-206@723724b) | apps/server/src/main.rs:718-721, 391-430@723724b | apps/tauri/src-tauri/src/server.rs:265-295@723724b | <data_dir>/volumes/{source_id simple}/thumbstrips/{record_uuid simple}/{version}.png | public, max-age=31536000, immutable |
| buildExtensionBundleUrl(extId, bundle) | {server}/extension/{encodeURIComponent(extId)}/{bundle} (packages/interface/src/contexts/ServerContext.tsx:208-216@723724b) | apps/server/src/main.rs:722-725, 364-387@723724b | apps/tauri/src-tauri/src/server.rs:234-260@723724b | only bundles the extension's ui_manifest.json declares | text/javascript, no-cache |
| files.stream_url output | /dav/... on the daemon's mounts share | sd-server proxies GET /dav/*path to the share with Range, If-Range, If-None-Match, If-Modified-Since passed through; adds CSP sandbox and nosniff (apps/server/src/main.rs:194-261, 726@723724b) | none; Tauri loads the share URL directly | original bytes with range support | upstream headers |

Path rules for sidecars (crates/sidecar-path/src/lib.rs@723724b):

- kind to directory: thumb→thumbs, thumbstrip→thumbstrips, proxy→proxies, embeddings→embeddings, ocr→ocr, transcript→transcript, shots→shots, keyframe→keyframes, gaussian_splat→gaussian_splats, audio→audio; anything else is 400 (crates/sidecar-path/src/lib.rs:108-125@723724b).
- {h0}/{h1} are the first two byte-pairs of the lowercase simple hex uuid (crates/sidecar-path/src/lib.rs:152-166@723724b); the content directory name is the hyphenated uuid (crates/sidecar-path/src/lib.rs:159-166@723724b).
- A source belongs to the library when derived/.library holds the library id, else source.json's library_id (crates/sidecar-path/src/lib.rs:83-99@723724b).
- The variant must be one path segment without "/", "\" or ".." (apps/server/src/main.rs:144-150@723724b).

sd-server wraps every route, including /rpc, /events, media and the web bundle, in HTTP Basic auth from SD_AUTH, with per-IP failure lockout (apps/server/src/main.rs:728@723724b; apps/server/src/auth.rs:68-95@723724b). It binds 127.0.0.1:8080 by default (apps/server/src/main.rs:580-589@723724b). The Tauri media server only adds CORS headers (apps/tauri/src-tauri/src/server.rs:181-188, 349@723724b) despite its module comment about an auth token (apps/tauri/src-tauri/src/server.rs:4-5@723724b).

#### 5.3 Which image each surface loads

Grid and list thumbnails (packages/interface/src/routes/explorer/File/Thumb.tsx:40-65@723724b), in order:

1. Only for files whose kind is image or video and that are not directories, ask the hot tier: queue the path; once per animation frame send all queued paths in one action:thumbs.request.input (packages/interface/src/routes/explorer/hooks/useHotThumb.ts:51-70, 166-189@723724b). Answers are cached per path for the session (packages/interface/src/routes/explorer/hooks/useHotThumb.ts:28-41@723724b).
2. If a tile identity came back, load the hot-thumb URL. If the request is still pending, load nothing (do not fall back to the original).
3. Otherwise, only when the platform has convertFileSrc (Tauri) and the file is local: use thumbnail_path if present, else for images with 0 < size < 15,000,000 bytes the original file through the asset protocol. Web has no convertFileSrc, so it shows the icon.
4. When a "thumbnail" event reports a bake for the record (ok true), bump the epoch so the URL changes and the image reloads; an ok false bake does not retry (packages/interface/src/routes/explorer/hooks/useHotThumb.ts:101-127@723724b).

Grid thumbnails never use /sidecar URLs. Sidecar URLs are used for: the inspector's sidecar list previews (content address; thumbnail and thumbstrip addresses use the hot routes) (packages/interface/src/components/Inspector/variants/FileInspector.tsx:992-1024@723724b), video proxies (packages/interface/src/components/QuickPreview/useMediaSidecars.ts:21-33@723724b), footage keyframes (kind "keyframe", variant shot.id, format "jpg"; packages/interface/src/components/Footage/FootageSection.tsx:154-170@723724b), gaussian splats (packages/interface/src/components/QuickPreview/ContentRenderer.tsx:77-92@723724b) and extension bundles' buildSidecarUrl.

Video scrubbing in the grid: ThumbstripScrubber calls useHotThumbstrip only while the cell is hovered (packages/interface/src/routes/explorer/File/ThumbstripScrubber.tsx:33@723724b), and only after the thumbnail itself loaded (packages/interface/src/routes/explorer/File/Thumb.tsx:187-189@723724b). The sheet URL is used once identity.ready is true or a "thumbstrip" event with ok true arrived; until then columns and rows default to 5 by 5 (packages/interface/src/routes/explorer/hooks/useHotThumbstrip.ts:126-137@723724b). Quick Preview's TimelineScrubber asks immediately (packages/interface/src/components/QuickPreview/TimelineScrubber.tsx:22@723724b).

Original bytes for Quick Preview (packages/interface/src/components/QuickPreview/useOriginalUrl.ts:23-56@723724b):

1. Wait 50 ms after a file is shown (ORIGINAL_DELAY_MS, :7), so the thumbnail paints first.
2. Local file and platform has convertFileSrc (Tauri): asset protocol URL of the physical path. Tauri normalizes /System/Volumes/Data/Users/ and /System/Volumes/Data/Volumes/ prefixes away (apps/tauri/src/lib/assetPath.ts:1-15@723724b); the asset scope allows $HOME/**, /Volumes/**, /mnt/**, /media/**, /run/media/** (apps/tauri/src-tauri/tauri.conf.json:45-51@723724b).
3. Otherwise query:files.stream_url {path} and use its url; web rewrites it to pathname+search on its own origin (apps/web/src/platform.ts:30-33@723724b), so it goes through /dav on sd-server.
4. No Physical path, or neither capability: no URL.

Opening a remote file in another app first resolves query:files.local_path to the path inside the daemon's local mount of the share (packages/interface/src/hooks/useOpenWith.ts:41-53@723724b).

### Source

| Part | Citation |
|---|---|
| URL builders | packages/interface/src/contexts/ServerContext.tsx:170-216@723724b |
| sd-server routes | apps/server/src/main.rs:706-729@723724b |
| Tauri media server | apps/tauri/src-tauri/src/server.rs:121-384@723724b |
| Sidecar layout | crates/sidecar-path/src/lib.rs:1-180@723724b |
| Grid thumbnail choice | packages/interface/src/routes/explorer/File/Thumb.tsx:40-189@723724b |
| Hot tier client | packages/interface/src/routes/explorer/hooks/useHotThumb.ts:1-215@723724b; packages/interface/src/routes/explorer/hooks/useHotThumbstrip.ts:1-138@723724b |
| Originals | packages/interface/src/components/QuickPreview/useOriginalUrl.ts:1-56@723724b |

### Wire ops

| Wire | Input | Output read | Code |
|---|---|---|---|
| action:thumbs.request.input (core) | {paths: SdPath[]} (Physical only; key = JSON of Physical) | tiles[i] {source_id, uuid, version (string)} or null | packages/interface/src/routes/explorer/hooks/useHotThumb.ts:51-70@723724b |
| action:thumbstrips.request.input (core) | {path} | thumbstrip {source_id, uuid, version, columns, rows, ready, pending} | packages/interface/src/routes/explorer/hooks/useHotThumbstrip.ts:75-109@723724b |
| query:files.sidecars (library) | {path} | content_uuid, sidecars[] | packages/interface/src/components/Inspector/variants/FileInspector.tsx:923-928@723724b; packages/interface/src/components/QuickPreview/ContentRenderer.tsx:77-80@723724b |
| query:media.sidecars (library) | {path} | content_uuid, proxy {variant, format, version}, transcript, shots, descriptions | packages/interface/src/components/QuickPreview/useMediaSidecars.ts:12-17@723724b |
| query:files.stream_url (core) | {path} | url | packages/interface/src/components/QuickPreview/useOriginalUrl.ts:41-44@723724b |
| query:files.local_path (core) | {path} | path | packages/interface/src/hooks/useOpenWith.ts:48-51@723724b |
| action:thumbs.generate.input (library) | {scope, recursive, mode: "force"} | JobReceipt | packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:164-168@723724b |

### Replicate

- [ ] **R-DATA-34** Batch tile identity requests per frame in draw order; cache answers per path for the session (section 5.3).
- [ ] **R-DATA-35** Never load a full original for a grid cell while a tile request is pending (section 5.3).
- [ ] **R-DATA-36** Ask the hot tier only for image and video files, never for directories (section 5.3).
- [ ] **R-DATA-37** Reload a cell's tile when a "thumbnail" event with ok true names its record; do not retry on ok false (section 5.3).
- [ ] **R-DATA-38** Request a thumbstrip only while hovering a loaded video cell; default grid 5 by 5 (section 5.3).
- [ ] **R-DATA-39** Draw the icon first and keep it when the image fails (section 5.3).
- [ ] **R-DATA-40** Resolve sidecars by probing every source of the library in sorted order, then the legacy tree, with the kind→directory map and uuid sharding (section 5.2).
- [ ] **R-DATA-41** Read hot tiles from volumes/<source simple>/thumbs.pvcache at (record uuid, version) and treat a non-fresh slot as missing (section 5.2).
- [ ] **R-DATA-42** Remote originals stream from files.stream_url with range requests (section 5.3).
- [ ] **R-DATA-43** Wait 50 ms before fetching an original in Quick Preview (section 5.3).
- [ ] **R-DATA-44** Bust sidecar caches with the sidecar version (section 5.2).

### Known gaps

- **G-DATA-23** Web shows only icons for files the hot tier cannot answer (no thumbnail_path or small-image fallback, because convertFileSrc is absent) (packages/interface/src/routes/explorer/File/Thumb.tsx:51-52@723724b). Platform difference; GPUI behaves like Tauri.
- **G-DATA-24** Grid cells never use content sidecar thumbnails (thumb/grid@1x) even though ServerContext's own doc example shows that (packages/interface/src/contexts/ServerContext.tsx:235-257@723724b vs packages/interface/src/routes/explorer/File/Thumb.tsx:45-65@723724b). The hot tier replaced them. Keep the hot tier.
- **G-DATA-25** The Tauri sidecar server is unauthenticated on a loopback port and its doc comment says otherwise (apps/tauri/src-tauri/src/server.rs:4-5, 181-188@723724b). Security note, not a UI concern.
- **G-DATA-26** The Tauri media server has no /dav proxy; it relies on the share URL being reachable directly. Fine on the same machine.

### States to compare in the React app

- Photos grid, first open (icons, then tiles fading in): sidebar Photos, grid view.
- Videos grid hover scrub: Videos, hover a video cell and move the pointer across it.
- Inspector sidecar list: select a photo, open the inspector, scroll to Sidecars.
- Quick Preview of a video (original via /dav on web): Videos, select, Space.


## 6. Platform calls

### Looks

Not applicable. Platform calls open native dialogs, sheets and windows that the operating system draws.

### Behavior

The interface reaches the host only through the Platform object from usePlatform() (packages/interface/src/contexts/PlatformContext.tsx:9-175, 213-221@723724b). Every method except platform, openLink and confirm is optional, and call sites test for presence before calling. So "absent" is a supported state, and web supplies only five members: openLink, getDaemonStatus, shareUrl, confirm (apps/web/src/platform.ts:9-41@723724b), plus showWindow for Settings only (apps/web/src/main.tsx:22-33@723724b). Tauri implements everything except shareUrl, mostly as thin invoke and listen wrappers (apps/tauri/src/platform.ts@723724b).

GPUI has no Platform indirection to keep. It calls the OS directly. The table below shows which host features the UI expects and from where, so none get dropped.

| Method | Tauri implementation | Web | Used at | What GPUI needs |
|---|---|---|---|---|
| openDirectoryPickerDialog | dialog open(), directory mode (apps/tauri/src/platform.ts:58-66@723724b) | absent | packages/interface/src/components/modals/CreateLibraryModal.tsx:89-94, 340@723724b; packages/interface/src/routes/explorer/components/AddToLibraryPicker.tsx:105-120@723724b | native folder picker, single or multiple |
| openFilePickerDialog, saveFilePickerDialog | dialog open and save (apps/tauri/src/platform.ts:68-85@723724b) | absent | no call site | nothing |
| openLink | shellOpen (apps/tauri/src/platform.ts:87-89@723724b) | window.open (apps/web/src/platform.ts:12-14@723724b) | no call site through platform in packages/interface/src | open URL in browser |
| confirm(message, cb) | Tauri ask() on Windows because window.confirm returns true there with no dialog; window.confirm elsewhere (apps/tauri/src/platform.ts:91-107@723724b) | window.confirm (apps/web/src/platform.ts:35-37@723724b) | packages/interface/src/Settings/pages/GeneralSettings.tsx:169@723724b (core.reset); packages/interface/src/Settings/pages/ServicesSettings.tsx:169@723724b; packages/interface/src/Settings/pages/ModelsSettings.tsx:448, 454@723724b | blocking yes/no dialog before destructive settings actions |
| convertFileSrc(path) | asset protocol URL after stripping /System/Volumes/Data (apps/tauri/src/platform.ts:109-111@723724b; apps/tauri/src/lib/assetPath.ts:1-15@723724b) | absent | packages/interface/src/routes/explorer/File/Thumb.tsx:51@723724b; packages/interface/src/components/QuickPreview/useOriginalUrl.ts:38-50@723724b | read local files directly (section 5.3) |
| shareUrl(url) | absent (share URL used as is) | rewrites to pathname+search so /dav goes through sd-server (apps/web/src/platform.ts:30-33@723724b) | packages/interface/src/components/QuickPreview/useOriginalUrl.ts:55@723724b | nothing; use the files.stream_url URL directly |
| revealFile(path) | invoke reveal_file (apps/tauri/src/platform.ts:113-115@723724b) | absent | packages/interface/src/Settings/pages/GeneralSettings.tsx:212-218@723724b; packages/interface/src/components/Sidebar/hooks/useLayoutItemContextMenu.ts:95-112@723724b; packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:244@723724b | show in Finder or Explorer |
| shareFiles(paths) | invoke share_files (apps/tauri/src/platform.ts:117-119@723724b) | absent | packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:279-291@723724b; packages/interface/src/components/Inspector/variants/FileInspector.tsx:177-194@723724b | macOS share sheet |
| getAppsForPaths, openPathDefault, openPathWithApp, openPathsWithApp | invoke get_apps_for_paths, open_path_default, open_path_with_app, open_paths_with_app (apps/tauri/src/platform.ts:121-158@723724b); results are OpenResult (packages/interface/src/contexts/PlatformContext.tsx:196-201@723724b) | absent | packages/interface/src/hooks/useOpenWith.ts:30-91@723724b | "Open" and "Open With" with the per-status toast (file_not_found, app_not_found, permission_denied, platform_error) |
| updateMenuItems(items) | invoke update_menu_items (apps/tauri/src/platform.ts:160-162@723724b) | absent | packages/interface/src/routes/explorer/SelectionContext.tsx:127@723724b | enable or disable native menu items from the selection |
| getCurrentLibraryId, setCurrentLibraryId, onLibraryIdChanged | invoke get_current_library_id and set_current_library_id; listen library-changed (apps/tauri/src/platform.ts:164-181@723724b) | absent | packages/interface/src/Shell.tsx:49@723724b; packages/interface/src/components/Sidebar/index.tsx:274-301@723724b; packages/interface/src/components/modals/CreateLibraryModal.tsx:166-168@723724b; packages/interface/src/contexts/ServerContext.tsx:127-128@723724b; plus about a dozen readers such as packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:462@723724b | one persisted current library shared by all windows (section 1.3) |
| showWindow, closeWindow, onWindowEvent, getCurrentWindowLabel, closeCurrentWindow | invoke show_window and close_window; listen to the named event (apps/tauri/src/platform.ts:183-206@723724b) | showWindow opens /settings/<page>?library=<id> in a tab and throws for any other window type (apps/web/src/main.tsx:22-33@723724b) | packages/interface/src/ShellLayout.tsx:56-83@723724b; packages/interface/src/components/Sidebar/index.tsx:314@723724b; packages/interface/src/windows/FloatingControls.tsx:11-12@723724b; packages/interface/src/components/QuickPreview/QuickPreview.tsx:76-101@723724b; packages/interface/src/windows/DemoWindow.tsx:44-55@723724b | Settings, Inspector and Quick Preview as separate windows |
| getSelectedFileIds, setSelectedFileIds, onSelectedFilesChanged | invoke get_selected_file_ids and set_selected_file_ids; listen selected-files-changed (apps/tauri/src/platform.ts:208-224@723724b) | absent | packages/interface/src/routes/explorer/SelectionContext.tsx:109-110@723724b; packages/interface/src/components/Inspector/Inspector.tsx:156-178@723724b | selection mirrored to a detached Inspector window |
| checkForUpdate | invoke check_for_update, install_update, restart_after_update (apps/tauri/src/platform.ts:30-50, 226@723724b) | absent | packages/interface/src/hooks/useAutoUpdater.ts:80@723724b | updater, out of the data lane |
| getAppVersion | @tauri-apps/api/app getVersion (apps/tauri/src/platform.ts:228-231@723724b) | absent | packages/interface/src/components/overlays/DaemonStartupOverlay.tsx:17-18@723724b | version string on the startup overlay |
| getDaemonStatus | invoke get_daemon_status (apps/tauri/src/platform.ts:233-240@723724b) | constant: running, server_url = origin (apps/web/src/platform.ts:19-26@723724b) | packages/interface/src/hooks/useDaemonStatus.ts:38@723724b; packages/interface/src/contexts/ServerContext.tsx:92-94, 154@723724b; packages/interface/src/routes/daemon/index.tsx:27-32@723724b | daemon state plus media base URL (section 5.1) |
| startDaemonProcess, stopDaemonProcess | invoke start_daemon_process and stop_daemon_process (apps/tauri/src/platform.ts:242-248@723724b) | absent | packages/interface/src/hooks/useDaemonStatus.ts:161@723724b; packages/interface/src/routes/daemon/index.tsx:43-63@723724b | start or stop the daemon |
| onDaemonConnected, onDaemonDisconnected, onDaemonStarting | listen daemon-connected, daemon-disconnected, daemon-starting (apps/tauri/src/platform.ts:250-269@723724b) | absent, so web counts as always connected | packages/interface/src/hooks/useDaemonStatus.ts:67-96@723724b; packages/interface/src/contexts/ServerContext.tsx:154-155@723724b | connection state (section 2.7) |
| checkDaemonInstalled, installDaemonService, uninstallDaemonService | invoke check_daemon_installed, install_daemon_service, uninstall_daemon_service (apps/tauri/src/platform.ts:271-281@723724b) | absent | packages/interface/src/hooks/useDaemonStatus.ts:119, 174-175@723724b; packages/interface/src/components/overlays/DaemonDisconnectedOverlay.tsx:152@723724b | service install, out of the data lane |
| openMacOSSettings, applyMacOSStyling | invoke open_macos_settings and apply_macos_styling (apps/tauri/src/platform.ts:283-289@723724b) | absent | packages/interface/src/routes/daemon/index.tsx:73-76@723724b; packages/interface/src/routes/settings/index.tsx:233-234@723724b; packages/interface/src/components/Inspector/Inspector.tsx:147-148@723724b | window chrome, see shell study |
| startDrag, onDragEvent, isDragging | drag plugin beginDrag with overlay /drag-overlay at 200 by 150 (apps/tauri/src/platform.ts:291-335@723724b) | absent | packages/interface/src/routes/explorer/views/SizeView/SizeCircle.tsx:97-119@723724b; packages/interface/src/components/Sidebar/dnd.ts:37@723724b | native drag-out of files, see behavior study |
| registerKeybind, unregisterKeybind | forwards to window.__SPACEDRIVE__ (apps/tauri/src/platform.ts:337-352@723724b) | absent | packages/interface/src/hooks/useKeybind.ts:78-89@723724b | keybinds, see behavior study |

### Source

| Part | Citation |
|---|---|
| Platform type | packages/interface/src/contexts/PlatformContext.tsx:9-209@723724b |
| Tauri implementation | apps/tauri/src/platform.ts@723724b |
| Web implementation | apps/web/src/platform.ts:9-41@723724b; apps/web/src/main.tsx:22-33@723724b |

### Wire ops

None. Platform calls never touch the daemon RPC. The exception is getDaemonStatus().server_url, which feeds the media URLs in section 5.

### Replicate

- [ ] **R-DATA-45** Ask before core.reset and before model or service removal (section 6, confirm).
- [ ] **R-DATA-46** Offer Reveal, Share (macOS), Open and Open With, each with the OpenResult status toasts (section 6).
- [ ] **R-DATA-47** Keep one current library and one selection across windows; Inspector and Quick Preview windows follow them (section 6).
- [ ] **R-DATA-48** Use a native folder picker for create library and add location (section 6).
- [ ] **R-DATA-49** Keep native menu enable state in sync with the selection (section 6).

### Known gaps

- **G-DATA-27** get_daemon_status returns socket_addr while the type promises socket_path (section 1 gaps).
- **G-DATA-28** Tauri confirm uses window.confirm on macOS and Linux and a native ask() only on Windows, so the dialog looks different on each OS (apps/tauri/src/platform.ts:91-107@723724b). GPUI should use one native dialog everywhere.
- **G-DATA-29** openFilePickerDialog, saveFilePickerDialog and onDragEvent have no call sites in packages/interface/src. Do not build for them.

### States to compare in the React app

- Open With submenu on a file (right click a file, Open With).
- Reset confirm dialog: Settings, General, Reset.


## 7. Rust registration check

### Looks

Not applicable.

### Behavior

I took the 40 most called methods from the master table and opened each cited Rust file at the cited line. For each one I checked two things. The line or the three after it hold a register_*! macro, and that macro carries the exact short name. I also checked that the macro kind matches the kind the hook sends: a library hook (LQ, LM, LV, LP) never calls a core registration, and a core hook (CQ, CM) never calls a library one. All 163 methods pass that kind check. The daemon looks a method up in each registry map in turn (core/src/infra/daemon/rpc.rs:782-829@723724b), so a mismatch would be about library_id, not routing.

All 40 matched. Count is the number of call sites in packages/interface/src and packages/ts-client/src/hooks.

| Wire method | Kind | Call sites | Rust registration | Macro | Result |
|---|---|---|---|---|---|
| `query:devices.list` | library query | 9 | `core/src/ops/devices/list/query.rs:250@723724b` | register_library_query! | match |
| `query:files.directory_listing` | library query | 8 | `core/src/ops/files/query/directory_listing.rs:807@723724b` | register_library_query! | match |
| `query:sources.list` | library query | 7 | `core/src/ops/sources/list/query.rs:197@723724b` | register_library_query! | match |
| `query:files.by_id` | library query | 6 | `core/src/ops/files/query/file_by_id.rs:68@723724b` | register_library_query! | match |
| `query:search.files` | library query | 5 | `core/src/ops/search/query.rs:123@723724b` | register_library_query! | match |
| `query:tags.search` | library query | 5 | `core/src/ops/tags/search/query.rs:60@723724b` | register_library_query! | match |
| `query:volumes.list` | library query | 5 | `core/src/ops/volumes/list/query.rs:227@723724b` | register_library_query! | match |
| `action:tags.apply.input` | library action | 3 | `core/src/ops/tags/apply/action.rs:132@723724b` | register_library_action! | match |
| `action:tags.unapply.input` | library action | 3 | `core/src/ops/tags/unapply/action.rs:120@723724b` | register_library_action! | match |
| `query:adapters.list` | library query | 3 | `core/src/ops/adapters/list/query.rs:83@723724b` | register_library_query! | match |
| `query:core.status` | core query | 3 | `core/src/ops/core/status/query.rs:172@723724b` | register_core_query! | match |
| `query:extensions.list` | core query | 3 | `core/src/ops/extensions/list.rs:200@723724b` | register_core_query! | match |
| `query:files.by_path` | library query | 3 | `core/src/ops/files/query/file_by_path.rs:82@723724b` | register_library_query! | match |
| `query:paths.context` | library query | 3 | `core/src/ops/paths/mod.rs:379@723724b` | register_library_query! | match |
| `validate:files.copy` | library validate | 3 | `core/src/ops/files/copy/preflight.rs:62@723724b` | register_validate! | match |
| `action:clients.prompts.decide.input` | library action | 2 | `core/src/ops/clients/decide.rs:150@723724b` | register_library_action! | match |
| `action:config.app.update.input` | core action | 2 | `core/src/ops/config/app/update.rs:503@723724b` | register_core_action! | match |
| `action:config.library.update.input` | library action | 2 | `core/src/ops/config/library/update.rs:266@723724b` | register_library_action! | match |
| `action:files.copy.input` | library action | 2 | `core/src/ops/files/copy/action.rs:288@723724b` | register_library_action! | match |
| `action:files.createFolder.input` | library action | 2 | `core/src/ops/files/create_folder/action.rs:144@723724b` | register_library_action! | match |
| `action:layouts.add_item.input` | library action | 2 | `core/src/ops/layouts/add_item/action.rs:145@723724b` | register_library_action! | match |
| `action:layouts.delete_item.input` | library action | 2 | `core/src/ops/layouts/delete_item/action.rs:67@723724b` | register_library_action! | match |
| `action:sources.sync.input` | library action | 2 | `core/src/ops/sources/sync/action.rs:66@723724b` | register_library_action! | match |
| `action:sources.track.input` | library action | 2 | `core/src/ops/sources/track/action.rs:117@723724b` | register_library_action! | match |
| `action:spaces.restore.input` | library action | 2 | `core/src/ops/spaces/restore/action.rs:260@723724b` | register_library_action! | match |
| `action:thumbs.generate.input` | library action | 2 | `core/src/ops/thumbs/generate.rs:124@723724b` | register_library_action! | match |
| `action:volumes.index.input` | library action | 2 | `core/src/ops/volumes/mod.rs:32@723724b` | register_library_action! | match |
| `preview:files.archive` | library preview | 2 | `core/src/ops/files/archive/preflight.rs:352@723724b` | register_preview! | match |
| `preview:files.copy` | library preview | 2 | `core/src/ops/files/copy/preflight.rs:63@723724b` | register_preview! | match |
| `preview:files.delete` | library preview | 2 | `core/src/ops/files/delete/preflight.rs:74@723724b` | register_preview! | match |
| `preview:files.extract` | library preview | 2 | `core/src/ops/files/archive/preflight.rs:354@723724b` | register_preview! | match |
| `preview:files.flatten` | library preview | 2 | `core/src/ops/files/organize/preflight.rs:84@723724b` | register_preview! | match |
| `preview:files.merge` | library preview | 2 | `core/src/ops/files/merge/action.rs:79@723724b` | register_preview! | match |
| `preview:files.organize` | library preview | 2 | `core/src/ops/files/organize/preflight.rs:82@723724b` | register_preview! | match |
| `preview:files.rename_batch` | library preview | 2 | `core/src/ops/files/rename/preflight.rs:73@723724b` | register_preview! | match |
| `preview:files.set_attributes` | library preview | 2 | `core/src/ops/files/attributes_action/preflight.rs:113@723724b` | register_preview! | match |
| `preview:files.undo` | library preview | 2 | `core/src/ops/files/undo/preflight.rs:192@723724b` | register_preview! | match |
| `query:ai.providers.list` | library query | 2 | `core/src/ops/ai/ops.rs:147@723724b` | register_library_query! | match |
| `query:config.app.get` | core query | 2 | `core/src/ops/config/app/get.rs:235@723724b` | register_core_query! | match |
| `query:config.library.get` | library query | 2 | `core/src/ops/config/library/get.rs:132@723724b` | register_library_query! | match |

Methods the earlier regex scan missed, which do have registrations:

- agent.write_file, agent.make_dir, agent.move, agent.delete: registered through the local agent_action! wrapper, which expands to register_library_action! (macro at core/src/ops/agent_write/action.rs:36-67@723724b, expansion at 65, uses at 69-82). agent.stat is a plain register_library_query! (core/src/ops/agent_write/action.rs:108@723724b).
- mounts.replication_set_paused: a multi-line register_core_action! (core/src/ops/mounts/replication_set_paused.rs:75-78@723724b).

With those added, every one of the 287 WIRE_METHODS entries has a Rust registration. The Rust side has nine more, listed in section 3.

core.status is registered with the unit_input arm (core/src/ops/core/status/query.rs:172@723724b; core/src/infra/wire/registry.rs:623-635@723724b). That arm only checks the method name at compile time. Decoding still goes through serde_json::from_value into () (core/src/infra/wire/registry.rs:63@723724b), and serde_json decodes () only from null. That is the basis for the core.status gap in section 1.

### Source

| Part | Citation |
|---|---|
| Registration macros | core/src/infra/wire/registry.rs:427-722@723724b |
| Dispatch order | core/src/infra/daemon/rpc.rs:782-829@723724b |
| Check script | ~/.capy/work/study/scripts/verify.tsv (scratch, not in the repo) |

### Wire ops

Listed above.

### Replicate

- [ ] **R-DATA-50** Send library ops through the library path and core ops through the core path, as the table's kind column says (section 7).
- [ ] **R-DATA-51** Send null, not {}, as the payload of a unit-input query such as core.status (section 7).

### Known gaps

- **G-DATA-30** The core.status payload problem described above. Not verified against a running daemon.

### States to compare in the React app

- None.
