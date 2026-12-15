"""Build and inspect NSIS records without launching any installer or GUI.

For a trusted release CLI, --probe-cli additionally checks both command names
with --version inside child-only environments in a temporary directory.
"""
import argparse
import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import unittest
import zlib

import windows as package


class VersionAndLayout(unittest.TestCase):
    def test_release_order_and_bounds(self):
        versions = [
            "1.2.0-alpha.1", "1.2.0-alpha.10", "1.2.0-beta.1",
            "1.2.0-rc.1", "1.2.0", "1.2.1-alpha.1", "1.10.0",
        ]
        ranks = [tuple(map(int, package.version_info(v).split("."))) for v in versions]
        self.assertEqual(ranks, sorted(set(ranks)))
        for value in ["1.2", "1.2.0-beta.10000", "1.2.0-stable", "1.2.0+build",
                      "65536.0.0", "1.2.0\n", "1.2.0 /D=wrong"]:
            with self.subTest(value=value), self.assertRaises(ValueError):
                package.version_info(value)

    def test_reject_redirected_output_names(self):
        for value in ["", ".", "..", "../release", "a/b", r"a\b", "C:", "x.", "a:b"]:
            with self.subTest(value=value), self.assertRaises(ValueError):
                package.output_dir(value)

    def test_non_solid_record_bounds_and_compression(self):
        prefix = struct.pack("<I16sII", 0, package.SIGNATURE, 1, 37)
        for block in [0, 2, 0x80000001]:
            with self.subTest(block=block), self.assertRaises(ValueError):
                package.blocks(prefix + struct.pack("<I", block) + b"x" + bytes(4), 0)

    def test_template_has_no_recursive_uninstaller_or_elevation(self):
        text = package.SCRIPT.read_text(encoding="utf-8")
        self.assertIn("RequestExecutionLevel user", text)
        self.assertIn("DeleteRegKey /ifempty", text)
        self.assertNotRegex(text, r"(?im)^\s*(?:RMDir\s+/r|Exec(?:Wait|Shell)?\s|WriteReg\w+\s+HKLM)")
        self.assertNotRegex(text, r"(?im)^\s*Delete\s+[^\n]*[?*]")


@unittest.skipUnless(os.name == "nt", "requires a local Windows NSIS compiler and release EXEs")
class RoundTrip(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        package.TARGET.mkdir(exist_ok=True)
        cls.out = tempfile.TemporaryDirectory(prefix="setup-verify-", dir=package.TARGET)
        cls.addClassCleanup(cls.out.cleanup)
        cls.folder = Path(cls.out.name)
        cls.license = package.LICENSE.read_bytes()
        cls.data = {}
        for component in package.IMAGES:
            dest = package.build(cls.folder, RELEASE, component, VERSION)
            package.build(cls.folder, RELEASE, component, VERSION, check=True)
            cls.data[component] = dest.read_bytes()

    def test_build_refuses_to_overwrite_existing_result(self):
        for component in package.IMAGES:
            with self.subTest(component=component), self.assertRaises(ValueError):
                package.build(self.folder, RELEASE, component, VERSION)

    def test_crc_and_recomputed_crc_both_reject_modified_payload(self):
        for component, data in self.data.items():
            exe = (RELEASE / package.IMAGES[component]).read_bytes()
            copy = bytearray(data)
            copy[len(copy) // 2] ^= 1
            with self.assertRaises(ValueError):
                package.verify(bytes(copy), component, VERSION, exe, self.license)
            struct.pack_into("<I", copy, len(copy) - 4, zlib.crc32(copy[512:-4]))
            with self.assertRaises((ValueError, zlib.error)):
                package.verify(bytes(copy), component, VERSION, exe, self.license)

    def test_mixed_components_old_version_architecture_and_wrong_license(self):
        for component, data in self.data.items():
            exe = (RELEASE / package.IMAGES[component]).read_bytes()
            other = "cli" if component == "gui" else "gui"
            with self.assertRaises(ValueError):
                package.verify(data, other, VERSION, exe, self.license)
            with self.assertRaises(ValueError):
                package.verify(data, component, VERSION, exe, b"wrong license")
            with self.assertRaises(ValueError):
                package.payload(exe, component, "0.0.0-incorrect-version")
            pe = bytearray(exe)
            struct.pack_into("<H", pe, struct.unpack_from("<I", pe, 60)[0] + 4, 0x014C)
            with self.assertRaises(ValueError):
                package.payload(pe, component, VERSION)

    def test_path_helper_must_match_both_embedded_copies(self):
        exe = (RELEASE / "smd.exe").read_bytes()
        with self.assertRaisesRegex(ValueError, "PATH helper differs"):
            package.verify(self.data["cli"], "cli", VERSION, exe, self.license, b"foreign")

    def test_release_manifest_checks_the_real_resource(self):
        if tuple(map(int, VERSION.split("-")[0].split("."))) < (0, 4, 0):
            self.skipTest("Legacy builds predate the execution-level check")
        gui = (RELEASE / "smd-gui.exe").read_bytes()
        self.assertIn(b"asInvoker", gui)
        self.assertNotIn(b"requireAdministrator", gui)
        for old, new in ((b"asInvoker", b"asInvokeX"),
                         (b'uiAccess="false"', b'uiAccess="true "')):
            self.assertIn(old, gui)
            self.assertEqual(len(old), len(new))
            # A decoy string appended outside the resource tree cannot satisfy the check.
            with self.assertRaisesRegex(ValueError, "GUI must run as the invoking user"):
                package.payload(gui.replace(old, new) + old, "gui", VERSION)

    def test_command_names_in_clean_shells(self):
        if not PROBE_CLI:
            self.skipTest("Pass --probe-cli only for a trusted release CLI")
        system = Path(os.environ["SystemRoot"]) / "System32"
        shells = [
            [system / "cmd.exe", "/D", "/C"],
            [system / "WindowsPowerShell/v1.0/powershell.exe", "-NoLogo",
             "-NoProfile", "-NonInteractive", "-Command"],
        ]
        with tempfile.TemporaryDirectory(prefix="alias test ", dir=self.folder) as temp:
            root = Path(temp)
            directory = root / "two commands"
            directory.mkdir()
            cli = (RELEASE / "smd.exe").read_bytes()
            env = dict(os.environ, PATH=str(directory), PATHEXT=".EXE", TEMP=temp, TMP=temp,
                       SMD_HOME=str(root / "smd-port"), SMD_LANG="en")
            for name in ("smd", "suck-my-disk"):
                binary = directory / (name + ".exe")
                binary.write_bytes(cli)
                self.assertEqual(binary.read_bytes(), cli)
                for shell in shells:
                    with self.subTest(shell=shell[0].name, name=name):
                        proc = subprocess.run([*shell, name + " --version"], cwd=root,
                                              env=env, capture_output=True, timeout=30,
                                              stdin=subprocess.DEVNULL)
                        self.assertEqual(proc.returncode, 0, proc.stderr)
                        self.assertEqual(proc.stdout.strip(), f"smd {VERSION}".encode())


RELEASE = package.TARGET / "release"
VERSION = package.workspace_version()
PROBE_CLI = False
if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--release", type=Path, default=RELEASE)
    parser.add_argument("--version", default=VERSION)
    parser.add_argument("--probe-cli", action="store_true")
    args = parser.parse_args()
    RELEASE, VERSION = args.release.resolve(strict=True), args.version
    PROBE_CLI = args.probe_cli
    unittest.main(argv=[sys.argv[0]], verbosity=2)
