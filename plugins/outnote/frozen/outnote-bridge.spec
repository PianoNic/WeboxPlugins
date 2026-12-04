# PyInstaller spec: src/bridge.py with OutNote and its dependencies (requirements.txt) as one executable, dist/outnote-bridge
# (.exe on Windows). Built by frozen/build.py; see the plugin README, "Building".
#
# OUTNOTE_FAKE=1 builds dist/outnote-bridge-fake instead, with the stand-in OutNote of tests/fake in front of the real one: the
# plugin's bridge test runs against that executable (it never reaches Microsoft).
import os

from PyInstaller.utils.hooks import copy_metadata

fake = os.environ.get("OUTNOTE_FAKE") == "1"
here = os.path.abspath(SPECPATH)  # noqa: F821 - set by PyInstaller
plugin = os.path.dirname(here)
fake_dir = os.path.join(plugin, "tests", "fake")

if fake:
    datas = [(os.path.join(fake_dir, "outnote-2.3.1.dist-info"), "outnote-2.3.1.dist-info")]
else:
    datas = copy_metadata("outnote")

a = Analysis(  # noqa: F821
    [os.path.join(plugin, "src", "bridge.py")],
    pathex=[fake_dir] if fake else [],
    datas=datas,
    # What the bridge never needs: smaller and fewer files for a virus scanner to look at.
    excludes=["tkinter", "_tkinter", "unittest", "pydoc", "doctest", "pdb", "lib2to3", "idlelib", "test", "pypdf"],
    noarchive=False,
    optimize=1,  # asserts stay out; docstrings stay (some libraries read them)
)
pyz = PYZ(a.pure)  # noqa: F821
exe = EXE(  # noqa: F821
    pyz,
    a.scripts,
    a.binaries,
    a.datas,
    [],
    name="outnote-bridge-fake" if fake else "outnote-bridge",
    console=True,  # stdin and stdout are the protocol; the plugin starts it without a window (CREATE_NO_WINDOW)
    strip=os.name != "nt",
    upx=False,  # never packed: packed executables look like malware to virus scanners
    runtime_tmpdir=None,
    bootloader_ignore_signals=False,
)
