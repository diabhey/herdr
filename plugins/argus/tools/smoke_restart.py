"""Start the Argus startup hook twice in one disposable Herdr session."""

import json
import os
from pathlib import Path
import secrets
import shutil
import subprocess
import tempfile
import time

PLUGIN = Path(__file__).resolve().parents[1]


def smoke(root, binary):
    session = "argus-" + secrets.token_hex(4)
    home = root / "home"
    home.mkdir()
    config = root / "config.toml"
    config.write_text("[experimental]\nallow_nested = true\n")
    env = {key: value for key, value in os.environ.items()
           if not key.startswith("HERDR_") or key == "HERDR_ENV"}
    env.update(HERDR_CONFIG_PATH=str(config), HERDR_SESSION=session, HERDR_DISABLE_SOUND="1",
               XDG_CONFIG_HOME=str(root / "c"), XDG_STATE_HOME=str(root / "s"),
               XDG_RUNTIME_DIR=str(root / "r"), HOME=str(home), CARGO_NET_OFFLINE="true",
               CARGO_HOME=os.environ.get("CARGO_HOME", str(Path.home() / ".cargo")),
               RUSTUP_HOME=os.environ.get("RUSTUP_HOME", str(Path.home() / ".rustup")))
    (root / "r").mkdir(mode=0o700)
    command = [binary, "--session", session]

    def run(*args, check=True):
        return subprocess.run(command + list(args), cwd=root, env=env, check=check,
                              text=True, capture_output=True, timeout=15)

    def verify():
        workspaces = json.loads(run("workspace", "list").stdout)["result"]["workspaces"]
        tabs = [tab for workspace in workspaces
                for tab in json.loads(run("tab", "list", "--workspace",
                                          workspace["workspace_id"]).stdout)["result"]["tabs"]
                if tab.get("label") == "argus"]
        if len(tabs) != 1:
            return False
        locks = list((root / "s").rglob("office.pid"))
        if len(locks) != 1:
            return False
        lines = locks[0].read_text().splitlines()
        if len(lines) < 2 or not lines[1] or not lines[0].isdigit():
            return False
        try:
            os.kill(int(lines[0]), 0)
        except OSError:
            return False
        if lines[0] in offices:
            return False
        verify.office = lines[0]
        pane = json.loads(run("pane", "get", lines[1]).stdout)["result"]["pane"]
        return pane["tab_id"] == tabs[0]["tab_id"] and run(
            "plugin", "pane", "focus", lines[1], check=False).returncode == 0

    print(binary, run("--version").stdout.strip(), session, flush=True)
    run("config", "check")
    run("plugin", "link", str(PLUGIN), "--enabled")
    offices = []
    for attempt in (1, 2):
        server = subprocess.Popen(command + ["server"], cwd=root, env=env)
        try:
            deadline = time.monotonic() + 90
            stable = 0
            while time.monotonic() < deadline:
                if server.poll() is not None:
                    raise RuntimeError(f"server exited with {server.returncode}")
                try:
                    stable = stable + 1 if verify() else 0
                except (subprocess.CalledProcessError, KeyError, json.JSONDecodeError):
                    stable = 0
                if stable == 4:
                    offices.append(verify.office)
                    print(f"Start {attempt} passed with one pinned office")
                    break
                time.sleep(0.3)
            else:
                raise RuntimeError("expected exactly one focusable office tab")
        finally:
            if server.poll() is None:
                try:
                    run("server", "stop", check=False)
                    server.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    server.terminate()
                    server.wait(timeout=5)


if __name__ == "__main__":
    herdr = shutil.which(os.environ.get("HERDR_BIN", "herdr"))
    if not herdr:
        raise SystemExit("Set HERDR_BIN to the herdr executable")
    with tempfile.TemporaryDirectory(prefix="ar-", dir=os.environ.get("ARGUS_TEST_TMP", "/var/tmp")) as tmp:
        try:
            smoke(Path(tmp), str(Path(herdr).resolve()))
        except subprocess.CalledProcessError as error:
            raise SystemExit(error.stderr or error.stdout or str(error)) from error
