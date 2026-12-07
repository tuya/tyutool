# tyutool v3 release workflow

Use this workflow for the main tyutool release line on `refactor/v3`. The [repository branch rules](../../AGENTS.md#working-in-this-repository) define the release exception and the PR policy. Bridge uses its [own release workflow](../../crates/tyutool-bridge/AGENTS.md#branch--release-model-fork-only). Firmware assets follow the [publishing contract](firmware-assets.md).

`v<X.Y.Z>` tags trigger the [release workflow](../../.github/workflows/release.yml), which syncs version fields for the build on CI runners. Prepare the version in Git before tagging. A manual workflow dispatch produces beta artifacts with a `.beta` filename suffix. The [release guide](../release.md) describes the regional manifests, rollback, and local debug packaging.

## Automated release

Use `pnpm run release <X.Y.Z>` from a clean checkout on `refactor/v3` when the release is authorized and the operator can push the release commit. Install `git-cliff` for the changelog draft and verify GitHub CLI authentication with `gh auth status`.

The [script](../../scripts/release.ts) fetches current refs, requires zero local/remote divergence, checks that the tag is unused locally and remotely, and checks that CI passed for HEAD. It opens `CHANGELOG.md` in the configured editor and validates the edited section before proceeding. For a GUI editor, use a blocking command such as `EDITOR="code --wait"`.

After validation, the script synchronizes [VERSION_FILES](../../scripts/lib/version-files.mjs), updates `Cargo.lock`, and stages those paths plus `CHANGELOG.md`. It creates the release commit and tag, pushes the branch, and then pushes the tag. Use this direct-commit exception only for the release script's version, lockfile, and changelog changes.

## Manual release through a PR

Use a release PR when the version and changelog should be reviewed before merging or when direct release push permissions are unavailable.

1. Start from a clean checkout of the current `refactor/v3` and create `<initials>/release-<version>`.
2. From that checkout's repository root, run `pnpm run version:set <X.Y.Z>`. Edit the changelog as described below. Run `cargo update --workspace` to refresh `Cargo.lock`.
3. Stage the paths declared by `VERSION_FILES` plus the lockfile and changelog. This Bash example reads the same list as the release script, including the root `Cargo.toml`.

   ```bash
   node --input-type=module -e '
     import { spawnSync } from "node:child_process";
     import { VERSION_FILES } from "./scripts/lib/version-files.mjs";

     const paths = VERSION_FILES.map(({ path }) => path);
     paths.push("Cargo.lock", "CHANGELOG.md");
     const result = spawnSync("git", ["add", "--", ...paths], { stdio: "inherit" });
     process.exit(result.status ?? 1);
   '
   git diff --cached --name-only
   ```

   Confirm the staged paths and diff contain only the intended release changes before committing. Commit the release bump and open a PR to `refactor/v3` when authorized.
4. After the PR merges, identify the exact merged release commit on `refactor/v3`. Verify its CI status, changelog, and version files. Confirm the tag is unused. When authorized, tag that commit as `v<X.Y.Z>` and push that tag.

## Changelog

Use the existing bilingual structure. The release script opens this format for curation.

```markdown
## [3.2.2] - 2026-07-09

### 新功能

- `module`：中文描述

### 问题修复

- `module`：中文描述

---

### Features

- `module`: English description

### Bug Fixes

- `module`: English description
```

Remove the draft marker `<!-- 润色后删除本行 / remove this line after editing -->` before tagging. Use a standalone `---` to separate the Chinese and English blocks. A Chinese-only entry can omit the divider and English block. The updater uses the divider to select a language block.

## Verify and recover

- Confirm that CI builds the CLI and GUI matrices and uploads the expected assets. It creates a GitHub draft, generates the two update manifests, mirrors metadata to Gitee, and publishes after [asset and manifest verification](../../scripts/verify-release.ts) passes. Use the workflow and verifier for the current artifact list.
- Treat a failed preflight as actionable. Check the exact branch and HEAD, the working tree and remote divergence, the existing local and remote tag, and the HEAD CI run. If the editor returns before saving, reopen with a blocking editor command.
- For a failed CI job after tagging, inspect the exact tag run and verification output. Retry failed jobs on that tag when the source and inputs are correct. If a code change is needed, land it through a PR and use a fresh patch release unless the operator explicitly authorizes replacing an unpublished tag.
- When replacement of a failed draft is authorized, first confirm the Release is still a draft. Removing the draft and its remote tag uses `gh release delete <tag> --cleanup-tag --yes`. Remove the local tag with `git tag -d <tag>` if present. Resume the manual tagging step from the corrected release commit or use the automated workflow if the version bump is still pending.
- Follow the [published release rollback guide](../release.md#撤回已发布的版本) for a version users can already download.
