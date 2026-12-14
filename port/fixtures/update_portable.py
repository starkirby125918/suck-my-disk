"""Exercise a trusted older test client against a signed local Linux release.

Use a non-root disposable environment and two builds with the same public key.
Example: python3 -B fixtures/update_portable.py /tmp/test-previous/smd /tmp/signed
Only a private copy is updated. No system package or desktop session is needed.
"""
import hashlib
import json
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import sys
import tempfile


def require(value, message):
    if not value:
        raise RuntimeError(message)


def digest(path):
    return hashlib.sha256(path.read_bytes()).digest()


def exercise(previous, source, work):
    private = work / "portable"
    private.mkdir(mode=0o700)
    exe = private / "smd"
    shutil.copyfile(previous, exe)
    exe.chmod(0o700)
    before = digest(exe)
    state = work / "state"
    root = work / "fixture"
    root.mkdir()
    sentinel = root / "original"
    sentinel.write_bytes(b"unchanged")
    env = dict(HOME=str(work), SMD_HOME=str(state), LANG="C.UTF-8", TMPDIR=str(work), PATH="/usr/bin:/bin")

    def run(*args, code=0, binary=exe):
        p = subprocess.run([binary, *args, "--json"], env=env, capture_output=True,
                           cwd=work, stdin=subprocess.DEVNULL, timeout=120)
        require(p.returncode == code, (args, p.returncode, p.stderr[-350:]))
        if code:
            require(not p.stdout, "unexpected failure output")
            return None
        return json.loads(p.stdout)

    run("things", "--root", root)
    history = run("history", "--root", root)
    args = ("update", "--from", source, "--channel", "beta")
    offered = run(*args)["release"]
    require(offered["method"] == "portable", "expected a user-owned install")
    staged = work / "staged"
    require(run(*args, "--stage", staged)["installed"] is False, "staging installed a program")
    require(digest(exe) == before and digest(staged / "smd") != before, "unusable fixture")
    # Directly exercise refusal with a second link to the executable.
    twin = private / "same-file"
    os.link(exe, twin)
    run(*args, "--install", "--yes", code=4)
    require(digest(exe) == digest(twin) == before, "shared image changed")
    twin.unlink()
    result = run(*args, "--install", "--yes")
    require(not result["pending"] and result["version"] == offered["version"], "not installed")
    require(digest(staged / "smd") == digest(exe), "installed image differs from staged image")
    backups = list(private.glob("smd.previous-*"))
    require(len(backups) == 1 and digest(backups[0]) == before, "lost previous program")
    backup = Path(result["backup"])
    require(backup.parent == state and backup.is_file(), "missing local state backup")
    conn = sqlite3.connect(backup.as_uri() + "?mode=ro", uri=True)
    try:
        require(conn.execute("pragma quick_check").fetchone() == ("ok",), "invalid backup")
        require(conn.execute("select count(*) from history").fetchone() == (1,), "missing history")
    finally:
        conn.close()
    require(run("history", "--root", root) == history, "migration changed the historical record")
    run(*args, "--install", "--yes", code=4)
    require(sentinel.read_bytes() == b"unchanged" and digest(previous) == before, "changed original")
    print("PASS signed portable upgrade to", result["version"],
          "with backup, shared image refusal, history and replay checks")


if __name__ == "__main__":
    if len(sys.argv) != 3 or sys.platform != "linux" or os.geteuid() == 0:
        raise SystemExit("Run on Linux as a regular user with a trusted previous test client and signed release")
    with tempfile.TemporaryDirectory(prefix="smd-portable-upgrade-") as folder:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(sys.argv[2]).resolve(strict=True), Path(folder))
