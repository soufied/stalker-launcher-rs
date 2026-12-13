# STALKER Launcher

A mod launcher for **S.T.A.L.K.E.R.** games. Install and run **S.T.A.L.K.E.R. Anomaly**, **G.A.M.M.A.**, custom Anomaly builds and co-op builds such as **RayLink** from one place, with separate instances for each setup.

Runs on **Linux**. **Windows** support is untested.

## What it does

- **Instances.** Each setup (GAMMA, Anomaly, custom build, RayLink co-op) has its own folders, Wine prefix, Proton and launch settings.
- **Installation.** Downloads Anomaly 1.5.3 from ModDB, verifies it and installs it. Installs G.A.M.M.A. and Mod Organizer 2.
- **Launching.** Starts games through Mod Organizer 2 or directly, on Linux through Proton, UMU and GameMode.
- **Co-op.** Builds a separate RayLink stand next to your GAMMA install, without installing GAMMA twice.
- **Steam.** Optional Spacewar identity and Steam detection on both platforms.

## Requirements

- **Rust 1.78+** with `cargo`
- **Linux:** `unrar` for `.rar` archives; `wine` or Proton with `umu-run`. Optional: `gamemode`, `mangohud`.
- **Windows:** untested, see [Known limitations](#known-limitations).

Arch Linux / CachyOS:

```bash
sudo pacman -S --needed base-devel rust cmake pkgconf unrar wine
```

## Build

```bash
./build.sh             # everything: Linux binary, Windows build, Arch package
./build.sh --bin       # standalone executable for this OS into dist/
./build.sh --win       # Windows build into dist/windows/
./build.sh --arch      # Arch Linux package into dist/
./build.sh --test      # run unit tests first
./build.sh --clean     # remove build output
```

With no options each target is built if its tools are available; missing ones are skipped with a warning. Selecting a target explicitly makes it required.

Cross-compiling Windows from Linux needs `rustup` and `x86_64-w64-mingw32-gcc` (on Arch: `mingw-w64-gcc`).


## Data locations

| Build | Config |
|---|---|
| Portable (binary outside `/usr`) | Next to the executable |
| Installed package (`/usr/bin`) | `~/.config/stalker-launcher-rs/` |
| Windows | Next to the `.exe` |

## Known limitations

- Some maintenance steps (permissions, USVFS, Wine prefix reset) are Linux-only and are skipped on Windows.
- **Windows is untested.** The code builds for Windows, but the launcher has not been run there yet. The Anomaly and GAMMA install pipelines are not validated end-to-end on Windows.

## Credits

- [S.T.A.L.K.E.R. G.A.M.M.A.](https://github.com/Grokitach/Stalker_GAMMA) by Grokitach
- [S.T.A.L.K.E.R. Anomaly](https://www.moddb.com/mods/stalker-anomaly) on ModDB
- [S.T.A.L.K.E.R. Dead Air](https://www.moddb.com/mods/dead-air) on ModDB
- RayLink by stormie-labs: [RayLink-Engine](https://github.com/stormie-labs/RayLink-Engine), [RayLink-Coop](https://github.com/stormie-labs/RayLink-Coop), [RayLink-Launcher](https://github.com/stormie-labs/RayLink-Launcher)
- Based on [gamma-launcher](https://github.com/Mord3rca/gamma-launcher) by Mord3rca, rewritten in Rust

## License

GPL-3.0-only. See [LICENSE](LICENSE).
