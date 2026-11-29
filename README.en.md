# SaveSync

[Français](README.md) · **English**

Desktop app that **automatically backs up the saves of your PC games**, Steam and non-Steam, to your own
[SaveSync-Server](https://github.com/Corrosive35/SaveSync-Server). It keeps their versions and puts everything back
in place on a fresh install. For Windows 10/11 and Linux, SteamOS included.

> **Status: in development.** What works today: **detecting games and their saves**, which you can try on your
> machine (see [Trying the detection](#trying-the-detection)). Automatic backup, restore and the graphical interface
> come next.

## What SaveSync detects

- **Steam** on Windows (folder read from the registry) and on Linux, including Flatpak and Snap Steam, with every
  game library and every account on the machine.
- **Non-Steam games** added to Steam (`shortcuts.vdf`), identified by name, since their Steam ID changes from one
  machine to another.
- **Windows games run with Proton** (Steam Deck, Linux): their saves are found in the game's prefix, without Windows
  files, caches or logs.
- **Steam Cloud**: games it already tracks are flagged, so SaveSync never restores over it.

Save locations come from the community Ludusavi manifest (see [Data](#save-location-data)). For a Proton game missing
from the manifest, SaveSync keeps the game's Windows profile and marks the result "to confirm".

Each file gets a **portable path** (for example `<winDocuments>/My Games/Game/save.sav`): a save backed up on Windows
can be restored on a Steam Deck, and the other way around.

## Trying the detection

With Rust installed, from a side-by-side clone of both repositories (see [Development](#development)):

```bash
cargo run --example scan -- --download
```

| Option | Effect |
|---|---|
| `--download` | Downloads or updates the Ludusavi manifest (with `curl`), then detects |
| `--manifest file.yaml` | Uses a local Ludusavi manifest |
| `--files` | Lists the save files found |
| `--config` | Also includes settings files |
| `--steam folder` | Sets the Steam folder if it is not found |

Without options, the cached manifest is used if there is one.

## Save location data

SaveSync relies on the [Ludusavi manifest](https://github.com/mtkennerly/ludusavi-manifest), whose data comes from
[PCGamingWiki](https://www.pcgamingwiki.com) and is published under the
[CC BY-NC-SA 3.0](https://creativecommons.org/licenses/by-nc-sa/3.0/) license. This data is not bundled with
SaveSync: it is downloaded from its source, then cached on your machine.

## Development

The format exchanged with the server (`savesync-core`) lives in the server repository and is used through a relative
path: clone both repositories **side by side**.

```
projects/
├── SaveSync/
└── SaveSync-Server/
```

| Crate | Purpose |
|---|---|
| `crates/savesync-agent` | App core: `detect` (games and saves); `engine` (automatic backup) and `restore` to come |

Recent stable Rust:

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```
