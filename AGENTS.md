# Spacedrive Core v2 Development Guide

## Quick Start

### Development Workflow

1. Start daemon: `cargo run --bin sd-daemon`
2. Make code changes
3. Run tests: `cargo test`
4. Rebuild and restart: `cargo run --bin sd-cli -- restart`
5. Test via CLI: `cargo run --bin sd-cli -- <command>`

### Common Commands

```bash
cargo build                              # Build the project
cargo test                               # Run all tests
cargo test <test_name>                   # Run specific test
cargo clippy                             # Lint code
cargo fmt                                # Format code
cargo run --bin sd-cli -- <command>      # Run CLI (binary is sd-cli, not spacedrive)
```

### Common Mistakes

- Running `spacedrive` instead of `sd-cli` (the binary name is `sd-cli`)
- Forgetting to restart daemon after rebuilding
- Using `println!` instead of `tracing` macros (`info!`, `debug!`, etc)
- Implementing `Wire` manually instead of using `register_*` macros
- Blocking the async runtime with synchronous I/O operations

### Quick tips

- On frontend apps, such as the interface in React, you must ALWAYS ensure type-safety based on the auto generated TypeScript types from `ts-client`. Never cast to as any or redefine backend types. our hooks are typesafe with correct input/output types, but sometimes you might need to access types directly from the `ts-client`.
- If you have changed types on the backend that are public to the frontend (have `Type` derive), then you must regenerate the types using `cargo run --bin generate_typescript_types`
- Read the `.mdx` files in /docs for context on any part of the app, they are kept up to date.

### Current direction

`docs/core/product-direction.mdx` defines the product boundary. Use it to decide
whether work belongs in Spacedrive before extending a subsystem.

The entries world is gone. The `entry` and `location` tables and everything
hanging off them were dropped, and durable file state lives in the record table
in `crates/store`; `docs/plans/2026-09-15-entries-final-drop.md` records how.
`docs/plans/2026-08-22-source-convergence.md` is the register for making the
new world one thing: one store shape, one registry, one set of claims that
match the code.

- Spacedrive is a set of sources. A source has an origin, an ingest, and a
  store; filesystem and adapter sources differ only in ingest. Anything that
  makes those two diverge further is wrong.
- New durable state belongs in a source store: the record table, or the
  assertion half for anything no ingest can rebuild. `library.db` keeps only
  the source registry, devices, volumes, spaces, and small shared state.
- A source store has two halves. The generation is rebuildable for as long as
  its origin answers; the assertion layer never is. Since the origin can stop
  answering silently, no code path may assume a store can be thrown away and
  rebuilt. `docs/core/design/source-durability.md` has the rest, including what
  the assertion tables have to reserve for sync.
- The `.tasks/` tree predates this work and is not its register. The status
  table at the top of the execution plan remains the entries-teardown register.
  Use `PROJECT_STATUS.md` as the short-term project-wide working context and
  update it in the same commit as active work.

## Architecture Overview

Spacedrive uses daemon-client architecture. A single daemon process manages core functionality. Multiple clients (CLI, GraphQL server, desktop app) connect via Unix domain sockets.

### CQRS and DDD Pattern

- **Domain** (`src/domain/`): Core data structures and business logic (nouns)
- **Operations** (`src/ops/`): Actions and queries (verbs)
- **Actions**: State-changing operations (writes)
- **Queries**: Data retrieval without state changes (reads)

### Feature Module Structure

Each feature lives in its own module under `src/ops/`. Example: `src/ops/files/share`

```
src/ops/files/share/
├── action.rs      # State-changing logic
├── input.rs       # Action input structures
├── output.rs      # Action output structures
└── job.rs         # Long-running job implementation (if needed)
```

Complete feature example:

```rust
// src/ops/files/share/input.rs
#[derive(Debug, Serialize, Deserialize)]
pub struct ShareFileInput {
    pub file_id: i32,
    pub recipient: String,
}

// src/ops/files/share/output.rs
#[derive(Debug, Serialize, Deserialize)]
pub struct ShareFileOutput {
    pub share_id: String,
    pub url: String,
}

// src/ops/files/share/action.rs
use super::{ShareFileInput, ShareFileOutput};

pub struct ShareFileAction;

crate::register_library_action!(ShareFileAction, "files.share");

impl Action for ShareFileAction {
    type Input = ShareFileInput;
    type Output = ShareFileOutput;

    async fn run(input: Self::Input, ctx: &ActionContext) -> Result<Self::Output> {
        // Implementation
    }
}
```

## Communication Architecture

