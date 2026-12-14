"""Native Windows smoke test on synthetic data only. CPython 3.11+ on NTFS.

    python -B fixtures/windows_safety.py target/release/smd.exe
    python -B fixtures/windows_safety.py target/release/smd.exe --prepare-sandbox

The host never submits a confirmation or accesses the Recycle Bin. The optional
second command also writes an offline Windows Sandbox configuration to a new
temporary folder. Open its .wsb on a machine with Windows Sandbox to exercise
one real Shell recycle/restore in the guest. Close the disposable guest when
finished. Only a PASS in the guest counts as verification of the Shell round trip.
"""
import argparse
import ctypes
import hashlib
import json
import os
from pathlib import Path
import stat
import subprocess
import tempfile
from xml.etree import ElementTree as ET

from stress import manifest, require


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def prepare_sandbox(cli, folder):
    """Stage exactly two files for a read-only guest share. Never auto-launch."""
    source = folder / "inputs"
    source.mkdir()
    guest = Path(__file__).with_name("windows_sandbox.ps1")
    for original, name in [(cli, "smd.exe"), (guest, guest.name)]:
        dest = source / name
        with dest.open("xb") as stream:
            stream.write(original.read_bytes())
        require(sha(dest) == sha(original), "Staged file changed")
    guest_root = r"C:\SmdVerificationSource"
    config = ET.Element("Configuration")
    for feature in ("Networking", "ClipboardRedirection", "AudioInput",
                    "VideoInput", "PrinterRedirection", "vGPU"):
        ET.SubElement(config, feature).text = "Disable"
    mapping = ET.SubElement(ET.SubElement(config, "MappedFolders"), "MappedFolder")
    ET.SubElement(mapping, "HostFolder").text = str(source.resolve(strict=True))
    ET.SubElement(mapping, "SandboxFolder").text = guest_root
    ET.SubElement(mapping, "ReadOnly").text = "true"
    # Windows clients default to Restricted. RemoteSigned applies only to
    # this PowerShell process in the disposable guest, never to the host.
    ET.SubElement(ET.SubElement(config, "LogonCommand"), "Command").text = (
        "powershell.exe -NoLogo -NoProfile -NoExit -ExecutionPolicy RemoteSigned -File "
        f"{guest_root}\\{guest.name} -ExpectedHash {sha(source / 'smd.exe')}"
    )
    path = folder / "smd-recycle.wsb"
    with path.open("xb") as stream:
        ET.ElementTree(config).write(stream, encoding="utf-8")
    parsed = ET.parse(path)
    require(len(parsed.findall("MappedFolders/MappedFolder")) == 1
            and parsed.findtext("MappedFolders/MappedFolder/ReadOnly") == "true"
            and parsed.findtext("Networking") == "Disable"
            and parsed.findtext("ClipboardRedirection") == "Disable"
            and {file.name for file in source.iterdir()} == {guest.name, "smd.exe"},
            "Unsafe Sandbox configuration")
    return path


def native(cli, work):
    import _winapi

    root = work / "tree"
    state = work / "smd-port"
    other = work / "unselected"
    root.mkdir()
    other.mkdir()
    env = dict(os.environ, SMD_HOME=str(state), SMD_LANG="en", TEMP=str(work),
               TMP=str(work), TMPDIR=str(work), HOME=str(work))

    def call(*args, scope=root, code=0):
        require("--yes" not in args and "--plan" not in args, "Host is preview-only")
        result = subprocess.run([cli, *args, "--json", "--root", scope], env=env,
                                cwd=work, capture_output=True, timeout=60,
                                stdin=subprocess.DEVNULL)
        require(result.returncode == code, (args, result.returncode, result.stderr[-400:]))
        if code:
            require(not result.stdout, "A rejected request returned a report")
            return
        return json.loads(result.stdout)

    target = root / "渲染 100%.AppImage"
    target.write_bytes(os.urandom(8193))
    data = root / "assets"
    data.mkdir()
    source = data / "a"
    source.write_bytes(os.urandom(16385))
    os.link(source, root / "alias")
    sentinel = other / "keep"
    sentinel.write_bytes(os.urandom(97))
    saved = sha(sentinel)
    expected, before = manifest(root)

    # The junction points only into this same private temporary directory.
    link = root / "redirect"
    offline = root / "offline"
    offline.write_bytes(b"synthetic offline placeholder")
    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    attributes = offline.stat().st_file_attributes
    try:
        require(kernel.SetFileAttributesW(str(offline), attributes | stat.FILE_ATTRIBUTE_OFFLINE),
                "Could not set the offline flag")
        require(offline.stat().st_file_attributes & stat.FILE_ATTRIBUTE_OFFLINE,
                "Offline flag was not preserved")
        _winapi.CreateJunction(str(other), str(link))
        require(link.lstat().st_reparse_tag == stat.IO_REPARSE_TAG_MOUNT_POINT
                and link.resolve(strict=True) == other, "Unexpected junction")
        for threads in ("1", "8"):
            observed = call("scan", "--threads", threads)
            require(observed == dict(expected, skipped=2), ("Wrong accounting", observed))
        call("scan", scope=link, code=1)
        print("PASS serial and parallel accounting, hard links, offline flag and junction refusal")
    finally:
        if os.path.lexists(link):
            require(link.lstat().st_reparse_tag == stat.IO_REPARSE_TAG_MOUNT_POINT,
                    "Junction changed")
            link.rmdir()
        require(kernel.SetFileAttributesW(str(offline), attributes), "Cannot clear offline flag")
        offline.unlink()

    call("things")
    preview = call("uninstall", target.name)
    require(len(preview["items"]) == 1
            and preview["items"][0]["action"] == {"trash": {"path": str(target)}}
            and preview["freed"] == 0, "Preview did not identify exactly the fixture")
    call("restore", str(target), code=2)
    call("restore", "0" * 64, code=4)
    require(call("journal") == [], "A preview or rejected restore committed an action")
    require((state / "smd.sqlite").is_file(), "State was not isolated")
    require(manifest(root) == (expected, before) and sha(sentinel) == saved,
            "Synthetic input changed")
    print("PASS exact preview, rejected raw path and unknown restore ID, unchanged data")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cli", type=Path)
    parser.add_argument("--prepare-sandbox", action="store_true")
    args = parser.parse_args()
    require(os.name == "nt", "Use native Windows")
    cli = args.cli.resolve(strict=True)
    require(cli.is_file() and cli.name.lower() == "smd.exe", "Expected the built smd.exe")
    with tempfile.TemporaryDirectory(prefix="smd-native-") as temp:
        native(cli, Path(temp).resolve(strict=True))
    if args.prepare_sandbox:
        config = prepare_sandbox(cli, Path(tempfile.mkdtemp(prefix="smd-sandbox-")))
        print("Prepared only, guest not run:", config)
    else:
        print("SKIP live Shell test (Windows Sandbox required)")
