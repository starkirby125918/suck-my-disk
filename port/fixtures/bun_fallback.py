"""Bun-absent end-to-end cases for a clean, unprivileged Linux test container.

Run from port/ with python3 -B fixtures/bun_fallback.py target/release/smd.
This uses only a fresh synthetic HOME, XDG trash, state and search path.
No Bun executable is invoked or installed. A dummy file represents new tools.
"""

import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


def require(test, message):
    if not test:
        raise RuntimeError(message)


def sha(path):
    with path.open("rb") as stream:
        h = hashlib.sha256()
        for chunk in iter(lambda: stream.read(1 << 20), b""):
            h.update(chunk)
        return h.hexdigest()


class Case:
    def __init__(self, base, cli):
        self.base, self.cli = base, cli
        self.home = base / "home"
        self.data = base / "private-data"
        self.tools = base / "empty-path"
        self.cache = self.home / ".bun/install/cache"
        self.package = self.cache / "example@1.0.0"
        self.package.mkdir(parents=True)
        self.data.mkdir()
        self.tools.mkdir()
        (self.package / "package.json").write_text(
            '{"name":"example","version":"1.0.0","main":"index.js"}'
        )
        self.file = self.package / "index.js"
        with self.file.open("wb") as stream:
            # Real data allocation clears the recognizer's 50 MB threshold.
            for _ in range(50):
                stream.write(b"/*fixture*/\n" * 88000)
        self.digest = sha(self.file)
        self.sentinel = base / "outside"
        self.sentinel.write_bytes(b"outside the selected root")
        self.env = dict(HOME=str(self.home), PATH=str(self.tools),
                        SMD_LANG="en", TMPDIR=str(base),
                        XDG_DATA_HOME=str(self.data), SMD_HOME=str(base / "smd-port"))

    def run(self, *args, code=0):
        result = subprocess.run(
            [self.cli, *args, "--root", self.home, "--json"],
            env=self.env, cwd=self.base, stdin=subprocess.DEVNULL,
            timeout=60, capture_output=True
        )
        require(result.returncode == code, f"{args[0]} exit {result.returncode}, expected {code}")
        if code in (0, 3):
            return json.loads(result.stdout)

    def row(self):
        report = self.run("things")
        return next(i for t in report["things"] for i in t["items"] if i["id"] == "cache:bun")

    def plan(self):
        item = self.row()
        require(item["tier"] == 2 and not item["preselected"], "expected a manual Trash item")
        require(item["action"] == {"trash": {"path": str(self.cache)}}, "unexpected target")
        target = item["target"]["bunCacheDelete"]
        require(target["folder"]["volume"] and len(target["folder"]["id"]) == 32,
                "target identity missing")
        require(not self.run("reclaim")["items"], "default cleanup must not touch this cache")
        plan = self.run("reclaim", "--select", "1")
        require(plan["items"] == [item] and plan["freed"] == 0, "wrong preview or space estimate")
        require(sha(self.file) == self.digest, "preview touched the cache")
        return plan["planId"]

    def refused(self, plan):
        result = self.run("reclaim", "--yes", "--plan", plan, code=3)
        require(len(result) == 1 and result[0]["status"] == "skipped", "stale item not refused")
        self.run("reclaim", "--yes", "--plan", plan, code=4)
        require(not (self.data / "Trash").exists(), "refusal touched Trash")
        require(sha(self.file) == self.digest, "replacement data changed")
        require(self.run("journal")[0]["status"] == "skipped", "refusal not logged")


def executorSkipsDeleteWhenTheCacheParentMoved(case):
    plan = case.plan()
    parent = case.cache.parent
    saved = case.base / "saved-parent"
    parent.rename(saved)
    parent.mkdir()
    # Preserve the actual cache identity while replacing its immediate parent.
    (saved / "cache").rename(case.cache)
    case.refused(plan)


def executorSkipsDeleteWhenTheCacheFolderWasReplaced(case):
    plan = case.plan()
    original = case.base / "old-cache"
    case.cache.rename(original)
    shutil.copytree(original, case.cache)
    case.refused(plan)
    require(sha(original / "example@1.0.0/index.js") == case.digest, "original changed")


def executorSkipsDeleteOnceBunIsAvailable(case):
    plan = case.plan()
    executable = case.tools / "bun"
    executable.write_text("#!/bin/sh\nexit 93\n")
    executable.chmod(0o700)
    case.refused(plan)
    require(case.row()["tier"] == 3, "unverified tool should prevent fallback")


def cache_round_trip(case):
    plan = case.plan()
    outcome = case.run("reclaim", "--yes", "--plan", plan)[0]
    require(outcome["status"] == "done" and not case.cache.exists(), "cache was not recycled")
    require(outcome["action"] == "trash", "unexpected permanent action")
    require(sha(case.data / "Trash/files/cache/example@1.0.0/index.js") == case.digest,
            "Trash contents have changed")
    rid = outcome["recoveries"][0]["id"]
    preview = case.run("restore", rid)
    require(not case.cache.exists(), "restore preview ran an action")
    outcome = case.run("restore", rid, "--yes", "--plan", preview["planId"])
    require(outcome["status"] == "done" and sha(case.file) == case.digest,
            "restore did not preserve cache bytes")
    case.run("restore", rid, "--yes", "--plan", preview["planId"], code=4)


def ambiguous_layouts_are_never_selected(case):
    for key in ("BUN_INSTALL", "BUN_INSTALL_CACHE_DIR", "CACHE_DIR"):
        case.env[key] = str(case.base / "custom")
        require(case.row()["tier"] == 3, "environment override allowed a fallback")
        del case.env[key]
    for file in (case.tools / "bun", case.home / ".bun/bin/bun",
                 case.home / ".bunfig.toml", case.cache / "other",
                 case.package / "photo.jpg", case.package / ".git/HEAD"):
        file.parent.mkdir(exist_ok=True, parents=True)
        file.write_bytes(b"user data")
        require(case.row()["tier"] == 3, "unverified entry allowed a fallback")
        file.rename(case.base / ("hold-" + os.urandom(8).hex()))
    require(sha(case.file) == case.digest, "guide changed the cache")


def main():
    require(sys.platform == "linux" and os.getuid() != 0 and Path("/.dockerenv").is_file(),
            "Requires an unprivileged Docker test container")
    cli = Path(sys.argv[1]).resolve(strict=True)
    os.umask(0o077)
    for test in [executorSkipsDeleteWhenTheCacheParentMoved,
                 executorSkipsDeleteWhenTheCacheFolderWasReplaced,
                 executorSkipsDeleteOnceBunIsAvailable,
                 cache_round_trip, ambiguous_layouts_are_never_selected]:
        with tempfile.TemporaryDirectory(dir="/tmp", prefix="smd-bun-leftover-") as tmp:
            case = Case(Path(tmp), cli)
            test(case)
            require(case.sentinel.read_bytes() == b"outside the selected root", "outside data changed")
            print(test.__name__, "OK", flush=True)


if __name__ == "__main__":
    main()
