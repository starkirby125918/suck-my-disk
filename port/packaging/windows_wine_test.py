"""Exercise already inspected installers in a disposable Wine container only.

Prepare Wine 8+ with wine32, wine64, Xvfb and Python on Debian amd64. Disconnect
the Docker bridge before testing. Do not mount host files. Copy the two setups
from windows.py --check and this script into /tmp using docker cp, then run
the following as a non-root user on an isolated Xvfb display.

    python3 -B /tmp/windows_wine_test.py /tmp/current [--previous /tmp/older]

The optional previous pair must use the same installer inventory format and
an older version. WebView2 presence is simulated in the disposable registry.
The application payloads themselves are never launched.
"""

import argparse
import configparser
import hashlib
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import time


def require(condition, label):
    if not condition:
        raise RuntimeError(label)


def isolated():
    require(sys.platform == "linux" and os.geteuid() > 0 and Path("/.dockerenv").is_file(),
            "A disposable non-root Docker account is required")
    require({p.name for p in Path("/sys/class/net").iterdir()} == {"lo"},
            "Disconnect the test container from all networks")
    require(re.fullmatch(r":[0-9]+", os.environ.get("DISPLAY", "")), "Use a local Xvfb display")
    for line in Path("/proc/self/mountinfo").read_text().splitlines():
        dest = line.split()[4]
        if dest in ("/", "/etc/hosts", "/etc/hostname", "/etc/resolv.conf"):
            continue
        require(dest.split("/")[1] in ("dev", "proc", "sys"), "Unexpected mount " + dest)


def installers(directory):
    folder = directory.resolve(strict=True)
    require(folder.is_relative_to("/tmp"), "Copy inspected packages under /tmp first")
    found = {}
    for component in ("cli", "gui"):
        matches = list(folder.glob(f"smd-{component}-*-windows-x64-setup.exe"))
        require(len(matches) == 1, f"Expected one {component} installer")
        image = matches[0]
        require(image.is_file() and not image.is_symlink(), "Use plain installer files")
        version = image.name[len(f"smd-{component}-"):-len("-windows-x64-setup.exe")]
        require(re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+(?:-(?:alpha|beta|rc)\.[0-9]+)?", version),
                "Unexpected installer version")
        print(f"{image.name} SHA256 {sha(image)}", flush=True)
        found[component] = (image, version)
    require(found["cli"][1] == found["gui"][1], "Version mismatch")
    return found


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def until(condition, message):
    for _ in range(100):
        if condition():
            return
        time.sleep(.1)
    raise RuntimeError(message)


