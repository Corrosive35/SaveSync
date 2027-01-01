import asyncio
import base64
import json
import os
import pwd
import shlex
import stat
import subprocess
import time
import urllib.error
import urllib.parse
import urllib.request

import decky

ACCESS_FILE = "local-api.json"
AUTOSTART_FILE = "SaveSync.desktop"
MAX_ACCESS_SIZE = 64 * 1024
MAX_REPLY_SIZE = 16 * 1024 * 1024
MAX_LOG_SIZE = 1024 * 1024
MAX_COVER_SIZE = 4 * 1024 * 1024
STEAM_VARIABLES = (
    "DISPLAY",
    "WAYLAND_DISPLAY",
    "XAUTHORITY",
    "XDG_RUNTIME_DIR",
    "XDG_DATA_HOME",
    "XDG_CONFIG_HOME",
    "XDG_CURRENT_DESKTOP",
    "XDG_SESSION_TYPE",
    "DBUS_SESSION_BUS_ADDRESS",
    "LANG",
    "LANGUAGE",
    "LC_ALL",
)

LOOPBACK = ("0100007F", "7F000001")
LISTEN = "0A"

NOT_RUNNING = "SaveSync n'est pas lancé."
NOT_INSTALLED = "SaveSync est introuvable sur cet appareil : ouvrez-le une fois en mode Bureau."
NO_ANSWER = "SaveSync ne répond pas."
TOO_LONG = "SaveSync met trop de temps à répondre."


class Unavailable(Exception):
    pass


class Refused(Exception):
    pass


class Missing(Refused):
    """Rien à cette adresse : pas d'image, ou une app plus ancienne qui ne connaît pas l'adresse."""


def deck_user():
    name = os.environ.get("DECKY_USER") or pwd.getpwuid(os.getuid()).pw_name
    return pwd.getpwnam(name)


def home_dir(user):
    return os.environ.get("DECKY_USER_HOME") or user.pw_dir


def steam_environment(uid, proc="/proc"):
    """L'affichage et la session de l'utilisateur, pris sur Steam : le service Decky ne les a pas."""
    try:
        pids = [p for p in os.listdir(proc) if p.isdigit()]
    except OSError:
        return {}
    for pid in pids:
        base = os.path.join(proc, pid)
        try:
            if os.stat(base).st_uid != uid:
                continue
            with open(os.path.join(base, "comm"), encoding="utf-8", errors="replace") as comm:
                if comm.read().strip() != "steam":
                    continue
            with open(os.path.join(base, "environ"), "rb") as environ:
                raw = environ.read()
        except OSError:
            continue
        found = {}
        for item in raw.split(b"\0"):
            name, sep, value = item.decode("utf-8", "replace").partition("=")
            if sep and name in STEAM_VARIABLES:
                found[name] = value
        return found
    return {}


def data_dir(home, steam_env):
    base = steam_env.get("XDG_DATA_HOME")
    if not base or not os.path.isabs(base):
        base = os.path.join(home, ".local", "share")
    return os.path.join(base, "savesync")


def config_dir(home, steam_env):
    base = steam_env.get("XDG_CONFIG_HOME")
    if not base or not os.path.isabs(base):
        base = os.path.join(home, ".config")
    return base


def read_access(path, uid):
    """Seulement un fichier de l'utilisateur, privé et sans lien : il contient la clé de l'agent."""
    try:
        fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_CLOEXEC)
    except FileNotFoundError:
        return None
    except OSError:
        raise Unavailable(NO_ANSWER)
    with os.fdopen(fd, "rb") as file:
        info = os.fstat(file.fileno())
        if not stat.S_ISREG(info.st_mode) or info.st_uid != uid or info.st_mode & 0o077:
            raise Unavailable(NO_ANSWER)
        raw = file.read(MAX_ACCESS_SIZE + 1)
    if len(raw) > MAX_ACCESS_SIZE:
        raise Unavailable(NO_ANSWER)
    try:
        access = json.loads(raw)
        port = access["port"]
        token = access["token"]
    except (ValueError, KeyError, TypeError):
        raise Unavailable(NO_ANSWER)
    if not isinstance(port, int) or not 0 < port < 65536:
        raise Unavailable(NO_ANSWER)
    if not isinstance(token, str) or len(token) != 64 or any(c not in "0123456789abcdef" for c in token):
        raise Unavailable(NO_ANSWER)
    pid = access.get("pid")
    if not isinstance(pid, int) or isinstance(pid, bool) or pid <= 0:
        raise Unavailable(NO_ANSWER)
    executable = access.get("executable")
    return {
        "port": port,
        "token": token,
        "pid": pid,
        "executable": executable if isinstance(executable, str) else None,
    }