Spacedrive supports multiple communication patterns for different platforms and use cases.

### Daemon-Client Communication (Tauri Desktop, CLI, Web)

The Tauri desktop app, CLI, and web interface connect to a daemon process via Unix domain sockets (or WebSockets for web). Communication uses JSON-RPC 2.0 with Wire method strings.

**Registration Macros:**

Never implement `Wire` manually. Use registration macros:

```rust
// Queries
crate::register_query!(NetworkStatusQuery, "network.status");
// Generates: "query:network.status"

// Library Actions
crate::register_library_action!(FileCopyAction, "files.copy");
// Generates: "action:files.copy.input"

// Core Actions
crate::register_core_action!(LibraryCreateAction, "libraries.create");
// Generates: "action:libraries.create.input"
```

**Registry System:**

The `inventory` crate collects operations at compile time. When you use `register_core_query!`, `register_library_query!`, `register_core_action!` or `register_library_action!`, the operation automatically appears in the global `CORE_QUERIES`, `LIBRARY_QUERIES`, `CORE_ACTIONS` and `LIBRARY_ACTIONS` maps at startup. You never manually register operations.

Location: `core/src/infra/wire/registry.rs`

### Tauri Desktop Development

The Tauri app (`apps/tauri/`) is the primary desktop application for Spacedrive. It connects to the daemon via the TypeScript client.

**Development Workflow:**

```bash
# Install dependencies
bun install

# Run Tauri app in dev mode (auto-starts daemon)
cd apps/tauri
bun run tauri:dev

# Build for production
bun run tauri:build
```

**TypeScript Client:**

The TypeScript client (`packages/ts-client/`) is auto-generated from Rust types using Specta:

```bash
# Generate TypeScript types
cargo run --bin generate_typescript_types
```

**Output:** `packages/ts-client/src/generated/types.ts`

**Architecture:**

```
Tauri App (React)
    ↓
@sd/ts-client (TypeScript)
    ↓
Daemon (Unix Socket / IPC)
    ↓
RpcServer (Rust)
    ↓
Operation Registry
```

### GPUI Client (apps/native)

The GPUI client in `apps/native/` rebuilds the React client one surface at a time. Before you touch it, read [apps/native/AGENTS.md](apps/native/AGENTS.md) and the React UI reference in [docs/native/ui-reference/](docs/native/ui-reference/README.md): one page per surface with screenshots, pinned React citations, the wire ops it uses, and the parity checklist.

### Native Prototypes (iOS, macOS)

**Note:** iOS and macOS apps are experimental prototypes, not production apps.

Native prototypes embed the core directly as a library via FFI rather than connecting to a daemon. These are located in `apps/ios/` and `apps/macos/` but are private and not documented for public use.

**Swift Client Generation:**

For the prototypes, Swift types can be generated:

```bash
cargo run --bin generate_swift_types
```

Output: `packages/swift-client/Sources/SpacedriveClient/`

### Extension System (WASM)

Extensions run as sandboxed WASM modules that interact with Spacedrive core via host functions. Extensions are distributed as compiled `.wasm` files.

**Architecture:**

```
Extension.wasm (compiled Rust)
    ↓
spacedrive-sdk (Rust crate)
    ↓
Host Functions (FFI boundary)
    ↓
Core (VDFS, Jobs, AI, etc.)
```

**Key Components:**

**SDK Location:** `crates/sdk/`

- High-level Rust API abstracting FFI details
- Procedural macros for extension definition
- Type-safe job, model, and action builders

**Extension Development:**

Extensions use procedural macros to minimize boilerplate:

```rust
use spacedrive_sdk::prelude::*;

#[extension(
    id = "test-extension",
    name = "Test Extension",
    version = "0.1.0",
    jobs = [test_counter],
)]
struct TestExtension;

#[derive(Serialize, Deserialize, Default)]
pub struct CounterState {
    pub current: u32,
    pub target: u32,
    pub processed: Vec<String>,
}

#[job(name = "counter")]
fn test_counter(ctx: &JobContext, state: &mut CounterState) -> Result<()> {
    ctx.log(&format!("Starting counter (current: {}, target: {})",
        state.current, state.target));

    while state.current < state.target {
        if ctx.check_interrupt_sync() {
            ctx.checkpoint(state)?;
            return Err(Error::OperationFailed("Interrupted".into()));
        }

        state.current += 1;
        ctx.report_progress(
            state.current as f32 / state.target as f32,
            &format!("Counted {}/{}", state.current, state.target),
        );

        if state.current % 10 == 0 {
            ctx.checkpoint(state)?;
        }
    }

    Ok(())
}
```

