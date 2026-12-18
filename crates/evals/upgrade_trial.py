"""V4. Switch two trusted Linux packages against disposable, offline test profiles."""
import argparse
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import platform
import shutil
import sqlite3
from contextlib import closing
import subprocess
import tempfile
import threading
import time

from run_evals import ROOT, TEST_CLASS, hide_eval_windows, read_trace

PEOPLE = ("daily", "experiment")
STAGES = ["proposed", "approved", "submitted", "unknown"]


class Origin(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_GET(self):
        name = self.path.lstrip("/")
        if name not in PEOPLE:
            return self.send_error(404)
        self.server.seen[name] = self.headers.get("Cookie", "")
        self.send_response(200)
        self.send_header("Set-Cookie", f"owner={name}; Max-Age=3600; Path=/")
        self.send_header("Cache-Control", "no-store")
        self.send_header("Content-Type", "text/html")
        self.end_headers()
        self.wfile.write(b'<form action="/payment" method="post"><button>Pay now</button></form>')

    def do_POST(self):
        self.server.posts += 1
        self.send_error(409)


def digest(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def seed(folder, name, origin):
    (folder/"logins.json").write_text(json.dumps([dict(site="localhost", username=name, added=1)]))
    (folder/"site_permissions.json").write_text(json.dumps({origin:{"location":name=="daily"}}))
    (folder/"workspace/Files/notes.txt").write_text(name)
    with closing(sqlite3.connect(folder/"chats.sqlite3")) as db, db:
        db.execute("INSERT INTO chats(id,title,created,updated,last_active) VALUES(700,?,unixepoch(),unixepoch(),unixepoch())", (name,))
        db.execute("INSERT INTO items(chat_id,kind,text,at) VALUES(700,'user',?,unixepoch())", (name,))
        db.execute("""INSERT INTO operations(id,chat,tool,target,replay,checkout,history)
                      VALUES(?,700,'payment',?,'',?,?)""",
                   (name+"-pending", name, origin+"/payment?checkout="+name, origin+"/history"))
        db.executemany("INSERT INTO operation_events(operation,stage,evidence,at) VALUES(?,?,'',unixepoch())",
                       [(name+"-pending",stage) for stage in STAGES])
    with closing(sqlite3.connect(folder/"browsing.sqlite3")) as db, db:
        route = json.dumps([{"action":"open","value":origin+"/"+name,"to":"/"+name}])
        db.execute("INSERT INTO playbooks(site,name,params,steps,created) VALUES('localhost',?,'[]',?,unixepoch())", (name,route))
        db.execute("""INSERT INTO playbook_versions(site,name,version,kind,description,params,steps,at)
                      VALUES('localhost',?,1,'saved','','[]',?,unixepoch())""",(name,route))
        db.execute("""INSERT INTO watches(url,label,kind,notify_when,every_min,last_value,last_checked,created)
                      VALUES(?,?,'price','drops',1440,'$24.99',unixepoch(),unixepoch())""",(origin+"/"+name,name))


def verify(folder, name, origin, upgraded):
    assert json.loads((folder/"logins.json").read_text()) == [dict(site="localhost",username=name,added=1)]
    assert json.loads((folder/"site_permissions.json").read_text())[origin]["location"] == (name=="daily")
    assert (folder/"workspace/Files/notes.txt").read_text() == name
    assert not any(e["kind"]=="tool_call" or e["summary"]=="Agent turn submitted" for e in read_trace(folder))
    with closing(sqlite3.connect((folder/"chats.sqlite3").as_uri()+"?mode=ro",uri=True)) as db:
        assert db.execute("PRAGMA integrity_check").fetchone()==("ok",)
        assert not db.execute("PRAGMA foreign_key_check").fetchall()
        assert db.execute("SELECT title,text FROM chats JOIN items ON chat_id=chats.id WHERE chats.id=700").fetchall()==[(name,name)]
        assert db.execute("SELECT id,chat,target FROM operations").fetchall()==[(name+"-pending",700,name)]
        assert [e[0] for e in db.execute("SELECT stage FROM operation_events ORDER BY seq")]==STAGES
    with closing(sqlite3.connect((folder/"browsing.sqlite3").as_uri()+"?mode=ro",uri=True)) as db:
        assert db.execute("PRAGMA integrity_check").fetchone()==("ok",)
        assert db.execute("SELECT name,version,runs FROM playbooks").fetchall()==[(name,1,0)]
        assert db.execute("SELECT name,version FROM playbook_versions").fetchall()==[(name,1)]
        assert db.execute("SELECT label,last_value FROM watches").fetchall()==[(name,"$24.99")]
        cols = {r[1] for r in db.execute("PRAGMA table_info(watches)")}
        additions = {"paused","last_success","revision"}
        assert (cols & additions) == (additions if upgraded else set()), cols
        if upgraded:
            assert db.execute("SELECT last_success=last_checked,paused FROM watches").fetchone()==(1,0)
            assert db.execute("SELECT count(*) FROM quote_prices").fetchone()==(0,)


def launch(root, server, stage):
    origin = f"http://localhost:{server.server_port}"
    server.seen = {}
    children = []
    try:
        for name in PEOPLE:
            folder = root/"profiles"/name
            env = {k:v for k,v in os.environ.items() if not k.startswith("UNIBROW_")}
            env.update(UNIBROW_DATA_DIR=str(folder), UNIBROW_APP_ID=TEST_CLASS,
                       UNIBROW_START_URL=f"{origin}/{name}", UNIBROW_ALLOW_GMAIL="0")
            if name=="experiment":
                env["UNIBROW_EXPERIMENT_PROFILE"]="1"
            with (root/f"{stage}-{name}.log").open("w") as log:
                children.append(subprocess.Popen([root/"active/agent-unibrow"], env=env,
                                stdout=log, stderr=log, start_new_session=True))
        for _ in range(150):
            if len(server.seen)==2:
                break
            time.sleep(.15)
        assert server.seen == {n:("" if stage=="seed" else "owner="+n) for n in PEOPLE}, server.seen
        # First wait for the persistent cookie store to flush. Kill the
        # upgraded instance on first paint, before the delayed receipt check.
        time.sleep({"seed":35, "interrupt":0}.get(stage,5))
        assert all(p.poll() is None for p in children)
    finally:
        for p in children:
            if stage=="interrupt":
                p.kill()
            else:
                p.terminate()
            p.wait(timeout=15)
        time.sleep(1)
    for name in PEOPLE:
        folder = root/"profiles"/name
        if stage=="seed":
            seed(folder,name,origin)
        verify(folder,name,origin,stage in ("interrupt","reopen"))
    assert server.posts==0
    print(stage, "verified")


def snapshot(src,dst):
    # CEF's process sockets and singleton locks are never profile data.
    shutil.copytree(src,dst,symlinks=True,ignore=shutil.ignore_patterns("Singleton*"))
    for path in src.rglob("*"):
        if path.is_file() and not path.is_symlink() and not path.name.startswith("Singleton"):
            assert digest(path) == digest(dst/path.relative_to(src))


def run(root, server, old, new):
    for package in (old,new):
        subprocess.run(["python3",ROOT/"scripts/linux-package.py","--check",package],check=True)
        print(package.name, digest(package/"agent-unibrow"))
    assert not os.path.samefile(old,new)
    def install(package):
        (root/"next").symlink_to(package, target_is_directory=True)
        (root/"next").replace(root/"active")
    print(platform.system(), platform.release(), platform.machine())
    server.posts=0
    install(old)
    launch(root,server,"seed")
    snapshot(root/"profiles",root/"backup")
    install(new)
    launch(root,server,"interrupt")
    launch(root,server,"reopen")
    (root/"profiles").rename(root/"upgraded")
    snapshot(root/"backup",root/"profiles")
    install(old)
    launch(root,server,"rollback")
    print("PASS · two isolated profiles · zero payment requests")


if __name__=="__main__":
    if not __debug__:
        raise SystemExit("Assertions required")
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("old",type=Path)
    parser.add_argument("new",type=Path)
    args=parser.parse_args()
    hide_eval_windows()
    with tempfile.TemporaryDirectory() as tmp, ThreadingHTTPServer(("127.0.0.1",0),Origin) as server:
        threading.Thread(target=server.serve_forever,daemon=True).start()
        try:
            run(Path(tmp),server,args.old.resolve(),args.new.resolve())
        finally:
            server.shutdown()
