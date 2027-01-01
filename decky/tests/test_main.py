import asyncio
import base64
import importlib.util
import json
import logging
import os
import pwd
import socket
import subprocess
import sys
import tempfile
import threading
import types
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
TOKEN = "ab" * 32


def load_backend():
    fake = types.ModuleType("decky")
    fake.logger = logging.getLogger("decky-test")
    sys.modules["decky"] = fake
    spec = importlib.util.spec_from_file_location("savesync_decky", os.path.join(ROOT, "main.py"))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


backend = load_backend()


def write(path, text, mode=0o600):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w", encoding="utf-8") as file:
        file.write(text)
    os.chmod(path, mode)


class FakeAgent(BaseHTTPRequestHandler):
    seen = []
    redirect = None
    covers = {}

    def log_message(self, *args):
        pass

    def reply(self, status, body):
        raw = json.dumps(body).encode("utf-8")
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)

    def handle_any(self):
        length = int(self.headers.get("Content-Length") or 0)
        body = json.loads(self.rfile.read(length)) if length else None
        FakeAgent.seen.append((self.command, self.path, dict(self.headers), body))
        if self.headers.get("Authorization") != "Bearer " + TOKEN:
            return self.reply(401, {"error": "Accès refusé."})
        if self.path == "/v1/status":
            return self.reply(200, {"health": "up_to_date"})
        if self.path in FakeAgent.covers:
            raw = FakeAgent.covers[self.path]
            self.send_response(404 if raw is None else 200)
            self.send_header("Content-Length", str(len(raw or b"")))
            self.end_headers()
            self.wfile.write(raw or b"")
            return None
        if self.path == "/v1/redirect" and FakeAgent.redirect:
            self.send_response(302)
            self.send_header("Location", FakeAgent.redirect)
            self.send_header("Content-Length", "0")
            self.end_headers()
            return None
        return self.reply(422, {"error": "Jeu inconnu."})

    do_GET = handle_any
    do_POST = handle_any