**Host Functions:**

Extensions import minimal FFI functions:

```rust
#[link(wasm_import_module = "spacedrive")]
extern "C" {
    fn spacedrive_log(level: u32, msg_ptr: *const u8, msg_len: usize);
    fn register_job(
        job_name_ptr: *const u8,
        job_name_len: u32,
        export_fn_ptr: *const u8,
        export_fn_len: u32,
        resumable: u32,
    ) -> i32;
}
```

**Building Extensions:**

```bash
# From extension directory
cargo build --target wasm32-unknown-unknown --release

# Output: target/wasm32-unknown-unknown/release/extension_name.wasm
```

**Extension Capabilities:**

Extensions can define:

- Models: Data structures stored in `models` table (content-scoped, standalone, or entry-scoped)
- Jobs: Long-running resumable operations
- Actions: User-invoked operations with preview-commit workflow
- Agents: Autonomous logic with memory and event handling
- UI: Custom views via `ui_manifest.json`

**Example Use Cases:**

- Photos extension: Face detection, scene tagging, album organization
- Finance extension: Receipt extraction, expense tracking
- Research extension: Citation extraction, knowledge graphs

**Key Benefits:**

- Single `.wasm` file works on all platforms
- True sandboxing (WASM isolation)
- Resumable jobs with checkpointing
- Type-safe API with procedural macros
- No core modifications needed for new features

**Documentation:**

- `crates/sdk/API_REFERENCE.md` - SDK specification and API reference
- `extensions/test-extension/` - Working example extension
- `crates/sdk/` - SDK implementation
- `crates/sdk-macros/` - SDK procedural macros

**Status:** A daemon built with the `wasm` feature loads every extension under `<data dir>/extensions/` at startup and runs the jobs they register through the job manager, with checkpoints and resume (`core/src/infra/extension/README.md`). Only the job host functions exist; the rest of the SDK (VDFS, AI, models, tasks) has no host side yet.

## Code Standards

### Import Organization

Group imports with blank lines between groups:

```rust
// Standard library
use std::path::PathBuf;
use std::sync::Arc;

// External crates
use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;

// Local modules
use crate::domain::library::Library;
use crate::ops::Action;
```

### Naming Conventions

- Functions/variables: `snake_case`
- Types: `PascalCase`
- Constants: `SCREAMING_SNAKE_CASE`

### Error Handling

Use `Result<T, E>` for all fallible operations. Use `thiserror` for custom errors, `anyhow` for application errors.

```rust
use thiserror::Error;

#[derive(Error, Debug)]
pub enum ShareError {
    #[error("File not found: {0}")]
    FileNotFound(i32),

    #[error("Permission denied")]
    PermissionDenied,

    #[error("Database error: {0}")]
    Database(#[from] sea_orm::DbErr),
}

pub async fn share_file(id: i32) -> Result<String, ShareError> {
    let file = find_file(id).await.ok_or(ShareError::FileNotFound(id))?;
    // Implementation
    Ok(share_url)
}
```

### Async Code

- Use `async/await` syntax
- Prefer `tokio` primitives (`tokio::sync::RwLock`, `tokio::spawn`)
- Avoid blocking operations (use `tokio::fs` not `std::fs`)
- Use `tokio::task::spawn_blocking` for CPU-intensive work

### Resumable Jobs

Store job state within the job struct. Use `#[serde(skip)]` for non-persistent fields.

```rust
#[derive(Serialize, Deserialize)]
pub struct FileCopyJob {
    pub source: PathBuf,
    pub destination: PathBuf,
    pub copied_files: Vec<PathBuf>,  // Persisted for resumability

    #[serde(skip)]
    pub progress_tx: Option<tokio::sync::mpsc::Sender<Progress>>,  // Not persisted
}

impl Job for FileCopyJob {
    async fn run(&mut self, ctx: &JobContext) -> Result<()> {
        ctx.log().info("Starting file copy job");

        for file in &self.files_to_copy {
            if self.copied_files.contains(file) {
                continue;  // Skip already copied files on resume
            }

            copy_file(file).await?;
            self.copied_files.push(file.clone());
        }

        Ok(())
    }
}
```

### Documentation

**Core principle:** Explain WHY, not WHAT. Keep comments as short as possible. One sentence explaining rationale beats a paragraph restating code.

**Module docs (`//!`):**
- Add a title with `#` for the module name
- Explain what the module does in plain language (not bullet points)
- Include design rationale naturally in prose
- Add runnable code examples showing usage

