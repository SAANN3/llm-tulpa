# For AI coding agents working in this repo

llm-tulpa is a local-first LLM chat agent with real tool-calling: Rust/axum backend, React/TS frontend, Postgres, managed `llama.cpp` (default) or Ollama for inference, everything Docker-packaged. See [`README.md`](./README.md) for the user-facing overview — this file is the repo-wide brief for working *on* the codebase.

Read the scoped guide for the area you touch:
- [`backend/AGENTS.md`](./backend/AGENTS.md) — Rust rules, routes/stores/migrations, `SYSTEM_PROMPT`, backend verification.
- [`frontend/AGENTS.md`](./frontend/AGENTS.md) — React/TS rules, primitives/theming/popups, `tui-engine`, Playwright verification.
- [`plugin-sdk/AGENTS.md`](./plugin-sdk/AGENTS.md) — writing external plugins (Python/Rust SDKs).

## Repo map
- `backend/` — Rust/axum server (`src/routes` HTTP handlers, `src/facade` orchestration: `agent`, `blueprint`, `export`, `prompt`, `stats`, `src/services` stores and runtimes, `src/commands` slash commands, `src/tools` model tools, `src/plugins` built-in + external plugins and MCP).
- `frontend/` — React + TypeScript (Vite): `src/api` (1:1 mirror of backend route domains), `src/components` (primitives in `primitives/`, dialogs/menus in `popups/`, graph UI in `blueprint-editor/`), `src/pages`, `src/context`, `src/hooks`, `src/tui-engine`, `src/themes`.
- `plugin-sdk/` — external plugin protocol (`PROTOCOL.md`), Python and Rust SDKs, runnable examples.
- `scripts/` — verification harness (`verify-env`, `fake-llama/`, `verify-examples`, benchmarks).
- `postgres/`, `searxng/`, `llm/`, `compose.yaml` — Docker stack (`start-docker.sh` for full Docker, `start-native.sh` for native backend + Docker infra).

## Running & configuration
```bash
HOST_UID=$(id -u) HOST_GID=$(id -g "$(whoami)") docker compose up -d --build
```
- `HOST_UID`/`HOST_GID` keep host files written by `storage.*` owned by the real user and match the container's scoped `sudo`. Rebuild one service when iterating: `docker compose up -d --build backend` (or `frontend`).
- **One config file for the backend:** `<exe_dir>/data/settings.json` (`backend/data/settings*.example.json`, `backend/README.md`). The backend reads **no** env vars or `.env` except `RUST_LOG` (and build-time `SHERPA_ONNX_ARCHIVE_DIR` for offline `sherpa-onnx` builds).
- **Docker Compose `.env` scoping:** root `.env` feeds root `compose.yaml` and `llm/compose.yaml`; `llm/.env` feeds only `llm/compose.yaml`. Shared vars (`MODEL_DIR`, `OLLAMA_CONTEXT_LENGTH`) belong in root `.env`. Keep `ollama.context_length` in `settings.json` equal to `OLLAMA_CONTEXT_LENGTH` by hand.

## Core architecture invariants
- **Multi-user, owner-gated.** Every DB-backed route runs behind `require_auth` (`AuthUser` re-reads the user on every request, so deleted/demoted tokens stop immediately). Handlers thread `user.id` and check ownership (e.g. `chat_store.owned_chat`), returning 404 for another user's resource. First account is the sole `owner`; owner-only routes take `OwnerUser`. Only `/api/auth/login` and `/api/setup/*` are public, and `/api/setup/database` closes itself once configured.
- **Start-without-a-DB.** `AppState.services` is `Arc<RwLock<Option<AppServices>>>` (`None` until configured). Without a working DB config in `settings.json`, the backend boots in setup mode; `/api/setup/database` runs `services::bootstrap` through `AppState::configure` (serialized so plugin loops cannot start twice) and swaps services in live. Handlers access stores via `state.services().await?` (503 when unconfigured); the frontend routes to `/setup` on `configured: false` or 503.
- **Two model providers behind `LlmProvider`.** `LlamaCppProvider` is the default (`services/llama_runtime.rs` manages `llama-server` with launch profiles, VRAM/GPU handoff, and idle unload); `OllamaService` is the second provider (`services/model_library.rs` handles catalog/pull/local `.gguf` import). Every chat is bound to a DB model (`chats.model_id` NOT NULL); provider-specific metrics stay `Option` on the Rust side.
- **Agent, blueprints, commands, plugins.** `facade/agent` runs multi-step tool turns, queued prompts, per-chat tool selection (whitelist/blacklist), compaction, sub-agents, suggestions, and thinking levels. `facade/blueprint` executes versioned per-user workflow graphs and schedules. `commands/` dispatches explicit user slash commands (`/compact`, `/fork`, and plugin-registered commands) separately from model tools. `plugins/` hosts built-in plugins (messaging, coding, skills, per-user MCP via `rmcp`) and external plugin processes (`plugins/external/`).

