"""Prepare the seven Windows/Linux artifacts and a signing request. Python 3.11+.

Run from port/ on each native builder with cached cargo dependencies:
  python -B packaging/release.py build windows --out nsis-build
  python3 -B packaging/release.py build cli --out deb-build
  python3 -B packaging/release.py build gui --out deb-build

Collect the two .deb and two *-setup.exe files from target/<out> into INPUT.
On the same source revision as the builders:
  python -B packaging/release.py assemble INPUT DRAFT --notes notes.txt
  python -B packaging/release.py verify DRAFT --unsigned
  cargo run --offline --locked --release -p smd-engine --example update_preflight -- DRAFT

The request is DRAFT/smd-update.json itself. Have an independent offline signer
review and sign those exact bytes. No private key input is supported. Obtain the
32-byte public key (lowercase hex) via a separate trusted channel. Verification
requires PyNaCl. Never take a public key from the downloaded release.
For a signable build, embed this public key as SMD_UPDATE_PUBLIC_KEY at build time
on both builders. The signed checks require the same key marker in all four EXEs
and ELF programs. This catches accidental key/build mismatches. Always review
the build provenance independently before signing.
  python -B packaging/release.py seal DRAFT SIGNED --signature signature.hex --key-file public.hex
  python -B packaging/release.py verify SIGNED --key-file public.hex

No command uploads, installs or launches a package. A successful signature check
does not certify OS code signing or provision the trust key in existing clients.
"""
import argparse
from contextlib import contextmanager
import gzip
import hashlib
import io
import json
import lzma
import os
from pathlib import Path
import re
import stat
import subprocess
import sys
import tarfile
import tempfile
import time
import zipfile

import windows
from windows import PORT, TARGET, require

MANIFEST = "smd-update.json"
SIGNATURE = MANIFEST + ".sig"
SUMS = "SHA256SUMS"
DAY = 86400
MAX = 64 << 20
ZIP = "smd-windows-x64.zip"
TARS = {"cli": "smd-linux-x64.tar.gz", "gui": "smd-gui-linux-x64.tar.gz"}


def channel(version):
    n = r"(?:0|[1-9][0-9]*)"
    require(isinstance(version, str) and
            re.fullmatch(rf"{n}\.{n}\.{n}(?:-beta\.{n})?", version),
            "Expected x.y.z or x.y.z-beta.N")
    windows.version_info(version)
    return "beta" if "-" in version else "stable"


def packages(version):
    channel(version)
    deb = version.replace("-", "~")
    return {kind: (f"smd-{kind}-{version}-windows-x64-setup.exe",
                   f"smd-{kind}_{deb}_amd64.deb") for kind in TARS}


def sha(data):
    return hashlib.sha256(data).hexdigest()


def directory(path):
    for p in (*reversed(path.absolute().parents), path.absolute()):
        st = p.lstat()
        require(stat.S_ISDIR(st.st_mode) and not redirected(st), f"Unsafe directory {p}")


