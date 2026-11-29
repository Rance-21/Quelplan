# Quelplan

[中文](README.md) | [English](README_EN.md)

> **BETA**: Quelplan is still in testing. Features, interfaces, and the local data format may change. Export and back up your data regularly.

Quelplan is a local game library manager and launcher for Windows and Linux. It helps you organize games, retrieve game information, track playtime, and launch local or Steam games from one place.

## Screenshots

### Game Library

![Quelplan game library](docs/screenshots/library.png)

### Game Details

![Quelplan game details](docs/screenshots/game-details.png)

## Features

- Add individual games, scan directories in batches, or import a Steam library.
- Retrieve game information and covers from BGM, VNDB, and IGDB.
- Browse, search, and sort the local game library.
- Edit game names, developers, scores, release dates, executable paths, and covers.
- Mark games as favorites or completed, and track total playtime and activity from the last seven days.
- Launch local or Steam games and configure an ordered launch chain of up to three games or applications.
- Use Chinese or English, follow the system/light/dark theme, and choose custom backgrounds.
- Use the system tray, start on boot, hide after launching a game, close to tray, and receive automatic updates.
- Import and export local data.

## Tech Stack

- Desktop framework: Tauri 2
- Frontend: React 19, TypeScript, Vite
- Backend: Rust, Tokio, Reqwest
- Data storage: local storage based on Serde, Bincode, and WAL
- Package manager: pnpm

## Local Development

### Requirements

- Node.js LTS
- pnpm 10
- Rust stable
- [Tauri 2 platform prerequisites](https://v2.tauri.app/start/prerequisites/)

### Run and Build

```powershell
pnpm install
pnpm tauri dev
pnpm tauri build
```

### Linux RPM (Fedora)

Install Rust stable, Node.js LTS and pnpm 10, then run these commands from the repository root. To enable Bangumi login or IGDB searches, fill in the corresponding credentials in `src-tauri/.env` before building.

```sh
sudo dnf install gcc gcc-c++ make pkgconf-pkg-config webkit2gtk4.1-devel openssl-devel libappindicator-gtk3-devel librsvg2-devel libxdo-devel libX11-devel rpm-build
test -f src-tauri/.env || cp src-tauri/.env.example src-tauri/.env
pnpm install --frozen-lockfile
pnpm tauri build --bundles rpm --no-sign
sudo dnf install ./src-tauri/target/release/bundle/rpm/*.rpm
```

Select an executable Linux binary or script for a local game. Use Steam import for Proton titles. Global hotkeys for linked programs require an X11 session. Single-game launches also work on Wayland. The `--no-sign` option above is for local test builds.

### Manual Windows MSI and Linux RPM releases (x86_64)

1. Set the same new app version in `package.json`, `src-tauri/Cargo.toml`, and `src-tauri/tauri.conf.json`. Run `cargo check --manifest-path src-tauri/Cargo.toml` and commit the updated `src-tauri/Cargo.lock` alongside them. Use the Git tag `v<version>`.
2. On each platform, set `TAURI_SIGNING_PRIVATE_KEY` to the path of the private key matching the app’s configured public key. Set `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` if the key is password-protected. Run `pnpm tauri build --bundles msi` on Windows and `pnpm tauri build --bundles rpm` on Linux to produce each installer and its `.sig` file.
3. Place both installers and their signatures in one directory. From the repository root, run `pnpm release:manifest <directory>`. Upload the MSI, the RPM, and the newly generated `latest.json` from that directory to the same GitHub Release and mark it as Latest. The manifest contains both signatures and uses the tag and original installer filenames for the download URLs.

Release builds check for updates on startup and from Settings. Users confirm before downloading and installing. A system-wide RPM upgrade may prompt for administrator authorization. Earlier Linux builds with update checks disabled require a one-time manual upgrade.

## TODO

- Add Epic Games library import.
- Redesign the settings interface with reset-to-default controls, version information, manual update checks, and clearer token and authorization status.
- Add filters for favorite and completed games.
- Detect duplicate games.
- Improve backup and restore reliability and data migration compatibility between future versions.

## License

This project is open source under the [MIT License](LICENSE).