## Working agreement
- **Do what was asked; surface the rest.** Propose worthwhile extras in 1-2 lines instead of doing them unasked. On a real design fork, present options with a recommendation before building. Never re-ask decided questions.
- **Report faithfully.** State what you verified and what you only assumed. Re-check every site of a multi-place edit before calling it done. If a check fails or is skipped, say so with the output.
- **Attribute correctly.** Describe others' code as theirs, never as your own. When you only reviewed, state nothing was edited.
- **Git.** Never commit, push, rebase, reset, or delete branches unless asked. Do not edit another person's branch in place — branch off it. Split large reviewable changes into themed commits staged one at a time. Commit subjects use lowercase `type(scope): summary`. **Never add attribution lines** (`Co-Authored-By`, session/tool URLs, etc.) to commits or PRs, ever.
- **Leave the user's running environment alone.** Do not restart, stop, or reconfigure their containers, DBs, ports, volumes, or `.env` files unless asked. Use throwaway containers/ports for verification and remove them afterwards (`docker rm -f -v`).
- **Fix sibling mistakes.** When the user flags a pattern/bug, search the whole change for the same pattern and fix every instance before reporting back.
- **Shell traps.** Never `pkill -f`/`pgrep -f` with a pattern present in your own command line. Kill by port (`ss -ltnp | grep :3103`) in a separate command. Do not chain `sleep` with other commands.
- **Interrupted edits.** After a rejected or interrupted tool call, re-read the file before continuing — it may still have applied.

## Code conventions (all languages)
- **Match the file you are editing** (indentation, semicolons, quotes, style). Never reformat unrelated code or run a formatter over whole files.
- **ASCII only in identifiers and file names; no BOM.** Verify with `grep -rnP '[^\x00-\x7F]' <paths>` and `head -c3 file | xxd`.
- **Comments explain WHY**, not what (races, workarounds, protocol quirks, rejected alternatives). Preserve still-true comments during refactors; do not add comments that restate code.
- **Zero warnings.** `scripts/check` enforces 0 warnings in Rust (`cargo check`) and frontend (`npx oxlint --deny-warnings`).
- **Required verification gate before claiming code compiles/passes:** run `./scripts/check` (or scoped `./scripts/check --backend`, `--frontend`, `--sdk`, `--fast`). Frontend requires both `npx tsc -b` and `npm run build` (`tsc` does not validate `.scss`/asset imports; `npm run build` does).

## Verification
Verify changes live before claiming they work; say explicitly what was not run.
- **Single local gate:** `./scripts/check` runs `cargo check` (0 warnings), `cargo test --bin backend`, `npx oxlint --deny-warnings`, `npx tsc -b`, `npm run build`, `plugin-sdk/rust` check + tests, and `plugin-sdk/python` `unittest`. Add `--e2e` to also run `scripts/verify-examples`. Add permanent unit tests for pure/isolated logic; delete any ad-hoc `temp_verify` probes afterwards.
- **Disposable stack (`scripts/verify-env`):** `scripts/verify-env up [--build] [--frontend]` starts isolated Postgres (:55432), backend (:3103), and optional Vite (:5174), runs first-run setup (`admin` / `admin-verify`), and seeds sample data without touching the real stack. Supports `get`, `token`, `restart`, `snapshot`/`diff`, `down`.
- **Scripted e2e scenarios (`scripts/fake-llama/`):** drives a real backend against a scripted `llama-server` (`run_scenarios.py`) covering turns, stops, permissions, compaction, blueprints, commands, and plugins in sub-second runs. Run it after touching runner/turn/compaction/blueprints/commands and add scenarios for new behavior.
- **External plugins:** `scripts/verify-examples` runs Python SDK tests, builds Rust examples, and runs the scenario suite against a disposable backend.
- **Real dependencies & UI:** verify Ollama/Postgres/llama.cpp specifics against throwaway containers or read-only calls; drive UI changes with Playwright and inspect screenshots (see `frontend/AGENTS.md`).
- **Cleanup & disk:** remove temp files/containers (`docker rm -f -v`) and verify `git status`. `cargo test` leaves 300-450 MB binaries in `backend/target/debug/deps` — clean stale test binaries and check `df -h /` if builds or Postgres `initdb` fail oddly.

## Docs map — keep in sync with changes
- [`backend/README.md`](./backend/README.md) & `backend/data/settings*.example.json` — all backend settings, providers, command API.
- [`backend/TOOLS.md`](./backend/TOOLS.md) — tools, permissions, background jobs, SSE events.
- [`backend/BLUEPRINTS.md`](./backend/BLUEPRINTS.md) — workflow document format, storage, scheduling, blueprint API.
- [`backend/PLUGINS.md`](./backend/PLUGINS.md) — plugin traits, registry, tabs, migrations, built-in and MCP plugins.
- [`plugin-sdk/PROTOCOL.md`](./plugin-sdk/PROTOCOL.md) & [`plugin-sdk/AGENTS.md`](./plugin-sdk/AGENTS.md) — external plugin contract (update when touching `backend/src/plugins/external/`).
- [`frontend/THEMING.md`](./frontend/THEMING.md) — theme variants and palette variables.
- [`llm/README.md`](./llm/README.md) — models, context window, KV-cache quantization.
- [`docs/`](./docs) — detailed guides (`getting-started.md`, `features.md`, `voice-and-https.md`, `benchmarks.md`).
- [`CHANGELOG.md`](./CHANGELOG.md) — add an entry under `## [Unreleased]` (`### Added` / `### Changed` / `### Fixed`) for every user-visible change as part of the change itself (mention `Schema version N.` when bumping `SCHEMA_VERSION`; skip only internal refactors/tooling/docs with no user-visible effect).

## Writing docs and comments
Describe current behavior directly, not "now does X instead of Y" — unless Y actually shipped in a prior release (applies to rustdoc, JSDoc, `README.md`, and `CHANGELOG.md`; real shipped version-to-version diffs belong in `CHANGELOG.md` `Changed`/`Fixed`).
