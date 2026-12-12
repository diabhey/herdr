"""Run with python3 tools/test_hooks.py. Never connects to a Herdr server."""

import concurrent.futures
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
FAKE_HERDR = r'''#!/bin/sh
set -eu
echo "$*" >> calls
case "$*" in
    "pane list")
        echo '{"result":{"panes":[{"pane_id":"old","label":"argus","cwd":"/demo/argus"}]}}' ;;
    "plugin pane focus old") echo plugin_pane_not_found >&2; exit 1 ;;
    "plugin pane focus office"|"pane close old"|"tab focus t1"|"tab rename t1 argus") ;;
    "pane get office") echo '{"result":{"pane":{"tab_id":"t1"}}}' ;;
    "workspace list") echo '{"result":{"workspaces":[{"label":"argus","workspace_id":"w1"}]}}' ;;
    "plugin pane open --plugin argus --entrypoint office --workspace w1 --placement tab --focus")
        echo '{"result":{"plugin_pane":{"pane":{"tab_id":"t1"}}}}' ;;
    *) echo "Unexpected command: $*" >&2; exit 1 ;;
esac
'''


class Hooks(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.directory = Path(temp.name)
        herdr = self.directory / "herdr"
        herdr.write_text(FAKE_HERDR)
        herdr.chmod(0o700)
        self.env = dict(
            PATH=os.environ["PATH"],
            HERDR_BIN_PATH=str(herdr),
            HERDR_PLUGIN_STATE_DIR=temp.name,
            HERDR_PLUGIN_CONFIG_DIR=temp.name,
            HERDR_PLUGIN_ID="argus",
            HERDR_PLUGIN_ROOT="/demo/argus",
        )
        # Keep the event hook away from any installed binary.
        shutil.copy(ROOT / "record.sh", self.directory)

    def invoke(self, script, *args, **env):
        subprocess.run(["sh", script, *args], cwd=self.directory,
                       env={**self.env, **env}, check=True)

    def test_restart_then_repeated_office_key(self):
        self.invoke(ROOT / "open-pane.sh", "home")
        (self.directory / "office.pid").write_text(f"{os.getpid()}\noffice\n")
        for pane in ["editor", "office"]:
            self.invoke(ROOT / "open-pane.sh", "office",
                        HERDR_PANE_ID=pane, HERDR_TAB_ID="t2")
        calls = (self.directory / "calls").read_text().splitlines()
        self.assertEqual(sum(call.startswith("plugin pane open") for call in calls), 1)
        self.assertIn("pane close old", calls)
        self.assertEqual(calls.count("plugin pane focus office"), 2)
        self.assertEqual(calls.count("tab focus t1"), 3)
        self.assertEqual((self.directory / "return-to").read_text(), "editor\nt2\n")

    def test_no_home(self):
        (self.directory / "no-home").touch()
        self.invoke(ROOT / "open-pane.sh", "home")
        self.assertFalse((self.directory / "calls").exists())

    def test_concurrent_recorders_rotate_once(self):
        journal = self.directory / "journal.jsonl"
        journal.write_text("x" * 1048577)
        def record(index):
            self.invoke("record.sh", HERDR_PLUGIN_EVENT_JSON=json.dumps({"id": index}))
        with concurrent.futures.ThreadPoolExecutor(4) as workers:
            list(workers.map(record, range(8)))
        self.assertEqual((self.directory / "journal.jsonl.1").stat().st_size, 1048577)
        events = [json.loads(line)["e"]["id"] for line in journal.read_text().splitlines()]
        self.assertEqual(sorted(events), list(range(8)))
        self.assertFalse((self.directory / "journal.jsonl.lock").exists())


if __name__ == "__main__":
    unittest.main()
