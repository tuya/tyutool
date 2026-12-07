# Published firmware assets

Vendor firmware images are **published assets, never compiled in**. Two families share one
layout, one generator core and one Gitee publisher, and differ only in prefix, manifest key
and release tag:

| Family | Source dir / tag | Consumer | How a version is chosen |
|---|---|---|---|
| `auth-firmware` | `assets/auth-firmware/` | batch-flash-auth UI | the operator picks one from the manifest |
| `ram-loader` | `assets/ram-loader/` | `tyutool_core::ram_loader` (LN882H, GD32VW553) | **the plugin pins one `(chip, version, sha256)`**; the manifest is only a lookup table |

```
assets/<family>/<chip>/<family>-<chip>-<version>.bin   # source/GitHub asset is immutable
assets/<family>/<chip>/<family>-<chip>-<version>.txt   # optional notes → manifest `notes`
```

- **Do not `include_bytes!` a vendor image.** Both RAM loaders used to be embedded; they are
  not any more, and neither is anything comparable. Behaviour that needs a blob at runtime
  fetches it through `ram_loader` (or the auth-firmware path) and verifies it.
- **The digest lives in the code, not in the manifest.** `ram_loader::resolve` checks the
  bytes against the plugin's `RamLoaderRef`, so a rolled or tampered manifest cannot swap
  the loader, and publishing a new version never changes what a shipped tool uploads.
  Shipping a new loader is therefore two halves — publish the asset, *then* bump the
  constant and release the tool.
- **Naming and scanning rules are enforced by the generator**, shared in
  `scripts/lib/firmware-asset-manifest.ts`; each family adds only a thin entry point
  (`scripts/generate-{auth-firmware,ram-loader}-manifest.ts`). Adding a third family means
  another entry point, not another copy of the scanner or of
  `scripts/publish-gitee-release-assets.sh`, which treats Gitee as a
  replaceable mirror while source and GitHub assets remain immutable.
- **Adding a mirror touches three places**: `ram_loader::MANIFEST_MIRRORS`,
  `AUTH_FIRMWARE_SOURCES` in `src/features/batch-flash-auth/auth-firmware.ts`, and
  `ALLOWED_FETCH_HOSTS` in `src-tauri/src/updater.rs`.
- **Tests never reach the network.** The pinned constant is checked against the repo asset
  by `ram_loader::repo_asset_bytes`; flow tests feed the plugins synthetic loader bytes.
- `TYUTOOL_RAM_LOADER_DIR` is the air-gapped escape hatch (read-only, documented in
  `docs/cli.md`). A file that is present but fails verification is an error, never a
  silent re-download.
