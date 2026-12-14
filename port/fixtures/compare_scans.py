"""Compare two release scan_profile examples using only a disposable tree.

Build both checkouts with the same examples/scan_profile.rs. Python 3.10+.
Timings cover index, recognition, save_scan and a separate cache load.
For end-to-end CLI measurements use stress.py.
"""
import argparse
import json
import os
from pathlib import Path
from statistics import median
import subprocess
import tempfile

from stress import fill, manifest, require


def compare(args, work):
    root = work / "sample"
    fill(root, args.files)
    for i in range(8):
        project = root / f"工程-{i}"
        deps = project / "node_modules"
        deps.mkdir(parents=True)
        (project / "package.json").write_bytes(b"{}")
        (project / "package-lock.json").write_bytes(b"{}")
        (deps / "data").write_bytes(bytes(1_100_000))
    if os.name == "posix":
        (root / os.fsdecode(b"native-\xff")).touch()
    expected, original = manifest(root)
    protected = root / ".ssh"
    protected.mkdir()
    (protected / "skip").touch()
    expected["skipped"] += 1
    reference = None
    for threads in args.threads:
        results = [[], []]
        for iteration in range(args.rounds + 1):
            for position in (0, 1):
                side = position ^ (iteration % 2)
                binary = (args.old, args.new)[side]
                run = subprocess.check_output(
                    [str(binary), str(root), str(threads)], timeout=180,
                    env=dict(os.environ, SMD_HOME=str(work / f"state-{side}")),
                )
                data = json.loads(run)
                require(data["summary"] == expected, f"independent count mismatch: {data['summary']} vs {expected}")
                fields = ("summary", "entries", "nodes", "report", "volume", "total")
                observed = {k: data[k] for k in fields}
                if reference is None:
                    reference = observed
                for field in fields:
                    require(reference[field] == observed[field], f"{field} changed at {iteration}, side {side}")
                data["scan_classify_save"] = sum(data[k] for k in ("scan", "classify", "save"))
                if iteration:
                    results[side].append(data)
        fields = ("scan", "classify", "save", "load", "scan_classify_save", "sqlite")
        output = {k: [round(median(r[k] for r in rows), 6) for rows in results] for k in fields}
        print(json.dumps(dict(threads=threads, rounds=args.rounds, **reference, **output)), flush=True)
    (protected / "skip").unlink()
    protected.rmdir()
    expected["skipped"] -= 1
    require(manifest(root) == (expected, original), "fixture changed")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("old", type=Path)
    parser.add_argument("new", type=Path)
    parser.add_argument("--files", type=int, default=20000)
    parser.add_argument("--threads", type=int, nargs="+", default=[1, 8])
    parser.add_argument("--rounds", type=int, default=5)
    options = parser.parse_args()
    require(options.files >= 6 and options.rounds >= 1, "need at least six files and one round")
    base = tempfile.gettempdir()
    if os.name == "nt" and not base.startswith("\\\\?\\"):
        require(not base.startswith("\\\\"), "use a local temporary directory")
        base = "\\\\?\\" + base
    with tempfile.TemporaryDirectory(prefix="smd-compare-", dir=base) as folder:
        compare(options, Path(folder))
