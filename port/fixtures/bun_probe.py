"""Run with python -B port/fixtures/bun_probe.py from the Docker host.

The default probe uses the dedicated build container and a temporary Bun
binary. It runs upstream Bun cache cases and checks that SMD refuses that
untrusted executable.

Add --trusted to test the release CLI against a root-owned Bun. The build
container supplies only /src/port/target/release/smd. The host verifies the
pinned npm archive in memory and streams both executables into a separate
network-disabled node:22-bookworm container with no mounts or capabilities.
The node account previews and confirms only a synthetic cache under /tmp,
checks directory replacement, replay and journal results, and verifies the
untouched cache hashes. Landlock ABI 3+ is required. Docker removes the
disposable container on exit. Neither mode runs npm installation scripts.
"""

import base64
import ctypes
import hashlib
import io
import json
import os
from pathlib import Path
import platform
import shutil
import stat
import subprocess
import sys
import tarfile
import tempfile
import urllib.request

CONTAINER = "smd-chg006-cli-ac803c4"
IMAGE = "node:22-bookworm"
VERSION = "1.4.5"
URL = f"https://registry.npmjs.org/@oven/bun-linux-x64/-/bun-linux-x64-{VERSION}.tgz"
# dist.integrity from the official npm registry for @oven/bun-linux-x64@1.4.5.
INTEGRITY = "IWX9BELoGHAUtMonkeSaNaZwXzRk+oDw6Mk+HBFXd3KHYIBNBsIGRupMZPcgNoDbJpLu6gAJjIoIVPZtt1aJ1g=="
SMD = Path("/src/port/target/debug/smd")


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def host(script):
    require(sys.argv[1:] in ([], ["--trusted"]), "Expected no options or --trusted")
    fields = "{{.Id}} {{.Name}} {{.Config.Hostname}} {{.Config.Image}} " \
             "{{.HostConfig.Privileged}} {{len .Mounts}} {{.HostConfig.PidMode}}"
    info = subprocess.check_output(
        ["docker", "inspect", "--type", "container", "--format", fields, CONTAINER],
        text=True, timeout=10,
    ).split()
    require(len(info) == 6, "Expected a private PID namespace")
    ident, name, hostname, image, privileged, mounts = info
    require(name == "/" + CONTAINER and image == IMAGE and hostname == ident[:12],
            "Unexpected container or image")
    require(privileged == "false" and mounts == "0", "Require unprivileged Docker with no mounts")
    if sys.argv[1:] == ["--trusted"]:
        return trusted_host(ident, script)
    # Bind execution to the inspected ID even if the container name changes.
    subprocess.run([
        "docker", "exec", "-i", "-u", "node", "-w", "/tmp", ident,
        "/usr/bin/env", "-i", "PATH=/usr/bin:/bin", "LANG=C", "HOME=/tmp",
        "/usr/bin/python3", "-I", "-B", "-", hostname,
    ], input=script, check=True, timeout=240)