def listening_sockets(port, uid, proc="/proc"):
    try:
        with open(os.path.join(proc, "net", "tcp"), encoding="ascii", errors="replace") as table:
            lines = table.read().splitlines()[1:]
    except OSError:
        return set()
    found = set()
    for line in lines:
        fields = line.split()
        if len(fields) < 10 or fields[3] != LISTEN:
            continue
        address, _, hex_port = fields[1].partition(":")
        try:
            if address in LOOPBACK and int(hex_port, 16) == port and int(fields[7]) == uid:
                found.add("socket:[%s]" % fields[9])
        except ValueError:
            continue
    return found


def app_listens(access, uid, proc="/proc"):
    """Le port d'une app arrêtée peut être repris par un autre compte : la clé ne part que vers le processus noté."""
    sockets = listening_sockets(access["port"], uid, proc)
    if not sockets:
        return False
    base = os.path.join(proc, str(access["pid"]))
    try:
        if os.stat(base).st_uid != uid:
            return False
        descriptors = os.listdir(os.path.join(base, "fd"))
    except OSError:
        return False
    for name in descriptors:
        try:
            if os.readlink(os.path.join(base, "fd", name)) in sockets:
                return True
        except OSError:
            continue
    return False


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args, **kwargs):
        return None


# Sans proxy ni redirection (urllib y renverrait l'en-tête Authorization) : le jeton ne part que vers 127.0.0.1.
OPENER = urllib.request.build_opener(urllib.request.ProxyHandler({}), NoRedirect)


def send(access, method, path, body=None, timeout=10, limit=MAX_REPLY_SIZE):
    data = None if body is None else json.dumps(body).encode("utf-8")
    req = urllib.request.Request(
        "http://127.0.0.1:%d%s" % (access["port"], path),
        data=data,
        method=method,
        headers={"Authorization": "Bearer " + access["token"], "Content-Type": "application/json"},
    )
    try:
        with OPENER.open(req, timeout=timeout) as response:
            raw = response.read(limit + 1)
        if len(raw) > limit:
            raise Unavailable(NO_ANSWER)
        return raw
    except urllib.error.HTTPError as error:
        with error:
            try:
                message = json.loads(error.read(MAX_ACCESS_SIZE)).get("error")
            except (ValueError, AttributeError):
                message = None
        if not isinstance(message, str):
            message = None
        kind = Missing if error.code == 404 else Refused
        raise kind(message or NO_ANSWER)
    except TimeoutError:
        raise Unavailable(TOO_LONG)
    except (urllib.error.URLError, ConnectionError, OSError) as error:
        reason = getattr(error, "reason", error)
        if isinstance(reason, TimeoutError):
            raise Unavailable(TOO_LONG)
        raise Unavailable(NOT_RUNNING)


def request(access, method, path, body=None, timeout=10):
    return json.loads(send(access, method, path, body, timeout) or b"null")


def image_kind(raw):
    if raw.startswith(b"\xff\xd8\xff"):
        return "image/jpeg"
    if raw.startswith(b"\x89PNG\r\n\x1a\n"):
        return "image/png"
    if raw[:4] == b"RIFF" and raw[8:12] == b"WEBP":
        return "image/webp"
    return None


def cover_url(access, key, timeout=30):
    """L'image elle-même, pas son adresse : le jeton n'entre jamais dans la page de Steam."""
    try:
        raw = send(access, "GET", game_path(key, "/cover"), timeout=timeout, limit=MAX_COVER_SIZE)
    except Missing:
        return None
    kind = image_kind(raw)
    return kind and "data:%s;base64,%s" % (kind, base64.b64encode(raw).decode("ascii"))


