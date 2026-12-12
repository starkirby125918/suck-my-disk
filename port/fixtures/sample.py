"""Build an isolated tree for comparing smd and smd-gui. Never reuse a directory."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("cli", type=Path)
    args = parser.parse_args()
    root = args.directory.absolute()
    root.mkdir(mode=0o700)
    child = root / "测试 data"
    child.mkdir()
    small = child / "small.txt"
    small.write_bytes(b"abc")
    large = root / "large.bin"
    large.write_bytes(bytes(range(256)) * 8192)
    alias = child / "alias.bin"
    os.link(large, alias)

    def manifest():
        return {
            str(p.relative_to(root)): hashlib.sha256(p.read_bytes()).hexdigest() if p.is_file() else None
            for p in root.rglob("*")
        }

    before = manifest()
    result = subprocess.run(
        [str(args.cli.resolve()), "scan", str(root), "--json"],
        stdin=subprocess.DEVNULL, check=True, capture_output=True, timeout=30,
    )
    report = json.loads(result.stdout)
    count = report["allocated_bytes"]
    if sys.platform == "linux":
        expected = sum(p.stat().st_blocks * 512 for p in (small, large))
        if count != expected:
            raise RuntimeError(f"expected {expected} allocated bytes, got {count}")
    if result.stderr or not isinstance(count, int) or not 0 < count < 4 * 1024 * 1024:
        raise RuntimeError(f"unexpected scan output {result!r}")
    if report != dict(files=3, directories=1, unique_files=2, logical_bytes=4194307,
                      allocated_bytes=count, skipped=0, errors=0):
        raise RuntimeError(f"incorrect totals {report!r}")
    if manifest() != before or not alias.samefile(large):
        raise RuntimeError("sample changed during scan")
    print(json.dumps(report, sort_keys=True))


if __name__ == "__main__":
    main()