def run(prefix, current, previous):
    env = dict(os.environ, WINEPREFIX=str(prefix), WINEARCH="win64", WINEDEBUG="-all",
               WINEDLLOVERRIDES="mscoree,mshtml=")

    def command(*args, expected=0):
        with tempfile.TemporaryFile() as log:
            proc = subprocess.run(args, env=env, stdin=subprocess.DEVNULL, stdout=log,
                                  stderr=log, timeout=75, cwd=prefix.parent)
            require(proc.returncode == expected % 256,
                    f"{args[0]} {args[1]} returned {proc.returncode}, expected {expected % 256}")
            log.seek(0)
            return log.read()

    def setup(packages, component, expected=0, location=None):
        # CLI is fixed. GUI accepts a custom path only on the first install.
        if component == "cli" or (base / "GUI/.smd-owner.ini").is_file():
            location = r"C:\unrelated"
        args = ["/D=" + location] if location else []
        command("wine", packages[component][0], "/S", *args, expected=expected)
        require(not (prefix / "drive_c/unrelated").exists(), "Unexpected /D override")

    def destination(component):
        return cli if component == "cli" else gui

    def inventory(component, version):
        directory = destination(component)
        key = registration + component.upper()
        marker = directory / ".smd-owner.ini"
        data = configparser.ConfigParser(interpolation=None)
        data.optionxform = str
        data.read(marker, encoding="utf-8")
        require(data["Package"]["Version"] == version, "Wrong version on disk")
        metadata = command("wine", "reg", "query", key, "/reg:64")
        require(sha(marker).encode() in metadata and version.encode() in metadata,
                "Registry did not match the on-disk manifest")
        for name, digest in data["SHA256"].items():
            target = shortcut(component) if name == "Shortcut" else directory / name
            require(sha(target) == digest, f"Unexpected contents of {target.name}")
        has_alias = component == "cli" and tuple(map(int, version.split("-")[0].split("."))) >= (0, 4, 0)
        require(len(data["SHA256"]) == 4 + has_alias, "Incomplete manifest")
        if has_alias:
            require(sha(cli / "smd.exe") == sha(cli / "suck-my-disk.exe"),
                    "Both CLI entry points must be identical executables")
            require(data["Package"]["PathOwner"] in ("0", "1", "2", "3", "4"),
                    "Missing PATH ownership")

    def shortcut(component):
        return menu / f"SuckMyDisk {component.upper()}.lnk"

    def uninstall(component):
        directory = destination(component)
        command("wine", directory / "Uninstall.exe", "/S")
        until(lambda: not (directory / ".smd-owner.ini").exists()
              and not shortcut(component).exists(), "Uninstaller did not finish")
        command("wine", "reg", "query", registration + component.upper(), "/reg:64", expected=1)

    def expect_uninstall_refusal(binary):
        # NSIS's test switch runs the check in-process and returns its error
        # code synchronously. It cannot redirect this package's fixed target.
        before = contents()
        command("wine", binary, "/S", r"_?=C:\unrelated", expected=2)
        require(before == contents(), "Uninstall touched files after a failed inventory check")

    def contents():
        roots = [base, state, gui.parent]
        paths = [p for root in roots for p in root.rglob("*") if p.is_file()]
        paths.extend(p for p in menu.glob("SuckMyDisk *.lnk") if p.is_file())
        return {str(p): sha(p) for p in paths}

    command("wineboot", "--init")
    # wineboot may leave its default server retiring for a few seconds.
    command("wineserver", "-w")
    command("wineserver", "-p300")
    import pwd
    home = prefix / "drive_c/users" / pwd.getpwuid(os.geteuid()).pw_name / "AppData"
    menu = home / "Roaming/Microsoft/Windows/Start Menu/Programs"
    base = home / "Local/Programs/SuckMyDisk"
    state = home / "Local/smd-port"
    state.mkdir(mode=0o700)
    sentinel = state / "smd.sqlite"
    sentinel.write_bytes(b"synthetic user history")
    registration = "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\io.github.starkirby125918.smd."
    first = previous or current

    # Pre-existing names must not be adopted, even if the folder is empty.
    cli = base / "CLI"
    gui = base / "GUI"
    # An automatic update must never act as setup on a clean profile.
    command("wine", current["cli"][0], "/S", "/SMDUPDATE=" + "0" * 64, expected=2)
    require(not cli.exists(), "An update installed a missing component")
    cli.mkdir(parents=True)
    user_file = cli / "smd.exe"
    user_file.write_bytes(b"unrelated binary")
    before = contents()
    setup(first, "cli", 2)
    require(before == contents(), "Unrelated target was modified")
    user_file.unlink()
    cli.rmdir()
    setup(first, "cli")
    inventory("cli", first["cli"][1])
    stale = prefix.parent / "old-version-uninstaller.exe"
    stale.write_bytes((cli / "Uninstall.exe").read_bytes())
    setup(first, "gui", 1603)
    require(not (base / "GUI").exists(), "GUI installed with missing WebView2")
    command("wine", "reg", "add",
            r"HKCU\Software\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}",
            "/v", "pv", "/t", "REG_SZ", "/d", "151.0.0.1", "/reg:32")
    setup(first, "gui")
    inventory("gui", first["gui"][1])
    print("PASS clean install, /D, unrelated target, isolated WebView2 checks and coexistence", flush=True)

    before = contents()
    for component in ("cli", "gui"):
        digest = sha(destination(component) / ".smd-owner.ini")
        for bad in ["", "0" * 64, digest[:-1], digest + "x", digest + " /other"]:
            command("wine", current[component][0], "/S", "/SMDUPDATE=" + bad, expected=2)
        # Wine's default simulated identity belongs to Administrators. It
        # must be rejected, even with the correct prior package inventory.
        command("wine", current[component][0], "/S", "/SMDUPDATE=" + digest, expected=5)
    require(before == contents(), "Invalid or elevated automatic update touched user data")
    print("PASS automatic update rejects missing, stale, malformed and elevated handoffs", flush=True)

    for path in (cli / "smd.exe", cli / "LICENSE.txt", cli / ".smd-owner.ini", shortcut("cli")):
        old = path.read_bytes()
        path.write_bytes(old + b"synthetic edit")
        before = contents()
        setup(current, "cli", 2)
        require(before == contents(), f"Overwrote modified {path.name}")
        expect_uninstall_refusal(cli / "Uninstall.exe")
        path.write_bytes(old)
    note = cli / "personal.txt"
    note.write_bytes(b"untouched")
    before = contents()
    setup(current, "cli", 2)
    require(before == contents(), "An extra file was moved or removed")
    note.unlink()
    print("PASS modified image, license, manifest, shortcut and extra-file protection", flush=True)

    for component in ("cli", "gui"):
        setup(current, component)
        inventory(component, current[component][1])
        setup(current, component)
        inventory(component, current[component][1])
        if previous:
            before = contents()
            # Legacy CLI setups reject the unknown alias before comparing versions.
            previous_numbers = tuple(map(int, previous[component][1].split("-")[0].split(".")))
            refusal = 2 if component == "cli" and previous_numbers < (0, 4, 0) else 1638
            setup(previous, component, refusal)
            require(before == contents(), "Refused downgrade changed files")
    print("PASS repair" + (", upgrade and downgrade refusal" if previous else ""), flush=True)
    if previous:
        expect_uninstall_refusal(stale)
        print("PASS stale uninstaller refusal", flush=True)

    note.write_bytes(b"untouched")
    uninstall("cli")
    require(note.read_bytes() == b"untouched" and not (cli / "smd.exe").exists(),
            "CLI uninstall modified unrelated content or left the application behind")
    inventory("gui", current["gui"][1])
    uninstall("gui")
    require(not (base / "GUI").exists(), "GUI directory left behind")
    require(note.read_bytes() == b"untouched" and sentinel.read_bytes() == b"synthetic user history",
            "User data changed")
    print("PASS independent uninstall, shortcuts, registry removal and user data retention", flush=True)

    # A path on an upgrade must not override the verified registration.
    gui = prefix / "drive_c/Custom tools/My GUI"
    gui.mkdir(parents=True)
    custom = r"C:\Custom tools\My GUI"
    setup(current, "gui", 2, custom)
    gui.rmdir()
    for unsafe in (r"C:\Custom tools\..\escaped", r"\\server\share\GUI",
                   r"C:\Custom tools.\GUI", r"relative\GUI"):
        setup(current, "gui", 2, unsafe)
    require(not (prefix / "drive_c/escaped").exists(), "Accepted traversal")
    setup(current, "gui", location=custom)
    inventory("gui", current["gui"][1])
    setup(current, "gui", location=r"C:\unrelated")
    inventory("gui", current["gui"][1])
    uninstall("gui")
    require(not gui.exists() and gui.parent.is_dir(), "Custom parent removed or GUI left behind")
    # A second DOS drive backed solely by a directory in this disposable prefix.
    other = prefix / "drive_d"
    other.mkdir()
    (prefix / "dosdevices/d:").symlink_to(other, target_is_directory=True)
    gui = other / "Local tools/GUI"
    setup(current, "gui", location=r"D:\Local tools\GUI")
    inventory("gui", current["gui"][1])
    setup(current, "gui", location=r"C:\unrelated")
    inventory("gui", current["gui"][1])
    uninstall("gui")
    require(not gui.exists() and gui.parent.is_dir(), "D: install or uninstall changed the parent")
    print("PASS GUI directory with spaces, C: and D: drives, repair and unsafe-path refusal", flush=True)

    note.unlink()
    cli.rmdir()
    user_path = r"HKCU\Environment"
    folder = str(cli.relative_to(prefix / "drive_c")).replace("/", "\\")
    folder = "C:\\" + folder

    def path_is(kind=None, text=""):
        result = command("wine", "reg", "query", user_path, "/v", "Path", expected=0 if kind else 1)
        if kind:
            require(b"    Path    " + kind.encode() + b"    " + text.encode() + b"\r\n" in result,
                    f"Registry PATH changed unexpectedly ({kind}, {len(text)} characters)")

    def set_path(kind, text):
        command("wine", "reg", "add", user_path, "/v", "Path", "/t", kind, "/d", text, "/f")
        path_is(kind, text)

    path_is()
    raw = r"%USERPROFILE%\tools;" + ";".join(r"C:\Other tools\bin" + str(i) for i in range(128))
    for kind, original, expected in (
        ("REG_SZ", "", folder),
        ("REG_SZ", r"C:\A;C:\B;", "C:\\A;C:\\B;" + folder),
        ("REG_EXPAND_SZ", raw, raw + ";" + folder),
        ("REG_SZ", folder.lower() + "\\", folder.lower() + "\\"),
        ("REG_EXPAND_SZ", r"%LOCALAPPDATA%\Programs\SuckMyDisk\CLI",
                          r"%LOCALAPPDATA%\Programs\SuckMyDisk\CLI"),
    ):
        set_path(kind, original)
        setup(current, "cli")
        inventory("cli", current["cli"][1])
        path_is(kind, expected)
        setup(current, "cli")
        path_is(kind, expected)
        uninstall("cli")
        path_is(kind, original)
        require(not cli.exists(), "CLI alias left behind")
    print("PASS empty, long, expandable, equivalent and pre-existing PATH across reinstall", flush=True)

    set_path("REG_SZ", r"C:\first")
    setup(current, "cli")
    alias = cli / "suck-my-disk.exe"
    original = alias.read_bytes()
    alias.write_bytes(b"unrelated binary")
    setup(current, "cli", 2)
    expect_uninstall_refusal(cli / "Uninstall.exe")
    require(alias.read_bytes() == b"unrelated binary", "Changed alias was overwritten")
    alias.write_bytes(original)
    set_path("REG_SZ", "C:\\first;" + folder + r";C:\later")
    uninstall("cli")
    path_is("REG_SZ", r"C:\first;C:\later")

    set_path("REG_SZ", r"C:\keep")
    menu.chmod(0o555)
    try:
        setup(current, "cli", 1603)
    finally:
        menu.chmod(0o755)
    path_is("REG_SZ", r"C:\keep")
    require(not cli.exists(), "Failed setup did not roll back")
    command("wine", "reg", "query", registration + "CLI", "/reg:64", expected=1)
    for kind, invalid in (("REG_SZ", '"C:\\unbalanced'), ("REG_DWORD", "0x1")):
        set_path(kind, invalid)
        setup(current, "cli", 1603)
        path_is(kind, invalid)
        require(not cli.exists(), "Invalid PATH left an installation")
    # Use a .reg file rather than passing a value near the process command-line limit.
    overflow = "C:\\" + "a" * 32748
    fixture = prefix.parent / "long-path.reg"
    fixture.write_text('Windows Registry Editor Version 5.00\r\n\r\n'
                       '[HKEY_CURRENT_USER\\Environment]\r\n"Path"="'
                       + overflow.replace("\\", "\\\\") + '"\r\n', encoding="utf-16")
    command("wine", "reg", "import", fixture)
    path_is("REG_SZ", overflow)
    setup(current, "cli", 1603)
    path_is("REG_SZ", overflow)
    require(not cli.exists(), "An overlong PATH installed only part of the package")
    print("PASS edited alias, subsequent user PATH changes, invalid PATH and failed setup rollback", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("current", type=Path)
    parser.add_argument("--previous", type=Path)
    arguments = parser.parse_args()
    isolated()
    pair = installers(arguments.current)
    previous_pair = installers(arguments.previous) if arguments.previous else None
    with tempfile.TemporaryDirectory(prefix="smd-wine-", dir="/tmp") as folder:
        private = Path(folder) / "prefix"
        try:
            run(private, pair, previous_pair)
        finally:
            if private.is_dir():
                subprocess.run(["wineserver", "-k"], timeout=20, check=False,
                               env=dict(os.environ, WINEPREFIX=str(private)))