def game_path(key, suffix=""):
    if not isinstance(key, str) or not 0 < len(key) <= 256:
        raise Refused("Jeu inconnu.")
    return "/v1/games/" + urllib.parse.quote(key, safe="") + suffix


MAX_OPTIONS = 5000
MAX_OPTION_SIZE = 4096
MAX_PATTERN = 512


def option_list(items, with_original):
    """Options de lancement venues de l'interface : bornées avant d'atteindre l'app."""
    if not isinstance(items, list) or len(items) > MAX_OPTIONS:
        raise Refused("Options de lancement illisibles.")
    out = []
    fields = ("options", "original") if with_original else ("options",)
    for item in items:
        if not isinstance(item, dict):
            raise Refused("Options de lancement illisibles.")
        appid = item.get("appid")
        if not isinstance(appid, int) or isinstance(appid, bool) or not 0 <= appid < 2**32:
            raise Refused("Options de lancement illisibles.")
        clean = {"appid": appid}
        for field in fields:
            value = item.get(field)
            if not isinstance(value, str) or len(value) > MAX_OPTION_SIZE:
                raise Refused("Options de lancement illisibles.")
            clean[field] = value
        out.append(clean)
    return out


def pattern_body(pattern):
    if not isinstance(pattern, str) or not pattern or len(pattern) > MAX_PATTERN:
        raise Refused("Cet emplacement n'est plus proposé pour ce jeu.")
    return {"pattern": pattern}


def version_body(version, steam_cloud=False):
    if not isinstance(version, str) or not 0 < len(version) <= 64:
        raise Refused("Cette version n'existe plus sur le serveur.")
    return {"version": version, "steamCloud": bool(steam_cloud)}


def read_user_file(path, uid, limit):
    """Sans suivre de lien : en root, ce serait lire où l'utilisateur veut."""
    try:
        fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_CLOEXEC)
    except OSError:
        return None
    with os.fdopen(fd, "rb") as file:
        info = os.fstat(file.fileno())
        if not stat.S_ISREG(info.st_mode) or info.st_uid != uid:
            return None
        raw = file.read(limit + 1)
    return raw if len(raw) <= limit else None


def autostart_executable(config, uid):
    raw = read_user_file(os.path.join(config, "autostart", AUTOSTART_FILE), uid, MAX_ACCESS_SIZE)
    if raw is None:
        return None
    lines = raw.decode("utf-8", "replace").splitlines()
    hidden = any(line.strip().lower() in ("hidden=true", "x-gnome-autostart-enabled=false") for line in lines)
    for line in lines:
        if line.startswith("Exec="):
            try:
                parts = shlex.split(line[len("Exec="):])
            except ValueError:
                return None
            if parts and not hidden:
                return parts[0]
    return None


def usable(path):
    return bool(path) and os.path.isabs(path) and os.path.isfile(path) and os.access(path, os.X_OK)


def child_environment(user, home, steam_env):
    """Environnement propre : rien des bibliothèques embarquées par Decky (LD_LIBRARY_PATH…)."""
    runtime = "/run/user/%d" % user.pw_uid
    env = {
        "HOME": home,
        "USER": user.pw_name,
        "LOGNAME": user.pw_name,
        "PATH": "/usr/local/bin:/usr/bin:/bin",
        "XDG_RUNTIME_DIR": runtime,
        "DBUS_SESSION_BUS_ADDRESS": "unix:path=%s/bus" % runtime,
        "DISPLAY": ":0",
    }
    env.update(steam_env)
    return env


