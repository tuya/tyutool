# 发布流程

## 临时低版本 GUI 调试包

当需要验证应用内更新展示时，可构建一个仅本次有效的低版本 GUI 包：

```bash
pnpm run build:gui:debug-version 0.0.1
```

- 该命令只临时覆盖 `src-tauri/Cargo.toml` 和 `src-tauri/tauri.conf.json` 的版本号
- 当前仅支持在 Windows 上执行；若在其他平台运行会直接报错退出
- 前端显示版本通过 `APP_VERSION` 注入为指定值
- 构建结束后会自动恢复 `src-tauri/Cargo.toml`、`src-tauri/tauri.conf.json` 和根目录 `Cargo.lock`
- 为避免生成正式更新元数据，调试构建会临时关闭 `tauri.conf.json` 中的 updater artifact 输出
- 调试产物输出到 `.tmp/debug-builds/<version>-<timestamp>/`，当前复制 Windows 安装包产物（setup `.exe` 和 `.msi`）
- 该命令只用于本地调试，不会修改 `CHANGELOG.md` 或执行正式发布流程

## 发布新版本或恢复失败的发布

正式发版的准备、自动发版、手动发版 PR、校验和失败恢复统一使用[发版流程](agent-guidance/release.md)。需要构建 beta 包时，按同一流程使用 GitHub Actions 的手动触发入口。

## 撤回已发布的版本

版本已正式发布（用户可见、`latest.json` 生效）后发现问题，按影响面处理：

```bash
# 1. 立即止血：把该 Release 改回草稿，其 latest.json 资源随之下线，
#    应用内更新器拿不到 → 停止向用户推送该版本
gh release edit v3.0.14 --draft=true

# 2. 如需彻底移除（含 tag）
gh release delete v3.0.14 --cleanup-tag --yes
git tag -d v3.0.14
```

- 若要让更新器回退到上一版本：把上一版的 `latest.json` 与 `release.json` 重新作为"最新"发布
  （在上一版 Release 上 `gh release upload <prev-tag> latest.json release.json --clobber`，或重发上一版），
  使更新器读到旧版本号、不再提示升级。注意 Tuya OSS 固定入口
  （`.../pruduct/tyutool/latest/release.json`）由外部流水线同步，回滚需同步处理。
- 已被用户下载/安装的安装包无法收回；撤回只能阻止尚未升级的用户继续装到问题版本。

## 范围说明

- Beta：`workflow_dispatch` 仅构建产物自测，不创建 Release。
- 双 manifest 分区域更新：每个条目含 `url`、`url_github`、`url_tuya` 三个字段。`latest.json` 的 `url` 等于 `url_github`（海外入口）；`release.json` 是其大陆版——内容相同但 `url` 等于 `url_tuya`（Tuya OSS 镜像）。两个文件都由 CI 生成并挂载到 GitHub Release；`verify-release` 校验 `release.json` 恰为 `latest.json` 的 url_tuya 变换。
- Tuya OSS：产物与 `release.json` 由外部 tuyaopen-oss-publish 流水线搬运；`release.json` 会被同步到固定入口 `.../pruduct/tyutool/latest/release.json`，作为大陆的更新检查端点（GUI updater 端点与 CLI `--source tuya` 都指向它）。GitHub 发版到 OSS 同步完成之间，大陆入口短暂停留在旧版本。
- 应用版本的 Gitee 镜像只保留 `latest.json` 和 `release.json`，不上传 GUI/CLI 可执行文件；Gitee 固件镜像（`auth-firmware`、`ram-loader`）由各自工作流覆盖上传。客户端更新逻辑只使用 `url` 字段；`url_github` / `url_tuya` 镜像字段供外部系统读取，不生成 `url_gitee`。
- manifest 的更新说明为中英双语同一文本块，不按应用语言切换。
