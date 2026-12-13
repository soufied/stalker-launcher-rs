# STALKER Launcher

A native installer, manager and launcher for **S.T.A.L.K.E.R. Anomaly**, **G.A.M.M.A.** and custom Anomaly builds.
One app keeps several game setups as separate **instances**, each with its own game folder, Mod Organizer 2 setup, Wine prefix and runner options.

Runs on **Linux** (Arch Linux / CachyOS first-class) and **Windows**.

---

## Features

### Instances
- Several independent setups in one app: GAMMA, vanilla Anomaly, custom builds.
- Switch from the sidebar dropdown, manage them from **Manage instances**.
- Create an empty instance or **duplicate** an existing one. A duplicate clears the game, GAMMA and MO2 paths, so two instances never share an install.
- Rename, change type, and delete instances. Deleting an instance removes only its settings file. Game and MO2 folders are never touched.
- Switching is blocked while a job or a game is running.

### Where things are stored
- **Instance settings** go into a *storage folder* that you can change in Manage instances. Existing settings files are copied to the new folder, never overwritten.
- **Instance index** (`instances.toml`) lives next to the executable or in the user config folder (see below).
- **Game files** live wherever you point the instance: Anomaly folder, GAMMA / MO2 folder, Wine prefix, Proton.

### Launching
- **Mod Organizer 2**: recommended for GAMMA. MO2 activates the virtual mod list, then starts the game.
- **Modded Game**: headless launch through MO2 with a configurable shortcut title.
- **Anomaly Launcher** and **Anomaly Game**: vanilla pieces, without mods.
- Live process tracking, with kill and graceful shutdown for the whole process tree.
- **Linux**: runs through Wine, Proton (via UMU) and GameMode, when available.
- **Windows**: starts executables directly. No Wine, Proton, UMU or GameMode.

### Install and maintenance
- Anomaly 1.5.3 and GAMMA setup: download, MD5 verification, extraction of `.zip`, `.7z` and `.rar`.
- Full sync and update pipeline, checksum checks, modpack definition test.
- Cache and download maintenance: purge downloads, clear temp staging, prune incomplete transfers, shader cache clean.
- Diagnostics: kill processes, reset Wine prefix, verify Anomaly integrity, reset DXVK and D3D overrides, remove ReShade.
- Mods and configuration: rebuild mod cache, sync and repair `ModOrganizer.ini`, re-index presets, fix permissions, USVFS workaround, keymap switch.

### Interface
- Left sidebar: instance switcher, sections (Dashboard, Paths, Tweaks, Settings, Console), process status, save, dark and light theme.
- Console Log: a resizable panel at the bottom. Toggle it from the sidebar.
- System tray: Linux uses DBus (`ksni`), Windows uses the native notification area (`tray-icon`).

---

## Platform support

| Platform | Status | Notes |
|---|---|---|
| Arch Linux / CachyOS | Primary | Package via `./build.sh --arch`. |
| Other Linux distributions | Expected to work | Install Wine, UMU and the other runtime tools yourself. |
| Windows 10 / 11 (64-bit) | Supported | Build with `./build.sh --win` (or natively in MSYS2 / Git Bash). |
| macOS | Not supported | Not planned. |

---

## Requirements

### Linux
- Rust 1.78 or newer, with `cargo`, `pkg-config` and `cmake`.
- Runtime: `unrar` (for `.rar` archives), `wine` or Proton with `umu-run`.
- Optional: `gamemode`, `mangohud`.

Arch Linux / CachyOS:

```bash
sudo pacman -S --needed base-devel rust cmake pkgconf unrar wine
sudo pacman -S --needed gamemode mangohud      # optional
paru -S umu-launcher-git                       # optional
```

### Windows
- Rust with the `x86_64-pc-windows-msvc` or `x86_64-pc-windows-gnu` target, or MSYS2 with the mingw toolchain.
- Anomaly and MO2 are started directly. Install them as you would on any other Windows machine.

---

## Building

All builds go through `build.sh`:

