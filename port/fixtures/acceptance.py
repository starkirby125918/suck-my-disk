"""End-to-end safety cases. Only synthetic data. No Windows Shell operations."""
import concurrent.futures
import hashlib
import json
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import unittest
import urllib.parse

CLI = Path(sys.argv.pop(1)).resolve(strict=True)
LINUX = sys.platform.startswith("linux")


class Scenarios(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="smd-e2e-")
        self.addCleanup(self.temp.cleanup)
        self.base = Path(self.temp.name)
        self.root = self.base / "tree"
        self.root.mkdir()
        self.state = self.base / "smd-port"
        self.data = self.base / "data"
        self.data.mkdir(mode=0o700)
        self.env = dict(os.environ, SMD_HOME=str(self.state), SMD_LANG="en",
                        HOME=str(self.base), XDG_DATA_HOME=str(self.data),
                        TMPDIR=str(self.base), TEMP=str(self.base), TMP=str(self.base))
        for key in ["DISPLAY", "WAYLAND_DISPLAY", "XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS"]:
            self.env.pop(key, None)

    def call(self, *args, root=None, code=0):
        result = subprocess.run([CLI, *args, "--root", str(root or self.root), "--json"],
                                env=self.env, cwd=self.base, capture_output=True,
                                stdin=subprocess.DEVNULL, timeout=60)
        self.assertEqual(result.returncode, code, (args, result.stdout[-300:], result.stderr[-500:]))
        if code in (0, 3):
            return json.loads(result.stdout)
        self.assertFalse(result.stdout)
        return result.stderr

    def sample(self, name="Studio.AppImage"):
        path = self.root / name
        path.write_bytes(b"synthetic application")
        return path

    def plan(self, target):
        return self.call("uninstall", target.name)["planId"]

    def sql(self, sql, args=()):
        with sqlite3.connect(self.state / "smd.sqlite", timeout=5) as db:
            result = db.execute(sql, args).fetchall()
        db.close()
        return result

    def test_corrupt_cache_is_discarded_and_never_launches_an_action(self):
        path = self.sample()
        self.call("things")
        self.sql("UPDATE snapshots SET data=X'FF'")
        self.call("reclaim", "--select", "1", code=4)
        self.assertEqual(len(self.call("apps")), 1)
        self.assertTrue(path.exists())

    def test_unknown_database_version_is_not_downgraded(self):
        self.call("things")
        self.sql("PRAGMA user_version=456")
        self.call("things", code=1)
        self.assertEqual(self.sql("PRAGMA user_version")[0][0], 456)

    def test_state_files_with_another_name_cannot_be_written(self):
        self.sample()
        self.call("things")
        db = self.state / "smd.sqlite"
        alias = self.base / "alias"
        os.link(db, alias)
        saved = hashlib.sha256(alias.read_bytes()).digest()
        self.call("things", "--rescan", code=1)
        self.assertEqual(hashlib.sha256(alias.read_bytes()).digest(), saved)

    @unittest.skipUnless(LINUX, "unprivileged symlink fixture")
    def test_redirected_state_does_not_create_children_in_another_folder(self):
        other = self.base / "other"
        other.mkdir()
        self.state.symlink_to(other, target_is_directory=True)
        self.env["SMD_HOME"] = str(self.state / "new" / "child")
        self.call("things", code=1)
        self.assertEqual(list(other.iterdir()), [])

    def test_legacy_journal_survives_additive_upgrade(self):
        self.sample()
        self.call("things")
        old_history = self.call("history")
        self.sql("UPDATE history SET data=?", (json.dumps(old_history[0]),))
        self.sql("DROP TABLE scan_parts")
        scope = self.sql("SELECT scope FROM snapshots")[0][0]
        old = dict(ts="2026-12-12T00:00:00Z", itemId="old-id", label="legacy", action="trash",
                   status="done", message="old data", path=None, restore=None, freeBefore=1, freeAfter=1)
        self.sql("INSERT INTO journal(scope,data) VALUES(?,?)", (scope, json.dumps(old)))
        self.sql("DROP TABLE recent")
        self.sql("DROP TABLE recoveries")
        self.sql("PRAGMA user_version=1")
        self.assertEqual(self.call("journal"), [old])
        self.assertEqual(self.sql("PRAGMA user_version"), [(3,)])
        self.assertEqual(self.sql("PRAGMA integrity_check"), [("ok",)])
        self.assertEqual(self.call("history"), old_history)

    def test_v2_upgrade_keeps_receipts_history_and_recent_roots(self):
        app = self.sample()
        self.call("things")
        scope = self.sql("SELECT scope FROM snapshots")[0][0]
        prior = self.call("history")
        self.sql("UPDATE history SET data=?", (json.dumps(prior[0]),))
        self.sql("INSERT INTO recoveries VALUES('old',?,1,'{}',1)", (scope,))
        self.sql("INSERT INTO recent VALUES(1,?,?)", (str(self.root), scope))
        self.sql("DROP TABLE scan_parts")
        self.sql("UPDATE snapshots SET data=zeroblob(1000000)")
        self.sql("PRAGMA user_version=2")
        self.assertEqual(self.call("history"), prior)
        self.assertEqual(self.sql("PRAGMA user_version"), [(3,)])
        self.assertEqual(self.sql("SELECT id,scope,restored FROM recoveries"), [("old", scope, 1)])
        self.assertEqual(self.sql("SELECT path,scope FROM recent"), [(str(self.root), scope)])
        self.assertEqual(len(self.call("apps")), 1)
        self.assertLess(self.sql("SELECT length(data) FROM snapshots")[0][0], 16384)
        self.assertTrue(app.exists())

    def test_missing_part_blocks_confirmation_and_rescan_repairs_cache(self):
        app = self.sample()
        plan = self.plan(app)
        self.assertTrue(self.sql("SELECT 1 FROM scan_parts WHERE slot=''"))
        self.sql("DELETE FROM scan_parts WHERE slot=''")
        self.call("reclaim", "--yes", "--plan", plan, code=4)
        self.assertTrue(app.exists())
        self.assertEqual(len(self.call("apps")), 1)
        self.assertTrue(self.sql("SELECT 1 FROM scan_parts WHERE slot=''"))
        self.assertEqual(self.sql("PRAGMA integrity_check"), [("ok",)])

    def test_conflicting_parts_schema_cannot_be_used_to_authorize_cleanup(self):
        app = self.sample()
        plan = self.plan(app)
        self.sql("DROP TABLE scan_parts")
        self.sql("CREATE TABLE scan_parts(scope TEXT)")
        self.sql("PRAGMA user_version=2")
        self.call("reclaim", "--yes", "--plan", plan, code=4)
        self.assertEqual(self.sql("PRAGMA user_version"), [(2,)])
        self.assertTrue(app.exists())

    def test_recovery_never_accepts_a_raw_path_or_missing_or_unconfirmed_ids(self):
        target = self.sample()
        for args in [[], ["../file"], [str(target)], ["0"*64, "--yes"],
                     ["0"*64, "--plan", "abc"], ["0"*64, "--add", "1"]]:
            self.call("restore", *args, code=2)
        self.call("restore", "0"*64, code=4)
        self.assertEqual(target.read_bytes(), b"synthetic application")

    def test_conflicting_recovery_migration_rolls_back_before_mutation(self):
        app = self.sample()
        self.call("things")
        self.sql("DROP TABLE recent")
        self.sql("DROP TABLE recoveries")
        self.sql("CREATE TABLE recoveries(scope TEXT,seq INTEGER)")
        self.sql("PRAGMA user_version=1")
        self.call("reclaim", "--dry-run", code=1)
        self.assertEqual(self.sql("PRAGMA user_version"), [(1,)])
        self.assertEqual(self.sql("SELECT name FROM sqlite_schema WHERE name='recent'"), [])
        self.assertTrue(app.exists())
        self.assertFalse((self.data / "Trash").exists())

    def test_broken_state_constraints_stop_cleanup_before_trash(self):
        app = self.sample()
        plan = self.plan(app)
        self.sql("DROP TABLE recoveries")
        self.sql("CREATE TABLE recoveries(id TEXT, scope TEXT, seq INTEGER, receipt TEXT, restored INTEGER)")
        self.sql("CREATE INDEX recovery_scope ON recoveries(scope,seq)")
        self.call("reclaim", "--yes", "--plan", plan, code=4)
        self.assertTrue(app.exists())
        self.assertFalse((self.data / "Trash").exists())

    @unittest.skipUnless(LINUX, "requires a private freedesktop Trash")
    def test_journal_recovery_conflict_replay_and_foreign_scope(self):
        target = self.sample("样本 % #.AppImage")
        expected = hashlib.sha256(target.read_bytes()).digest()
        outcome = self.call("reclaim", "--yes", "--plan", self.plan(target))[0]
        recovery = outcome["recoveries"][0]
        self.assertEqual(recovery["path"], str(target))
        self.assertEqual(recovery, self.call("journal")[0]["recoveries"][0])
        key = recovery["id"]
        review = self.call("restore", key)
        self.assertFalse(target.exists())
        self.assertEqual(review["recovery"], recovery)
        self.call("reclaim", "--yes", "--plan", review["planId"], code=4)
        other = self.base / "other"
        other.mkdir()
        self.call("restore", key, "--yes", "--plan", review["planId"], root=other, code=4)
        target.write_bytes(b"new owner")
        self.call("restore", key, "--yes", "--plan", review["planId"], code=4)
        self.assertEqual(target.read_bytes(), b"new owner")
        target.rename(other / "other content")
        self.call("restore", key, "--yes", "--plan", review["planId"], code=4)
        retry = self.call("restore", key)
        done = self.call("restore", key, "--yes", "--plan", retry["planId"])
        self.assertEqual((done["status"], done["action"]), ("done", "restore"))
        self.assertEqual(hashlib.sha256(target.read_bytes()).digest(), expected)
        self.call("restore", key, code=4)
        self.call("restore", key, "--yes", "--plan", retry["planId"], code=4)
        self.assertEqual(self.call("journal")[-1]["recoveries"][0]["restored"], True)
        self.assertEqual((other / "other content").read_bytes(), b"new owner")

    @unittest.skipUnless(LINUX, "requires a private freedesktop Trash")
    def test_altered_recovery_receipt_and_journal_are_rejected(self):
        target = self.sample()
        recovery = self.call("reclaim", "--yes", "--plan", self.plan(target))[0]["recoveries"][0]
        key = recovery["id"]
        original = self.sql("SELECT receipt FROM recoveries WHERE id=?", (key,))[0][0]
        self.sql("UPDATE recoveries SET receipt=receipt || ' '")
        self.call("restore", key, code=4)
        self.sql("UPDATE recoveries SET receipt=?", (original,))
        self.sql("UPDATE journal SET data=replace(data,'Studio.AppImage','Other.AppImage')")
        self.call("restore", key, code=4)
        self.assertFalse(target.exists())
        self.assertEqual((self.data / "Trash/files" / target.name).read_bytes(), b"synthetic application")

    @unittest.skipUnless(LINUX, "requires a private freedesktop Trash")
    def test_competing_restore_confirmations_never_both_succeed(self):
        app = self.sample()
        key = self.call("reclaim", "--yes", "--plan", self.plan(app))[0]["recoveries"][0]["id"]
        tickets = [self.call("restore", key)["planId"] for _ in range(2)]
        def attempt(ticket):
            return subprocess.run([CLI, "restore", key, "--root", self.root, "--yes", "--plan", ticket, "--json"],
                                  env=self.env, cwd=self.base, capture_output=True, timeout=45).returncode
        with concurrent.futures.ThreadPoolExecutor(2) as pool:
            self.assertEqual(sorted(pool.map(attempt, tickets)), [0, 4])
        self.assertEqual(app.read_bytes(), b"synthetic application")
        self.assertEqual(len([r for r in self.call("journal") if r["action"]=="restore" and r["status"]=="done"]), 1)

    def test_cache_only_preview_leaves_portable_application_and_preferences_intact(self):
        app = self.sample("Demo.AppImage")
        config = self.root / "Demo.AppImage.config/Demo"
        cache = config / "GPUCache"
        cache.mkdir(parents=True)
        for file in (config / "Preferences", cache / "index", cache / "data_0"):
            file.write_bytes(b"preserve during preview")
        before = {p: p.read_bytes() for p in self.root.rglob("*") if p.is_file()}
        seen = self.call("uninstall", app.name, "--keep-app")
        self.assertEqual(len(seen["items"]), 1)
        self.assertEqual(seen["items"][0]["action"], {"deleteAll": {"paths": [str(cache)]}})
        self.assertEqual(before, {p: p.read_bytes() for p in self.root.rglob("*") if p.is_file()})

    def test_changed_application_identity_is_rejected_at_execution(self):
        path = self.sample()
        plan = self.plan(path)
        original = self.base / "retained"
        path.rename(original)
        path.write_bytes(b"replacement")
        outcome = self.call("reclaim", "--yes", "--plan", plan, code=3)
        self.assertEqual(outcome[0]["status"], "skipped")
        self.assertEqual(path.read_bytes(), b"replacement")
        self.assertEqual(original.read_bytes(), b"synthetic application")

    @unittest.skipUnless(LINUX, "Linux isolated browser transactions")
    def test_running_browser_and_concurrent_profile_changes_prevent_erasure(self):
        db = self.root / ".config/chromium/Default/History"
        db.parent.mkdir(parents=True)
        with sqlite3.connect(db) as conn:
            conn.executescript("""
                CREATE TABLE meta(key TEXT PRIMARY KEY,value TEXT);
                INSERT INTO meta VALUES('version','70');
                CREATE TABLE urls(id INTEGER PRIMARY KEY,url TEXT,visit_count INTEGER,last_visit_time INTEGER);
                INSERT INTO urls VALUES (1,'example.invalid',1,100);
                CREATE TABLE visits(id INTEGER PRIMARY KEY,url INTEGER REFERENCES urls(id),visit_time INTEGER);
                INSERT INTO visits VALUES(1,1,100);
                CREATE TABLE downloads(id INTEGER PRIMARY KEY,target_path TEXT,start_time INTEGER);
                INSERT INTO downloads VALUES (1,'preserved',100);
            """)
        conn.close()

        # A plausible but incomplete schema must stay read-only.
        untrusted = self.call("things")
        unknown = [i for t in untrusted["things"] if t["kind"] == "browser" for i in t["items"]]
        self.assertTrue(unknown and all(i["tier"] == 3 for i in unknown))
        with sqlite3.connect(db) as conn:
            conn.executescript("""
                CREATE TABLE keyword_search_terms(url_id INTEGER REFERENCES urls(id),term TEXT);
                CREATE TABLE downloads_url_chains(id INTEGER REFERENCES downloads(id),chain_index INTEGER,url TEXT);
                CREATE TABLE history_sync_metadata(id INTEGER);
            """)
        conn.close()

        def history_plan():
            report = self.call("things")
            rows = [i for t in report["things"] for i in t["items"] if i["tier"] != 3]
            number = next(n for n, i in enumerate(rows, 1) if i["id"].startswith("browser:history:"))
            self.assertEqual(rows[number - 1]["tier"], 4)
            self.assertFalse(rows[number - 1]["preselected"])
            return self.call("reclaim", "--select", str(number))["planId"]

        plan = history_plan()
        before = db.read_bytes()
        # The process is a harmless sleep binary, under the same test user's control.
        sleeper = self.base / "chromium"
        shutil.copyfile(shutil.which("sleep"), sleeper)
        sleeper.chmod(0o700)
        proc = subprocess.Popen([sleeper, "90"], cwd=self.base)
        try:
            result = self.call("reclaim", "--yes", "--plan", plan, code=3)
            self.assertEqual(result[0]["status"], "skipped")
            self.assertIsNone(proc.poll())
        finally:
            proc.terminate()
            proc.wait(timeout=5)
        self.assertEqual(db.read_bytes(), before)
        plan = history_plan()
        with sqlite3.connect(db) as conn:
            conn.execute("UPDATE urls SET url='changed.invalid' WHERE id=1")
        conn.close()
        result = self.call("reclaim", "--yes", "--plan", plan, code=3)
        self.assertEqual(result[0]["status"], "skipped")
        plan = history_plan()
        result = self.call("reclaim", "--yes", "--plan", plan)
        self.assertEqual(result[0]["status"], "done")
        with sqlite3.connect(db) as conn:
            self.assertEqual(conn.execute("SELECT count(*) FROM urls").fetchone(), (0,))
            self.assertEqual(conn.execute("SELECT target_path FROM downloads").fetchone(), ("preserved",))
            self.assertEqual(conn.execute("PRAGMA foreign_key_check").fetchall(), [])
        conn.close()

    def test_stale_report_after_refresh_and_cross_root_use_are_refused(self):
        app = self.sample()
        plan = self.plan(app)
        other = self.base / "other"
        other.mkdir()
        self.call("reclaim", "--yes", "--plan", plan, root=other, code=4)
        self.call("things")
        self.call("reclaim", "--yes", "--plan", plan, code=4)
        self.assertTrue(app.exists())
        self.assertEqual(self.call("journal"), [])

    def test_age_and_language_are_part_of_the_report_contract(self):
        self.sample()
        self.call("things", "--days", "7")
        self.call("reclaim", "--select", "1", code=4)
        self.env["SMD_LANG"] = "zh"
        self.call("reclaim", "--days", "7", "--select", "1", code=4)
        self.assertEqual(self.call("things")["language"], "zh")
        self.sql("UPDATE snapshots SET stamp=stamp-3601")
        self.call("reclaim", "--select", "1", code=4)

    def test_tampered_plan_and_expired_plan_are_refused(self):
        target = self.sample()
        plan = self.plan(target)
        self.sql("UPDATE plans SET body=body || ' ' WHERE id=?", (plan,))
        self.call("reclaim", "--yes", "--plan", plan, code=4)
        other = self.plan(target)
        self.sql("UPDATE plans SET expires=1 WHERE id=?", (other,))
        self.call("reclaim", "--yes", "--plan", other, code=4)
        self.assertTrue(target.exists())

    def test_numbering_ignores_guides_and_previews_are_side_effect_free(self):
        app = self.sample()
        self.call("things")
        for args in [("--select", "1", "--remove", "1"), ("--dry-run",)]:
            self.assertEqual(self.call("reclaim", *args)["items"], [])
        selected = self.call("reclaim", "--add", "1")
        self.assertEqual(selected["items"][0]["action"], {"trash": {"path": str(app)}})
        self.assertEqual(selected["freed"], 0)
        self.assertEqual(self.call("journal"), [])
        self.assertEqual(app.read_bytes(), b"synthetic application")

    def test_missing_application_is_journaled_and_user_data_stays(self):
        app = self.sample()
        plan = self.plan(app)
        moved = self.base / "moved"
        app.rename(moved)
        outcome = self.call("reclaim", "--yes", "--plan", plan, code=3)
        self.assertEqual(outcome[0]["status"], "skipped")
        self.assertEqual(self.call("journal"), outcome)
        self.assertTrue(moved.is_file())

    def test_history_is_per_root_and_only_one_entry_per_day(self):
        self.sample()
        self.call("things")
        self.call("things")
        self.assertEqual(len(self.call("history")), 1)
        other = self.base / "second"
        other.mkdir()
        self.assertEqual(self.call("history", root=other), [])
        self.call("things", root=other)
        self.assertEqual(self.call("history", root=other)[0]["scanned"], 0)
        self.assertEqual(len(self.call("history")[0]["things"]) > 0, True)

    @unittest.skipUnless(shutil.which("git"), "requires Git")
    def test_tracked_file_inside_ignored_build_tree_prevents_cleanup(self):
        def git(*args):
            subprocess.run(["git", *args], cwd=self.root, env=self.env,
                           stdout=subprocess.DEVNULL, check=True)
        git("init", "-q")
        (self.root / "package.json").write_text("{}")
        (self.root / ".gitignore").write_text("build/\n")
        folder = self.root / "build"
        folder.mkdir()
        (folder / "precious.txt").write_text("keep")
        (folder / "bundle").write_bytes(b"x" * (21 << 20))
        first = self.call("things")
        self.assertTrue(any(t["kind"] == "project" for t in first["things"]))
        git("add", "-f", "build/precious.txt")
        current = self.call("things")
        self.assertFalse(any(i.get("path") == str(folder) and i["tier"] != 3
                             for t in current["things"] for i in t["items"]))

    @unittest.skipUnless(LINUX, "private freedesktop Trash only")
    def test_one_confirmation_only_concurrent_processes_and_manual_restore(self):
        app = self.sample("渲染 100%.AppImage")
        original = hashlib.sha256(app.read_bytes()).hexdigest()
        plan = self.plan(app)
        def submit(_):
            return subprocess.run([CLI, "reclaim", "--yes", "--plan", plan, "--root",
                                   str(self.root), "--json"], cwd=self.base,
                                  capture_output=True, timeout=60, env=self.env)
        with concurrent.futures.ThreadPoolExecutor(max_workers=2) as pool:
            results = list(pool.map(submit, range(2)))
        self.assertEqual(sorted(r.returncode for r in results), [0, 4], results)
        self.assertEqual(len(self.call("journal")), 1)
        self.assertFalse(app.exists())
        restored = self.data / "Trash/files" / app.name
        metadata = self.data / "Trash/info" / (app.name + ".trashinfo")
        info = metadata.read_text()
        self.assertIn("DeletionDate=", info)
        self.assertIn("Path=" + urllib.parse.quote(str(app)), info)
        restored.rename(app)
        self.assertEqual(hashlib.sha256(app.read_bytes()).hexdigest(), original)
        self.call("reclaim", "--yes", "--plan", plan, code=4)
        self.assertTrue(app.is_file())

    @unittest.skipUnless(LINUX, "private freedesktop Trash only")
    def test_same_name_swap_and_parent_redirect_never_recycle_the_replacement(self):
        app = self.sample()
        plan = self.plan(app)
        original = self.base / "saved"
        app.rename(original)
        app.write_bytes(original.read_bytes())
        self.assertEqual(self.call("reclaim", "--yes", "--plan", plan, code=3)[0]["status"], "skipped")
        self.assertTrue(app.exists())
        self.assertFalse((self.data / "Trash").exists())
        self.call("things")
        plan = self.plan(app)
        saved = self.base / "old-root"
        self.root.rename(saved)
        self.root.symlink_to(saved, target_is_directory=True)
        self.call("reclaim", "--yes", "--plan", plan, code=4)
        self.assertTrue(app.exists())

    @unittest.skipUnless(LINUX, "private freedesktop Trash only")
    def test_hibernate_journals_restore_without_touching_source_or_running_wake(self):
        project = self.root / "project"
        output = project / "node_modules"
        output.mkdir(parents=True)
        (project / "package-lock.json").write_text("{}")
        (project / "package.json").write_text("{}")
        (output / "lib").write_bytes(b"x" * (21 << 20))
        preview = self.call("hibernate", "project")
        result = self.call("hibernate", "project", "--yes", "--plan", preview["planId"])
        self.assertEqual(result[0]["status"], "done")
        self.assertFalse(output.exists())
        self.assertEqual((project / "package.json").read_text(), "{}")
        self.assertEqual(self.call("wake", "project")[0]["restore"], "npm ci")
        self.assertFalse(output.exists())
        self.assertEqual(self.call("wake", "proj"), [])
        key = result[0]["recoveries"][0]["id"]
        review = self.call("restore", key)
        self.call("restore", key, "--yes", "--plan", review["planId"])
        self.assertEqual((output / "lib").read_bytes(), b"x" * (21 << 20))
        self.assertEqual((project / "package.json").read_text(), "{}")

    @unittest.skipUnless(LINUX, "private freedesktop Trash only")
    def test_in_use_file_is_skipped(self):
        app = self.sample()
        plan = self.plan(app)
        proc = subprocess.Popen([sys.executable, "-c", "import time; print('ready',flush=True); time.sleep(90)",
                                 str(app)], stdout=subprocess.PIPE, env=self.env)
        try:
            self.assertEqual(proc.stdout.readline(), b"ready\n")
            result = self.call("reclaim", "--yes", "--plan", plan, code=3)
            self.assertEqual(result[0]["status"], "skipped")
            self.assertTrue(app.is_file())
        finally:
            proc.terminate()
            proc.wait(timeout=5)
            proc.stdout.close()


if __name__ == "__main__":
    unittest.main(verbosity=2)