def trusted_host(source_id, script):
    # Neither executable is written to disk on the host.
    source = "/src/port/target/release/smd"
    release = subprocess.check_output(["docker", "cp", f"{source_id}:{source}", "-"], timeout=60)
    with tarfile.open(fileobj=io.BytesIO(release), mode="r:") as archive:
        member = archive.getmember("smd")
        require(member.isfile() and 0 < member.size < 64 << 20, "Unexpected release CLI")
        with archive.extractfile(member) as data:
            cli = data.read()
    bun = bun_bytes()
    inputs = io.BytesIO()
    with tarfile.open(fileobj=inputs, mode="w") as archive:
        for name, binary in [("smd", cli), ("bun", bun)]:
            require(binary.startswith(b"\x7fELF"), "Expected a Linux binary")
            entry = tarfile.TarInfo(name)
            entry.size = len(binary)
            entry.mode = 0o755
            entry.uid = entry.gid = 0
            archive.addfile(entry, io.BytesIO(binary))

    # A separate, disposable container. No shared build mounts or network.
    new_id = subprocess.check_output([
        "docker", "run", "--pull=never", "--detach", "--rm", "--network=none",
        "--user=node", "--cap-drop=ALL", "--security-opt=no-new-privileges",
        "--workdir=/tmp", "--entrypoint=/bin/sleep", IMAGE, "300",
    ], text=True, timeout=45).strip()
    require(len(new_id) == 64 and new_id != source_id
            and all(c in "0123456789abcdef" for c in new_id), "Unexpected disposable container ID")
    try:
        fmt = "{{.Id}} {{.Config.Hostname}} {{.Config.Image}} {{.HostConfig.Privileged}} " \
              "{{len .Mounts}} {{.HostConfig.NetworkMode}} {{.Config.User}} {{.HostConfig.PidMode}}"
        fields = subprocess.check_output(["docker", "inspect", "--format", fmt, new_id],
                                         text=True, timeout=10).split()
        require(fields == [new_id, new_id[:12], IMAGE, "false", "0", "none", "node"],
                "Unexpected trusted-probe container configuration")
        subprocess.run(["docker", "cp", "-", f"{new_id}:/usr/local/bin/"],
                       input=inputs.getvalue(), timeout=70, check=True)
        subprocess.run([
            "docker", "exec", "-i", "-u", "node", "-w", "/tmp", new_id,
            "/usr/bin/env", "-i", "PATH=/usr/bin:/bin", "LANG=C", "HOME=/tmp",
            "/usr/bin/python3", "-I", "-B", "-", new_id[:12], "--trusted",
        ], input=script, check=True, timeout=160)
    finally:
        subprocess.run(["docker", "stop", "--time=2", new_id], check=True,
                       stdout=subprocess.DEVNULL, timeout=25)


def bun_bytes():
    with urllib.request.urlopen(URL, timeout=90) as response:
        require(response.geturl() == URL, "Unexpected download redirect")
        payload = response.read(64 << 20)
    require(hashlib.sha512(payload).digest() == base64.b64decode(INTEGRITY),
            "Bun package integrity mismatch")
    with tarfile.open(fileobj=io.BytesIO(payload), mode="r:gz") as package:
        member = package.getmember("package/bin/bun")
        require(member.isfile() and 0 < member.size < 160 << 20, "Unexpected Bun archive entry")
        with package.extractfile(member) as source:
            return source.read(member.size)


def download(root):
    payload = bun_bytes()
    binary = root / "bun"
    with binary.open("xb") as target:
        target.write(payload)
    binary.chmod(0o700)
    return binary


# Linux x86-64, as used by this particular Docker fixture. These rules mirror
# smd-engine/src/tools.rs. Queries have no write rights. For the two upstream
# Bun cases and the explicit override, only the exact cache may be written.
def restrict(writable, *, stdio_sink=False):
    class Beneath(ctypes.Structure):
        _pack_ = 1
        _fields_ = [("allowed", ctypes.c_uint64), ("parent", ctypes.c_int32)]

    libc = ctypes.CDLL(None, use_errno=True)
    mask = ctypes.c_uint64(0x7FF2)
    rules = libc.syscall(444, ctypes.byref(mask), ctypes.sizeof(mask), 0)
    require(rules >= 0, "Cannot create Landlock ruleset")
    if writable is not None:
        fd = os.open(writable, os.O_PATH | os.O_DIRECTORY | os.O_NOFOLLOW)
        rule = Beneath(0x41B2, fd)
        require(libc.syscall(445, rules, 1, ctypes.byref(rule), 0) == 0, "Cannot add Landlock rule")
        os.close(fd)
    if stdio_sink:
        # os.devnull is a non-persistent character device. Python
        # and Rust open it with write access when disabling terminal I/O.
        fd = os.open("/dev/null", os.O_PATH | os.O_NOFOLLOW)
        info = os.fstat(fd)
        require(stat.S_ISCHR(info.st_mode) and info.st_rdev == os.makedev(1, 3),
                "Expected the null device")
        rule = Beneath(2, fd)
        require(libc.syscall(445, rules, 1, ctypes.byref(rule), 0) == 0,
                "Cannot permit the null device")
        os.close(fd)
    require(libc.prctl(38, 1, 0, 0, 0) == 0, "Cannot set no_new_privs")
    require(libc.syscall(446, rules, 0) == 0, "Cannot apply Landlock")
    os.close(rules)


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