```bash
./build.sh               # release binary for the current OS
./build.sh --test        # run the unit tests first
./build.sh --win         # Windows build into dist/windows/
./build.sh --arch        # Arch Linux package (.pkg.tar.zst) into dist/
./build.sh --arch --install   # build the package and install it with pacman
./build.sh --clean       # remove target/, dist/ and packaging artifacts
./build.sh --help
```

Options can be combined, for example `./build.sh --clean --win`.

Output:
- `dist/stalker-launcher-rs` on Linux, `dist/stalker-launcher-rs.exe` on Windows.
- `dist/windows/` contains the Windows executable together with the README and the license.
- `dist/*.pkg.tar.zst` for `--arch`.

### Cross-compiling Windows from Linux
`--win` on Linux needs:
- `rustup` (it adds the `x86_64-pc-windows-gnu` target automatically),
- `x86_64-w64-mingw32-gcc` (mingw-w64 toolchain). On Arch: `sudo pacman -S mingw-w64-gcc`.

---

## Running

Linux:

```bash
./target/release/stalker-launcher-rs      # from a build
stalker-launcher-rs                       # after installing the package
```

Windows: run `stalker-launcher-rs.exe`.

On first start the launcher creates an instance from your existing config, or a new one. Set the game folder on the **Paths** tab, or use **Auto-Detect Paths**.

---

## Where the launcher keeps its data

| Build | Index file (`instances.toml`) | Default settings file |
|---|---|---|
| Portable build (binary anywhere except `/usr`) | Next to the executable | Next to the executable (`config.toml`) |
| Installed package (`/usr/bin`) | `~/.config/stalker-launcher-rs/` | `~/.config/stalker-launcher-rs/` |
| Windows `.exe` | Next to the `.exe` | Next to the `.exe` |

Non-default instances store their settings in `instances/<id>/config.toml` inside the storage folder. You can change the storage folder in Manage instances.

Downloads are kept inside the game folder by default. Set **Download cache** on the Paths tab to store them elsewhere.

---

## Configuration

Settings are edited in the UI and saved as `config.toml` for the active instance. Important fields:

```toml
anomaly_path = "/home/you/Games/Anomaly"
gamma_path   = "/home/you/Games/GAMMA"
cache_path   = "/tmp"

[runner]
proton_path = "/usr/share/steam/compatibilitytools.d/proton-cachyos-slr"
wine_prefix = "$HOME/.local/share/wineprefixes/stalker_anomaly_gamma"
use_umu = true
use_gamemode = true
headless_mod_launch = true

[tray]
minimize_to_tray = true
close_action = "Exit"
```

On Windows the Proton and Wine fields are unused.

---

## Known limitations

- Steam "Spacewar" (AppID 480) identity spoofing is not functional. The related settings are kept but have no effect.
- Windows support covers launching, instances, the tray and process control. Some maintenance tools (permissions, USVFS workaround, Wine prefix reset) are Linux-only and are reported as skipped on Windows.
- The Anomaly and GAMMA install pipelines have not been validated end-to-end on Windows.

---

## Project layout

```
src/
  instances.rs          instance index, storage folders, instance file locations
  config.rs             per-instance settings (AppConfig)
  runner.rs             launch pipeline (Wine/Proton/UMU on Linux, direct exe on Windows)
  process.rs            process tracking (/proc on Linux, tasklist/taskkill on Windows)
  tray.rs               tray icon (ksni on Linux, tray-icon on Windows)
  mods/                 mod downloaders and installers
  commands/             install, check, maintenance and shader commands
  ui/                   egui interface: sidebar, instance manager, tabs, theme
packaging/
  PKGBUILD              Arch Linux package recipe
  stalker-launcher-rs.desktop
build.sh                build, test and packaging entry point
```

---

## Credits

Based on the original work in [gamma-launcher](https://github.com/Mord3rca/gamma-launcher) by **Mord3rca**, rewritten and extended in Rust.

---

## License

GPL-3.0-only. See [LICENSE](LICENSE).