def open_log(path, user):
    """Jamais à travers un lien ni dans le fichier d'un autre : en root, l'utilisateur choisirait où écrire."""
    try:
        if os.lstat(path).st_size > MAX_LOG_SIZE:
            os.remove(path)
    except OSError:
        pass
    try:
        fd = os.open(path, os.O_WRONLY | os.O_APPEND | os.O_CREAT | os.O_NOFOLLOW | os.O_CLOEXEC, 0o600)
    except OSError:
        return None
    info = os.fstat(fd)
    if not stat.S_ISREG(info.st_mode) or info.st_nlink != 1 or info.st_uid not in (os.geteuid(), user.pw_uid):
        os.close(fd)
        return None
    if info.st_uid != user.pw_uid and os.geteuid() == 0:
        os.fchown(fd, user.pw_uid, user.pw_gid)
    return fd


def launch(executable, user, home, steam_env, log_path):
    options = {}
    if os.geteuid() == 0:
        # Jamais en root : l'app écrirait dans le dossier de l'utilisateur des fichiers qu'il ne pourrait plus lire.
        options = {
            "user": user.pw_uid,
            "group": user.pw_gid,
            "extra_groups": os.getgrouplist(user.pw_name, user.pw_gid),
        }
    log = open_log(log_path, user)
    output = subprocess.DEVNULL if log is None else log
    try:
        return subprocess.Popen(
            [executable, "--hidden"],
            env=child_environment(user, home, steam_env),
            cwd=home,
            stdin=subprocess.DEVNULL,
            stdout=output,
            stderr=output,
            start_new_session=True,
            close_fds=True,
            **options,
        )
    finally:
        if log is not None:
            os.close(log)


class Agent:
    def __init__(self):
        self.user = deck_user()
        self.home = home_dir(self.user)
        self.child = None

    def steam_env(self):
        return steam_environment(self.user.pw_uid)

    def access_path(self, steam_env):
        return os.path.join(data_dir(self.home, steam_env), ACCESS_FILE)

    def access(self):
        return read_access(self.access_path(self.steam_env()), self.user.pw_uid)

    def reachable(self):
        access = self.access()
        if access is None or not app_listens(access, self.user.pw_uid):
            raise Unavailable(NOT_RUNNING)
        return access

    def call(self, method, path, body=None, timeout=10):
        return request(self.reachable(), method, path, body, timeout)

    def executable(self, steam_env):
        access = read_access(self.access_path(steam_env), self.user.pw_uid)
        autostart = autostart_executable(config_dir(self.home, steam_env), self.user.pw_uid)
        for candidate in ((access or {}).get("executable"), autostart):
            if usable(candidate):
                return candidate
        return None

    def responds(self):
        try:
            self.call("GET", "/v1/status", timeout=3)
            return True
        except (Unavailable, Refused):
            return False

    def start(self, wait=20.0):
        if self.responds():
            return
        steam_env = self.steam_env()
        executable = self.executable(steam_env)
        if executable is None:
            raise Unavailable(NOT_INSTALLED)
        if self.child is not None:
            self.child.poll()
        log_dir = os.environ.get("DECKY_PLUGIN_LOG_DIR") or self.home
        self.child = launch(executable, self.user, self.home, steam_env, os.path.join(log_dir, "savesync-app.log"))
        deadline = time.monotonic() + wait
        while time.monotonic() < deadline:
            time.sleep(0.5)
            if self.responds():
                return
        raise Unavailable(NO_ANSWER)

    def starts_with_session(self):
        steam_env = self.steam_env()
        known = os.path.exists(self.access_path(steam_env))
        return known and autostart_executable(config_dir(self.home, steam_env), self.user.pw_uid) is not None


def envelope(work):
    try:
        return {"ok": True, "data": work()}
    except Refused as error:
        return {"ok": False, "running": True, "error": str(error)}
    except Unavailable as error:
        return {"ok": False, "running": False, "error": str(error)}
    except Exception as error:
        decky.logger.exception("Appel à SaveSync impossible")
        return {"ok": False, "running": False, "error": "%s (%s)" % (NO_ANSWER, type(error).__name__)}