def redirected(st):
    return bool(getattr(st, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT)


def read(path, limit=MAX):
    directory(path.parent)
    st = path.lstat()
    require(stat.S_ISREG(st.st_mode) and not redirected(st) and 0 < st.st_size <= limit,
            f"Invalid file or size {path.name}")
    with path.open("rb") as stream:
        data = stream.read(limit + 1)
        require(len(data) == st.st_size and os.path.samestat(os.fstat(stream.fileno()), st),
                f"Changed file {path.name}")
    return data


def write(path, data):
    with path.open("xb") as stream:
        stream.write(data)
    require(read(path) == data, f"Copy mismatch for {path.name}")


@contextmanager
def new_output(output):
    # Publish a complete directory on the same filesystem. A failed check,
    # partial write or racing builder must leave the destination untouched.
    directory(output.parent)
    if os.path.lexists(output):
        raise FileExistsError(f"Refusing existing output {output}")
    with tempfile.TemporaryDirectory(dir=output.parent, prefix=".smd-build-") as temp:
        staging = Path(temp) / "complete"
        staging.mkdir(mode=0o700)
        yield staging
        if os.name == "nt":
            staging.rename(output)  # Windows never replaces an existing destination.
        else:
            import ctypes
            libc = ctypes.CDLL(None, use_errno=True)
            require(sys.platform == "linux" and hasattr(libc, "renameat2"),
                    "A Linux environment with renameat2 is required")
            # Linux AT_FDCWD=-100, RENAME_NOREPLACE=1. Never fall back to replace.
            if libc.renameat2(-100, os.fsencode(staging), -100, os.fsencode(output), 1) != 0:
                err = ctypes.get_errno()
                raise OSError(err, os.strerror(err), output)


def build(component, out, target):
    require(re.fullmatch(r"[A-Za-z0-9][.a-zA-Z0-9_-]{0,90}", out) and not out.endswith("."),
            "Use one output folder name under port/target")
    require((component == "windows" and sys.platform == "win32") or
            (component in TARS and sys.platform == "linux"), "Use a native builder")
    binary = target.absolute() / "release"
    dest = TARGET / out
    dest.mkdir(parents=True, exist_ok=True)
    directory(dest)
    crates = ["smd-cli", "smd-gui"] if component == "windows" else ["smd-" + component]
    options = ["--locked", "--offline", "--target-dir", target.absolute()]
    selection = [item for name in crates for item in ("-p", name)]

    def run(*command):
        subprocess.run(command, check=True, cwd=PORT)

    run("cargo", "test", *options, "-p", "smd-core", "-p", "smd-engine",
        "-p", "smd-platform", *selection)
    run("cargo", "build", *options, "--release", *selection)
    if component == "windows":
        run(sys.executable, "-B", "packaging/windows.py", "both", "--out", out, "--release", binary)
        run(sys.executable, "-B", "packaging/windows.py", "both", "--out", out, "--release", binary, "--check")
    else:
        run("bash", "packaging/debian.sh", component, dest, binary)
        deb = packages(windows.workspace_version())[component][1]
        run("bash", "packaging/debian.sh", "--check", dest / deb, binary)


def deb_files(data):
    """Only accept the three ar members written by debian.sh. Never extract paths."""
    require(data.startswith(b"!<arch>\n"), "Invalid Debian package")
    offset = 8
    for expected in (b"debian-binary", b"control.tar.xz", b"data.tar.xz"):
        header = data[offset:offset + 60]
        require(header[:16].rstrip() == expected and header[58:60] == b"\x60\n"
                and header[48:58].rstrip().isdigit(), "Unexpected Debian member")
        n = int(header[48:58])
        offset += 60
        require(0 < n <= len(data) - offset, "Truncated Debian member")
        body = data[offset:offset + n]
        offset += n + n % 2
        if expected == b"debian-binary":
            require(body == b"2.0\n", "Unknown Debian format")
            continue
        decoder = lzma.LZMADecompressor(format=lzma.FORMAT_XZ, memlimit=128 << 20)
        raw = decoder.decompress(body, max_length=MAX + (4 << 20))
        require(decoder.eof and not decoder.unused_data, "Oversized Debian payload or trailing data")
        fields = {}
        with tarfile.open(fileobj=io.BytesIO(raw), mode="r:") as archive:
            for item in archive:
                require(item.uid == item.gid == 0 and not item.mode & 0o7022 and
                        not item.name.startswith("/") and ".." not in item.name.split("/"),
                        "Unexpected Debian path or mode")
                if item.isdir():
                    continue
                name = item.name.removeprefix("./")
                require(item.isreg() and not item.issparse() and name not in fields
                        and 0 < item.size <= MAX and len(fields) < 8, "Unexpected Debian entry")
                if name.startswith("usr/bin/"):
                    require(item.mode == 0o755, "Expected a runnable executable")
                fields[name] = archive.extractfile(item).read()
        yield fields
    require(offset == len(data), "Trailing Debian members")


def linux_executable(data, kind, version, docs):
    control, files = deb_files(data)
    require(set(control) == {"control", "md5sums"}, "Unexpected maintainer scripts")
    text = control["control"].decode("utf8")
    deb = version.replace("-", "~")
    for key, value in (("Package", "smd-" + kind), ("Version", deb), ("Architecture", "amd64")):
        require(re.findall(rf"^{key}: (.*)$", text, re.M | re.I) == [value], f"Wrong {key}")
    exe = windows.IMAGES[kind].removesuffix(".exe")
    binary = files.pop("usr/bin/" + exe)
    require(binary.startswith(b"\x7fELF\x02\x01\x01") and binary[18:20] == b"\x3e\x00"
            and version.encode() in binary, "Unexpected Linux executable")
    for name, content in docs.items():
        installed = "copyright" if name == "LICENSE" else name
        require(files.pop(f"usr/share/doc/smd-{kind}/{installed}") == content,
                f"Wrong Debian documentation {name}")
    if kind == "gui":
        app = "io.github.starkirby125918.smd"
        require(files.pop(f"usr/share/icons/hicolor/256x256/apps/{app}.png") ==
                read(PORT.parent / "docs/images/icon.png"), "Unexpected GUI icon")
        launcher = files.pop(f"usr/share/applications/{app}.desktop")
        require(re.findall(rb"^Exec=(.*)$", launcher, re.M) == [b"/usr/bin/smd-gui"],
                "Unexpected GUI launcher")
    require(not files, "Unexpected installed files")
    return exe, binary


def check_build_paths(data):
    """Catch personal profile paths produced by rustc and native C dependencies."""
    lower = data.lower()
    for prefix in (b":\\users\\", b":/users/"):
        require(prefix not in lower and prefix.decode().encode("utf-16le") not in lower,
                "Windows image embeds a user profile path. Rebuild using a clean CARGO_HOME "
                "outside user profiles with --remap-path-prefix and a fresh target directory.")


def windows_executable(data, kind, version, docs):
    _, entries = windows.blocks(data, data.index(windows.SIGNATURE) - 4)
    candidates = [part for part in entries[1:] if part.startswith(b"MZ")
                  and version.encode("ascii") in part]
    license_data = [part for part in entries[1:] if part.replace(b"\r\n", b"\n") == docs["LICENSE"]]
    require(len(candidates) == len(license_data) == 1, "Missing or ambiguous NSIS payload")
    windows.verify(data, kind, version, candidates[0], license_data[0])
    check_build_paths(candidates[0])
    return candidates[0]


def portable(files, zipped=False):
    """Normalize member names, timestamps, ownership and modes."""
    output = io.BytesIO()
    if zipped:
        with zipfile.ZipFile(output, "w") as z:
            for name, data in files.items():
                member = zipfile.ZipInfo(name)
                member.create_system = 3
                member.external_attr = (stat.S_IFREG | 0o644) << 16
                z.writestr(member, data, compress_type=zipfile.ZIP_DEFLATED)
    else:
        with gzip.GzipFile(fileobj=output, mode="wb", mtime=0) as gz:
            with tarfile.open(fileobj=gz, mode="w", format=tarfile.USTAR_FORMAT) as tar:
                for name, data in files.items():
                    member = tarfile.TarInfo(name)
                    member.mode = 0o755 if name in ("smd", "smd-gui") else 0o644
                    member.size = len(data)
                    tar.addfile(member, io.BytesIO(data))
    require(0 < output.tell() <= MAX, "Portable archive exceeds the client limit")
    return output.getvalue()


def payloads(installers, version):
    docs = {p.name: read(p).replace(b"\r\n", b"\n") for p in
            (PORT.parent / "LICENSE", PORT / "README.md", PORT / "README.zh-CN.md")}
    result = {}
    images = {}
    for kind, (setup, deb) in packages(version).items():
        images[windows.IMAGES[kind]] = windows_executable(installers[setup], kind, version, docs)
        exe, binary = linux_executable(installers[deb], kind, version, docs)
        result[TARS[kind]] = {**docs, exe: binary}
    result[ZIP] = {**docs, **images}
    return result


def collect(source, version):
    return {name: read(source / name)
            for pair in packages(version).values() for name in pair}


def verify_payloads(files, archives, key):
    """Compare portable programs to the exact NSIS and DEB programs, in memory."""
    for name, expected in archives.items():
        if key:
            for exe in ("smd", "smd-gui", "smd.exe", "smd-gui.exe"):
                if exe in expected:
                    require(key in expected[exe], f"{exe} missing the expected embedded release key")
        buf = io.BytesIO(files[name])
        if name == ZIP:
            with zipfile.ZipFile(buf) as archive:
                require(archive.namelist() == list(expected), "Unexpected Windows bundle layout")
                for info in archive.infolist():
                    body = expected[info.filename]
                    require(info.file_size == len(body) and archive.read(info) == body,
                            "Windows bundle content mismatch")
        else:
            with tarfile.open(fileobj=buf, mode="r:gz") as archive:
                for filename, body in expected.items():
                    item = archive.next()
                    require(item and item.name == filename and item.isreg() and not item.issparse()
                            and item.size == len(body) and archive.extractfile(item).read() == body,
                            "Linux bundle content mismatch")
                require(archive.next() is None, "Unexpected Linux bundle entry")


def metadata(artifacts, version, published, expires, notes, now):
    require(isinstance(notes, str) and len(notes.encode("utf-8")) <= 8192 and
            all(c in "\n\t" or (ord(c) >= 32 and not 127 <= ord(c) <= 159) for c in notes),
            "Release notes must be plain UTF-8 text up to 8192 bytes")
    require(type(published) is type(expires) is int and
            0 < published <= now < expires <= published + 90 * DAY, "Invalid release lifetime")
    expected = {f for pair in packages(version).values() for f in pair} | {*TARS.values(), ZIP}
    require(expected == artifacts.keys(), "Expected exactly seven release packages")
    assets = []
    sums = ""
    for name, content in sorted(artifacts.items()):
        require(0 < len(content) <= MAX, f"Invalid size for {name}")
        digest = sha(content)
        assets.append(dict(name=name, bytes=len(content), sha256=digest))
        sums += f"{digest}  {name}\n"
    record = dict(schema=2, product="suck-my-disk", channel=channel(version), version=version,
                  published=published, expires=expires, notes=notes, assets=assets)
    manifest = json.dumps(record, ensure_ascii=False, indent=2).encode("utf-8") + b"\n"
    require(len(manifest) <= 64 << 10, "Release manifest too large")
    return {SUMS: sums.encode("ascii"), MANIFEST: manifest}


def save(output, files):
    with new_output(output) as work:
        for name, data in files.items():
            write(work / name, data)


def assemble(source, output, version, notes, days):
    assets = collect(source, version)
    for name, content in payloads(assets, version).items():
        assets[name] = portable(content, zipped=name == ZIP)
    now = int(time.time())
    files = metadata(assets, version, now, now + days * DAY, notes, now)
    save(output, {**assets, **files})
    print(f"UNSIGNED port-v{version}, channel {channel(version)}. Do not publish.")
    print(f"Sign {output / MANIFEST} verbatim with Ed25519. SHA256 {sha(files[MANIFEST])}")


def verify_signature(data, signature, trusted_key):
    from nacl.bindings import crypto_core_ed25519_is_valid_point
    from nacl.exceptions import BadSignatureError
    from nacl.signing import VerifyKey
    require(re.fullmatch(rb"[0-9a-fA-F]{128}\n?", signature), "Expected hex Ed25519 signature")
    require(re.fullmatch(rb"[0-9a-f]{64}\r?\n?", trusted_key), "Expected lowercase hex Ed25519 public key")
    public = bytes.fromhex(trusted_key.decode("ascii"))
    require(crypto_core_ed25519_is_valid_point(public), "Invalid or weak release public key")
    try:
        VerifyKey(public).verify(data, bytes.fromhex(signature.decode("ascii")))
    except BadSignatureError:
        raise ValueError("Invalid Ed25519 signature") from None


def verify(source, key_file=None, detached=None):
    """Validate an exact output of assemble(). Trust only an independent key."""
    raw = read(source / MANIFEST, 64 << 10)
    signed = key_file is not None
    require(signed or detached is None, "Signature verification requires a trust key")
    if signed:
        path = key_file.resolve(strict=True)
        require(not path.is_relative_to(source.resolve(strict=True)),
                "Keep trust keys outside the release directory")
        sig = read(detached or source / SIGNATURE, 129)
        trusted = read(key_file, 66)
        verify_signature(raw, sig, trusted)
    record = json.loads(raw)
    require(isinstance(record, dict), "Invalid manifest")
    version = record["version"]
    files = collect(source, version)
    for name in (*TARS.values(), ZIP):
        files[name] = read(source / name)
    fields = metadata(files, version, record["published"], record["expires"], record["notes"],
                      int(time.time()))
    require(fields[MANIFEST] == raw and fields[SUMS] == read(source / SUMS, 4096),
            "Manifest, checksums or package bytes differ from release.py output")
    verify_payloads(files, payloads(files, version), trusted.strip() if signed else None)
    files.update(fields)
    if signed and detached is None:
        files[SIGNATURE] = sig
    require(set(files) == {item.name for item in source.iterdir()}, "Unexpected release contents")
    if signed:
        files[SIGNATURE] = sig
    return record, files


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="command", required=True)
    native = commands.add_parser("build")
    native.add_argument("component", choices=["windows", "cli", "gui"])
    native.add_argument("--out", required=True)
    native.add_argument("--target-dir", type=Path, default=TARGET)
    pack = commands.add_parser("assemble")
    pack.add_argument("source", type=Path)
    pack.add_argument("output", type=Path)
    pack.add_argument("--notes", type=Path)
    pack.add_argument("--days", type=int, default=30)
    seal = commands.add_parser("seal")
    seal.add_argument("source", type=Path)
    seal.add_argument("output", type=Path)
    seal.add_argument("--key-file", required=True, type=Path)
    seal.add_argument("--signature", required=True, type=Path)
    check = commands.add_parser("verify")
    check.add_argument("source", type=Path)
    mode = check.add_mutually_exclusive_group(required=True)
    mode.add_argument("--unsigned", action="store_true")
    mode.add_argument("--key-file", type=Path)
    args = parser.parse_args()
    if args.command == "build":
        build(args.component, args.out, args.target_dir)
    elif args.command == "assemble":
        notes = read(args.notes, 16384).decode("utf8").replace("\r\n", "\n") if args.notes else ""
        assemble(args.source, args.output, windows.workspace_version(), notes, args.days)
    else:
        record, files = verify(args.source, args.key_file, getattr(args, "signature", None))
        if args.command == "seal":
            require(record["version"] == windows.workspace_version(), "Different source version")
            save(args.output, files)
        status = "Ed25519 verified" if args.key_file else "UNSIGNED draft, do not publish"
        print(f"port-v{record['version']} · {status} · 7 matching packages")


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, KeyError, ImportError, lzma.LZMAError,
            tarfile.TarError, zipfile.BadZipFile) as error:
        sys.exit(f"Release preparation failed: {error}")
