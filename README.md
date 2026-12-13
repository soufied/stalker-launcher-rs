# STALKER Launcher

Native installer, manager and launcher for **S.T.A.L.K.E.R. Anomaly**, **G.A.M.M.A.** and custom Anomaly builds.
Runs on **Linux** and **Windows**.

## Requirements

- **Rust 1.78+** with `cargo`
- **Linux:** `unrar` for `.rar` archives; `wine` or Proton with `umu-run`. Optional: `gamemode`, `mangohud`.
- **Windows:** nothing extra. Anomaly and MO2 are started directly.

Arch Linux / CachyOS:

```bash
sudo pacman -S --needed base-devel rust cmake pkgconf unrar wine
```

## Build

```bash
./build.sh             # release binary for the current OS
./build.sh --test      # run unit tests first
./build.sh --win       # Windows build into dist/windows/
./build.sh --arch      # Arch Linux package into dist/
./build.sh --clean     # remove build output
```

Cross-compiling Windows from Linux needs `rustup` and `x86_64-w64-mingw32-gcc` (on Arch: `mingw-w64-gcc`).


## Data locations

| Build | Config |
|---|---|
| Portable (binary outside `/usr`) | Next to the executable |
| Installed package (`/usr/bin`) | `~/.config/stalker-launcher-rs/` |
| Windows | Next to the `.exe` |

## Known limitations

- Some maintenance steps (permissions, USVFS, Wine prefix reset) are Linux-only and are skipped on Windows.
- The Anomaly and GAMMA install pipelines are not yet validated end-to-end on Windows.

## Credits

- [S.T.A.L.K.E.R. G.A.M.M.A.](https://github.com/Grokitach/Stalker_GAMMA) by Grokitach
- [S.T.A.L.K.E.R. Anomaly](https://www.moddb.com/mods/stalker-anomaly) on ModDB
- RayLink by stormie-labs: [RayLink-Engine](https://github.com/stormie-labs/RayLink-Engine), [RayLink-Coop](https://github.com/stormie-labs/RayLink-Coop), [RayLink-Launcher](https://github.com/stormie-labs/RayLink-Launcher)
- Based on [gamma-launcher](https://github.com/Mord3rca/gamma-launcher) by Mord3rca, rewritten in Rust

## License

GPL-3.0-only. See [LICENSE](LICENSE).
