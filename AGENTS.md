# AGENTS.md

tyutool is a firmware tool for Tuya-class IoT devices with a Tauri 2 + Vue 3 desktop GUI and a standalone Rust CLI. Use stable Rust, Node.js 22+, and pnpm 10+. Install JS dependencies with `pnpm install` and keep `pnpm-lock.yaml` authoritative. Building Tauri on Windows requires Rust and VS Build Tools (MSVC).

## Working in this repository

- State assumptions that affect the outcome and clarify material ambiguity. For multi-step work, state the intended checks. Reproduce bugs before fixing them and verify behavior after the change.
- Keep changes focused on the request, use the existing patterns, and remove only unused code introduced by your changes. Preserve unrelated work.
- Use `master` as the default branch for v3 development, PRs, and releases. Name feature branches `<initials>/<description>`. For Python v2 hotfixes, branch from `release/v2` as `hotfix/<description>` and target `release/v2` in the PR. Use PRs for normal changes. The sole direct-commit exception is the authorized `pnpm run release` workflow on `master`, limited to version files, `Cargo.lock`, and `CHANGELOG.md`.
- Update [docs/cli.md](docs/cli.md) in the same change whenever a CLI command, flag, default, or behavior changes. The bilingual usage guide uses this file as its source.
- For read-only delegation, give the agent an explicit command allowlist (for example, `git show`, `git log`, `git diff`, `rg`, or `cat`). Forbid `git checkout`, `git restore`, `git reset`, `git stash`, and `git clean`, including temporary switches in the shared working tree.

## Guidance by task

Before reviewing, diagnosing, or changing code, read any nested `AGENTS.md` on the relevant directory paths. Use the table to find cross-directory contracts.

| When working on | Read |
| --- | --- |
| Vue, Pinia, frontend tests, Tauri and web UI parity | [src/AGENTS.md](src/AGENTS.md) |
| Tauri commands, event names, application state | [src-tauri/AGENTS.md](src-tauri/AGENTS.md) |
| Rust crates, chip plugins, flash errors, serial I/O | [crates/AGENTS.md](crates/AGENTS.md) |
| Cobuilder Bridge protocol, grants, audit, or release | [Bridge AGENTS.md](crates/tyutool-bridge/AGENTS.md) and [PROTOCOL.md](crates/tyutool-bridge/PROTOCOL.md) |
| Flash events, diagnostics, log export, user directories, serial-debug archives, or batch-auth traces | [Logging and diagnostics](docs/agent-guidance/logging.md) |
| Auth firmware, RAM loaders, manifests, publishing, or download mirrors | [Published firmware assets](docs/agent-guidance/firmware-assets.md) |
| Moving code between Rust crates | [Core consolidation design](docs/specs/completed/2026-08-26-core-consolidation-design.md) |
| Branching, rebasing, merging, or hotfix branches | [Git workflow](docs/agent-guidance/git-flow.md) |
| tyutool version bumps, changelog, tags, or release CI | [Release workflow](docs/agent-guidance/release.md) |

Keep repository-wide rules here and place directory-specific conventions in the nearest relevant `AGENTS.md`. Keep each adjacent `CLAUDE.md` as the single line `@AGENTS.md`. Root instructions should link to topic references, which are read only when the task calls for them.

Keep shared skill workflows in `docs/agent-guidance/`. The entries in `.agents/skills/` and `.claude/skills/` hold discovery metadata, client-specific guidance where needed, and a link to the shared workflow.

## Architecture

| What the code depends on | Where it goes |
| --- | --- |
| Shared flash logic, serial I/O, pure Rust logic used by multiple frontends | `crates/tyutool-core/` |
| clap or terminal rendering | `crates/tyutool-cli/` |
| Tauri `AppHandle`, `Window`, event emission, or helpers used only by the Tauri frontend | `src-tauri/` |
| WebSocket connections and per-connection state | `crates/tyutool-serve/` or `crates/tyutool-bridge/` |
| Build and release orchestration | `scripts/` |
| Vite plugins and Node helpers for development | `vite/` |
| Application constants shared with the frontend | `src/config/` |

- `tyutool-core` owns all flash logic and helpers shared by binaries. Gate heavy dependencies behind explicitly enabled Cargo features. Core has no default feature. Use lower-case feature names that match the dependency or capability and document which consumers enable them. `libudev` is for GUI/glibc builds and stays disabled for CLI musl and CI.
- `tyutool-cli serve` uses `tyutool-serve`, the development backend for `pnpm run dev:web`. It binds to `127.0.0.1:9527` with loopback Host and absent or local Origin checks and no authentication. Preserve `validate_ws_origin`.
- Cobuilder Bridge is a shipped tray application on localhost:18730 with its own WebSocket protocol, Origin allowlist, per-connection token grants, single-execution lock, audit log, and `bridge-v*` release line.
- New chip support requires both a Rust `FlashPluginRegistry` entry and a frontend `CHIP_MANIFEST` entry. Vendor firmware is distributed as published assets. RAM loaders are verified against code-pinned digests.
- Route user-visible flash updates through typed `FlashEvent` values. Use `log::*` for developer diagnostics. Display `AuthReadComplete` credentials only in the secure GUI modal.

## Commands and checks

| Task | Command |
| --- | --- |
| Vite only / browser with local backend / native GUI | `pnpm run dev` / `pnpm run dev:web` / `pnpm run tauri:dev` |
| Frontend tests / one Vitest file | `pnpm run test` / `pnpm exec vitest run <file.test.ts>` |
| Format and lint frontend source | `pnpm run format` / `pnpm run lint` / `pnpm run lint:fix` |
| Build CLI / package GUI | `cargo build -p tyutool-cli --release` / `pnpm run tauri:build` |

Use the gates in [ci.yml](.github/workflows/ci.yml) and [bridge.yml](.github/workflows/bridge.yml) to verify changes. Rust tests live with their source and normally use inline `#[cfg(test)] mod tests` blocks.

- Run `cargo fmt --all --check` and the relevant crate tests and Clippy checks with `--all-targets -- -D warnings` for Clippy. Run Git from WSL for WSL checkouts. Lefthook formats staged TypeScript, Vue, and Rust files when it is available on PATH. Formatting checks are still required when the hook skips.
- Core feature gates use `cargo test -p tyutool-core --features zip,excel,mock-chip,record-io,download` and Clippy with the same features. Add new optional core features to dedicated CI coverage.
- For generated TypeScript bindings, run `cargo test -p tyutool-core --features ts-rs` and review changes to `src/bindings/`. CI checks these files for drift.
- Frontend gates are `pnpm run check:tauri-versions`, `pnpm run lint`, `pnpm run typecheck:scripts`, `pnpm run test:coverage`, and `pnpm run build`. Coverage and script type checks are separate from normal tests and the frontend build. For Tauri major/minor parity failures, align the Rust crate with the npm package using `cargo update -p <crate> --precise <version>`.

## Documentation layout

- `docs/specs/<date>-<name>-design.md` records the problem, decisions, and rejected options. `docs/plans/<date>-<name>.md` opens with Goal, Architecture, Tech Stack, and a File Map table, followed by checkbox tasks.
- Cross-link the spec and plan, including a `**Spec:**` line in the plan. Use the creation date (`YYYY-MM-DD`) in each filename and retain it. When work ships, move the pair into their respective `completed/` directories in one commit.
- `docs/audits/<date>-<name>.md` holds one-off audits in place. Keep user-facing references in English and the published usage guide in both English and Chinese. Match nearby internal design and process docs for language.
