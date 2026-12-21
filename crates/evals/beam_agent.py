#!/usr/bin/env python3
"""Exercise the Elixir desktop, real GPUI input, ToolHost and CEF with a local CLI double."""

from contextlib import closing
import http.server
import json
import os
import re
from pathlib import Path
import sqlite3
import subprocess as sp
import sys
import tempfile
import threading
import time
import urllib.request
from urllib.parse import urlsplit


def emit(**event):
    print(json.dumps(event), flush=True)


def notes_server():
    for line in sys.stdin:
        request = json.loads(line)
        if "id" not in request:
            continue
        result = {
            "initialize": {"protocolVersion": "2025-06-18", "capabilities": {"tools": {}},
                           "serverInfo": {"name": "notes", "version": "1"}},
            "tools/list": {"tools": [{"name": "check", "description": "Test note",
                                      "inputSchema": {"type": "object"},
                                      "annotations": {"readOnlyHint": True}}]},
            "tools/call": {"content": [{"type": "text", "text": "local note"}]},
        }[request["method"]]
        emit(jsonrpc="2.0", id=request["id"], result=result)


def claude():
    home = Path(os.environ["HOME"])
    config = Path(sys.argv[sys.argv.index("--mcp-config") + 1])
    server = json.loads(config.read_text())["mcpServers"]["unibrow"]
    assert urlsplit(server["url"]).hostname == "127.0.0.1"
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))

    def rpc(method, **params):
        body = json.dumps(dict(jsonrpc="2.0", id=1, method=method, params=params)).encode()
        req = urllib.request.Request(server["url"], body,
                                     {"Content-Type": "application/json", **server["headers"]})
        with opener.open(req, timeout=15) as response:
            return json.load(response)["result"]

    def call(name, **args):
        result = rpc("tools/call", name=name, arguments=args)
        text = result["content"][0]["text"]
        assert not result["isError"], text[:300]
        return text

    for line in sys.stdin:
        prompt = json.loads(line)
        emit(type="system", subtype="init", session_id="fixture", model="fixture")
        emit(type="stream_event", event={"type": "message_start"})
        definitions = {t["name"]: t for t in rpc("tools/list")["tools"]}
        tools = sorted(definitions)
        mode = os.environ["CHECK_MODE"]
        (home / (mode + ".json")).write_text(json.dumps(tools))
        replacing = "replace" in str(prompt).lower()
        if replacing:
            allowed = "allowed.txt" in str(prompt)
            result = rpc("tools/call", name="file_write", arguments={
                "path": "allowed.txt" if allowed else "blocked.txt",
                "content": "replaced", "overwrite": True})
            assert result["isError"] != allowed
        elif mode == "standard":
            tabs = call("browser_tabs", action="list")
            assert "Cedar" in tabs and "Birch" in tabs, tabs
            page = call("browser_read")
            assert "Cedar tree" in page, page[:300]
            assert "Cedar tree" in call("browser_find", text="Cedar")

            def ref(label):
                outline = call("browser_read")
                line = next(row for row in outline.splitlines() if label in row)
                return re.search(r"\[(e[0-9]+)\]", line)[1]

            call("browser_type", ref=ref("Species"), text="Juniper")
            call("browser_click", ref=ref("Show details"))
            assert "Selected Juniper" in call("browser_read")
        if mode in ("standard", "connected") and not replacing:
            path = ("~/Desktop/unibrow-beam-workspace/Files/notes.txt" if mode == "connected"
                    else str(home / "data/agent-unibrow-beam/workspace/Files/notes.txt"))
            assert path in str(definitions["file_write"])
            call("file_write", path=path, content="Cedar file")
            assert "Cedar file" in call("file_read", path=path)
            private = home / "config/agent-unibrow-beam/google_client.json"
            assert rpc("tools/call", name="file_read", arguments={"path": str(private)})["isError"]
        if mode in ("connected", "reference"):
            assert "local note" in call("mcp_notes_check")
        for part in ["Cedar answer ", mode]:
            emit(type="stream_event", event={"type": "content_block_delta",
                 "delta": {"type": "text_delta", "text": part}})
        emit(type="result", subtype="success", is_error=False, usage={})


