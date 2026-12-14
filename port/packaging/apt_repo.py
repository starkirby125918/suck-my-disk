"""Prepare one local APT suite from a verified Windows/Linux release.

Debian 12, ordinary user, dpkg-dev, gpgv, python3-nacl. Run from port/:
  python3 -B packaging/apt_repo.py draft SIGNED WORK --key-file public.hex
  python3 -B packaging/apt_repo.py seal SIGNED REPO --key-file public.hex \
      --signature Release.gpg --keyring trusted-public.gpg
  python3 -B packaging/apt_repo.py verify SIGNED REPO --key-file public.hex \
      --keyring trusted-public.gpg

Have a separate archive signer review and sign WORK/dists/<channel>/Release
using an ASCII-armored detached OpenPGP signature. Run seal on the same builder
to regenerate and verify the exact bytes. Use an independently managed keyring
containing ONLY current, trusted archive signing keys. No client configuration,
installation, network access, private key operation or deployment occurs here.
"""
import argparse
from email.utils import formatdate
import gzip
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile

from release import new_output, packages, read, require, sha, verify, write


def indexes(manifest, files):
    suite = manifest["channel"]
    base = f"dists/{suite}/"
    metadata = {}
    with tempfile.TemporaryDirectory(prefix="smd-apt-") as work:
        root = Path(work)
        (root / "pool").mkdir()
        for _, deb in packages(manifest["version"]).values():
            path = "pool/" + deb
            metadata[path] = files[deb]
            write(root / path, files[deb])
        result = subprocess.run(["dpkg-scanpackages", "--hash", "sha256", "pool", "/dev/null"],
                                cwd=root, capture_output=True, timeout=30)
        require(result.returncode == 0, "Could not build the Debian package index")
        data = result.stdout
        require(sorted(re.findall(rb"^Package: (.+)$", data, re.M)) == [b"smd-cli", b"smd-gui"],
                "Expected both packages in the APT index")
        for path, body in metadata.items():
            entry = f"Filename: {path}\nSize: {len(body)}\nSHA256: {sha(body)}\n".encode()
            require(data.count(entry) == 1, "Package index does not match release")
    date = formatdate(manifest["published"], usegmt=True)
    expiry = formatdate(manifest["expires"], usegmt=True)
    release = (
        f"Origin: SuckMyDisk\nLabel: SuckMyDisk\nSuite: {suite}\nCodename: {suite}\n"
        f"Date: {date}\nValid-Until: {expiry}\nArchitectures: amd64\nComponents: main\nSHA256:\n"
    )
    for filename, content in (("Packages", data), ("Packages.gz", gzip.compress(data, mtime=0))):
        path = f"main/binary-amd64/{filename}"
        metadata[base + path] = content
        release += f" {sha(content)} {len(content)} {path}\n"
    metadata[base + "Release"] = release.encode("ascii")
    return metadata


def verify_openpgp(data, signature, keyring):
    require(signature.startswith(b"-----BEGIN PGP SIGNATURE-----"), "Expected armored Release.gpg")
    with tempfile.TemporaryDirectory(prefix="smd-gpgv-") as temp:
        root = Path(temp)
        pub = root / "trusted.gpg"
        write(pub, read(keyring, 1 << 20))
        write(root / "Release.gpg", signature)
        write(root / "Release", data)
        result = subprocess.run(["gpgv", "--homedir", root, "--keyring", pub, "--status-fd", "1",
                                 "Release.gpg", "Release"], cwd=root,
                                capture_output=True, timeout=30)
        statuses = result.stdout.splitlines()
        valid = [row.split() for row in statuses if row.startswith(b"[GNUPG:] VALIDSIG ")]
        # GnuPG status field 8 after VALIDSIG is the digest algorithm.
        require(result.returncode == 0 and len(valid) == 1 and len(valid[0]) >= 10 and
                valid[0][9] in (b"8", b"9", b"10") and
                not any(row.startswith((b"[GNUPG:] EXP", b"[GNUPG:] REV")) for row in statuses),
                "Missing, invalid or weak OpenPGP signature")


def repository(command, source, output, key, signature=None, keyring=None):
    require(sys.platform == "linux" and os.geteuid() != 0, "Use a Debian builder as a regular user")
    require(key is not None, "A trusted release key is required")
    record, files = verify(source, key)
    expected = indexes(record, files)
    name = f"dists/{record['channel']}/Release"
    if command != "draft":
        require(keyring is not None and not any(keyring.resolve().is_relative_to(folder.resolve())
                for folder in (source, output)), "Only use an independent public keyring")
        sig = read(output / (name + ".gpg") if command == "verify" else signature, 64 << 10)
        verify_openpgp(expected[name], sig, keyring)
        expected[name + ".gpg"] = sig
    if command == "verify":
        require({p.relative_to(output).as_posix() for p in output.rglob("*")
                 if p.is_symlink() or not p.is_dir()} == set(expected), "Unexpected APT repository layout")
        for relative, data in expected.items():
            require(read(output / relative) == data, f"APT content changed: {relative}")
    else:
        with new_output(output) as work:
            for relative, data in expected.items():
                (work / relative).parent.mkdir(parents=True, exist_ok=True)
                write(work / relative, data)
    if command == "draft":
        print(f"UNSIGNED APT draft. Sign {output / name} verbatim. SHA256 {sha(expected[name])}")
    else:
        print(f"Verified Ed25519 release and OpenPGP {record['channel']} suite, 2 packages")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="command", required=True)
    for action in ("draft", "seal", "verify"):
        sub = commands.add_parser(action)
        sub.add_argument("source", type=Path)
        sub.add_argument("output", type=Path)
        sub.add_argument("--key-file", required=True, type=Path)
        if action != "draft":
            sub.add_argument("--keyring", required=True, type=Path)
        if action == "seal":
            sub.add_argument("--signature", required=True, type=Path)
    args = parser.parse_args()
    repository(args.command, args.source, args.output, args.key_file,
               getattr(args, "signature", None), getattr(args, "keyring", None))


if __name__ == "__main__":
    try:
        main()
    except (ValueError, KeyError, OSError, ImportError, subprocess.SubprocessError) as error:
        sys.exit(f"APT preparation failed: {error}")
