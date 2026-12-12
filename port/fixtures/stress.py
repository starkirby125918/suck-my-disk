"""Exercise a built smd CLI against a new private directory. Python 3.10+.

Example from port/ (add .exe on Windows):
    python -B fixtures/stress.py target/release/smd --files 100000 --threads 1 4 8

No cache eviction. Durations include process startup, the scan and index saving.
Run as an ordinary user on Linux to exercise the permissions case.
"""
import argparse
import ctypes as c
import hashlib
import json
import os
from pathlib import Path
import signal
import stat
import struct
import subprocess
import sys
import tempfile
import time

WINDOWS = os.name == "nt"
if WINDOWS:
    import msvcrt
    kernel = c.WinDLL("kernel32", use_last_error=True)
    kernel.GetFileInformationByHandleEx.argtypes = [c.c_void_p, c.c_int, c.c_void_p, c.c_uint]
    kernel.DeviceIoControl.argtypes = [
        c.c_void_p, c.c_uint, c.c_void_p, c.c_uint, c.c_void_p, c.c_uint, c.c_void_p, c.c_void_p,
    ]
    kernel.K32GetProcessMemoryInfo.argtypes = [c.c_void_p, c.c_void_p, c.c_uint]
    kernel.OpenProcess.restype = c.c_void_p
    kernel.CloseHandle.argtypes = [c.c_void_p]


def require(ok, message):
    if not ok:
        raise RuntimeError(message)


def allocation(stream, meta):
    if not WINDOWS:
        return meta.st_blocks * 512
    raw = c.create_string_buffer(24)
    handle = msvcrt.get_osfhandle(stream.fileno())
    # FILE_STANDARD_INFO. Independently group names using Python's stat identity.
    if not kernel.GetFileInformationByHandleEx(handle, 1, raw, len(raw)):
        raise c.WinError(c.get_last_error())
    allocated, logical, links = struct.unpack_from("<qqI", raw)
    require((logical, links) == (meta.st_size, meta.st_nlink), "inconsistent stat information")
    return allocated


def fill(root, count):
    root.mkdir()
    for i in range(count - 5):
        if i % 250 == 0:
            group = root / f"group-{i // 250:05}"
            group.mkdir()
        with (group / f"entry-{i:07}").open("xb") as f:
            if i % 16 == 0:
                f.write(i.to_bytes(8, "little") * (1024 if i % 256 == 0 else 1))
    large = root / "big file"
    large.write_bytes(bytes(range(256)) * 8192)
    os.link(large, group / "alias")
    os.link(large, root / "group-00000" / "alias2")
    with (root / "sparse").open("xb") as f:
        if WINDOWS:
            returned = c.c_uint()
            # FSCTL_SET_SPARSE. Only mark this newly created test file.
            if not kernel.DeviceIoControl(msvcrt.get_osfhandle(f.fileno()), 0x900C4,
                                          None, 0, None, 0, c.byref(returned), None):
                raise c.WinError(c.get_last_error())
        f.seek(128 * 1024 * 1024 - 8192)
        f.write(bytes(range(256))*32)
    deep = root.joinpath(*(["中文 nested tree"] * 26))
    deep.mkdir(parents=True)
    (deep / "tail").write_bytes(b"end")
    require(len(str(deep)) > 260, "fixture did not exercise a long path")