class Case:
    def __init__(self, base, binary):
        self.base = base
        self.binary = binary
        self.project = base / "isolated-project"
        self.home = base / "home"
        self.normal = self.home / ".bun/install/cache"
        self.custom = base / "custom/install/cache"
        self.override = base / "override/install/cache"
        self.project.mkdir(parents=True, mode=0o700)
        (self.project / "package.json").write_bytes(b'{"private":true}')
        self.markers = {}
        for directory in [self.normal, self.custom, self.override]:
            directory.mkdir(parents=True, mode=0o700)
            marker = directory / "synthetic-1.0.0.tgz"
            marker.write_bytes(os.urandom(64))
            self.markers[directory] = (marker, sha(marker))
        self.env = dict(HOME=str(self.home), TMPDIR=str(self.project), PATH="/usr/bin",
                        XDG_CONFIG_HOME=str(self.project), LANG="C", DO_NOT_TRACK="1")

    def invoke(self, args, writable=None):
        return subprocess.run(
            [self.binary, *args], env=self.env, cwd=self.project,
            stdin=subprocess.DEVNULL, capture_output=True, timeout=15,
            preexec_fn=lambda: restrict(writable),
        )

    def location(self, expected):
        result = self.invoke(["pm", "cache"])
        require(result.returncode == 0, "Bun could not resolve the cache without write access")
        actual = result.stdout.decode("utf-8").rstrip("\r\n")
        require(actual == str(expected), "Unexpected Bun cache location. No cleanup authorized")
        require(expected in self.markers and expected.resolve(strict=True) == expected
                and expected.is_relative_to(self.base) and expected.stat().st_uid == os.getuid(),
                "Refusing cache outside the private fixture")
        for marker, digest in self.markers.values():
            require(sha(marker) == digest, "Read-only query changed a marker")

    def clear(self, expected):
        self.location(expected)
        marker, _ = self.markers[expected]
        result = self.invoke(["pm", "cache", "rm"], expected)
        for directory, (other, digest) in self.markers.items():
            if directory != expected:
                require(sha(other) == digest, "A different cache changed")
        print(f"cache={expected.relative_to(self.base)} targetOnly=True "
              f"exit={result.returncode} removed={not marker.exists()} "
              f"cacheDirectoryExists={expected.exists()} otherSHA256=2/2", flush=True)
        require(result.returncode == 0 and not marker.exists() and expected.is_dir(),
                "Bun cleanup was incomplete or removed the target directory")


def bunCacheRmClearsOnlyTheListedCache(case):
    case.clear(case.normal)


def bunCacheRmFollowsCustomBunInstall(case):
    case.env["BUN_INSTALL"] = str(case.base / "custom")
    case.clear(case.custom)


def bunCacheDirIsWhatBunSays(case):
    case.location(case.normal)
    case.env["BUN_INSTALL"] = str(case.base / "custom")
    case.location(case.custom)
    case.env["BUN_INSTALL_CACHE_DIR"] = str(case.override)
    case.location(case.override)
    print("cache queries=3 exact paths, all markers unchanged", flush=True)


def strict_target(case):
    case.env["HOME"] = str(case.project)
    case.env["BUN_INSTALL_CACHE_DIR"] = str(case.normal)
    case.clear(case.normal)


