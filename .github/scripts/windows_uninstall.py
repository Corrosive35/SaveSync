"""Essai de l'installeur Windows : un jeu Steam doit démarrer une fois et une seule, que SaveSync soit installé ou non.

Steam est simulé : un dossier, et un programme nommé steam.exe. L'essai désinstalle le SaveSync de la machine et change
son réglage : il ne tourne que dans la CI."""

import contextlib
import os
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import time
import traceback
from pathlib import Path

if os.environ.get("GITHUB_ACTIONS") != "true":
    sys.exit("Cet essai désinstalle SaveSync : il ne tourne que dans la CI.")

LOCAL = Path(os.environ["LOCALAPPDATA"])
APP = LOCAL / "SaveSync"
EXE = APP / "SaveSync.exe"
LAUNCHER = LOCAL / "SaveSyncLauncher" / "savesync-run.exe"
UNINSTALLER = APP / "uninstall.exe"
OURS = f'"{LAUNCHER}" %command% -novid'
MANUAL = f'"{EXE}" run -- %command%'
CONFIG = """"UserLocalConfigStore"
{
\t"Software"
\t{
\t\t"Valve"
\t\t{
\t\t\t"Steam"
\t\t\t{
\t\t\t\t"apps"
\t\t\t\t{
\t\t\t\t\t"10"
\t\t\t\t\t{
\t\t\t\t\t\t"LaunchOptions"\t\t"%s"
\t\t\t\t\t}
\t\t\t\t}
\t\t\t}
\t\t}
\t}
}
"""


def config(option):
    return CONFIG % option.replace("\\", "\\\\").replace('"', '\\"')


def fail(message):
    text = message.replace("%", "%25").replace("\r", "").replace("\n", "%0A")
    print(f"::error title=Installeur Windows::{text}", flush=True)
    sys.exit(1)


def state():
    """Ce qui reste sur la machine : les traces d'un runner ne se consultent pas après coup."""
    lines = []
    for folder in (APP, LAUNCHER.parent):
        names = sorted(path.name for path in folder.iterdir()) if folder.is_dir() else "absent"
        lines.append(f"{folder} : {names}")
    with contextlib.suppress(OSError):
        log = (APP / "launch.log").read_text(encoding="utf-8", errors="replace")
        lines += ["launch.log :", *log.splitlines()[-15:]]
    return "\n".join(lines)


def check(seen, expected, message):
    if seen != expected:
        fail(f"{message}\nattendu : {expected!r}\nobtenu : {seen!r}\n{state()}")
    print("ok :", message, flush=True)


def wait(condition, message):
    end = time.monotonic() + 120
    while not condition():
        if time.monotonic() > end:
            fail(f"{message} : toujours pas après 2 minutes\n{state()}")
        time.sleep(0.5)
    print("ok :", message, flush=True)


def install(setup):
    subprocess.run([setup, "/S"], check=True, timeout=300)
    wait(EXE.exists, "installé")


def setting(value=None):
    with contextlib.closing(sqlite3.connect(APP / "state.sqlite", timeout=20)) as db:
        if value is not None:
            db.execute("INSERT OR REPLACE INTO settings VALUES ('launch.auto_options', ?)", [value])
            db.commit()
        return db.execute("SELECT value FROM settings WHERE key = 'launch.auto_options'").fetchone()


def play(work):
    """Ce que Steam fait de l'option : le lanceur, puis la commande du jeu."""
    seen = work / "vu"
    seen.unlink(missing_ok=True)
    game = f"open({str(seen)!r}, 'a').write('x'); raise SystemExit(7)"
    code = subprocess.run([LAUNCHER, sys.executable, "-c", game], timeout=300).returncode
    return code, seen.read_text() if seen.exists() else ""


def main(setup, work):
    steam = work / "Steam"
    local = steam / "userdata" / "1001" / "config" / "localconfig.vdf"
    local.parent.mkdir(parents=True)
    (steam / "steamapps").mkdir()
    os.environ["SAVESYNC_STEAM_DIR"] = str(steam)

    install(setup)
    empty = subprocess.run([EXE, "launch-options", "--remove-all"], timeout=120)
    check(empty.returncode, 0, "rien à retirer")
    setting("true")
    LAUNCHER.parent.mkdir(exist_ok=True)
    shutil.copy(APP / "savesync-run.exe", LAUNCHER)
    (LAUNCHER.parent / "target").write_text(str(EXE), encoding="utf-8")
    local.write_text(config(OURS), encoding="utf-8", newline="\n")
    check(play(work), (7, "x"), "SaveSync installé : le jeu démarre une fois et rend son code")

    # Sans fichier `target` à côté de lui, le lanceur attend simplement le programme qu'on lui donne.
    fake = steam / "steam.exe"
    shutil.copy(APP / "savesync-run.exe", fake)
    ready = work / "ouvert"
    opened = f"import sys; open({str(ready)!r}, 'w').close(); sys.stdin.read()"
    running = subprocess.Popen([fake, sys.executable, "-c", opened], stdin=subprocess.PIPE)
    try:
        wait(ready.exists, "le faux Steam démarre")
        check(running.poll(), None, "le faux Steam tourne")
        local.write_text(config(MANUAL), encoding="utf-8", newline="\n")
        # Lancé d'ailleurs comme le fait Windows, mais attendu, avec son code de sortie.
        copy = work / "uninstall.exe"
        shutil.copy(UNINSTALLER, copy)
        stopped = subprocess.run(f'"{copy}" /S _?={APP}', timeout=300)
        seen = (stopped.returncode != 0, EXE.exists())
        check(seen, (True, True), f"option collée à la main : désinstallation arrêtée (code {stopped.returncode})")
        check(local.read_text(encoding="utf-8"), config(MANUAL), "l'option collée à la main n'est pas touchée")

        local.write_text(config(OURS), encoding="utf-8", newline="\n")
        subprocess.run([UNINSTALLER, "/S"], check=True, timeout=300)
        wait(lambda: not EXE.exists() and not UNINSTALLER.exists(), "désinstallé pendant que Steam est ouvert")
        # Le registre et les raccourcis sont nettoyés après la disparition du désinstalleur.
        time.sleep(5)
        check(local.read_text(encoding="utf-8"), config(OURS), "Steam ouvert : l'option n'est pas touchée")
        check(play(work), (7, "x"), "SaveSync désinstallé : l'option démarre encore le jeu")

        install(setup)
        check(setting(), ("true",), "réinstallé : le réglage est gardé")
        # Comme l'installeur quand on réinstalle à la main : le désinstalleur tourne sur place.
        subprocess.run(f'"{UNINSTALLER}" /S _?={APP}', check=True, timeout=300)
        check((EXE.exists(), LAUNCHER.exists()), (False, True), "désinstallé sur place, le lanceur reste")
        install(setup)
        check(setting(), ("true",), "réinstallé à la main : le réglage est gardé")
        check(play(work), (7, "x"), "le jeu démarre encore")
    finally:
        running.stdin.close()
        running.wait(timeout=60)

    subprocess.run(f'"{UNINSTALLER}" /S _?={APP}', check=True, timeout=300)
    check(local.read_text(encoding="utf-8"), config("-novid"), "Steam fermé : l'option d'origine est remise")
    check(LAUNCHER.parent.exists(), False, "le lanceur est retiré avec la dernière option")
    check(setting(), ("true",), "le réglage reste celui de l'utilisateur")


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8")
    try:
        with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as folder:
            main(Path(sys.argv[1]).resolve(strict=True), Path(folder).resolve())
    except Exception:
        fail(f"{traceback.format_exc()}\n{state()}")