def manifest(root):
    """Hash all names, identities, lengths, timestamps and content once per file."""
    seen, pending = set(), [root]
    result = dict(files=0, directories=0, logical_bytes=0, allocated_bytes=0,
                  skipped=0, errors=0)
    digest = hashlib.sha256()
    while pending:
        directory = pending.pop()
        for path in sorted(directory.iterdir()):
            meta = path.lstat()
            require(not stat.S_ISLNK(meta.st_mode), "unexpected link in private tree")
            name = os.fsencode(path.relative_to(root))
            identity = meta.st_dev, meta.st_ino
            digest.update(repr((name, identity, meta.st_mode, meta.st_nlink,
                                meta.st_size, meta.st_mtime_ns)).encode())
            if stat.S_ISDIR(meta.st_mode):
                result["directories"] += 1
                pending.append(path)
                continue
            require(stat.S_ISREG(meta.st_mode), "unexpected special object")
            result["files"] += 1
            result["logical_bytes"] += meta.st_size
            if identity in seen:
                continue
            seen.add(identity)
            with path.open("rb") as f:
                size = allocation(f, meta)
                result["allocated_bytes"] += size
                if path.name == "sparse":
                    require(0 <= size < meta.st_size // 2, f"sparse allocation was {size} B")
                    f.seek(-8192, os.SEEK_END)
                    require(f.read() == bytes(range(256))*32, "sparse file lost its payload")
                    f.seek(0)
                if meta.st_size:
                    for chunk in iter(lambda: f.read(1024 * 1024), b""):
                        digest.update(chunk)
    result["unique_files"] = len(seen)
    return result, digest.digest()


def sampled_peak(pid):
    if WINDOWS:
        handle = kernel.OpenProcess(0x1000, False, pid)  # QUERY_LIMITED_INFORMATION
        if not handle:
            return 0
        try:
            # PROCESS_MEMORY_COUNTERS begins with two DWORDs and PeakWorkingSetSize.
            buf = c.create_string_buffer(8 + 8 * c.sizeof(c.c_size_t))
            if kernel.K32GetProcessMemoryInfo(handle, buf, len(buf)):
                return c.c_size_t.from_buffer(buf, 8).value
        finally:
            kernel.CloseHandle(handle)
    else:
        try:
            for line in Path(f"/proc/{pid}/status").read_text().splitlines():
                if line.startswith("VmHWM:"):
                    return int(line.split()[1]) * 1024
        except OSError:
            pass
    return 0


def measure(cli, root, env, threads, timeout, interrupt_after=None):
    command = [str(cli), "scan", str(root), "--json", "--threads", str(threads)]
    flags = subprocess.CREATE_NEW_PROCESS_GROUP if WINDOWS else 0
    started = time.perf_counter()
    with subprocess.Popen(command, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                          stderr=subprocess.PIPE, creationflags=flags) as child:
        peak = 0
        try:
            if interrupt_after is not None:
                time.sleep(interrupt_after)
                require(child.poll() is None, "scan ended before interruption; increase --files")
                child.send_signal(signal.CTRL_BREAK_EVENT if WINDOWS else signal.SIGINT)
            while True:
                peak = max(peak, sampled_peak(child.pid))
                require(time.perf_counter() - started < timeout, "scan timed out")
                try:
                    output, err = child.communicate(timeout=0.04)
                    break
                except subprocess.TimeoutExpired:
                    continue
        finally:
            if child.poll() is None:
                child.kill()
                child.communicate()
        duration = time.perf_counter() - started
        if interrupt_after is not None:
            require(child.returncode == 130 and not output,
                    f"interrupt returned {child.returncode}, stdout={output[:300]!r}")
            return 130
        require(child.returncode == 0 and not err, f"scan returned {child.returncode}, {err[:500]!r}")
        return json.loads(output), dict(threads=threads, seconds=round(duration, 4),
                                        sampled_peak_rss_bytes=peak or None)


def permission_case(cli, sandbox, env):
    if not WINDOWS and os.geteuid() == 0:
        return "unverified as root; repeat without DAC override"
    root = sandbox / "access"
    denied = root / "no-list"
    denied.mkdir(parents=True)
    (denied / "invisible").write_bytes(b"not counted")
    (root / "visible").write_bytes(b"abc")
    if WINDOWS:
        # Restrict LIST_DIRECTORY on this one newly created directory only.
        acl = Path(os.environ["SystemRoot"]) / "System32" / "icacls.exe"
        subprocess.run([acl, denied, "/deny", "*S-1-1-0:(RD)"], check=True, capture_output=True)
    else:
        denied.chmod(0)
    try:
        proc = subprocess.run([cli, "scan", root, "--json"], env=env, stdin=subprocess.DEVNULL,
                              capture_output=True, timeout=30)
        require(proc.returncode == 3 and proc.stderr, f"partial scan returned {proc.returncode}")
        report = json.loads(proc.stdout)
        require((report["errors"], report["files"], report["logical_bytes"]) == (1, 1, 3), report)
        return 3
    finally:
        if WINDOWS:
            subprocess.run([acl, denied, "/remove:d", "*S-1-1-0"], check=True, capture_output=True)
        else:
            denied.chmod(0o700)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cli", type=Path)
    parser.add_argument("--files", type=int, default=100_000)
    parser.add_argument("--threads", type=int, nargs="+", default=[1, 4, 8])
    parser.add_argument("--timeout", type=int, default=300)
    args = parser.parse_args()
    if args.files < 256 or not all(1 <= n <= 64 for n in args.threads):
        parser.error("need at least 256 files and 1..64 threads")
    cli = args.cli.resolve(strict=True)
    base = tempfile.gettempdir()
    if WINDOWS and not base.startswith("\\\\?\\"):
        require(not base.startswith("\\\\"), "use a local temporary directory")
        base = "\\\\?\\" + base
    with tempfile.TemporaryDirectory(prefix="smd-bench-", dir=base) as name:
        sandbox = Path(name)
        root = sandbox / "sample"
        env = {**os.environ, "SMD_LANG": "en", "SMD_HOME": str(sandbox / "state"),
               "TMPDIR": name, "TMP": name, "TEMP": name, "XDG_DATA_HOME": str(sandbox / "data")}
        for key in ("DISPLAY", "WAYLAND_DISPLAY", "DBUS_SESSION_BUS_ADDRESS", "XDG_RUNTIME_DIR"):
            env.pop(key, None)
        print(f"Preparing {args.files} names and independent manifest", file=sys.stderr)
        fill(root, args.files)
        expected, before = manifest(root)
        require(expected["files"] == args.files and expected["unique_files"] == args.files - 2,
                "unexpected fixture identity count")
        timings = []
        for threads in args.threads:
            report, stats = measure(cli, root, env, threads, args.timeout)
            require(report == expected, f"expected {expected}, got {report}")
            timings.append(stats)
            print(stats, file=sys.stderr)
        denied = permission_case(cli, sandbox, env)
        before_signal = min(0.1, max(0.004, timings[0]["seconds"] * 0.2))
        interrupted = measure(cli, root, env, 1, args.timeout, before_signal)
        require(manifest(root) == (expected, before), "scan changed the fixture")
        print(json.dumps(dict(platform=sys.platform, summary=expected, runs=timings,
                              denied_exit=denied, cancelled_exit=interrupted,
                              manifest_unchanged=True), sort_keys=True))


if __name__ == "__main__":
    main()
