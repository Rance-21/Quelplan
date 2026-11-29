# Quelplan

[中文](README.md) | [English](README_EN.md)

> **BETA**：Quelplan 仍处于测试阶段，功能、界面和本地数据格式可能继续调整。建议定期导出并备份数据。

Quelplan 是一款面向 Windows 和 Linux 的本地游戏库管理与启动工具，用于整理游戏、补充游戏信息、记录游玩时间，并从一个界面启动本地或 Steam 游戏。

## 界面预览

### 游戏库

![Quelplan 游戏库](docs/screenshots/library.png)

### 游戏详情

![Quelplan 游戏详情](docs/screenshots/game-details.png)

## 功能

- 支持单个游戏、目录批量扫描和 Steam 游戏库导入。
- 从 BGM、VNDB 和 IGDB 检索游戏信息与封面。
- 浏览、搜索和排序本地游戏库。
- 编辑游戏名称、开发商、评分、发行日期、程序路径和封面。
- 标记收藏与完成状态，记录总游玩时间和最近七天的游玩情况。
- 启动本地或 Steam 游戏，并配置最多三个游戏或应用的关联启动顺序。
- 支持中文和英文界面、系统/明亮/暗色主题及自定义背景。
- 支持系统托盘、开机自启动、启动游戏后隐藏、关闭到托盘和自动更新。
- 支持本地数据导入与导出。

## 技术栈

- 桌面框架：Tauri 2
- 前端：React 19、TypeScript、Vite
- 后端：Rust、Tokio、Reqwest
- 数据存储：基于 Serde、Bincode 和 WAL 的本地存储
- 包管理器：pnpm

## 本地开发

### 环境要求

- Node.js LTS
- pnpm 10
- Rust stable
- [Tauri 2 的平台开发依赖](https://v2.tauri.app/start/prerequisites/)

### 运行与构建

```powershell
pnpm install
pnpm tauri dev
pnpm tauri build
```

### Linux RPM（Fedora）

安装 Rust stable、Node.js LTS 和 pnpm 10 后，在仓库根目录执行以下命令。首次构建会用示例文件补齐 OAuth 配置。需要 Bangumi 登录或 IGDB 查询时，在构建前填写 `src-tauri/.env` 中对应的值。

```sh
sudo dnf install gcc gcc-c++ make pkgconf-pkg-config webkit2gtk4.1-devel openssl-devel libappindicator-gtk3-devel librsvg2-devel libxdo-devel libX11-devel rpm-build
test -f src-tauri/.env || cp src-tauri/.env.example src-tauri/.env
pnpm install --frozen-lockfile
pnpm tauri build --bundles rpm --no-sign
sudo dnf install ./src-tauri/target/release/bundle/rpm/*.rpm
```

本地游戏可选择有执行权限的 Linux 程序或脚本。Proton 游戏请用 Steam 导入。多程序关联启动的全局快捷键需要 X11 会话，Wayland 下可直接启动单个游戏。上面的 `--no-sign` 用于本机试装。

### 手动发布 Windows MSI 和 Linux RPM（x86_64）

1. 将 `package.json`、`src-tauri/Cargo.toml` 和 `src-tauri/tauri.conf.json` 中的应用版本改成同一个新版本。运行 `cargo check --manifest-path src-tauri/Cargo.toml` 更新 `src-tauri/Cargo.lock`，一起提交。Git 标签用 `v<版本>`。
2. 两个平台均设置 `TAURI_SIGNING_PRIVATE_KEY` 为与应用内公钥配对的私钥文件路径。如私钥有密码，同时设置 `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`。Windows 运行 `pnpm tauri build --bundles msi`，Linux 运行 `pnpm tauri build --bundles rpm`，各自生成安装包和对应的 `.sig`。
3. 把同一版本的 MSI、RPM 和两个 `.sig` 放进同一文件夹，在仓库根目录运行 `pnpm release:manifest <文件夹>`。把安装包和该文件夹中新生成的 `latest.json` 上传到同一条 GitHub Release，标记为 Latest。清单已包含两个签名，下载地址按标签和安装包原名生成。

正式版启动时自动检查更新，也可从设置中手动检查。用户确认后下载安装，系统级 RPM 升级时可能要求管理员授权。早期禁用更新的 Linux 构建需要先手动安装一次启用更新的 RPM。

## TODO

- 支持 Epic Games 游戏库导入。
- 重构设置界面：恢复默认设置、显示版本与手动检查更新，并改善 Token 和授权状态管理。
- 增加收藏及已完成状态筛选。
- 增加重复游戏检测。
- 提升备份恢复可靠性与后续版本的数据迁移兼容性。

## 协议

本项目基于 [MIT License](LICENSE) 开源。