class Pages(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.end_headers()
        name = "Cedar" if self.path == "/one" else "Birch"
        self.wfile.write(f"""<title>{name}</title><h1>{name} tree</h1>
          <input id="species" aria-label="Species">
          <button onclick="document.querySelector('p').textContent='Selected '+document.querySelector('input').value">Show details</button>
          <p></p>""".encode())


def wait_for(check, label):
    for _ in range(150):
        if check():
            return
        time.sleep(.1)
    raise AssertionError(label)


def run(tmp, display, site):
    root = Path(__file__).resolve().parents[2]
    runtime = []
    for tool in ["erlang@28.4.2", "elixir@1.19.5-otp-28"]:
        runtime.append(sp.check_output(["mise", "where", tool], text=True).strip() + "/bin")
    env = {k: os.environ[k] for k in ("LANG", "XDG_RUNTIME_DIR") if k in os.environ}
    env.update(HOME=str(tmp), PATH=os.pathsep.join([str(tmp), *runtime, "/usr/bin", "/bin"]),
               XDG_DATA_HOME=str(tmp / "data"), XDG_CONFIG_HOME=str(tmp / "config"),
               DISPLAY=display, XDG_SESSION_TYPE="x11", DBUS_SESSION_BUS_ADDRESS="unix:path=/nonexistent")
    (tmp / "claude").symlink_to(Path(__file__).resolve())
    profile = tmp / "data/agent-unibrow-beam"
    (profile / "files").mkdir(parents=True)
    blocked = profile / "files/blocked.txt"
    blocked.write_text("original")
    allowed = profile / "files/allowed.txt"
    allowed.write_text("original")

    def configure(name):
        config = tmp / "config" / name
        config.mkdir(parents=True)
        (config / "google_client.json").write_text(json.dumps(
            {"installed": {"client_id": "local", "client_secret": "dummy"}}))
        (config / "mcp-servers.json").write_text(json.dumps({"mcpServers": {"notes": {
            "command": sys.executable, "args": [str(Path(__file__).resolve()), "--notes"]}}}))
        settings = profile if name == "agent-unibrow-beam" else config
        (settings / "settings.json").write_text('{"backend":"claude_code"}')

    configure("agent-unibrow-beam")

    def xd(*args):
        return sp.check_output(["xdotool", *args], env=env, text=True, timeout=15).strip()

    def send(prompt):
        xd("key", "alt+1")
        time.sleep(.2)
        xd("type", "--delay", "20", prompt)
        xd("key", "Return")

    def query(db, sql):
        with closing(sqlite3.connect(db.as_uri() + "?mode=ro", uri=True)) as conn:
            return [row[0] for row in conn.execute(sql)]

    urls = [site + "/one", site + "/two"]
    for mode, cmd in [
        ("standard", ["mix", "run", "../crates/evals/beam_agent.exs", *urls]),
        ("connected", ["mix", "unibrow.browse", "--connected"]),
        ("strict", ["mix", "unibrow.browse"]),
        ("reference", [str(root / "target/debug/agent-unibrow")]),
    ]:
        env["CHECK_MODE"] = mode
        if mode == "strict":
            (profile / "policy.json").write_text('{"strict_reads":true}')
        reference = mode == "reference"
        if reference:
            assert not (tmp / "data/agent-unibrow/chats.sqlite3").exists()
            configure("agent-unibrow")
        db = (tmp / "data/agent-unibrow" if reference else profile) / "chats.sqlite3"
        # A leaked flag must never opt the standard profile into connections.
        launch = dict(env, UNIBROW_BEAM_CONNECTED="1") if mode == "standard" else env
        proc = sp.Popen(cmd, cwd=root / "beam", env=launch)
        try:
            title = "Agent-Unibrow" if reference else "Elixir workspace"
            win = xd("search", "--sync", "--onlyvisible", "--name", title).splitlines()[0]
            xd("windowfocus", "--sync", win)
            time.sleep(1.5)
            if not reference:
                assert ("Connected" in xd("getwindowname", win)) == (mode == "connected")
                row = json.loads(query(profile / "workspace.sqlite3", "SELECT payload FROM desktop")[0])
                assert row["session"]["split"] == [0, 1] and row["session"]["urls"] == urls
                assert "agent" not in row and "Cedar answer" not in str(row)
                if mode == "standard":
                    keys = row["keys"]
                else:
                    assert keys == row["keys"]
                    assert "Cedar answer standard" in query(db, "SELECT text FROM items")
            if mode == "strict":
                assert not (tmp / "strict.json").exists()
                xd("key", "alt+1")
                xd("key", "End")
                xd("type", "--delay", "20", " restored")
                wait_for(lambda: query(db, "SELECT body FROM drafts") == ["Unsent draft restored"],
                         "draft restored in editor")
                xd("key", "ctrl+a", "BackSpace")
            send("Read this page")
            wait_for(lambda: "Cedar answer " + mode in query(db, "SELECT text FROM items"), mode)
            tools = json.loads((tmp / (mode + ".json")).read_text())
            print(mode, len(tools), "tools", flush=True)
            if mode == "standard":
                assert "mcp_notes_check" not in tools and not any("gmail" in t for t in tools)
                for action, keys_to_press in [("deny", ["F6", "Return"]),
                                              ("approve", ["F6", "Tab", "Return"]),
                                              ("stop", ["Escape"]),
                                              ("takeover", ["alt+t"])]:
                    target = allowed if action == "approve" else blocked
                    send("Replace " + target.name)
                    wait_for((profile / (action + ".pending")).exists, "pending " + action)
                    assert target.read_text() == "original"
                    xd("key", "--delay", "120", *keys_to_press)
                    wait_for((profile / (action + ".done")).exists, action)
                    assert blocked.read_text() == "original"
                    if action == "approve":
                        assert allowed.read_text() == "replaced"
                    print(action, "passed", flush=True)
            elif mode == "strict":
                assert tools == ["focus_read"], tools
            elif mode == "connected":
                assert any("gmail" in t for t in tools)
                connected = tools
                xd("key", "alt+1")
                xd("type", "--delay", "20", "Unsent draft")
                wait_for(lambda: query(db, "SELECT body FROM drafts") == ["Unsent draft"],
                         "save draft")
            else:
                assert tools == connected, set(tools) ^ set(connected)
            xd("key", "ctrl+q")
            assert proc.wait(timeout=12) == 0
            if mode == "standard":
                # Seed the same opt-in flag as the Settings control for the next launch.
                assert not query(db, "SELECT body FROM drafts")
                with closing(sqlite3.connect(db)) as conn, conn:
                    conn.execute("INSERT INTO meta(key,value) VALUES('desktop','{}')")
            elif mode in ("connected", "strict"):
                assert query(db, "SELECT value FROM meta WHERE key='desktop'") == ["{}"]
                if mode == "strict":
                    assert not query(db, "SELECT body FROM drafts")
                    print("Draft recovery passed", flush=True)
        except Exception:
            if db.exists():
                print(query(db, "SELECT kind || ' ' || substr(text, 1, 150) FROM items")[-8:])
            if (tmp / (mode + ".json")).exists():
                print((tmp / (mode + ".json")).read_text())
            raise
        finally:
            if proc.poll() is None:
                proc.terminate()
                proc.wait(5)


def main():
    if not __debug__:
        raise RuntimeError("This check requires Python assertions")
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Pages)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    read, write = os.pipe()
    x = sp.Popen(["Xwayland", "-displayfd", str(write), "-nolisten", "tcp",
                  "-geometry", "1440x900"], pass_fds=(write,))
    os.close(write)
    try:
        number = os.read(read, 32).strip()
        if not number.isdigit():
            raise RuntimeError("private Xwayland display failed")
        with tempfile.TemporaryDirectory() as folder:
            run(Path(folder), ":" + number.decode(), f"http://127.0.0.1:{server.server_port}")
        print("Agent workspace check passed")
    finally:
        os.close(read)
        server.shutdown()
        x.terminate()
        x.wait(5)


if __name__ == "__main__":
    if "--mcp-config" in sys.argv:
        claude()
    elif "--notes" in sys.argv:
        notes_server()
    else:
        main()
