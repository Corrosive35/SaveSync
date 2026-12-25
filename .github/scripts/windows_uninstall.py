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


def check(condition, message):
    if not condition:
        print(f"::error title=Installeur Windows::{message}")
        sys.exit(1)
    print("ok :", message)


def wait(condition, message):
    end = time.monotonic() + 120
    while not condition():
        check(time.monotonic() < end, message)
        time.sleep(0.5)
    print("ok :", message)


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
    fake = steam / "steam.exe"
    shutil.copy(Path(os.environ["SYSTEMROOT"]) / "System32" / "ping.exe", fake)
    os.environ["SAVESYNC_STEAM_DIR"] = str(steam)

    install(setup)
    empty = subprocess.run([EXE, "launch-options", "--remove-all"], timeout=120)
    check(empty.returncode == 0, "rien à retirer")
    setting("true")
    LAUNCHER.parent.mkdir()
    shutil.copy(APP / "savesync-run.exe", LAUNCHER)
    (LAUNCHER.parent / "target").write_text(str(EXE), encoding="utf-8")
    local.write_text(config(OURS), encoding="utf-8", newline="\n")
    check(play(work) == (7, "x"), "SaveSync installé : le jeu démarre une fois et rend son code")

    running = subprocess.Popen([fake, "-n", "3600", "127.0.0.1"], stdout=subprocess.DEVNULL)
    try:
        time.sleep(2)
        check(running.poll() is None, "le faux Steam tourne")
        local.write_text(config(MANUAL), encoding="utf-8", newline="\n")
        # Lancé d'ailleurs comme le fait Windows, mais attendu, avec son code de sortie.
        copy = work / "uninstall.exe"
        shutil.copy(UNINSTALLER, copy)
        stopped = subprocess.run(f'"{copy}" /S _?={APP}', timeout=300)
        check(stopped.returncode != 0 and EXE.exists(), "option collée à la main : la désinstallation s'arrête")
        check(local.read_text(encoding="utf-8") == config(MANUAL), "l'option collée à la main n'est pas touchée")

        local.write_text(config(OURS), encoding="utf-8", newline="\n")
        subprocess.run([UNINSTALLER, "/S"], check=True, timeout=300)
        wait(lambda: not EXE.exists() and not UNINSTALLER.exists(), "désinstallé pendant que Steam est ouvert")
        # Le registre et les raccourcis sont nettoyés après la disparition du désinstalleur.
        time.sleep(5)
        check(local.read_text(encoding="utf-8") == config(OURS), "Steam ouvert : l'option n'est pas touchée")
        check(play(work) == (7, "x"), "SaveSync désinstallé : l'option démarre encore le jeu")

        install(setup)
        check(setting() == ("true",), "réinstallé : le réglage est gardé")
        # Comme l'installeur quand on réinstalle à la main : le désinstalleur tourne sur place.
        subprocess.run(f'"{UNINSTALLER}" /S _?={APP}', check=True, timeout=300)
        check(not EXE.exists() and LAUNCHER.exists(), "désinstallé sur place, le lanceur reste")
        install(setup)
        check(setting() == ("true",), "réinstallé à la main : le réglage est gardé")
        check(play(work) == (7, "x"), "le jeu démarre encore")
    finally:
        running.kill()
        running.wait()

    subprocess.run(f'"{UNINSTALLER}" /S _?={APP}', check=True, timeout=300)
    check(local.read_text(encoding="utf-8") == config("-novid"), "Steam fermé : l'option d'origine est remise")
    check(not LAUNCHER.parent.exists(), "le lanceur est retiré avec la dernière option")
    check(setting() == ("true",), "le réglage reste celui de l'utilisateur")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as folder:
        main(Path(sys.argv[1]).resolve(), Path(folder).resolve())
