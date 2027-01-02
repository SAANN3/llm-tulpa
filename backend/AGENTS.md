# Backend agent rules (`backend/`)

Repo-wide rules and working agreement live in [`../AGENTS.md`](../AGENTS.md). This file covers Rust backend conventions and verification.

## HTTP routes & handlers (`src/routes/<domain>/`)
- **One handler per file**, each annotated with `#[utoipa::path]`. The domain's `router.rs` builds its `Router` and `ApiDoc`, merged in `src/routes/router.rs::openapi()`. Request/response structs are `pub(crate)` and derive `ToSchema`.
- **Auth & ownership:** put new routes in `router()` (behind `require_auth`), not `public_router()`, unless they must work without a session (`/api/auth/login`, `/api/setup/*`). Owner-only handlers extract `OwnerUser` instead of `AuthUser`. Per-user handlers filter by `user.id` and check ownership (e.g. `chat_store.owned_chat`), returning 404 for another user's resource.
- **Keep logic out of handlers.** A handler extracts input, calls a store or `facade/` method, and maps to route response types. Orchestration, aggregation, and fallbacks belong in `services/` or `facade/` (see `facade/stats.rs`).
- **Propagate errors with `?`.** Handlers and middleware return `Result<_, ErrorService>`. Use `?`, `.map_err(..)`, `.ok_or_else(..)`. Do not hand-write `match`/`let ... else` solely to forward errors; only catch manually when intentionally swallowing or falling back, and add a comment explaining why.
- **Long operations are background tasks.** Downloads, imports, and installs return `202` with a task record and report progress/failure via a polling endpoint — never hold an HTTP request open.

## Stores, database & migrations (`src/services/`)
- **Each store owns its tables.** Every `services/*_store.rs` uses private SeaORM entities and its own error enum (`From<...> for ErrorService`). Raw SQL belongs only in `services/migrate.rs` and `services/bootstrap.rs`. Cross-store reads go through an injected store's method (or a read-only projection entity), never another store's table directly. Keep domain logic in the service that owns the concept (e.g. password hashing in `AuthService`, not `UserStore`).
- **Let Postgres enforce uniqueness and races.** Use `UNIQUE` constraints or partial unique indexes (e.g. `users_one_owner`) and map violations to `409` instead of "check, then insert".
- **Never destroy user data.** No drop-and-recreate migrations. Every schema change is a versioned, data-preserving step in `services/migrate.rs` (add `V<N>_ADDITIONS`, append `(N, V<N>_ADDITIONS)` to `UPGRADES`, and bump `SCHEMA_VERSION` — both `create_schema` and `upgrade` apply `UPGRADES`). A database newer than the build must be refused. Data copies/moves run in one transaction, preserve ids, and keep the original as backup. Test upgrades against a realistic old-schema DB (never migrate the user's running Postgres — dump/restore into a throwaway container on `:55432`).

## Safety, concurrency & config
- **Keep blocking work off the async runtime.** Run bcrypt, hashing large files, and other CPU/blocking I/O in `tokio::task::spawn_blocking` (or `tokio::fs`).
- **Treat client input as hostile.** Validate any SQL identifier that cannot be bound (`CREATE DATABASE`) against a strict pattern. Resolve client paths relative to a fixed root: reject absolute paths and `..`, canonicalize, and verify the result stays inside the root (defeats symlinks). Return generic error messages to unauthenticated callers; log driver details server-side.
- **One config source.** Add backend settings in `src/config.rs` with a default, and update both `backend/data/settings.example.json` and `backend/data/settings.docker.example.json` plus the table in [`backend/README.md`](./README.md). No backend env vars except `RUST_LOG` (and build-time `SHERPA_ONNX_ARCHIVE_DIR` for offline `sherpa-onnx` builds).

## `SYSTEM_PROMPT` (`src/facade/agent/prompts.rs`)
- Word behavioral rules as **checks to run** ("before doing X, check Y"), not capability facts ("you can/can't do X") that rot and cause false refusals.
- Do not hardcode tool names into the default prompt (chats can whitelist/blacklist tools; point at the tools present on the request).
- Treat wording as KV-cache-sensitive: the system prompt sits at the prefix of cached model prompts, so avoid gratuitous rewording when moving text.
- When changing shell/tool behavior or baked container tools, check `src/tools/os/execute_command.rs` and [`backend/TOOLS.md`](./TOOLS.md) so they stay consistent.

## Verification
- **Compile & unit tests:** `./scripts/check --backend` (runs `cargo check` with 0 warnings allowed and `cargo test --bin backend`; add `--sdk` when touching the plugin protocol/SDK).
- **End-to-end without GPU:** use `scripts/verify-env` + `scripts/fake-llama/run_scenarios.py` (see `scripts/fake-llama/README.md`). For external plugins, run `scripts/verify-examples`.
- **Both providers:** when touching `LlmProvider` or model/runtime handling, verify both `LlamaCppProvider` (avoid evicting the user's cached prompt unless testing chat) and `OllamaService` (read-only against a real container or throwaway CPU container).
- **Ad-hoc DB probes:** read-only checks may read the user's Postgres; anything that writes or migrates must run against a throwaway container (`docker run --rm` on `:55432`) restored from `pg_dump`. Remove temporary `temp_verify` modules and stale 300-450 MB test binaries in `backend/target/debug/deps` afterwards.
