"""Run an extracted Rune desktop away from the checkout and probe its private service."""

import base64
import http.client
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
import urllib.parse

from verify import digest, require


def probe(file, version):
    info = json.loads(file.read_text(encoding="utf-8"))
    url = urllib.parse.urlsplit(info["url"])
    require(url.hostname in ("127.0.0.1", "localhost", "::1"), "expected loopback")
    require(info.get("password"), "local service has no password")
    auth = base64.b64encode(("opencode:" + info["password"]).encode()).decode()
    conn = http.client.HTTPConnection(url.hostname, url.port, timeout=3)
    try:
        conn.request("GET", "/api/info", headers={"Authorization": "Basic " + auth})
        response = conn.getresponse()
        if response.status != 200:
            return False
        body = json.load(response)
        require(body["pid"] == info["pid"] and body["version"] == version, "wrong service")
        status = "/api/experimental/travelsky/status"
        conn.request("GET", status)
        response = conn.getresponse()
        require(response.status == 401, "service accepted an anonymous request")
        response.read()
        conn.request("GET", status, headers={"Authorization": "Basic " + auth})
        response = conn.getresponse()
        require(response.status == 200, "enterprise status failed")
        state = json.load(response)["data"]
        require(state["enabled"] and not state["authenticated"], "expected signed-out enterprise state")
        return True
    finally:
        conn.close()


def smoke(app, home):
    win = sys.platform == "win32"
    exe = app / ("opencode-desktop.exe" if win else "bin/opencode")
    cli = app / ("opencode-cli.exe" if win else "share/opencode/opencode-cli")
    version = json.loads((Path(__file__).resolve().parents[2] / "package.json").read_text())["version"]
    data = app / "data" if win else home
    desktop = data / "desktop"
    require(not (data / "state/opencode/service.json").exists(), "use a fresh extraction")
    env = {k: v for k, v in os.environ.items() if not k.upper().startswith(("XDG_", "OPENCODE_", "RUNE_", "BUN_"))}
    env.update(HOME=str(home), USERPROFILE=str(home), RUNE_CPU_FIRST="only")
    if win:
        env["PATH"] = os.pathsep.join([os.path.join(env["SYSTEMROOT"], "System32"), env["SYSTEMROOT"]])
    else:
        env.update(PATH="/usr/bin:/bin", RUNE_DIRS_ROOT=str(desktop), XDG_STATE_HOME=str(data / "state"),
                   XDG_CONFIG_HOME=str(data / "config"), XDG_DATA_HOME=str(data / "share"),
                   XDG_CACHE_HOME=str(data / "cache"), SHELL="/bin/sh")
    for program, expected in [(exe, f"opencode-rune {version} (stable)"), (cli, f"opencode v{version}")]:
        banner = subprocess.check_output([program, "--version"], cwd=home, env=env, timeout=40, text=True)
        require(banner.strip() == expected, f"wrong version from {program.name}")
    child = subprocess.Popen([exe], cwd=home, env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        deadline = time.monotonic() + 120
        while time.monotonic() < deadline:
            require(child.poll() is None, f"Desktop exited with {child.returncode}")
            try:
                if probe(data / "state/opencode/service.json", version):
                    break
            except (OSError, json.JSONDecodeError, http.client.HTTPException):
                pass
            time.sleep(0.5)
        else:
            raise SystemExit("Desktop did not register a healthy bundled service")
        staged = list(desktop.rglob("cli/*/" + cli.name))
        require(len(staged) == 1 and digest(staged[0]) == digest(cli), "wrong staged CLI")
        if win:
            require(digest(staged[0].with_name("vcruntime140.dll")) == digest(app / "vcruntime140.dll"),
                    "wrong staged VC runtime")
        require((data / "share/opencode").is_dir(), "unexpected service data root")
        require(child.poll() is None, "Desktop exited after startup")
        print("Desktop started with the matching CLI and authenticated local service")
    finally:
        if child.poll() is None:
            child.terminate()
            child.wait(timeout=15)
        if (data / "state/opencode/service.json").exists():
            env["XDG_STATE_HOME"] = str(data / "state")
            subprocess.run([cli, "service", "stop"], cwd=home, env=env, timeout=40, check=True)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        smoke(Path(sys.argv[1]).resolve(), Path(tmp))
