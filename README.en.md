# SaveSync

[Français](README.md) · **English**

Desktop app that **automatically backs up the saves of your PC games**, Steam and non-Steam, to your own
[SaveSync-Server](https://github.com/Corrosive35/SaveSync-Server). It keeps their versions and puts everything back
in place on a fresh install. For Windows 10/11 and Linux, SteamOS included.

> **Status: version 0.1.0 released; 0.3.0-beta.2 test pre-release** (automatic retrieval between your devices and, as a
> trial, right before you play, your game picked up on a fresh installation, shared save locations, other launchers,
> Windows registry, invitations, Steam Deck plugin, automatic updates), to use with SaveSync-Server 0.3.0-beta.2. The
> app and its graphical interface work end to end: finding and linking your server, backing up each game when it closes,
> browsing its versions, restoring and undoing, and restoring everything on a new device. It has not been tried on a
> real Windows PC or a real Steam Deck yet. The `savesync` command (see [The savesync command](#the-savesync-command))
> does the same from a terminal.
>
> The main branch prepares V1: **automatic retrieval between devices** (PC ↔ Steam Deck), **other launchers**
> (Heroic, Lutris, Epic Games Launcher, GOG Galaxy) and **adding a game by hand**, described below. They are not in
> v0.1.0 and have not been tried on a real Windows PC or a real Deck yet, nor has the Game Mode plugin (Decky).

## The app

- **First launch**: SaveSync looks for your server on the local network (5 s at most) and offers
  "SaveSync on Tower"; if none is found, it lists the three useful checks and accepts an address (`tower`,
  `192.168.1.20` or a URL). The app then shows a 6-digit **verification code**: check that it matches the one in the
  server's web interface, then approve the device. Even simpler, with an **invitation** (recent server): in the
  server's web interface, **Inviter un appareil** (Invite a device); in SaveSync, **J'ai une invitation** (I have an
  invitation), then type the 10-character code (the server must be on the same network) or paste the link. The device
  is linked without any further approval. A `savesync://` link opened from the browser opens SaveSync on that screen,
  already filled in: nothing is linked until you confirm.
- **First backup**: "23 games with saves found" → **Back up everything**. When the server already holds backups, the
  **new device** assistant offers to **restore everything** (or to pick games); a different save on the device is
  always kept before being replaced.
- **Dashboard**: the status in one line ("Everything is backed up · Tower server · 3 min ago", server unreachable,
  game to review) and the list of games, with their **cover art**: the one you chose in Steam, otherwise the one in
  the Steam, Heroic or Lutris cache on the device, otherwise the one from the Steam website (downloaded once, in the
  background); failing that, the game's initial. For games outside Steam, a SteamGridDB API key can be entered under
  "Advanced".
- **Is a game missing?** If it is in the list of games without saves found ("jeux sans sauvegarde trouvée"), at the
  bottom, **Choose the folder** lets you say where it keeps its saves. SaveSync first shows what the folder contains,
  then backs the game up like the others. Your other devices offer the same location, so it must be in your personal
  folders or in the game's own folder, not elsewhere on a disk. For a game marked "Trop de fichiers" (too many files),
  only the chosen folder is backed up.
  Not sure which folder to choose? Start the game, save, then close it: a few minutes later, SaveSync may offer the
  folders that changed while you were playing. None is backed up until you choose it.
  **Add a game** is for a game SaveSync does not find at all: choose the folder where it keeps its saves and give it a
  name; everything in that folder is backed up. On your other devices, the game shows up with **Choose the folder**:
  once its folder is chosen, its latest version is restored there (your files are copied first), and it is then backed
  up like the others. Its later versions are not retrieved without you: SaveSync cannot tell whether that game is
  open, so its page shows the version that is waiting.
- **Game page**: its versions day by day (device, current, kept during a conflict, before restore), **Back up now**,
  **Restore** with a preview of added and replaced files, then **Undo**. Each version can get a **label** ("before
  the final boss") and be **pinned**: a pinned version is never deleted automatically. The "Advanced" section opens
  the save folder, lists file locations, shows which launcher found the game, and lets you add a save folder or
  remove one (its files and its versions stay). A game added by hand can be removed
  from the device there: neither its files nor its versions on the server are deleted. When SaveSync has guessed where
  the saves are, the page asks you to confirm or refuse it. Once refused, it is no longer backed up from this device;
  its files stay here, and those already sent stay in the versions on your server, existing and future ones.
- **Automatic retrieval**: when another device has backed up more recent progress, SaveSync puts it in place on
  this one, with the game closed, if you have not played here in the meantime ("Récupéré depuis Steam Deck · il y a
  2 min"). The server tells the app as soon as another version arrives (recent server): retrieval happens right away.
  Otherwise, and as a safety net, the server is asked every 2 min (every 10 min when it sends notices; an empty answer
  most of the time), at startup and as soon as it is back.
  A freshly installed game with no save on this device gets its progress back before its first launch; a Windows game
  run with Proton must have been launched once first; a reinstalled game whose saves left with it gets them back.
  Only saves, in the game's known save folders, are put in place without you: a version containing a program, a
  shortcut or a file elsewhere waits for you to check it in the restore preview. Replaced files are always copied
  first (30 days, **Undo** button). Games followed by Steam Cloud are never retrieved this way: Steam takes care of
  them. A game started outside Steam (Heroic, Lutris, Epic Games Launcher, GOG Galaxy) is seen as open when a program
  from its install folder is running, or, on Linux, when Wine is using its prefix.
- **Fresh installation**: a freshly installed game that finds files from an old installation on the device, or that
  has just been launched once (15 min at most, without old files), still gets the server's progress: those files are
  first kept among the versions ("Anciens fichiers trouvés à l'installation", "Partie du premier lancement") and in a
  copy on the device for one year. The game page says so: **Reprendre ces fichiers** (take these files back) makes
  them your progress again, **Ne plus les garder** (stop keeping them) deletes the copy. When in doubt (longer
  session, game played before SaveSync, clock off…), both playthroughs are kept and you choose.
- **Two different playthroughs**: if you played on two devices without the second one receiving the first one's
  progress (offline, for instance), both playthroughs are kept on the server, no file is replaced and the game shows
  "⚠ À vérifier". Tapping the badge opens the comparison: device, time, size and file count of each playthrough, and
  **Garder celle-ci** (keep this one). The other one stays among the versions; nothing is deleted.
- **Settings**: server (changing server unlinks the device, nothing is deleted on the server; **J'ai une invitation**
  links the device to the invitation's server, after confirmation if it was linked elsewhere), device name, start with
  the computer (on by default, the app then starts hidden), "retrieve backups from your other devices automatically"
  (on by default), notifications (problems only by default, all or none; a successful retrieval is only announced in
  "all" mode) and theme. "Advanced": Steam folder, removing the Steam launch option, SteamGridDB API key (optional, cover art for
  games outside Steam), app data folder, version.

### Retrieving right before playing (Steam launch option)

This is a trial feature, off by default: until you turn it on, SaveSync writes nothing to Steam. With the "Récupérer
votre dernière partie au lancement des jeux" setting (retrieve your latest progress when games start), each Steam game
gets your latest progress, even right after it is installed or when SaveSync was closed. To do so, SaveSync adds a
launch option to your Steam games. Your existing options are kept: `-novid` becomes `"…/savesync-run" %command% -novid`.
The option calls a small launcher kept apart from the app (`~/.local/share/savesync/bin/savesync-run` on Linux,
`%LOCALAPPDATA%\SaveSyncLauncher\savesync-run.exe` on Windows): if SaveSync is missing, broken or uninstalled, the
launcher starts the game itself.

- With Steam closed, the option is written to its settings; with Steam open, it waits until Steam closes ("Activer
  maintenant" closes Steam, then starts it again; refused while a game is running). In Game Mode, the Decky plugin sets
  it directly.
- Only installed games that Steam Cloud does not follow, and Steam accounts used since SaveSync was installed, are
  concerned. A Flatpak or Snap Steam is left untouched.
- An option you removed by hand in Steam is never put back on its own: the game's page offers **Remettre** (put
  back). A copy of every Steam file changed is kept next to it (`.savesync-bak`).
- Turning the setting off restores your original options, right away if Steam is closed, otherwise when you quit it;
  until then, games start without any retrieval. "Avancé › Retirer l'option de lancement de tous les jeux" (remove the
  launch option from all games) does the same, with Steam closed.
- A `savesync run -- %command%` option you pasted yourself (the advice up to version 0.2) stays in place and keeps
  retrieving your progress, whether the setting is on or off; turning the setting on replaces it, turning it off puts it
  back. It calls SaveSync directly: without the app, the game would no longer start. "Avancé › Retirer…" and uninstalling
  on Windows remove it, with Steam closed; with Steam open, uninstalling stops without deleting anything. On Linux,
  remove it before deleting the app.
- On Windows, uninstalling also restores your original options and removes the launcher. If Steam is open, it offers to
  let you quit it; otherwise the option and the launcher stay, and your games start normally. Your setting is kept in
  case you reinstall. On Linux, turn the setting off before deleting the app; otherwise the launcher, left in place,
  starts the games itself.

At launch, SaveSync retrieves the latest progress, starts the game, waits for it to end, then backs it up. It never
prevents the game from starting: if the server cannot be reached within 5 s, or the download makes no progress for
20 s (or takes over 3 min), the game starts without anything being written. Progress that could not be put in place
is put in place after the game if possible ("Partie de … en attente" in the list); if you played in the meantime, both
playthroughs are kept and you choose which one to continue. What happened is written to `launch.log`, in the app data
folder. The game's exit code is handed back to Steam.

No progress is put in place while the game or one of its programs is running, within 10 s of it closing, when a save
file is used by another program or was just changed (less than 2 min ago), or while Steam installs or updates the
game: it waits, then happens as soon as possible.

The interface is in French, usable with a keyboard (arrows, Enter, Escape) and a controller (D-pad or stick, A, B),
with an always visible focus, large targets and a light or dark theme following the system.

### In the Steam Deck's Game Mode (Decky plugin)

In Game Mode, a [Decky Loader](https://decky.xyz) plugin adds SaveSync to the Quick Access Menu ("⋯" button):

- the status in one line ("✓ Tout est sauvegardé · Tower · il y a 3 min", server unreachable, games to check) and
  **Sauvegarder maintenant** (back up now);
- the games to check, then the recent games, with their Steam artwork when available;
- for each game: back up now, its 5 latest versions with **Restaurer** (preview, then confirmation; **Annuler la
  restauration** puts the previous files back), the version from another device waiting to be checked, and the
  **Deux parties différentes** screen to choose which save to keep, all with the controller;
- the plugin sets the Steam launch option (your existing options are kept); before each launch, at most two
  notifications tell you that your latest progress is being retrieved, or why the game starts without it.

The plugin only works with the app: install SaveSync and link it to your server once in Desktop Mode. If "Démarrer
avec l'ordinateur" (start with the computer) is on, the plugin starts the app, hidden, when Game Mode starts;
otherwise the panel offers **Démarrer SaveSync**. It only reports problems (two different saves, backup failed,
device to link again), once each. It talks to the app only on the device itself (`127.0.0.1`), with a key renewed at
each start and readable by your account only, and only after checking that the app itself is the one answering; it
does not ask for root rights.

The plugin is not in the Decky store yet. To install it from its `SaveSync-decky-<version>.zip` archive (built by the
CI, "SaveSync-decky" artifact, or built as shown in [Development](#development)): copy it to the Deck, then, in
Decky's settings, turn on **Developer mode**; in the **Developer** section, choose **Install Plugin from ZIP File** and
select the archive.

## Installing the app

Download the installer of the latest version from the
[Releases](https://github.com/Corrosive35/SaveSync/releases):

- **Windows**: `SaveSync_<version>_x64-setup.exe`, an installer that installs for your account only, without administrator
  rights. WebView2, present on up-to-date Windows 10 and 11, is installed when missing.
- **Linux and SteamOS**: `SaveSync_<version>_amd64.AppImage`, an AppImage (make it executable, then run it; on the Steam Deck, in Desktop
  mode) and a `.deb` package.

### Updates

Installed from the AppImage or the Windows installer, SaveSync updates itself. It checks shortly after starting, then
twice a day, and only installs a new version when no game is running, nothing is in progress (backup, retrieval,
restore) and its window is closed. It then restarts on its own and tells you with a notification: "SaveSync a été mis à
jour en x.y.z". Every update is signed by the project; an unsigned version, or one older than the installed version,
is refused.

- **Pre-releases**: Réglages › Avancé › "Recevoir les préversions" (Settings › Advanced › receive pre-releases). A
  pre-release installed by hand turns them on. If you turn them off, you keep your version until the next stable
  version: never a step back.
- **Rechercher une mise à jour** (check for an update, in Settings › Advanced) checks right away and offers "Installer
  maintenant" (install now).
- **`.deb` package**: no automatic update (it would need administrator rights). SaveSync tells you when a new version
  is out and offers its download page in Settings › Advanced; install the new `.deb` like the first one.
- **Decky plugin**: Decky Loader only updates plugins from its store. Install the plugin archive again when the release
  notes ask for it.

## What SaveSync detects

- **Steam** on Windows (folder read from the registry) and on Linux, including Flatpak and Snap Steam, with every
  game library and every account on the machine.
- **Non-Steam games** added to Steam (`shortcuts.vdf`), identified by name, since their Steam ID changes from one
  machine to another.
- **Windows games run with Proton** (Steam Deck, Linux): their saves are found in the game's prefix, without Windows
  files, caches or logs.
- **Steam Cloud**: games it already tracks are flagged, so SaveSync never restores over it.
- **Heroic Games Launcher** on Linux (Flatpak included) and Windows: installed Epic Games, GOG and Amazon Games games,
  and games added in Heroic. On Linux, the saves of a Windows game run with Wine or Proton are looked for in its own
  prefix.
- **Lutris** on Linux (Flatpak included): installed Windows (Wine, Proton) and Linux games, with each game's prefix.
  Games run by an emulator are not supported yet.
- **Epic Games Launcher** and **GOG Galaxy** on Windows.
- **Games the manifest does not know**: SaveSync looks for clues in the game's files (number in `steam_appid.txt`, name
  given by Unity, Unreal, Godot or GameMaker, usual folders of Ren'Py and RPG Maker) and in what Heroic has noted for
  it. A folder is only used if it exists and contains files. It still has to be confirmed: until then, no save is put
  in place there automatically. If nothing is found, **Choose the folder** lets you point to it.
- **Games added by hand**, with the save folder chosen on each device.
- **Windows registry**: for games that keep their progress there (`HKEY_CURRENT_USER\Software\…` keys listed in the
  manifest), on Windows as well as in the `user.reg` file of a game run with Proton. Each key is backed up as a
  readable `.reg` file that the Windows Registry Editor can import, and restores from Windows to Proton and the other
  way around. Only the keys known for that game are written, never keys that start programs or configure Windows;
  the restore preview lists them ("Registre Windows : HKEY_CURRENT_USER\Software\…"), and the previous state can be
  brought back with **Annuler** (with Proton, a full copy of `user.reg` is kept for 30 days). With Proton, writing
  waits until the game and Wine have stopped. The registry is only backed up if your server supports it; otherwise
  files are sent on their own, as before. Update SaveSync on all your devices: an older version refuses to restore a
  version that contains registry keys.

A GOG or Epic game keeps the same identifier on all your devices, whatever the launcher; an Amazon, Lutris or
Heroic-added game is identified by its name, like a non-Steam game. A game seen twice on a device (for example a Steam
shortcut to a Heroic game) shows up once, and both its identifiers point to the same game on the server.

Save locations come from the community Ludusavi manifest (see [Data](#save-location-data)), matched by Steam, GOG or
Lutris identifier, by install folder, then by name. For a Steam game missing from the manifest, SaveSync reads the
game's Steam Cloud locations from the information Steam keeps on the device (`appcache/appinfo.vdf`), without
contacting Steam. Failing that, for a Proton game, it keeps the game's Windows profile and marks the result "to
confirm".

Your devices share the locations they find, if your server supports it (update it). A location that comes from
another device is only followed if a location already known here contains it; otherwise it shows as "to confirm" on the
game page, and its files are neither sent nor put in place automatically until you confirm it on this device. Sensitive
folders (keys, passwords, autostart…) are always refused. Two devices that do not follow the same locations do not
conflict: each one leaves the other's part untouched. **Update all your devices to 0.3 before confirming a location**: an
older version would send saves without those files, and they would then be removed from your other devices (a safety copy
is kept there, and the previous version stays on the server).

Each file gets a **portable path** (for example `<winDocuments>/My Games/Game/save.sav`): a save backed up on Windows
can be restored on a Steam Deck, and the other way around. In a game run with Proton, existing folders are reused
whatever their case (`My Games` or `my games`), as Wine does: never a duplicate. If two variants of the same file
already exist, only the most recently modified one is backed up.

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
| `crates/savesync-agent` | App core: `detect` (games and saves), `client` (discovery, pairing, server calls), `state` (local data), `engine` (backup and game session watching), `restore` (restore, safety copies, undo), `sync` (retrieval from other devices, two different playthroughs), `launch` (retrieval before the game), `launch_options` (Steam launch option set by SaveSync), `covers` (cover art) |
| `crates/savesync-cli` | The `savesync` command: backup and restore from a terminal |
| `crates/savesync-run` | Starting a game, and the Windows launcher placed in Steam launch options: calls SaveSync, or starts the game itself if SaveSync did not |
| `crates/savesync-app` | Tauri 2 app (`SaveSync` binary): background agent, notification icon, commands called by the interface |
| `ui/` | Interface in Svelte 5, Vite and TypeScript, built into `ui/dist` |
| `decky/` | Decky Loader plugin for Game Mode: React and TypeScript panel (rollup), Python part relaying to the app |

You need recent stable Rust and Node.js 22. On Linux, the app needs WebKitGTK and AppIndicator; on Debian or Ubuntu:

```bash
sudo apt-get install libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev libxdo-dev
```

The app embeds the interface at compile time: build `ui/` before cargo. On Windows, it also embeds the launcher:
build it first.

```bash
cargo build --release -p savesync-run
mkdir -p crates/savesync-app/binaries
cp target/release/savesync-run.exe crates/savesync-app/binaries/savesync-run-x86_64-pc-windows-msvc.exe
```

```bash
(cd ui && npm ci && npm run check && npm test && npm run build)
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo run -p savesync-app
```

To build the installers for the current system (`target/release/bundle/`):

```bash
cd crates/savesync-app && ../../ui/node_modules/.bin/tauri build
```

The Decky plugin is built with Node.js 22 and pnpm (version pinned in `decky/package.json`, for instance through
`corepack enable`); the archive to install lands in `decky/out/`:

```bash
cd decky
pnpm install --frozen-lockfile && pnpm run check && pnpm test && pnpm run build
python3 -m unittest discover -s tests
python3 package.py
```

Releasing: push a `vX.Y.Z` tag matching the version in `Cargo.toml` and `decky/package.json` (a tag containing `-`
publishes a pre-release). The workflow attaches the installers, the plugin archive and the `latest.json` update file to
the Release, then updates the pre-release channel. Updates are signed with the private key stored in the repository
secret `TAURI_SIGNING_PRIVATE_KEY` (Settings › Secrets and variables › Actions; add `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`
if the key has a password). It must match the public key in `crates/savesync-app/tauri.conf.json`, otherwise the
release stops. Without this secret, the Release ships without automatic updates. Keep an offline copy of the private
key: without it, no update can be signed anymore.

To try it without touching your data, `SAVESYNC_DATA_DIR` picks the app data folder and `SAVESYNC_STEAM_DIR` the
Steam folder.

End-to-end tests start the real server in memory, hence the side-by-side clone.

### The savesync command

```bash
cargo run -p savesync-cli -- find
```

| Command | Effect |
|---|---|
| `savesync find` | Looks for SaveSync servers on the local network (5 s at most) |
| `savesync link [address] [--name name]` | Links this device to the server: a 6-digit code is shown; check that it matches the one in the server's web interface, then allow the device. Without an address, the server is looked up on the network. The address can be a name (`tower`, `tower.local`), an IP (`192.168.1.20`, `192.168.1.20:7420`) or a URL. For a game whose files here differ from the server, the server's game is put in place (the files from here can still be taken back) |
| `savesync status` | Server state, pending backups, detected games |
| `savesync backup --all` or `savesync backup <game>` | Backs up every game now, or a single one (name or identifier, for example `steam:504230`) |
| `savesync versions <game>` | Versions of the game kept on the server |
| `savesync watch` | Stays in the foreground: each Steam game is backed up 10 s after it closes, every game is checked every 30 min, pending backups leave as soon as the server is back, and more recent progress from your other devices is retrieved, with the game closed (Ctrl+C to stop) |
| `savesync sync --all` or `savesync sync <game>` | Retrieves more recent progress from your other devices and sends this device's; two different playthroughs are both kept |
| `savesync run [game] -- <command>` | Retrieves the game if needed, runs the command, waits for it to end, then backs up. This is what the launch option set by SaveSync calls |
| `savesync launch-options --remove-all` | Removes the launch option set by SaveSync from every Steam game and restores your original options (Steam must be closed) |
| `savesync restore <game> [--version n]` | Restores the game's latest version, or the given one (number shown by `savesync versions`). A preview lists the files added and replaced, then asks for confirmation |
| `savesync restore --all` | New device: restores the latest version of every game installed here. Games not installed yet, or never launched on this device, wait: run the command again once they are installed |
| `savesync undo <game>` | Undoes the game's last restore: its previous files are put back. An undo can itself be undone |
| `savesync add <folder> [--name name]` | Adds a game by hand: everything in the folder is backed up. Without a name, the game folder's is used ("Petit Jeu" for `…/Petit Jeu/Saves`). If a game with the same name was added by hand on another device, this folder is linked to it and its latest version is restored there; `savesync status` lists such games |
| `savesync folder <game> <folder> [--yes]` | Gives the save folder of a game SaveSync has found: its content is shown, then a confirmation is asked for. If the server already has another playthrough, both are kept |
| `savesync folder <game> [--remove <folder>]` | Lists the folders given this way for the game and those SaveSync guesses or offers after you have played. With `--remove`, removes a given folder or refuses a guessed one: it is no longer backed up, but neither its files nor its versions on the server are deleted |
| `savesync remove <game>` | Removes a game added by hand from this device: neither its files nor its versions on the server are deleted |
| `savesync unlink` | Unlinks this device from the server: it forgets the server's address and its access. Nothing is deleted on the server |
| `savesync diagnose [--game <game>]` | Prints a diagnostic to attach to a request for help: names of games, their folders, the files found and the folders that changed while playing, end of the logs. Never the content of your files nor the access to the server |

`restore` accepts `--dry-run` (preview only, nothing is written), `--yes` (no question) and `--steam-cloud`: a game
tracked by Steam Cloud is only restored on this explicit request, since Steam puts its saves back by itself. A restore
is refused while the game is running. It never loses anything: if the device's saves are not on the server yet, they
are sent there first (a "before restore" version) and the restore is refused if the server does not answer; replaced
files are also copied on the device for 30 days (the `safety` folder of the app data); every downloaded file is
checked before it is put in place, and everything is put back as it was if something fails. A Windows save can be
restored into a game run with Proton, and the other way around.

`--steam folder` sets the Steam folder if it is not found. Only changed files are sent; if the server cannot be
reached, the backup is kept on the device and sent later. A file of 32 MB or more is sent in chunks when the server
allows it: after a drop, sleep mode or a restart, the upload resumes where it stopped. The device's access to the server is stored in the system
keyring, or failing that in a file only your account can read. App data lives in `%LOCALAPPDATA%\SaveSync` (Windows)
or `~/.local/share/savesync` (Linux); the `SAVESYNC_DATA_DIR` variable picks another folder, for example for a trial.

The command's messages are in French for now.

## License

SaveSync is distributed under the [PolyForm Noncommercial 1.0.0](LICENSE.md) license: you may use, change and share
it for personal or noncommercial purposes. Any commercial use requires the author's permission.

The Ludusavi manifest keeps its own license (CC BY-NC-SA 3.0) and is not included. The Decky plugin contains
`@decky/api` (LGPL-2.1) and follows the structure of decky-plugin-template (BSD-3-Clause): see
[`decky/LICENSE`](decky/LICENSE).
