"""Freezes the OutNote bridge into dist/outnote-bridge[.exe] (and, with --fake, the test build dist/outnote-bridge-fake[.exe]),
then runs its self-test. Run with the Python the requirements are installed in (see Building in the plugin README):

    python -m pip install --require-hashes --only-binary :all: -r requirements.txt
    python build.py [--fake]
"""

import hashlib
import json
import os
import subprocess
import sys

here = os.path.dirname(os.path.abspath(__file__))
ext = ".exe" if os.name == "nt" else ""
LIMIT = 32 << 20


def freeze(fake):
    env = dict(os.environ, PYTHONHASHSEED="0", SOURCE_DATE_EPOCH=os.environ.get("SOURCE_DATE_EPOCH", "1767225600"))
    env["OUTNOTE_FAKE"] = "1" if fake else "0"
    work = os.path.join(here, "build", "fake" if fake else "real")
    subprocess.run([sys.executable, "-m", "PyInstaller", "--noconfirm", "--clean", "--log-level", "WARN", "--workpath", work,
                    "--distpath", os.path.join(here, "dist"), os.path.join(here, "outnote-bridge.spec")], env=env, check=True)


def main():
    freeze(False)
    exe = os.path.join(here, "dist", "outnote-bridge" + ext)
    out = subprocess.run([exe, "--version"], capture_output=True, text=True, check=True, timeout=120, stdin=subprocess.DEVNULL)
    v = json.loads(out.stdout)
    assert v["outnote"] == v["bridge"] == "2.3.1", v
    with open(exe, "rb") as f:
        sha = hashlib.sha256(f.read()).hexdigest()
    size = os.path.getsize(exe)
    print(f"{exe}: {size} bytes, sha256 {sha}, {v}")
    # The plugin library carries it: well under Webox's 64 MiB download limit and GitHub's 100 MB per file.
    assert size < LIMIT, f"{size} bytes is more than {LIMIT}"
    if "--fake" in sys.argv[1:]:
        freeze(True)


if __name__ == "__main__":
    main()
