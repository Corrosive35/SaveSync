"""Manifeste de mise à jour de SaveSync (latest.json) : construction, vérification des signatures, choix du plus récent."""

import argparse
import base64
import datetime
import hashlib
import json
import re
import sys
import urllib.parse
from pathlib import Path

ARCHES = {"amd64": "x86_64", "x64": "x86_64", "x86_64": "x86_64", "aarch64": "aarch64", "arm64": "aarch64"}
PACKAGES = (
    (re.compile(r"_(?P<arch>[a-z0-9_]+)\.AppImage$"), "linux", "appimage"),
    (re.compile(r"_(?P<arch>[a-z0-9_]+)-setup\.exe$"), "windows", "nsis"),
)


class ManifestError(Exception):
    pass


# Ed25519 (RFC 8032), vérification seulement : aucune donnée secrète ne passe ici.
P = 2**255 - 19
L = 2**252 + 27742317777372353535851937790883648493
D = -121665 * pow(121666, P - 2, P) % P
SQRT_M1 = pow(2, (P - 1) // 4, P)


def _recover_x(y, sign):
    if y >= P:
        return None
    x2 = (y * y - 1) * pow(D * y * y + 1, P - 2, P) % P
    if x2 == 0:
        return None if sign else 0
    x = pow(x2, (P + 3) // 8, P)
    if (x * x - x2) % P:
        x = x * SQRT_M1 % P
    if (x * x - x2) % P:
        return None
    if x & 1 != sign:
        x = P - x
    return x


def _add(p, q):
    a = (p[1] - p[0]) * (q[1] - q[0]) % P
    b = (p[1] + p[0]) * (q[1] + q[0]) % P
    c = 2 * p[3] * q[3] * D % P
    d = 2 * p[2] * q[2] % P
    e, f, g, h = b - a, d - c, d + c, b + a
    return (e * f % P, g * h % P, f * g % P, e * h % P)


def _mul(scalar, point):
    result = (0, 1, 1, 0)
    while scalar:
        if scalar & 1:
            result = _add(result, point)
        point = _add(point, point)
        scalar >>= 1
    return result


def _same(p, q):
    return (p[0] * q[2] - q[0] * p[2]) % P == 0 and (p[1] * q[2] - q[1] * p[2]) % P == 0


def _point(data):
    if len(data) != 32:
        return None
    y = int.from_bytes(data, "little")
    x = _recover_x(y & ((1 << 255) - 1), y >> 255)
    if x is None:
        return None
    y &= (1 << 255) - 1
    return (x, y, 1, x * y % P)


_BY = 4 * pow(5, P - 2, P) % P
_BASE = (_recover_x(_BY, 0), _BY, 1, _recover_x(_BY, 0) * _BY % P)


def ed25519_verify(public, message, signature):
    if len(public) != 32 or len(signature) != 64:
        return False
    a, r = _point(public), _point(signature[:32])
    s = int.from_bytes(signature[32:], "little")
    if a is None or r is None or s >= L:
        return False
    h = int.from_bytes(hashlib.sha512(signature[:32] + public + message).digest(), "little") % L
    return _same(_mul(s, _BASE), _add(r, _mul(h, a)))


def _b64(text, what):
    try:
        return base64.b64decode(text.strip(), validate=True)
    except ValueError as error:
        raise ManifestError(f"{what} : base64 invalide ({error})") from None


def public_key(encoded):
    """Clé publique minisign au format de Tauri (fichier .pub encodé en base64) : (identifiant, clé)."""
    lines = _b64(encoded, "clé publique").decode("utf-8", "replace").splitlines()
    if len(lines) < 2 or not lines[0].startswith("untrusted comment:"):
        raise ManifestError("clé publique : ce n'est pas une clé minisign")
    raw = _b64(lines[1], "clé publique")
    if len(raw) != 42 or raw[:2] != b"Ed":
        raise ManifestError("clé publique : ce n'est pas une clé Ed25519 minisign")
    return raw[2:10], raw[10:]


def signature_fields(encoded):
    """Contenu d'un fichier .sig de Tauri : (algorithme, identifiant, signature, commentaire de confiance, signature globale)."""
    lines = _b64(encoded, "signature").decode("utf-8", "replace").splitlines()
    if len(lines) < 4 or not lines[2].startswith("trusted comment: "):
        raise ManifestError("signature : format minisign attendu")
    raw = _b64(lines[1], "signature")
    if len(raw) != 74 or raw[:2] not in (b"ED", b"Ed"):
        raise ManifestError("signature : ce n'est pas une signature Ed25519 minisign")
    trusted = lines[2][len("trusted comment: ") :]
    return raw[:2], raw[2:10], raw[10:], trusted, _b64(lines[3], "signature")


def trusted_fields(trusted):
    return dict(part.split(":", 1) for part in trusted.split("\t") if ":" in part)


def verify(data, encoded_signature, key, version, name):
    key_id, public = key
    algorithm, sig_id, signature, trusted, global_signature = signature_fields(encoded_signature)
    if sig_id != key_id:
        raise ManifestError(f"{name} : signé par une autre clé que celle de l'app")
    message = hashlib.blake2b(data, digest_size=64).digest() if algorithm == b"ED" else data
    if not ed25519_verify(public, message, signature):
        raise ManifestError(f"{name} : signature invalide")
    if not ed25519_verify(public, signature + trusted.encode("utf-8"), global_signature):
        raise ManifestError(f"{name} : commentaire de confiance altéré")
    fields = trusted_fields(trusted)
    if fields.get("version") != version:
        raise ManifestError(f"{name} : signé pour la version {fields.get('version')!r}, pas {version!r}")
    if fields.get("file") not in (None, name):
        raise ManifestError(f"{name} : la signature est celle de {fields['file']!r}")


def platform_of(name):
    for pattern, system, package in PACKAGES:
        match = pattern.search(name)
        if match:
            arch = ARCHES.get(match.group("arch"))
            if arch is None:
                raise ManifestError(f"{name} : architecture inconnue")
            return f"{system}-{arch}-{package}"
    return None


def build(version, dist, base_url, key, now=None):
    platforms = {}
    # Tauri range ses propres outils (linuxdeploy…) plus bas dans appimage/tools.
    candidates = [*Path(dist).glob("*"), *Path(dist).glob("*/*")]
    for path in sorted(p for p in candidates if p.is_file()):
        platform = platform_of(path.name)
        if platform is None:
            continue
        sig = path.with_name(path.name + ".sig")
        if not sig.is_file():
            raise ManifestError(f"{path.name} : fichier .sig absent")
        if platform in platforms:
            raise ManifestError(f"{platform} : plusieurs fichiers")
        encoded = sig.read_text(encoding="ascii").strip()
        verify(path.read_bytes(), encoded, key, version, path.name)
        platforms[platform] = {
            "signature": encoded,
            "url": f"{base_url.rstrip('/')}/{urllib.parse.quote(path.name)}",
        }
    if not platforms:
        raise ManifestError("aucun installeur signé trouvé")
    date = (now or datetime.datetime.now(datetime.timezone.utc)).replace(microsecond=0)
    return {
        "version": version,
        "notes": f"SaveSync {version}",
        "pub_date": date.isoformat().replace("+00:00", "Z"),
        "platforms": platforms,
    }


def _identifiers(text):
    return [(0, int(part), "") if part.isdigit() else (1, 0, part) for part in text.split(".")]


def version_key(version):
    core, _, pre = version.split("+", 1)[0].partition("-")
    numbers = core.split(".")
    if len(numbers) != 3 or not all(n.isdigit() for n in numbers):
        raise ManifestError(f"version invalide : {version!r}")
    release = (1,) if not pre else (0, *_identifiers(pre))
    return (tuple(int(n) for n in numbers), release)


def is_newer(candidate, current):
    return version_key(candidate) > version_key(current)


def key_from(args):
    if args.pubkey:
        return public_key(args.pubkey)
    config = json.loads(Path(args.config).read_text(encoding="utf-8"))
    return public_key(config["plugins"]["updater"]["pubkey"])


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    make = commands.add_parser("build", help="construit latest.json à partir des installeurs signés")
    make.add_argument("--version", required=True)
    make.add_argument("--dist", required=True)
    make.add_argument("--base-url", required=True)
    source = make.add_mutually_exclusive_group(required=True)
    source.add_argument("--config", help="tauri.conf.json de l'app (clé publique embarquée)")
    source.add_argument("--pubkey", help="clé publique au format de Tauri")
    make.add_argument("--out", required=True)
    newer = commands.add_parser("newer", help="affiche true si CANDIDAT est plus récent que ACTUEL (absent : true)")
    newer.add_argument("candidate")
    newer.add_argument("current")
    args = parser.parse_args(argv)

    try:
        if args.command == "build":
            manifest = build(args.version, args.dist, args.base_url, key_from(args))
            Path(args.out).write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
            print(f"{args.out} : {', '.join(manifest['platforms'])}")
        else:
            candidate = json.loads(Path(args.candidate).read_text(encoding="utf-8"))["version"]
            try:
                current = json.loads(Path(args.current).read_text(encoding="utf-8"))["version"]
                version_key(current)
            except (OSError, ValueError, KeyError, TypeError, ManifestError):
                current = None
            print("true" if current is None or is_newer(candidate, current) else "false")
    except ManifestError as error:
        print(f"latest.json : {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