class Plugin:
    def __init__(self):
        self.agent = Agent()
        self.boot = None

    async def _run(self, work):
        return await asyncio.to_thread(envelope, work)

    async def status(self):
        return await self._run(lambda: self.agent.call("GET", "/v1/status", timeout=5))

    async def games(self):
        return await self._run(lambda: self.agent.call("GET", "/v1/games", timeout=60))

    async def backup_all(self):
        return await self._run(lambda: self.agent.call("POST", "/v1/backup", timeout=1800))

    async def backup_game(self, key):
        return await self._run(lambda: self.agent.call("POST", game_path(key, "/backup"), timeout=600))

    async def game(self, key):
        return await self._run(lambda: self.agent.call("GET", game_path(key), timeout=60))

    async def cover(self, key):
        return await self._run(lambda: cover_url(self.agent.reachable(), key))

    async def plan(self, key, version, steam_cloud=False):
        return await self._run(
            lambda: self.agent.call("POST", game_path(key, "/plan"), version_body(version, steam_cloud), timeout=300)
        )

    async def apply(self, plan_id):
        def work():
            if not isinstance(plan_id, int) or isinstance(plan_id, bool) or plan_id < 0:
                raise Refused("Cet aperçu a expiré : recommencez.")
            return self.agent.call("POST", "/v1/plans/%d/apply" % plan_id, timeout=1800)

        return await self._run(work)

    async def undo(self, key):
        return await self._run(lambda: self.agent.call("POST", game_path(key, "/undo"), timeout=600))

    async def review(self, key):
        return await self._run(lambda: self.agent.call("GET", game_path(key, "/review"), timeout=60))

    async def keep(self, key, version):
        return await self._run(
            lambda: self.agent.call("POST", game_path(key, "/keep"), version_body(version), timeout=1800)
        )

    async def take_aside(self, key):
        return await self._run(lambda: self.agent.call("POST", game_path(key, "/aside/take"), timeout=1800))

    async def forget_aside(self, key):
        return await self._run(lambda: self.agent.call("POST", game_path(key, "/aside/forget"), timeout=60))

    async def choose_part(self, key, keep_here):
        body = {"keepHere": keep_here is True}
        return await self._run(lambda: self.agent.call("POST", game_path(key, "/choice"), body, timeout=1800))

    async def confirm_place(self, key, pattern):
        return await self._run(
            lambda: self.agent.call(
                "POST", game_path(key, "/locations/confirm"), pattern_body(pattern), timeout=1800
            )
        )

    async def hide_missing(self, key):
        return await self._run(lambda: self.agent.call("POST", game_path(key, "/missing/hide"), timeout=60))

    async def export_diagnostic(self, key=None):
        path = game_path(key, "/diagnostic") if key else "/v1/diagnostic"
        return await self._run(lambda: self.agent.call("POST", path, timeout=120))

    async def launch_plan(self):
        return await self._run(lambda: self.agent.call("GET", "/v1/launch-options", timeout=60))

    async def launch_decide(self, current):
        return await self._run(
            lambda: self.agent.call("POST", "/v1/launch-options/decide", option_list(current, False), timeout=60)
        )

    async def launch_applied(self, applied):
        return await self._run(
            lambda: self.agent.call("POST", "/v1/launch-options/applied", option_list(applied, True), timeout=60)
        )

    async def reinstate_launch(self, key):
        return await self._run(lambda: self.agent.call("POST", game_path(key, "/launch-option"), timeout=60))

    async def launch_progress(self):
        return await self._run(lambda: self.agent.call("GET", "/v1/launch/progress", timeout=3))

    async def start_app(self):
        return await self._run(lambda: self.agent.start())

    async def _start_with_session(self):
        # Steam démarre après Decky : on attend son affichage avant de lancer l'app.
        for _ in range(60):
            steam_env = await asyncio.to_thread(self.agent.steam_env)
            if steam_env.get("DISPLAY") or steam_env.get("WAYLAND_DISPLAY"):
                break
            await asyncio.sleep(2)
        await asyncio.sleep(5)
        if await asyncio.to_thread(self.agent.starts_with_session):
            result = await self._run(lambda: self.agent.start())
            if not result["ok"]:
                decky.logger.warning("SaveSync non démarré : %s", result["error"])

    async def _main(self):
        self.boot = asyncio.create_task(self._start_with_session())

    async def _unload(self):
        if self.boot is not None:
            self.boot.cancel()

    async def _uninstall(self):
        pass
