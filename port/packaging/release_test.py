"""Local release tests with PyNaCl and cryptography. Test keys stay in memory.

    python -B packaging/release_test.py
    python -B packaging/release_test.py --draft target/DRAFT

Also test the real APT consumer with draft .deb files on an isolated Debian
builder with python3-nacl, python3-cryptography, python3-pgpy, dpkg-dev, gpgv and apt:
    python3 -B packaging/release_test.py --draft target/DRAFT --apt

The APT fixture exercises repository generation and validation independently
of release trust. It never installs packages or modifies system sources.
"""
import argparse
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
from cryptography.hazmat.primitives.serialization import Encoding, PublicFormat

import apt_repo
import release as r

DRAFT = None
APT = False


def public(key):
    return key.public_key().public_bytes(Encoding.Raw, PublicFormat.Raw).hex().encode()


def fixture(version):
    names = {name for pair in r.packages(version).values() for name in pair}
    return {name: name.encode("ascii") for name in (names | {*r.TARS.values(), r.ZIP})}


class Packaging(unittest.TestCase):
    def test_windows_profile_paths_block_publication(self):
        for path in (r"C:\Users\Example\.cargo\registry", "D:/USERS/Example/crates"):
            for codec in ("utf-8", "utf-16le"):
                with self.assertRaisesRegex(ValueError, "profile path"):
                    r.check_build_paths(b"MZ!" + path.encode(codec))
        r.check_build_paths(b"MZ/src/lib.rs")

    def test_beta_and_stable_version_boundaries(self):
        self.assertEqual(r.channel("1.2.3"), "stable")
        self.assertEqual(r.channel("0.5.0-beta.11"), "beta")
        self.assertEqual(r.packages("0.5.0-beta.11")["cli"][1], "smd-cli_0.5.0~beta.11_amd64.deb")
        for v in ("1.0.0-rc.1", "1.0.0-beta", "01.2.3", "0.4.0-beta.01", "1.0.0+build", "../x"):
            with self.assertRaises(ValueError):
                r.channel(v)

    def test_exact_schema_budget_and_expiration(self):
        version = "0.5.0-beta.1"
        assets = fixture(version)
        notes = "版本\n\t" + "a" * 8184
        request = r.metadata(assets, version, 1, 1 + 90 * r.DAY, notes, 1)
        doc = json.loads(request[r.MANIFEST])
        self.assertEqual(set(doc), {"schema", "product", "version", "channel", "published", "expires",
                                    "notes", "assets"})
        self.assertEqual((doc["product"], doc["schema"], doc["channel"], doc["notes"]),
                         ("suck-my-disk", 2, "beta", notes))
        self.assertEqual(len(doc["assets"]), 7)
        for row in doc["assets"]:
            data = assets[row["name"]]
            self.assertEqual(row, dict(name=row["name"], bytes=len(data), sha256=r.sha(data)))
        for published, expires, text in ((2, 3, ""), (1, 1, ""), (1, 2 + 90 * r.DAY, ""),
                                         (1, 2, "a\x00"), (1, 2, "\x85"), (1, 2, notes + "!")):
            with self.assertRaises(ValueError):
                r.metadata(assets, version, published, expires, text, 1)
        for wrong in ({}, {**assets, "unknown": b" "}, {**assets, r.ZIP: b""}):
            with self.assertRaises(ValueError):
                r.metadata(wrong, version, 1, 2, "", 1)

    def test_signature_covers_the_entire_request_and_each_client_must_match(self):
        version = "1.2.3"
        key = Ed25519PrivateKey.generate()
        trusted = public(key)
        other = public(Ed25519PrivateKey.generate())
        descriptors = {r.ZIP: {"smd.exe": b"CLI" + trusted, "smd-gui.exe": b"GUI" + trusted},
                       r.TARS["cli"]: {"smd": b"CLI" + trusted},
                       r.TARS["gui"]: {"smd-gui": b"GUI" + trusted}}
        assets = fixture(version)
        for name, contents in descriptors.items():
            assets[name] = r.portable(contents, name == r.ZIP)
        data = r.metadata(assets, version, 1, 2, "stable", 1)[r.MANIFEST]
        sig = key.sign(data).hex().encode()
        r.verify_signature(data, sig + b"\n", trusted)
        r.verify_payloads(assets, descriptors, trusted)
        for changed, proof, authority in ((data + b" ", sig, trusted), (data, sig, other),
                                           (data, sig[:126], trusted), (data, sig, b"00" * 32)):
            with self.assertRaises(ValueError):
                r.verify_signature(changed, proof, authority)
        with self.assertRaises(ValueError):
            r.verify_payloads(assets, descriptors, other)
        with self.assertRaises(ValueError):
            r.verify_payloads({**assets, r.ZIP: r.portable({"extra.exe": trusted}, True)},
                              descriptors, trusted)
        descriptors[r.TARS["gui"]]["smd-gui"] = b"unsigned GUI"
        with self.assertRaises(ValueError):
            r.verify_payloads(assets, descriptors, trusted)

    def test_no_overwrite_and_no_draft_promotion_on_failed_signature(self):
        version = "0.5.0-beta.1"
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            draft = root / "draft"
            assets = fixture(version)
            now = int(r.time.time())
            files = {**assets, **r.metadata(assets, version, now, now + 3600, "ok", now)}
            r.save(draft, files)
            with self.assertRaises(FileExistsError):
                r.save(draft, files)
            key = Ed25519PrivateKey.generate()
            r.write(root / "trusted.hex", public(key))
            r.write(root / "wrong.sig", key.sign(b"not this manifest").hex().encode())
            with self.assertRaisesRegex(ValueError, "Invalid Ed25519 signature"):
                r.verify(draft, root / "trusted.hex", root / "wrong.sig")
            with self.assertRaisesRegex(ValueError, "outside"):
                r.verify(draft, draft / r.MANIFEST)
            for name in assets:
                (draft / name).write_bytes(b"corrupt")
                with self.assertRaisesRegex(ValueError, "differ"):
                    r.verify(draft)
                (draft / name).write_bytes(assets[name])
            self.assertEqual(set(files), {p.name for p in draft.iterdir()})

    def test_reject_malformed_debian_archives_and_links(self):
        with self.assertRaises(ValueError):
            list(r.deb_files(b"!<arch>\n"))
        with tempfile.TemporaryDirectory() as temp:
            folder = Path(temp)
            r.write(folder / "file", b"fixture")
            if os.name == "posix":
                (folder / "link").symlink_to("file")
                with self.assertRaises(ValueError):
                    r.read(folder / "link")
            with self.assertRaises(ValueError):
                r.read(folder / "file", 1)

    def test_failed_and_racing_writes_never_publish_partial_files(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            dest = root / "signed"
            with self.assertRaises(ValueError):
                r.save(dest, {"first": b"first", "invalid": b""})
            self.assertEqual(list(root.iterdir()), [])
            with self.assertRaises(FileExistsError):
                with r.new_output(dest) as staged:
                    r.write(staged / "first", b"content")
                    dest.mkdir()
            self.assertEqual(list(dest.iterdir()), [])


class Distribution(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        if DRAFT is None:
            raise unittest.SkipTest("run with --draft to test real package contents")
        cls.record, cls.files = r.verify(DRAFT)

    def test_every_portable_matches_its_installers(self):
        self.assertEqual(len(self.record["assets"]), 7)
        # Even a valid signature must not allow unkeyed or mismatched clients.
        with tempfile.TemporaryDirectory() as temp:
            key = Ed25519PrivateKey.generate()
            root = Path(temp)
            r.write(root / "key", public(key))
            r.write(root / "sig", key.sign(self.files[r.MANIFEST]).hex().encode())
            with self.assertRaisesRegex(ValueError, "embedded release key"):
                r.verify(DRAFT, root / "key", root / "sig")
            rejected = subprocess.run([sys.executable, "-B", r.__file__, "seal", DRAFT, root / "failed",
                                       "--signature", root / "sig", "--key-file", root / "key"],
                                      capture_output=True, timeout=45)
            self.assertNotEqual(rejected.returncode, 0)
            self.assertIn(b"embedded release key", rejected.stderr)
            self.assertFalse((root / "failed").exists())

    def test_offline_apt_reads_only_integrity_checked_packages(self):
        if not APT:
            self.skipTest("run with --apt as an ordinary Debian user")
        self.assertTrue(sys.platform == "linux" and os.geteuid() != 0)
        from pgpy import PGPKey, PGPUID
        from pgpy.constants import HashAlgorithm, KeyFlags, PubKeyAlgorithm
        files = apt_repo.indexes(self.record, self.files)
        suite = self.record["channel"]
        name = f"dists/{suite}/Release"
        key = PGPKey.new(PubKeyAlgorithm.RSAEncryptOrSign, 2048)
        key.add_uid(PGPUID.new("Temporary repository test"), usage={KeyFlags.Sign},
                    hashes=[HashAlgorithm.SHA256])
        signature = str(key.sign(files[name], hash=HashAlgorithm.SHA256)).encode("ascii")
        with tempfile.TemporaryDirectory(prefix="smd-test-apt-") as temp:
            root = Path(temp)
            keyring = root / "test.gpg"
            r.write(keyring, bytes(key.pubkey))
            apt_repo.verify_openpgp(files[name], signature, keyring)
            with self.assertRaises(ValueError):
                apt_repo.verify_openpgp(files[name] + b"x", signature, keyring)
            files[name + ".gpg"] = signature
            repo = root / "repo"
            for filename, data in files.items():
                (repo / filename).parent.mkdir(parents=True, exist_ok=True)
                r.write(repo / filename, data)
            for folder in ("cache", "empty", "lists"):
                (root / folder).mkdir()
            config = root / "apt.conf"
            config.write_text(f'Dir::Etc::Parts "{root}/empty";\n'
                              f'Dir::Etc::main "{root}/empty/no";\n'
                              f'Dir::Etc::sourcelist "{root}/sources.list";\n'
                              f'Dir::Etc::sourceparts "{root}/empty";\n'
                              f'Dir::State::lists "{root}/lists";\nDir::Cache "{root}/cache";\n'
                              'Acquire::Languages "none";\n')
            (root / "sources.list").write_text(f"deb [signed-by={keyring}] file:{repo} {suite} main\n")
            env = dict(os.environ, APT_CONFIG=str(config), LC_ALL="C")

            def apt(*args):
                return subprocess.run(args, check=True, env=env, cwd=root, timeout=30,
                                      capture_output=True, text=True).stdout

            apt("apt-get", "update", "-o", "APT::Update::Error-Mode=any")
            packages = r.packages(self.record["version"])
            version = self.record["version"].replace("-", "~")
            for kind, (_, deb) in packages.items():
                package = "smd-" + kind
                self.assertIn("Candidate: " + version, apt("apt-cache", "policy", package))
                apt("apt-get", "download", package + "=" + version)
                self.assertEqual((root / deb).read_bytes(), self.files[deb])


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--draft", type=Path)
    parser.add_argument("--apt", action="store_true")
    args = parser.parse_args()
    if args.apt and not args.draft:
        parser.error("--apt requires --draft")
    DRAFT, APT = args.draft, args.apt
    unittest.main(argv=[sys.argv[0]], verbosity=2)
