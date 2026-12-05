#!/usr/bin/python3
import base64
import json
import os
import shutil
import sys

if "--version" in sys.argv:
    print("Blender 4.5.0")
    sys.exit(0)

assert "--factory-startup" in sys.argv and "--disable-autoexec" in sys.argv
assert os.path.realpath(os.environ.get("HOME")) == os.getcwd()
# Apple's Python launcher adds SDK and locale variables after env_clear.
assert set(os.environ) <= {
    "HOME", "TMPDIR", "PATH", "BLENDER_USER_RESOURCES", "LC_CTYPE",
    "__CF_USER_TEXT_ENCODING", "SDKROOT", "CPATH", "LIBRARY_PATH", "MANPATH",
}
with open("request.json") as request:
    assert json.load(request) == {"operation": "repair"}
shutil.copyfile("input.glb", "output.glb")
with open("thumbnail.png", "wb") as thumbnail:
    thumbnail.write(base64.b64decode(
        "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII="
    ))
with open("report.json", "w") as report:
    json.dump({"before": {"height": 1}, "after": {"height": 1}}, report)
