# tyutool Git workflow

Use the [branch rules in AGENTS.md](../../AGENTS.md#working-in-this-repository) to choose the base and PR target. Work from the checkout for that branch. Inspect `git status` before switching branches, rebasing, or staging files. Protect existing work by using a separate worktree when the current checkout has unrelated changes.

## Feature work

1. Sync the development base and create a personal branch named `<initials>/<description>` with a kebab-case description.
2. Stage only the files for the change, using `git add -p` when a file contains unrelated hunks.
3. Rebase a personal branch on `origin/refactor/v3` when it needs to catch up. Follow the [repository checks](../../AGENTS.md#commands-and-checks) for the affected code.
4. Push the personal branch and open a PR against the development base.

Use `<type>(<scope>): <message>` for commits, up to 72 characters. Typical types are `feat`, `fix`, `chore`, `docs`, `refactor`, `style`, `ci`, and `build`. Common scopes include `cli`, `firmware-flash`, `serial-debug`, `gui`, `auth`, `ci`, and `release`.

## Rebases and conflicts

- Inspect conflicts with `git status`, edit the resolved files, stage those files, and use `git rebase --continue`. Use `git rebase --abort` to abandon the rebase.
- Preserve both sides' distinct chip manifest entries and Rust plugin registrations. Check for duplicate IDs and keep the matching Tauri commands in `invoke_handler`.
- Preserve unrelated dependency changes in package manifests. Resolve application versions against the intended release and the [version file list](../../scripts/lib/version-files.mjs). Bridge has its [own release line](../../crates/tyutool-bridge/AGENTS.md#branch--release-model-fork-only).
- Use `git revert` for a shared commit. Use `git reflog` to find a locally lost branch tip and recover it on a new branch. A force push requires explicit authorization.

## v3 releases and beta builds

Follow the [shared release workflow](release.md) for version preparation, tag creation, CI verification, and recovery. The release workflow builds from the tagged commit and synchronizes versions on the CI runner.

## v2 hotfixes

Use a `hotfix/<description>` branch and the [branch rules](../../AGENTS.md#working-in-this-repository). Follow the Python checkout's own `AGENTS.md` and `tools/develop.md`. On that branch, `tools/check_tag.py` validates the release tag against `TYUTOOL_VERSION` in `tyutool/util/util.py`. Prepare the version in the hotfix PR and tag the merged commit when the release is authorized.