def smd_refuses_untrusted_binary(case):
    require(not any(Path(p).exists() for p in ["/usr/bin/bun", "/usr/local/bin/bun"]),
            "The dedicated container already has a system Bun installation")
    package = case.normal / "example@1.0.0"
    package.mkdir()
    (package / "package.json").write_bytes(b'{"name":"example","version":"1.0.0"}')
    with (package / "payload").open("xb") as out:
        for _ in range(50):
            out.write(b"x" * (1 << 20))
    env = dict(case.env, SMD_HOME=str(case.base / "state"), SMD_LANG="en",
               PATH=f"{case.binary.parent}:/usr/bin")
    result = subprocess.run(
        [SMD, "things", "--root", case.home, "--json", "--rescan"],
        env=env, cwd=case.project, stdin=subprocess.DEVNULL, capture_output=True, timeout=60,
    )
    require(result.returncode == 0, "SMD could not read the synthetic tree")
    items = [i for t in json.loads(result.stdout)["things"] for i in t["items"] if i["id"] == "cache:bun"]
    require(len(items) == 1 and items[0]["tier"] == 3 and items[0]["action"] == {"none": {}}
            and not items[0]["preselected"], "A non-system Bun must stay guidance only")
    for marker, digest in case.markers.values():
        require(sha(marker) == digest, "SMD changed a marker")
    print("SMD untrusted PATH entry: guide only, all markers unchanged", flush=True)


def trusted_worker(root):
    binary = Path("/usr/local/bin/bun")
    cli = Path("/usr/local/bin/smd")
    for file in [binary, cli]:
        info = file.lstat()
        require(stat.S_ISREG(info.st_mode) and info.st_uid == 0 and stat.S_IMODE(info.st_mode) == 0o755,
                "Unexpected executable identity or permissions")
    case = Case(root / "trusted", binary)
    version = case.invoke(["--version"])
    require(version.returncode == 0 and version.stdout.decode().strip() == VERSION,
            "Unexpected Bun version")
    print(f"trusted CLI sha256={sha(cli)} Bun={VERSION} root-owned=0755", flush=True)
    package = case.normal / "example@1.0.0"
    package.mkdir()
    (package / "package.json").write_bytes(b'{"name":"example","version":"1.0.0"}')
    with (package / "payload").open("xb") as payload:
        for _ in range(50):
            payload.write(b"x" * (1 << 20))
    env = dict(case.env, SMD_HOME=str(root / "state"), SMD_LANG="en")
    first = case.normal.stat().st_ino
    saved = case.normal.with_name("previous")
    marker = case.markers[case.normal][0]
    protected = {p: digest for p, digest in case.markers.values() if p != marker}

    def fingerprint(cache):
        return {p.relative_to(cache): sha(p) for p in cache.rglob("*") if p.is_file()}

    expected = fingerprint(case.normal)

    def invoke(*args, code=0):
        result = subprocess.run(
            [cli, *args, "--json", "--root", case.home], env=env, cwd=case.project,
            stdin=subprocess.DEVNULL, capture_output=True, timeout=45,
        )
        require(result.returncode == code,
                f"{args[0]} expected exit {code}, got {result.returncode}: "
                f"{result.stderr[-300:]!r} {result.stdout[-300:]!r}")
        if code == 4:
            require(not result.stdout, "Rejected replay should not return a result")
            return
        return json.loads(result.stdout)

    def plan():
        case.location(case.normal)
        report = invoke("things", "--rescan")
        items = [i for t in report["things"] for i in t["items"] if i["tier"] != 3]
        require(len(items) == 1, "Expected only the fixture cache")
        item = items[0]
        require(item["id"] == "cache:bun" and item["tier"] == 1 and not item["preselected"]
                and item["path"] == str(case.normal)
                and item["action"] == {"command": {"argv": ["bun", "pm", "cache", "rm"]}},
                "Unexpected Bun action")
        target = item["target"]["bunCache"]
        require(target["path"] == target["real"] == str(case.normal)
                and int(target["folder"]["id"], 16) == case.normal.stat().st_ino,
                "SMD did not bind the fixture cache identity")
        preview = invoke("reclaim", "--select", "1", "--dry-run")
        require(preview["items"] == items and len(preview["planId"]) == 64
                and fingerprint(case.normal) == expected, "Preview changed the cache or selection")
        return preview["planId"]

    stale = plan()
    case.normal.rename(saved)
    shutil.copytree(saved, case.normal)
    require(case.normal.stat().st_ino != first and fingerprint(case.normal) == expected,
            "The replacement must have a new identity and identical contents")
    denied = invoke("reclaim", "--yes", "--plan", stale, code=3)
    require(len(denied) == 1 and denied[0]["status"] == "skipped"
            and fingerprint(case.normal) == fingerprint(saved) == expected,
            "A stale approval reached the replacement")
    invoke("reclaim", "--yes", "--plan", stale, code=4)
    require(invoke("journal") == denied, "Stale plan journal mismatch")
    print("cache identity changed: exit=3 skipped, replay=4, both trees preserved", flush=True)

    current = plan()
    require(current != stale, "Plan identifiers must be single-use")
    done = invoke("reclaim", "--yes", "--plan", current)
    require(len(done) == 1 and done[0]["status"] == "done" and done[0]["action"] == "command"
            and done[0]["itemId"] == "cache:bun" and done[0]["path"] == str(case.normal),
            "Expected one successful command")
    require(case.normal.is_dir() and not any(case.normal.iterdir()), "The cache was not cleared")
    invoke("reclaim", "--yes", "--plan", current, code=4)
    require(invoke("journal") == done + denied, "Confirmation or replay journal mismatch")
    require(fingerprint(saved) == expected and all(sha(p) == h for p, h in protected.items()),
            "The old cache or another cache changed")
    print("re-preview and confirm: exit=0 done, replay=4, journal=2, "
          "target empty, old tree and 2 sentinel hashes preserved", flush=True)


