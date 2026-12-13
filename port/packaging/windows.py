"""Build and inspect NSIS packages without running an installer or a payload.

From the repository root on Windows with Python 3.11+ and NSIS 3:
    python -B port/packaging/windows.py both
    python -B port/packaging/windows.py both --check
    python -B port/packaging/windows_test.py

Use cli or gui instead of both for a single installer. --out names a new
subdirectory of port/target. --release selects an existing directory with
the matching release EXEs. All output stays inside port/target.
"""

import argparse
import hashlib
import os
from pathlib import Path
import re
import shutil
import stat
import struct
import subprocess
import tempfile
import tomllib
import zlib

PORT = Path(__file__).resolve().parents[1]
TARGET = PORT / "target"
SCRIPT = PORT / "packaging" / "windows.nsi"
ICON = PORT / "crates" / "smd-gui" / "icons" / "icon.ico"
LICENSE = PORT.parent / "LICENSE"
IMAGES = {"cli": "smd.exe", "gui": "smd-gui.exe"}
MAX = 64 << 20
SIGNATURE = b"\xef\xbe\xad\xdeNullsoftInst"
WEBVIEW = "{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}"


def require(condition, message):
    if not condition:
        raise ValueError(message)


def version_info(version):
    match = re.fullmatch(r"(\d+)\.(\d+)\.(\d+)(?:-(alpha|beta|rc)\.(\d+))?", version, re.ASCII)
    require(match, "Expected a stable version or alpha.N, beta.N or rc.N")
    fields = [int(x) for x in match.group(1, 2, 3)]
    build = int(match[5] or 0)
    require(max(fields) <= 65535 and build < 10000, "Version exceeds Windows limits")
    revision = {"alpha": 0, "beta": 10000, "rc": 20000, None: 60000}[match[4]] + build
    return ".".join(map(str, fields + [revision]))


def workspace_version():
    with (PORT / "Cargo.toml").open("rb") as manifest:
        return tomllib.load(manifest)["workspace"]["package"]["version"]


def compiler():
    choices = [
        Path(os.environ["LOCALAPPDATA"]) / "tauri" / "NSIS" / "makensis.exe",
        Path(os.environ.get("ProgramFiles(x86)", r"C:\Program Files (x86)")) / "NSIS" / "makensis.exe",
        Path(os.environ["ProgramFiles"]) / "NSIS" / "makensis.exe",
    ]
    path = next((p for p in choices if p.is_file()), None)
    require(path is not None, "NSIS 3 not found in the Tauri cache or Program Files")
    return path


def digest(data):
    return hashlib.sha256(data).hexdigest()


def regular(path):
    meta = path.lstat()
    require(stat.S_ISREG(meta.st_mode) and 0 < meta.st_size <= MAX and
            not meta.st_file_attributes & stat.FILE_ATTRIBUTE_REPARSE_POINT,
            f"Expected a regular file of at most 64 MiB: {path}")
    return path.read_bytes()


def payload(data, component, version):
    require(data[:2] == b"MZ" and len(data) >= 64, "Missing DOS header")
    offset, = struct.unpack_from("<I", data, 60)
    require(offset + 94 <= len(data) and data[offset:offset + 6] == b"PE\0\0\x64\x86",
            "Expected an x86-64 Windows executable")
    optional, = struct.unpack_from("<H", data, offset + 24)
    subsystem, = struct.unpack_from("<H", data, offset + 24 + 68)
    require(optional == 0x20B and subsystem == (3 if component == "cli" else 2),
            f"Unexpected PE subsystem for {component}")
    require(version.encode() in data or version.encode("utf-16le") in data,
            f"{component} binary lacks the expected {version} version marker. Rebuild it first.")


def output_dir(name):
    require(re.fullmatch(r"[a-zA-Z0-9][a-zA-Z0-9._-]{0,90}", name) and not name.endswith("."),
            "Use one simple folder name under port/target")
    TARGET.mkdir(exist_ok=True)
    path = TARGET / name
    for directory in (TARGET, path):
        if os.path.lexists(directory):
            meta = directory.lstat()
            require(stat.S_ISDIR(meta.st_mode) and
                    not meta.st_file_attributes & stat.FILE_ATTRIBUTE_REPARSE_POINT,
                    f"Refusing redirected or invalid output directory: {directory}")
    return path


def blocks(data, header):
    """Read the non-solid, zlib-compressed records emitted by our NSIS template."""
    flags, signature, header_bytes, length = struct.unpack_from("<I16sII", data, header)
    require(signature == SIGNATURE and length == len(data) - header, "Bad NSIS header or length")
    index = header + 28
    end = len(data) - 4
    entries = []
    while index < end:
        require(index + 4 <= end and len(entries) < 32, "Truncated NSIS block length")
        size, = struct.unpack_from("<I", data, index)
        index += 4
        count = size & 0x7FFFFFFF
        require(0 < count <= end - index, "Truncated NSIS data block")
        chunk = data[index:index + count]
        index += count
        if size & 0x80000000:
            decoder = zlib.decompressobj(-15)
            chunk = decoder.decompress(chunk, MAX + 1)
            require(decoder.eof and not decoder.unused_data, "Invalid or oversized compressed block")
        require(0 < len(chunk) <= MAX, "Invalid NSIS record size")
        entries.append(chunk)
    require(entries and len(entries[0]) == header_bytes, "Bad NSIS instruction block")
    return flags, entries