````rust
//! # File Sharing System
//!
//! `core::ops::files::share` provides temporary file sharing via signed URLs.
//! Share links expire after 7 days by default to prevent indefinite access to
//! private files. UUID v5 deterministic IDs ensure the same file generates
//! consistent share URLs across devices without coordination.
//!
//! ## Example
//! ```rust,no_run
//! use spacedrive_core::ops::files::share::{ShareFileAction, ShareFileInput};
//!
//! let input = ShareFileInput { file_id: 123, recipient: "user@example.com" };
//! let output = ShareFileAction::run(input, &ctx).await?;
//! ```
````

**Function docs (`///`):**
- First line: brief one-liner
- Second paragraph: explain design rationale and why this exists
- Document error handling philosophy when relevant
- Explain non-obvious behavior and platform differences

```rust
/// Creates a share link with automatic expiration.
///
/// Share links use signed JWTs so the daemon can validate them without
/// database lookups on every request. Expiration is enforced server-side
/// to prevent timezone manipulation. Recipients without library access
/// get read-only access to the specific file only.
///
/// Returns `ShareError::PermissionDenied` if the file is private and
/// the recipient isn't a library member. The share is still created
/// but marked inactive for audit logging.
pub async fn share_file(input: ShareFileInput) -> Result<ShareFileOutput>
```

**Inline comments:**
- Delete comments that restate obvious code
- Explain WHY for decisions, not WHAT the code does
- Use one sentence when possible
- Only expand for truly non-obvious consequences

```rust
// Good: explains WHY
// Lowercase for case-insensitive search matching.
let ext = path.extension().map(|e| e.to_lowercase());

// Bad: restates code
// Extract file extension and convert to lowercase
let ext = path.extension().map(|e| e.to_lowercase());

// Good: explains consequence
// Keep the arena's UUID so a file keeps its identity when a source adopts it.
let uuid = arena.get_entry_uuid(path).unwrap_or_else(Uuid::now_v7);

// Bad: verbose explanation of obvious behavior
// UUID assignment strategy:
// 1. First check if the arena has a UUID
// 2. If not, generate a new one
let uuid = arena.get_entry_uuid(path).unwrap_or_else(Uuid::now_v7);
```

**Error handling comments:**
Explain strategy and recovery, not just "log and continue".

```rust
// Good: explains recovery
// Best-effort: continue with remaining moves, stale paths cleaned up on next reindex.
Err(e) => ctx.log(format!("Failed to move: {}", e)),

// Bad: states the obvious
// Log error but continue
Err(e) => ctx.log(format!("Failed to move: {}", e)),
```

**Platform-specific comments:**
Explain consequences, not implementation blockers.

```rust
// Good: explains why and fallback
#[cfg(windows)]
pub fn get_inode(_metadata: &std::fs::Metadata) -> Option<u64> {
    // Windows file indices are unstable across reboots; fall back to path-only matching.
    None
}

// Bad: over-explains implementation details
#[cfg(windows)]
pub fn get_inode(_metadata: &std::fs::Metadata) -> Option<u64> {
    // Windows doesn't have inodes.
    // The method `file_index()` is unstable (issue #63010).
    // Returning None is safe as the field is Optional.
    None
}
```

**Never use:**
- Placeholder comments ("for now", "TODO: extract this later")
- Markdown formatting (`**bold**`, `_italic_`) in code comments
- ASCII diagrams (put those in `/docs/` if needed)
- Section divider comments (`// ========== Section ==========`)
- Comments explaining removed code during refactors

Track future work in GitHub issues, not code comments.

### Formatting

Run `cargo fmt` before committing. Tabs for indentation. No emojis.

## Logging

### Setup

Use `tracing_subscriber` in main or examples:

```rust
use tracing_subscriber::EnvFilter;

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| EnvFilter::new("sd_core=info"))
        )
        .init();
}
```

## Writing Style

This applies to all documentation, code comments, and design documents.

Use clear, simple language. Write short, impactful sentences. Use active voice. Focus on practical, actionable information.

Address the reader directly with "you" and "your". Support claims with data and examples when possible.

Avoid these constructions:

- Em dashes (use commas or periods)
- "Not only this, but also this"
- Metaphors and cliches
- Generalizations
- Setup language like "in conclusion"
- Unnecessary adjectives and adverbs
- Emojis, hashtags, markdown formatting in prose

Avoid these words:
comprehensive, delve, utilize, harness, realm, tapestry, unlock, revolutionary, groundbreaking, remarkable, pivotal

### Macros