def worker():
    require(sys.platform == "linux" and platform.machine() == "x86_64" and Path("/.dockerenv").is_file(),
            "Requires the dedicated Linux x86-64 Docker container")
    import pwd
    trusted = sys.argv[2:] == ["--trusted"]
    require((len(sys.argv) == 2 or trusted) and platform.node() == sys.argv[1] and Path.cwd() == Path("/tmp"),
            "Container identity or working directory mismatch")
    require(os.getuid() == os.geteuid() != 0 and pwd.getpwuid(os.getuid()).pw_name == "node",
            "Must run as the node account")
    require("CapEff:\t0000000000000000" in Path("/proc/self/status").read_text(), "Unexpected capabilities")
    require(stat.S_ISVTX & Path("/tmp").stat().st_mode and not Path("/tmp").is_symlink(),
            "Unsafe temporary directory")
    require(not any(row.split()[4] == "/tmp" or row.split()[4].startswith("/tmp/")
                    for row in Path("/proc/self/mountinfo").read_text().splitlines()),
            "Unexpected temporary mount")
    abi = ctypes.CDLL(None).syscall(444, None, 0, 1)
    require(abi >= 3, "Landlock ABI 3 or later is required")
    print(f"uid={os.getuid()} Landlock ABI={abi}", flush=True)
    os.umask(0o077)
    if trusted:
        # The outer worker may write only to the disposable /tmp filesystem.
        # SMD imposes a second target-only Landlock layer on its Bun child.
        restrict(Path("/tmp"), stdio_sink=True)
    with tempfile.TemporaryDirectory(prefix="smd-bun-fixture-", dir="/tmp") as private:
        root = Path(private)
        if trusted:
            return trusted_worker(root)
        binary = download(root)
        version = Case(root / "version", binary).invoke(["--version"])
        require(version.returncode == 0 and version.stdout.decode().strip() == VERSION,
                "Unexpected Bun version")
        print(f"@oven/bun-linux-x64 {VERSION}, SHA-512 verified", flush=True)
        for probe in [bunCacheDirIsWhatBunSays, bunCacheRmClearsOnlyTheListedCache,
                      bunCacheRmFollowsCustomBunInstall, strict_target, smd_refuses_untrusted_binary]:
            print(probe.__name__, flush=True)
            probe(Case(root / probe.__name__, binary))


if __name__ == "__main__":
    if __file__ == "<stdin>":
        worker()
    else:
        host(Path(__file__).read_bytes())