def verify(data, component, version, exe, license_text):
    """Decode both instruction streams, compare exact payloads and validate installer CRC."""
    offset = data.find(SIGNATURE) - 4
    require(data[:2] == b"MZ" and offset >= 512 and offset % 512 == 0, "Missing NSIS PE header")
    require(b'asInvoker' in data[:offset] and b'requireAdministrator' not in data[:offset],
            "Expected a current-user executable manifest")
    require(zlib.crc32(data[512:-4]) == struct.unpack_from("<I", data, len(data)-4)[0],
            "Installer CRC mismatch")
    flags, entries = blocks(data, offset)
    require(not flags & 1 and entries.count(exe) == 1 and entries.count(license_text) == 1,
            "Missing, duplicated or changed executable or license")
    uninstaller = [b for b in entries[1:] if b[4:20] == SIGNATURE]
    require(len(uninstaller) == 1, "Expected one embedded uninstaller")
    unflags, unentries = blocks(uninstaller[0], 0)
    require(unflags & 1, "Missing uninstall instruction stream")
    name = IMAGES[component]
    other = IMAGES["cli" if component == "gui" else "gui"]
    for section in (entries[0], unentries[0]):
        for token in [name, "SuckMyDisk " + component.upper(), "io.github.starkirby125918.smd." +
                      component.upper(), ".smd-owner.ini", "ManifestSHA256",
                      "CryptHashCertificate2", "请退出", "Close "]:
            require(token.encode("utf-16le") in section, f"Missing {token} in installer or uninstaller")
        require(other.encode("utf-16le") not in section, "Mixed component targets")
    for token in [version, digest(exe), digest(license_text)]:
        require(token.encode("utf-16le") in entries[0], f"Missing package metadata: {token}")
    require((WEBVIEW.encode("utf-16le") in entries[0]) == (component == "gui"),
            "WebView2 detection must be GUI-only")
    payload(exe, component, version)


def build(output, release, component, version, check=False):
    winversion = version_info(version)
    name = IMAGES[component]
    exe = regular(release / name)
    payload(exe, component, version)
    license_text = regular(LICENSE)
    dest = output / f"smd-{component}-{version}-windows-x64-setup.exe"
    if check:
        data = regular(dest)
        verify(data, component, version, exe, license_text)
    else:
        require(not os.path.lexists(dest), f"Refusing to overwrite {dest}")
        output.mkdir(exist_ok=True)
        with tempfile.TemporaryDirectory(prefix=".nsis-", dir=output) as tmp:
            local = Path(tmp)
            (local / name).write_bytes(exe)
            (local / "LICENSE.txt").write_bytes(license_text)
            (local / "product.ico").write_bytes(regular(ICON))
            shutil.copyfile(SCRIPT, local / "windows.nsi")
            command = [
                str(compiler()), "/NOCONFIG", "/INPUTCHARSET", "UTF8", "/OUTPUTCHARSET", "UTF8",
                "/WX", "/V3", f"/DVERSION={version}", f"/DWINVERSION={winversion}",
                f"/DRANK={winversion}", f"/DAPPHASH={digest(exe)}",
                f"/DLICENSEHASH={digest(license_text)}",
            ]
            if component == "gui":
                command.append("/DGUI")
            result = subprocess.run(command + ["windows.nsi"], cwd=local,
                                    env=dict(os.environ, TEMP=tmp, TMP=tmp),
                                    capture_output=True, timeout=120)
            log = (result.stdout + result.stderr).decode("utf-8", "replace")
            require(result.returncode == 0 and log.count("2 language tables") == 2, log)
            built = local / "smd-package.exe"
            data = regular(built)
            verify(data, component, version, exe, license_text)
            # Windows rename refuses an existing destination, including a race.
            built.rename(dest)
    print(f"{dest.name}  bytes={len(data)} SHA256={digest(data)} payload={digest(exe)}")
    return dest


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("component", choices=["cli", "gui", "both"])
    parser.add_argument("--release", type=Path, default=TARGET / "release")
    parser.add_argument("--out", help="one output folder name inside port/target")
    parser.add_argument("--check", action="store_true", help="inspect existing installers only")
    args = parser.parse_args()
    require(os.name == "nt", "Run on Windows with NSIS 3 and Python 3.11+")
    version = workspace_version()
    output = output_dir(args.out or f"windows-{version}")
    print("Package directory:", output)
    for component in IMAGES if args.component == "both" else [args.component]:
        build(output, args.release, component, version, args.check)


if __name__ == "__main__":
    main()