class AccessFile(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.path = os.path.join(self.dir.name, "local-api.json")
        self.uid = os.getuid()

    def tearDown(self):
        self.dir.cleanup()

    def test_reads_a_private_file(self):
        write(self.path, json.dumps({"port": 4242, "token": TOKEN, "pid": 77, "executable": "/opt/SaveSync.AppImage"}))
        access = backend.read_access(self.path, self.uid)
        self.assertEqual(access, {"port": 4242, "token": TOKEN, "pid": 77, "executable": "/opt/SaveSync.AppImage"})

    def test_missing_file_means_never_started(self):
        self.assertIsNone(backend.read_access(self.path, self.uid))

    def test_refuses_what_others_could_have_written_or_read(self):
        write(self.path, json.dumps({"port": 4242, "token": TOKEN, "pid": 77}), mode=0o644)
        with self.assertRaises(backend.Unavailable):
            backend.read_access(self.path, self.uid)
        os.chmod(self.path, 0o600)
        with self.assertRaises(backend.Unavailable):
            backend.read_access(self.path, self.uid + 1)
        link = os.path.join(self.dir.name, "lien.json")
        os.symlink(self.path, link)
        with self.assertRaises(backend.Unavailable):
            backend.read_access(link, self.uid)

    def test_refuses_a_malformed_file(self):
        for content in ("{", json.dumps({"port": 0, "token": TOKEN, "pid": 7}),
                        json.dumps({"port": 1, "token": "court", "pid": 7}),
                        json.dumps({"port": 1, "token": TOKEN.upper(), "pid": 7}), json.dumps([1, 2]),
                        json.dumps({"port": 1, "token": TOKEN}), json.dumps({"port": 1, "token": TOKEN, "pid": True}),
                        json.dumps({"port": 1, "token": TOKEN, "pid": 0})):
            write(self.path, content)
            with self.assertRaises(backend.Unavailable, msg=content):
                backend.read_access(self.path, self.uid)


class Requests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.server = ThreadingHTTPServer(("127.0.0.1", 0), FakeAgent)
        cls.thread = threading.Thread(target=cls.server.serve_forever, daemon=True)
        cls.thread.start()
        cls.access = {"port": cls.server.server_address[1], "token": TOKEN, "executable": None}

    @classmethod
    def tearDownClass(cls):
        cls.server.shutdown()
        cls.server.server_close()

    def setUp(self):
        FakeAgent.seen.clear()

    def test_sends_the_token_to_localhost_only_even_with_a_proxy(self):
        saved = {name: os.environ.get(name) for name in ("http_proxy", "HTTP_PROXY", "no_proxy", "NO_PROXY")}
        os.environ.update({"http_proxy": "http://192.0.2.1:9", "HTTP_PROXY": "http://192.0.2.1:9"})
        os.environ.pop("no_proxy", None)
        os.environ.pop("NO_PROXY", None)
        try:
            self.assertEqual(backend.request(self.access, "GET", "/v1/status", timeout=5), {"health": "up_to_date"})
        finally:
            for name, value in saved.items():
                if value is None:
                    os.environ.pop(name, None)
                else:
                    os.environ[name] = value
        method, path, headers, _ = FakeAgent.seen[-1]
        self.assertEqual((method, path), ("GET", "/v1/status"))
        self.assertEqual(headers["Host"], "127.0.0.1:%d" % self.access["port"])
        self.assertNotIn("Origin", headers)

    def test_agent_refusal_carries_its_message(self):
        with self.assertRaises(backend.Refused) as refused:
            backend.request(self.access, "POST", backend.game_path("steam:1", "/backup"), timeout=5)
        self.assertEqual(str(refused.exception), "Jeu inconnu.")
        self.assertEqual(FakeAgent.seen[-1][1], "/v1/games/steam%3A1/backup")

    def test_body_is_json(self):
        with self.assertRaises(backend.Refused):
            backend.request(self.access, "POST", backend.game_path("steam:1", "/plan"),
                            backend.version_body("01J", True), timeout=5)
        self.assertEqual(FakeAgent.seen[-1][3], {"version": "01J", "steamCloud": True})

    def test_a_cover_is_relayed_as_an_image_without_the_token(self):
        png = b"\x89PNG\r\n\x1a\nimage"
        FakeAgent.covers = {
            "/v1/games/steam%3A1/cover": png,
            "/v1/games/steam%3A2/cover": b"[secret]",
            "/v1/games/steam%3A3/cover": png + b"x" * backend.MAX_COVER_SIZE,
            "/v1/games/steam%3A4/cover": None,
        }
        url = backend.cover_url(self.access, "steam:1", timeout=5)
        self.assertEqual(url, "data:image/png;base64," + base64.b64encode(png).decode("ascii"))
        self.assertNotIn(TOKEN, url)
        self.assertEqual(FakeAgent.seen[-1][2]["Authorization"], "Bearer " + TOKEN)
        self.assertIsNone(backend.cover_url(self.access, "steam:2", timeout=5), "pas une image")
        with self.assertRaises(backend.Unavailable):
            backend.cover_url(self.access, "steam:3", timeout=5)
        self.assertIsNone(backend.cover_url(self.access, "steam:4", timeout=5), "aucune image, ou app plus ancienne")
        for bad in ("steam:5", None, "x" * 300):
            with self.assertRaises(backend.Refused) as refused:
                backend.cover_url(self.access, bad, timeout=5)
            self.assertEqual(str(refused.exception), "Jeu inconnu.")

    def test_formats_are_read_from_the_content(self):
        self.assertEqual(backend.image_kind(b"\xff\xd8\xff\xe0"), "image/jpeg")
        self.assertEqual(backend.image_kind(b"RIFF\0\0\0\0WEBPVP8 "), "image/webp")
        for other in (b"", b"<svg/>", b"RIFF\0\0\0\0WAVEfmt ", b"GIF89a"):
            self.assertIsNone(backend.image_kind(other))

    def test_a_redirect_never_carries_the_token_elsewhere(self):
        stolen = []

        class Elsewhere(BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def do_GET(self):
                stolen.append(dict(self.headers))
                self.send_response(200)
                self.send_header("Content-Length", "2")
                self.end_headers()
                self.wfile.write(b"{}")

        other = ThreadingHTTPServer(("127.0.0.1", 0), Elsewhere)
        thread = threading.Thread(target=other.serve_forever, daemon=True)
        thread.start()
        try:
            FakeAgent.redirect = "http://127.0.0.1:%d/vole" % other.server_address[1]
            with self.assertRaises(backend.Refused):
                backend.request(self.access, "GET", "/v1/redirect", timeout=5)
        finally:
            FakeAgent.redirect = None
            other.shutdown()
            other.server_close()
        self.assertEqual(stolen, [])

    def test_closed_port_means_not_running(self):
        closed = dict(self.access, port=1)
        with self.assertRaises(backend.Unavailable) as error:
            backend.request(closed, "GET", "/v1/status", timeout=2)
        self.assertEqual(str(error.exception), backend.NOT_RUNNING)


class ListeningProcess(unittest.TestCase):
    """Le jeton ne part que vers le processus noté dans le fichier d'accès, à l'écoute sous ce compte."""

    @classmethod
    def setUpClass(cls):
        cls.server = ThreadingHTTPServer(("127.0.0.1", 0), FakeAgent)
        cls.thread = threading.Thread(target=cls.server.serve_forever, daemon=True)
        cls.thread.start()
        cls.port = cls.server.server_address[1]

    @classmethod
    def tearDownClass(cls):
        cls.server.shutdown()
        cls.server.server_close()

    def setUp(self):
        FakeAgent.seen.clear()
        self.dir = tempfile.TemporaryDirectory()
        self.saved = os.environ.get("DECKY_USER_HOME")
        os.environ["DECKY_USER_HOME"] = self.dir.name

    def tearDown(self):
        if self.saved is None:
            os.environ.pop("DECKY_USER_HOME", None)
        else:
            os.environ["DECKY_USER_HOME"] = self.saved
        self.dir.cleanup()

    def access(self, pid, port=None):
        return {"port": port or self.port, "token": TOKEN, "pid": pid, "executable": None}

    def test_only_the_named_process_of_this_account(self):
        uid = os.getuid()
        self.assertTrue(backend.app_listens(self.access(os.getpid()), uid))
        self.assertFalse(backend.app_listens(self.access(os.getpid()), uid + 1), "autre compte")
        other = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(30)"])
        try:
            self.assertFalse(backend.app_listens(self.access(other.pid), uid), "autre processus")
        finally:
            other.kill()
            other.wait()
        closed = socket.socket()
        closed.bind(("127.0.0.1", 0))
        free = closed.getsockname()[1]
        closed.close()
        self.assertFalse(backend.app_listens(self.access(os.getpid(), free), uid), "port libre")

    def test_agent_never_sends_the_token_to_another_process(self):
        agent = backend.Agent()
        path = agent.access_path({})
        other = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(30)"])
        try:
            write(path, json.dumps(self.access(other.pid)))
            with self.assertRaises(backend.Unavailable):
                agent.call("GET", "/v1/status", timeout=5)
        finally:
            other.kill()
            other.wait()
        self.assertEqual(FakeAgent.seen, [], "rien n'a été envoyé")
        write(path, json.dumps(self.access(os.getpid())))
        self.assertEqual(agent.call("GET", "/v1/status", timeout=5), {"health": "up_to_date"})


class Inputs(unittest.TestCase):
    def test_game_keys_are_encoded(self):
        self.assertEqual(backend.game_path("nonsteam:été/../x", "/undo"), "/v1/games/nonsteam%3A%C3%A9t%C3%A9%2F..%2Fx/undo")
        for bad in (None, 3, "", "x" * 300):
            with self.assertRaises(backend.Refused):
                backend.game_path(bad)
        with self.assertRaises(backend.Refused):
            backend.version_body(["liste"])

    def test_set_aside_files_have_their_own_paths(self):
        self.assertEqual(backend.game_path("steam:3321460", "/aside/take"), "/v1/games/steam%3A3321460/aside/take")
        plugin = backend.Plugin()
        for call in (plugin.take_aside, plugin.forget_aside):
            result = asyncio.run(call(None))
            self.assertEqual((result["ok"], result["running"]), (False, True))
        result = asyncio.run(plugin.choose_part(None, True))
        self.assertEqual((result["ok"], result["running"]), (False, True))

    def test_a_place_is_checked_before_reaching_the_app(self):
        self.assertEqual(backend.pattern_body("<home>/Jeu/*.sav"), {"pattern": "<home>/Jeu/*.sav"})
        for bad in (None, 3, "", ["x"], "x" * 600):
            with self.assertRaises(backend.Refused):
                backend.pattern_body(bad)
        result = asyncio.run(backend.Plugin().confirm_place(None, "<home>/Jeu/*.sav"))
        self.assertEqual((result["ok"], result["running"]), (False, True))

    def test_launch_options_are_checked_before_reaching_the_app(self):
        good = [{"appid": 620, "options": '"/x/savesync-run" %command%', "original": "", "extra": 1}]
        self.assertEqual(
            backend.option_list(good, True), [{"appid": 620, "options": '"/x/savesync-run" %command%', "original": ""}]
        )
        self.assertEqual(backend.option_list([{"appid": 1, "options": ""}], False), [{"appid": 1, "options": ""}])
        for bad in (
            None,
            {"appid": 1},
            [{"appid": True, "options": ""}],
            [{"appid": -1, "options": ""}],
            [{"appid": 2**32, "options": ""}],
            [{"appid": 1, "options": None}],
            [{"appid": 1, "options": "x" * 5000}],
            [{"appid": 1, "options": ""}] * (backend.MAX_OPTIONS + 1),
        ):
            with self.assertRaises(backend.Refused):
                backend.option_list(bad, False)
        with self.assertRaises(backend.Refused):
            backend.option_list([{"appid": 1, "options": ""}], True)
        self.assertEqual(backend.game_path("steam:620", "/launch-option"), "/v1/games/steam%3A620/launch-option")
        plugin = backend.Plugin()
        result = asyncio.run(plugin.launch_decide("pas une liste"))
        self.assertEqual((result["ok"], result["running"]), (False, True))

    def test_plugin_rejects_a_bad_plan_id(self):
        plugin = backend.Plugin()
        for bad in (True, -1, "3", 1.5):
            result = asyncio.run(plugin.apply(bad))
            self.assertEqual((result["ok"], result["running"]), (False, True), bad)


class Launching(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.root = self.dir.name

    def tearDown(self):
        self.dir.cleanup()

    def test_autostart_entry_gives_the_program(self):
        config = os.path.join(self.root, "config")
        entry = os.path.join(config, "autostart", backend.AUTOSTART_FILE)
        write(entry, '[Desktop Entry]\nType=Application\nExec="/home/deck/Applications/Save Sync.AppImage" --hidden\n')
        uid = os.getuid()
        self.assertEqual(backend.autostart_executable(config, uid), "/home/deck/Applications/Save Sync.AppImage")
        self.assertIsNone(backend.autostart_executable(config, uid + 1), "fichier d'un autre compte")
        write(entry, "[Desktop Entry]\nExec=/opt/SaveSync --hidden\nHidden=true\n")
        self.assertIsNone(backend.autostart_executable(config, uid))
        self.assertIsNone(backend.autostart_executable(os.path.join(self.root, "absent"), uid))

    def test_autostart_entry_is_never_read_through_a_link(self):
        config = os.path.join(self.root, "config")
        elsewhere = os.path.join(self.root, "ailleurs.desktop")
        write(elsewhere, "[Desktop Entry]\nExec=/opt/Autre --hidden\n")
        os.makedirs(os.path.join(config, "autostart"))
        os.symlink(elsewhere, os.path.join(config, "autostart", backend.AUTOSTART_FILE))
        self.assertIsNone(backend.autostart_executable(config, os.getuid()))

    def test_the_log_is_never_written_through_a_link(self):
        program = os.path.join(self.root, "SaveSync")
        write(program, "#!/bin/sh\necho \"sortie de l'app\"\n", mode=0o700)
        target = os.path.join(self.root, "cible")
        write(target, "")
        log = os.path.join(self.root, "app.log")
        os.symlink(target, log)
        user = pwd.getpwuid(os.getuid())
        self.assertEqual(backend.launch(program, user, self.root, {}, log).wait(timeout=10), 0)
        with open(target, encoding="utf-8") as file:
            self.assertEqual(file.read(), "", "rien écrit à travers le lien")
        os.remove(log)
        self.assertEqual(backend.launch(program, user, self.root, {}, log).wait(timeout=10), 0)
        with open(log, encoding="utf-8") as file:
            self.assertEqual(file.read(), "sortie de l'app\n")
        self.assertEqual(os.stat(log).st_mode & 0o777, 0o600)

    def test_steam_environment_comes_from_the_steam_process(self):
        proc = os.path.join(self.root, "proc")
        write(os.path.join(proc, "12", "comm"), "steamwebhelper\n")
        write(os.path.join(proc, "12", "environ"), "DISPLAY=:9\0")
        write(os.path.join(proc, "34", "comm"), "steam\n")
        write(os.path.join(proc, "34", "environ"), "DISPLAY=:1\0LD_LIBRARY_PATH=/tmp/x\0XDG_RUNTIME_DIR=/run/user/1000\0")
        found = backend.steam_environment(os.getuid(), proc)
        self.assertEqual(found, {"DISPLAY": ":1", "XDG_RUNTIME_DIR": "/run/user/1000"})
        self.assertEqual(backend.steam_environment(os.getuid() + 1, proc), {})

    def test_launch_uses_a_clean_environment(self):
        user = pwd.getpwuid(os.getuid())
        out = os.path.join(self.root, "env.json")
        program = os.path.join(self.root, "SaveSync")
        write(program, "#!%s\nimport json, os, sys\njson.dump({'args': sys.argv[1:], 'env': dict(os.environ)}, "
                       "open(%r, 'w'))\n" % (sys.executable, out), mode=0o700)
        os.environ["LD_LIBRARY_PATH"] = "/decky/_internal"
        try:
            child = backend.launch(program, user, self.root, {"DISPLAY": ":1"}, os.path.join(self.root, "app.log"))
        finally:
            os.environ.pop("LD_LIBRARY_PATH")
        self.assertEqual(child.wait(timeout=10), 0)
        with open(out, encoding="utf-8") as file:
            seen = json.load(file)
        self.assertEqual(seen["args"], ["--hidden"])
        self.assertNotIn("LD_LIBRARY_PATH", seen["env"])
        self.assertEqual((seen["env"]["DISPLAY"], seen["env"]["HOME"]), (":1", self.root))
        self.assertEqual(seen["env"]["XDG_RUNTIME_DIR"], "/run/user/%d" % user.pw_uid)


if __name__ == "__main__":
    unittest.main()
