import json
import os
import zipfile

ROOT = os.path.dirname(os.path.abspath(__file__))
FILES = ("LICENSE", "plugin.json", "package.json", "main.py", "dist/index.js", "dist/index.js.map")
# Dates et droits fixes : la même source donne la même archive, octet pour octet.
FIXED_DATE = (1980, 1, 1, 0, 0, 0)


def read_json(name):
    with open(os.path.join(ROOT, name), encoding="utf-8") as file:
        return json.load(file)


def main():
    name = read_json("plugin.json")["name"]
    version = read_json("package.json")["version"]
    out = os.path.join(ROOT, "out")
    os.makedirs(out, exist_ok=True)
    target = os.path.join(out, "%s-decky-%s.zip" % (name, version))
    with zipfile.ZipFile(target, "w") as archive:
        for relative in FILES:
            with open(os.path.join(ROOT, relative), "rb") as file:
                data = file.read()
            info = zipfile.ZipInfo("%s/%s" % (name, relative), date_time=FIXED_DATE)
            info.compress_type = zipfile.ZIP_DEFLATED
            info.external_attr = 0o644 << 16
            archive.writestr(info, data)
    print(target)


if __name__ == "__main__":
    main()