Use `tracing` macros, never `println!`:

```rust
use tracing::{info, warn, error, debug};

info!("Server started on port {}", port);
debug!(file_id = %id, "Processing file");
warn!(error = %e, "Retrying operation");
error!("Failed to connect to database");
```

### Job Logging

Use `ctx.log()` in job implementations for automatic `job_id` tagging:

```rust
impl Job for MyJob {
    async fn run(&mut self, ctx: &JobContext) -> Result<()> {
        ctx.log().info("Job started");
        ctx.log().debug!(progress = %self.progress, "Processing");
        Ok(())
    }
}
```

### Log Levels

- `debug`: Detailed flow for troubleshooting
- `info`: User-relevant events (server start, job completion)
- `warn`: Recoverable issues (retry, fallback)
- `error`: Failures requiring attention

### Environment Control

Use `RUST_LOG` environment variable:

```bash
RUST_LOG=debug cargo run --bin sd-cli
RUST_LOG=sd_core=trace cargo run
RUST_LOG=sd_core::ops=debug cargo run
```

## Testing

### Test Organization

- Unit tests: Colocated in `#[cfg(test)]` modules
- Integration tests: `tests/` directory at crate root

```rust
// src/ops/files/share/action.rs

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_share_file() {
        let input = ShareFileInput {
            file_id: 1,
            recipient: "test@example.com".to_string(),
        };

        let output = share_file(input).await.unwrap();
        assert!(!output.share_id.is_empty());
    }
}
```

### Running Tests

```bash
cargo test                    # All tests
cargo test test_share_file    # Specific test
cargo test --lib              # Library tests only
cargo test -- --nocapture     # Show output
```

## Task Tracking

Read `/PROJECT_STATUS.md` at the start of a session and update its Immediate
register when broad work starts, lands, becomes blocked, or changes owner. Keep
design rationale and phase acceptance criteria in the associated plan. For
anything still in the entries teardown, also update the status table at the top
of `/docs/plans/2026-08-20-entries-teardown-execution.md` in the same commit.

`/.tasks/` is frozen. It describes the entry-centric model that the teardown
removes, and was last updated in May. Do not add to it and do not run the
validator against new work. The sections below document the retired system for
historical reference only.

Spacedrive uses a file-based task system in `/.tasks/` to track features, epics, and development work. All task files are version-controlled alongside the code.

### When to Create Tasks

Create tasks for work that:

- Introduces a new feature or capability
- Refactors a significant system or module
- Fixes a bug requiring architectural changes
- Implements a whitepaper specification

Do not create tasks for:

- Routine code formatting or style fixes
- Trivial bug fixes (single line changes)
- Documentation updates to existing features
- Dependency version bumps

### Task Structure

Each task is a Markdown file: `CATEGORY-###-title-slug.md`

```yaml
---
id: CORE-042
title: "Implement file sharing API"
status: "In Progress"
assignee: "james"
priority: "High"
tags: ["core", "networking"]
whitepaper: "Section 4.2" # And/or design_doc: DESIGN_DOC_NAME.md
---

## Description
Brief overview of what needs to be done and why.

## Implementation Steps
- [ ] Create share action in src/ops/files/share
- [ ] Add database schema for shares table
- [ ] Implement expiration logic

## Acceptance Criteria
- Share links work across all platforms
- Expired shares return 404
- Tests cover edge cases
```

### Managing Tasks

```bash
# List your active tasks
cargo run -p task-validator -- list --assignee "yourname" --status "In Progress"

# List high priority tasks
cargo run -p task-validator -- list --priority "High" --sort-by id

# Validate before committing (automatic via git hook)
cargo run -p task-validator -- validate
```

### Task Lifecycle

1. Create task file in `/.tasks/` with `status: "To Do"`
2. Update status to `"In Progress"` when you start work
3. Complete implementation and tests
4. Update status to `"Done"` and commit

Full documentation: `/docs/core/task-tracking.mdx`

## Debugging

### Log Files

Job logs live in the `job_logs` directory in the data folder root.

### Daemon Restart

After rebuilding, restart the daemon to use the latest code:

```bash
cargo build
cargo run --bin sd-cli -- restart
```

### Verbose Logging

```bash
RUST_LOG=debug cargo run --bin sd-daemon
RUST_LOG=sd_core::jobs=trace cargo run
```

## Documentation Locations

- Core architecture: `/docs/core/`
- Design docs and RFCs: `/docs/core/design/`
- Application docs: `/docs/`
- Task tracking: `/docs/core/task-tracking.mdx`
