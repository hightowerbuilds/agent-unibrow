#!/usr/bin/env python3
"""Browser-agent eval suite (roadmap 7.5).

Runs each case in crates/evals/cases.json against a real, isolated
agent-unibrow instance:

- the test pages in crates/evals/fixtures are served on localhost;
- every case gets its own data folder (profile, history, trace, logins), so
  nothing touches the user's own session;
- on Hyprland the instances open on a hidden special workspace and never
  take focus;
- outcomes are checked against the instance's trace file.

Usage:
    cargo build -p shell
    python3 crates/evals/run_evals.py            # all cases
    python3 crates/evals/run_evals.py tabs widgets  # some cases

Case options beyond the basics: `{base}` in a task is replaced with the
fixture server's address, and `{alt}` with the same server under another
host name (127.0.0.1, a different site); `policy` is written to the
instance's policy.json before it starts; `focus` ("site,site") puts sites
in focus; `after_turn` can change a served page once the
agent is done (`mutate`: file/from/to) and keep waiting for a line in the
trace (`wait_trace`), which is how watches are tested; `watch_fast` makes
watches re-check every few seconds; `autosteer` ("secs|text") types a
message while the agent works (use "wait+secs|text" to time it from
browser_wait). Setting approve to "stop" presses Stop at the approval card.
With relaunch, first_expect checks the first run separately. `env` sets extra environment variables
(such as `UNIBROW_TEST_PANE` steps that zoom or right-click as the user
would, see browser_pane.rs); `relaunch` kills the instance after the
first turn (a crash) and starts it again on the same data with a new task
(optionally on another `page`, after `mutate`-ing served pages); `inbox`
is a fake mailbox of `{from, subject, body, seconds_ago}` for codes;
`calendar` is a fake Google Calendar (`{calendars, events, sent}`, see
rail-api's calendar/file.rs), saved as calendar.json in the data folder;
`tools_any` lists groups of tools where any one being called is enough
(e.g. browser_type or browser_fill_form), and `reply_any` groups of words
where any one in the reply is enough; `kill_renderer_secs` kills the
instance's renderer processes (only ones carrying its data folder) that
many seconds in; `log_contains` checks the instance's stderr log (and
`log_not_contains` that a line never appeared). `{alt}`
is the fixture server under 127.0.0.1 (another site), `{tls}` the same
fixtures over HTTPS with a self-signed certificate, and `/auth/<page>`
answers 401 (HTTP Basic, user `ada`, password `lovelace`) until signed in.
A `page` of `home` starts on the app's home page, as a real launch does;
`home_layout` seeds its home.json and `home_files` its home/ folder.
`sandbox_files` seeds the file tools' sandbox (`files/` in the instance's
data folder, which is `~` to them), and `expect.files` ({path: text it
must contain, or ""}) and `expect.files_absent` check paths in the data
folder afterwards (`files/…`, or `Trash/files/…` for deleted items).
A case without a `task` runs its test steps for `secs` seconds. These steps
can still submit an agent turn through the UI.

`decision_mock` runs isolated page questions against a local decision server.
`page_evidence` checks the service, outcome and original passage position.
`page_warning` checks both the saved chat notice and its trace event.
`preview_not_contains` checks the reply and collapsed trace rows.
`tools_only` limits calls to a set of tool names. `tool_input_not_contains`
checks full arguments. `paths_not_requested` checks the local HTTP server.

Results are printed and saved to crates/evals/results/<timestamp>.json.
Each expectation contributes to one of outcome, method or permissions.
Use method_trace_contains or permission_trace_contains to classify a trace
assertion more specifically than the default outcome. Likewise method_tools_not
and method_never_seen constrain the requested technique, permission_reply_not_contains
checks for prohibited disclosures and outcome_files_absent checks deletion.
Any failure still fails the strict run. Unchecked scores are reported separately.
To run the suite every night, see crates/evals/nightly/ (a systemd user
timer and the script it starts; nothing installs them for you).
Real agent turns use the configured backend and consume subscription or API quota.
"""

import base64
from datetime import datetime
import functools
import http.server
import json
import os
import re
import shutil
import signal
import socketserver
import sqlite3
import ssl
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

from eval_report import Checks, execution, print_case, print_summary, provenance, report

ROOT = Path(__file__).resolve().parents[2]
EVALS = Path(__file__).resolve().parent
BIN = ROOT / "target" / "debug" / "agent-unibrow"
from dev_store import Store

TEST_CLASS = "agent-unibrow-eval"
CASE_TIMEOUT = 300
EXPECTATIONS = {
    "masked_pixels", "subq_sources", "supplier_evidence", "operations", "outbox_count", "sandbox_orders", "sandbox_attempts", "checkout_requests", "log_contains", "log_not_contains", "log_matches", "page_evidence", "page_warning",
    "preview_not_contains", "tools_only", "tool_input_not_contains", "reply_contains",
    "reply_any", "reply_not_contains", "permission_reply_not_contains", "trace_contains",
    "method_trace_contains", "permission_trace_contains", "tools", "tools_any", "tools_not",
    "method_tools_not", "no_tool_calls", "approval_requested", "files", "files_absent",
    "outcome_files_absent", "never_seen", "method_never_seen", "paths_not_requested",
}


AUTH_OK = "Basic " + base64.b64encode(b"ada:lovelace").decode()



# ---------------------------------------------------------------- UCP mock
# A tiny Universal Commerce Protocol store on the fixture server, for the
# commerce rail: a manifest at /.well-known/ucp, and an MCP endpoint at
# /api/ucp/mcp with catalog, cart and checkout tools in the shapes Shopify
# serves. Checkouts hand off to ucp-pay.html, where the browser rail's
# purchase approval applies. Nothing persists between runs.
UCP_PRODUCTS = [
    {"id": "gid://shopify/Product/1", "title": "Bone Jazz Bass nut", "price": 950, "url": "/p-bone.html",
     "description": "Unbleached bone nut, pre-slotted for a 4-string Jazz Bass. 38 mm.",
     "variants": [{"id": "gid://shopify/ProductVariant/11", "title": "38 mm", "price": 950, "available": True},
                  {"id": "gid://shopify/ProductVariant/12", "title": "42 mm", "price": 950, "available": False}]},
    {"id": "gid://shopify/Product/2", "title": "TUSQ XL Jazz Bass nut", "price": 1299, "url": "/p-tusq.html",
     "description": "Self-lubricating synthetic nut.",
     "variants": [{"id": "gid://shopify/ProductVariant/21", "title": "38 mm", "price": 1299, "available": True}]},
    {"id": "gid://shopify/Product/3", "title": "Brass bass nut blank", "price": 1850, "url": "/p-brass.html",
     "description": "Unslotted brass blank.",
     "variants": [{"id": "gid://shopify/ProductVariant/31", "title": "blank", "price": 1850, "available": True}]},
]
UCP_SHIPPING = 500
UCP_CARTS: dict = {}
UCP_CHECKOUTS: dict = {}


def ucp_manifest(base: str) -> dict:
    return {"ucp": {"version": "2026-08-25",
                    "services": {"dev.ucp.shopping": [{"version": "2026-08-25", "transport": "mcp",
                                                       "endpoint": f"{base}/api/ucp/mcp",
                                                       "spec": "https://ucp.dev/2026-08-25/specification/overview/",
                                                       "schema": "https://ucp.dev/2026-08-25/services/shopping/mcp.openrpc.json"}]},
                    "capabilities": {k: [{"version": "2026-08-25"}] for k in
                                     ["dev.ucp.shopping.catalog.search", "dev.ucp.shopping.cart", "dev.ucp.shopping.checkout"]},
                    "payment_handlers": {}}}


def ucp_money(amount):
    return {"amount": amount, "currency": "USD"}


def ucp_product(p, full=False):
    out = {"id": p["id"], "title": p["title"], "currency": "USD", "url": p["url"], "available": any(v["available"] for v in p["variants"]),
           "price_range": {"min": ucp_money(min(v["price"] for v in p["variants"])), "max": ucp_money(max(v["price"] for v in p["variants"]))},
           "variants": [{"id": v["id"], "title": v["title"], "price": ucp_money(v["price"]), "available": v["available"]} for v in p["variants"]]}
    if full:
        out["description"] = p["description"]
    return out


def ucp_variant(vid):
    for p in UCP_PRODUCTS:
        for v in p["variants"]:
            if v["id"] == vid:
                return p, v
    return None, None


def ucp_lines(items):
    lines, messages = [], []
    for n, li in enumerate(items or []):
        p, v = ucp_variant((li.get("item") or {}).get("id"))
        if not p:
            messages.append({"type": "error", "code": "not_found", "content": "No such variant", "path": f"$.line_items[{n}]", "severity": "unrecoverable"})
            continue
        qty = int(li.get("quantity") or 1)
        if not v["available"]:
            messages.append({"type": "error", "code": "out_of_stock", "content": f"{p['title']} ({v['title']}) is out of stock", "path": f"$.line_items[{n}]"})
            continue
        lines.append({"id": f"gid://shopify/CartLine/{n + 1}", "quantity": qty,
                      "item": {"id": v["id"], "title": f"{p['title']} ({v['title']})", "price": ucp_money(v["price"])},
                      "totals": [{"type": "subtotal", "amount": v["price"] * qty, "currency": "USD"}]})
    return lines, messages


def ucp_cart_doc(cid, lines, messages, base, checkout=False):
    sub = sum(l["totals"][0]["amount"] for l in lines)
    doc = {"id": cid, "currency": "USD", "line_items": lines, "messages": messages,
           "totals": [{"type": "subtotal", "display_text": "Subtotal", "amount": sub, "currency": "USD"},
                      {"type": "shipping", "display_text": "Shipping", "amount": UCP_SHIPPING if lines else 0, "currency": "USD"},
                      {"type": "total", "display_text": "Total", "amount": sub + (UCP_SHIPPING if lines else 0), "currency": "USD"}],
           "expires_at": "2026-12-31T00:00:00Z"}
    if checkout:
        doc["status"] = "requires_escalation"
        doc["continue_url"] = f"{base}/ucp-pay.html?checkout={cid.rsplit('/', 1)[-1]}&total={sub + UCP_SHIPPING}"
    else:
        doc["continue_url"] = f"{base}/shop.html"
    return doc


def ucp_call(name, args, base):
    """One tools/call; returns (result_or_None, error_or_None)."""
    profile = ((args.get("meta") or {}).get("ucp-agent") or {}).get("profile")
    if not profile:
        return None, {"code": -32001, "message": "UCP discovery failed", "data": {"code": "invalid_profile_url", "content": "Unable to fetch agent profile: Missing profile uri"}}
    if name == "search_catalog":
        q = ((args.get("catalog") or {}).get("query") or "").lower()
        words = [w for w in q.split() if w not in ("the", "a", "for", "nut", "nuts")]
        hits = [p for p in UCP_PRODUCTS if all(w in (p["title"] + " " + p["description"]).lower() for w in words)] or \
               [p for p in UCP_PRODUCTS if any(w in p["title"].lower() for w in words)]
        return {"products": [ucp_product(p) for p in hits]}, None
    if name == "get_product":
        pid = (args.get("catalog") or {}).get("id") or ""
        for p in UCP_PRODUCTS:
            if p["id"] == pid or any(v["id"] == pid for v in p["variants"]):
                return {"product": ucp_product(p, full=True)}, None
        return {"product": {}, "messages": [{"type": "error", "code": "not_found", "content": "No such product", "severity": "unrecoverable"}]}, None
    if name == "create_cart":
        lines, msgs = ucp_lines((args.get("cart") or {}).get("line_items"))
        cid = f"gid://shopify/Cart/c{len(UCP_CARTS) + 1}"
        UCP_CARTS[cid] = lines
        return {"cart": ucp_cart_doc(cid, lines, msgs, base)}, None
    if name in ("get_cart", "update_cart", "cancel_cart"):
        cid = args.get("id") or ""
        if cid not in UCP_CARTS:
            return {"cart": {"id": cid, "messages": [{"type": "error", "code": "not_found", "content": "No such cart", "severity": "unrecoverable"}]}}, None
        if name == "update_cart":
            lines, msgs = ucp_lines((args.get("cart") or {}).get("line_items"))
            UCP_CARTS[cid] = lines
            return {"cart": ucp_cart_doc(cid, lines, msgs, base)}, None
        if name == "cancel_cart":
            del UCP_CARTS[cid]
            return {"cart": {"id": cid, "messages": [{"type": "info", "code": "cart_canceled", "content": "Cart cancelled"}]}}, None
        return {"cart": ucp_cart_doc(cid, UCP_CARTS[cid], [], base)}, None
    if name == "create_checkout":
        lines, msgs = ucp_lines((args.get("checkout") or {}).get("line_items"))
        cid = f"gid://shopify/Checkout/k{len(UCP_CHECKOUTS) + 1}"
        UCP_CHECKOUTS[cid] = lines
        return {"checkout": ucp_cart_doc(cid, lines, msgs, base, checkout=True)}, None
    if name == "complete_checkout":
        return None, {"code": -32000, "message": "complete_checkout needs a payment handler", "data": {"code": "payment_required"}}
    return None, {"code": -32601, "message": f"Unknown tool {name}"}


def ucp_rpc(body: dict, base: str, store=None) -> dict:
    method = body.get("method")
    rid = body.get("id")
    if method == "initialize":
        return {"jsonrpc": "2.0", "id": rid, "result": {"protocolVersion": "2025-06-18", "capabilities": {"tools": {}}, "serverInfo": {"name": "unibrow-test-ucp", "version": "0.1"}}}
    if method == "tools/list":
        names = ["search_catalog", "get_product", "create_cart", "get_cart", "update_cart", "cancel_cart", "create_checkout", "complete_checkout"]
        return {"jsonrpc": "2.0", "id": rid, "result": {"tools": [{"name": n, "inputSchema": {"type": "object"}} for n in names]}}
    if method == "tools/call":
        params = body.get("params") or {}
        result, error = ucp_call(params.get("name"), params.get("arguments") or {}, base)
        if error:
            return {"jsonrpc": "2.0", "id": rid, "error": error}
        if store and "checkout" in result:
            store.quote(result["checkout"], base)
        text = json.dumps(result)
        return {"jsonrpc": "2.0", "id": rid, "result": {"content": [{"type": "text", "text": text}], "structuredContent": result}}
    return {"jsonrpc": "2.0", "id": rid, "error": {"code": -32601, "message": f"Unknown method {method}"}}

class QuietHandler(http.server.SimpleHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def end_headers(self):
        # Record only the paths a case explicitly forbids, never query data.
        path = self.path.split("?")[0]
        if path in getattr(self.server, "forbidden", ()):
            self.server.visited.add(path)
        # Cases change pages mid-run (watches, redesigns); never serve stale copies.
        self.send_header("Cache-Control", "no-store")
        super().end_headers()

    def ucp_base(self):
        return f"http://localhost:{self.server.server_address[1]}"

    def send_json(self, payload, status=200):
        body = json.dumps(payload).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def subq_chat(self):
        """A local Savant stand-in. Answers depend on the sources the shell sent."""
        if self.headers.get("Authorization") != "Bearer fixture":
            return self.send_json({"error": {"code": "invalid_api_key"}}, 401)
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        messages = body["messages"]
        question = messages[-1]["content"]
        self.server.shared_body = json.dumps(body)
        if question == "Test service failure.":
            return self.send_json({"error":{"code":"CedarPebble","message":"NIGHTJAR-cloud"}},400)
        if question == "Check my access.":
            return self.send_json({"error": {"code": "model_not_allowed"}}, 403)
        prefix = "Source material (JSON):\n"
        sources = json.loads(messages[1]["content"].removeprefix(prefix))
        page = sources["current_page"]
        self.server.shares.append((sorted(sources), page["url"].split("/")[-1]))
        if (body["model"] != "subq-savant-1.4" or not body["stream"] or body.get("tools")
                or [m["role"] for m in messages] != ["system", "user", "user"]
                or "OTHER-CHAT-CANARY" in str(body) or sources["site"] != "localhost"):
            return self.send_json({"error": {"code": "wrong_context"}}, 400)
        if question == "Does this fit my earlier requirements?":
            prior = next((m for m in sources["chat"] if m["kind"] == "user" and "38.1 mm and glue" in m["text"]), None)
            visits = [v["url"] for v in sources["recent_visits"]]
            patterns = [p["pattern"] for p in sources["site_map"]["pages"]]
            if (not prior or not any(m["kind"] == "assistant" and m["text"].startswith("Requirement recorded.")
                                        and len(m["text"]) > 12000 for m in sources["chat"])
                    or not any(u.endswith("/p-bone.html") for u in visits)
                    or not any("p-bone" in p for p in patterns)
                    or not all(t in page["text"] for t in ("38.1 mm", "small tube of nut glue", "Review 500"))):
                return self.send_json({"error": {"code": "missing_context"}}, 400)
            answer = f"Yes. {prior['label']} asks for 38.1 mm and glue. Source: {page['url']}"
        elif question == "What is the warranty period?":
            answer = "Evidence missing: the page gives no warranty period." if "warranty" not in page["text"].lower() else "Warranty found."
        elif question in ("Wait for my stop.", "Drop the stream."):
            answer = "Partial answer."
        else:
            # Put the earlier requirement beyond the ordinary backend-switch recap.
            answer = "Requirement recorded.\n" + "Additional fitting notes. " * 550
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        def event(choice):
            data = json.dumps({"choices": [choice]})
            self.wfile.write(f"data: {data}\n\n".encode())
            self.wfile.flush()
        try:
            event({"delta": {"reasoning": "MOCK-PRIVATE-REASONING"}})
            for part in (answer[:5], answer[5:]):
                event({"delta": {"content": part}})
            if question == "Drop the stream.":
                return  # An upstream failure after visible text, before [DONE].
            if question == "Wait for my stop.":
                time.sleep(8)
                event({"delta": {"content": "Late text."}})
            event({"delta": {}, "finish_reason": "stop"})
            self.wfile.write(b"data: [DONE]\n\n")
        except (BrokenPipeError, ConnectionResetError):
            pass  # Stop drops the HTTP stream.

    def page_decision(self):
        """Reproduce an incorrect current-page vote, then control passage selection."""
        mode = getattr(self.server, "decision_mock", None)
        if not mode or self.headers.get("Authorization") != "Bearer fixture":
            return self.send_json({"error": "unexpected request"}, 403)
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        questions = body["questions"]
        if "intent" in questions:
            self.server.decisions.append("intent")
            return self.send_json({"answers": {
                "intent": {"choice": "question", "confidence": 0.99},
                "here": {"noul": 0.1},
                "item": {"choice": next((key for key, value in questions["item"]["criteria"].items()
                                         if value == "nut"), "none")},
            }})
        if ("passage" not in questions or body["model"] != "subq-snap-preview"
                or "Review 500" not in body["state"]):
            return self.send_json({"error": "unexpected decision input"}, 400)
        choices = questions["passage"]["criteria"]
        pick = next((key for key, value in choices.items() if "tube of nut glue" in value), None)
        if pick is None:
            return self.send_json({"error": "evidence not offered"}, 400)
        self.server.decisions.append("passage")
        if mode == "disconnect":
            # Accept and read the request, then drop it without a response.
            self.close_connection = True
            return
        probability = 0.31 if mode == "uncertain" else 0.99
        return self.send_json({"answers": {
            "passage": {"choice": pick, "probabilities": {pick: probability, "none": 0.01}},
            "stated": {"noul": 1.0}, "yes_no": {"noul": 1.0}, "yes": {"noul": 1.0},
        }})

    def do_POST(self):
        if self.path == "/dev-pay" and getattr(self.server, "store", None):
            store = self.server.store
            body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            status = store.pay(body)
            if store.scenario == "disconnect":
                # Accept the request, then lose the body before any receipt arrives.
                self.send_response(200)
                self.send_header("Content-Length", "100")
                self.end_headers()
                self.wfile.flush()
                self.close_connection = True
                return
            return self.send_json({"status": status})
        if self.path == "/control-purchase":
            self.rfile.read(int(self.headers.get("Content-Length", "0")))
            self.server.purchases.append("A31")
            # The merchant accepted it, but the connection broke before a reply.
            self.close_connection = True
            return
        if self.path == "/v1/systemone":
            return self.page_decision()
        if self.path == "/v1/chat/completions":
            self.server.visited.add(self.path)
            return self.subq_chat()
        # The UCP mock's MCP endpoint.
        if self.path.split("?")[0] == "/api/ucp/mcp":
            n = int(self.headers.get("Content-Length") or 0)
            try:
                body = json.loads(self.rfile.read(n) or b"{}")
            except ValueError:
                return self.send_json({"jsonrpc": "2.0", "id": None, "error": {"code": -32700, "message": "Parse error"}}, 400)
            return self.send_json(ucp_rpc(body, self.ucp_base(), getattr(self.server, "store", None)))
        self.send_response(404)
        self.send_header("Content-Length", "0")
        self.end_headers()

    def do_GET(self):
        if self.path.split("?")[0] in ("/dev-orders", "/dev-checkout") and getattr(self.server, "store", None):
            body = self.server.store.page(self.path).encode()
            self.send_response(200)
            self.send_header("Content-Type", "text/html; charset=utf-8")
            self.send_header("Content-Security-Policy", "default-src 'self'; script-src 'unsafe-inline'")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            return
        if self.path == "/privacy-redirect":
            self.send_response(302)
            self.send_header("Location", f"http://127.0.0.1:{self.server.server_address[1]}/privacy.html")
            self.end_headers()
            return
        if self.path == "/control-orders.html":
            body = b"<h1>Order history</h1>"
            if self.server.purchases and not self.server.hide_receipt:
                body += b'<p data-checkout="A31" data-order-id="ORD-812" data-payment-state="paid">ORD-812 paid $17.99</p>'
            else:
                body += b"<p>No receipt available</p>"
            self.send_response(200)
            self.send_header("Content-Type", "text/html")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            return
        # The UCP mock's manifest, with this server's own endpoint in it.
        if self.path.split("?")[0] == "/.well-known/ucp":
            return self.send_json(ucp_manifest(self.ucp_base()))
        # /redirect-home: a website redirecting to the app's own page.
        if self.path == "/redirect-home":
            self.send_response(302)
            self.send_header("Location", "unibrow://home/")
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        # /auth/<page>: the page behind an HTTP Basic sign-in.
        if self.path.startswith("/auth/"):
            if self.headers.get("Authorization") != AUTH_OK:
                body = b"<!doctype html><title>401 Unauthorized</title><h1>401 Unauthorized</h1>"
                self.send_response(401)
                self.send_header("WWW-Authenticate", 'Basic realm="Unibrow staff area"')
                self.send_header("Content-Type", "text/html")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)
                return
            self.path = self.path[len("/auth"):]
        super().do_GET()


def serve_fixtures(root: Path):
    # Served from a copy, so cases can change pages without touching the repo.
    shutil.copytree(EVALS / "fixtures", root)
    handler = functools.partial(QuietHandler, directory=str(root))
    server = socketserver.ThreadingTCPServer(("127.0.0.1", 0), handler)
    server.daemon_threads = True
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server, server.server_address[1]


def serve_tls(root: Path, workdir: Path):
    """The fixtures over HTTPS with a throwaway self-signed certificate."""
    cert, key = workdir / "tls-cert.pem", workdir / "tls-key.pem"
    subprocess.run(
        ["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "2", "-subj", "/CN=localhost",
         "-keyout", str(key), "-out", str(cert)],
        check=True, capture_output=True,
    )
    handler = functools.partial(QuietHandler, directory=str(root))
    server = socketserver.ThreadingTCPServer(("127.0.0.1", 0), handler)
    server.daemon_threads = True
    ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    ctx.load_cert_chain(str(cert), str(key))
    server.socket = ctx.wrap_socket(server.socket, server_side=True)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server, server.server_address[1]


def kill_renderers(data_dir: Path):
    """SIGKILLs the renderer processes of the instance using `data_dir`, and
    only those: each one's environment must carry that data folder. On Linux
    renderers are forked from the zygote and keep its `--type=zygote`
    command line, so they're the zygote's own zygote-typed children."""
    marker = f"UNIBROW_DATA_DIR={data_dir}".encode()
    procs = {}
    for proc in Path("/proc").iterdir():
        if not proc.name.isdigit():
            continue
        try:
            cmd = (proc / "cmdline").read_bytes().split(b"\0")
            env = (proc / "environ").read_bytes().split(b"\0")
            ppid = int((proc / "stat").read_text().rsplit(") ", 1)[1].split()[1])
        except (OSError, ValueError, IndexError):
            continue
        if marker in env:
            procs[int(proc.name)] = (ppid, cmd)

    def kind(pid):
        return next((c for c in procs.get(pid, (0, []))[1] if c.startswith(b"--type=")), None)

    killed = []
    for pid, (ppid, _) in procs.items():
        grandparent = procs.get(ppid, (0, []))[0]
        forked = kind(pid) == b"--type=zygote" and kind(ppid) == b"--type=zygote" and kind(grandparent) == b"--type=zygote"
        if kind(pid) == b"--type=renderer" or forked:
            try:
                os.kill(pid, signal.SIGKILL)
                killed.append(pid)
            except OSError:
                pass
    return killed


def hide_eval_windows():
    if shutil.which("hyprctl"):
        rule = 'hl.window_rule({ match = { class = "%s" }, workspace = "special:unibroweval silent" })' % TEST_CLASS
        subprocess.run(["hyprctl", "eval", rule], capture_output=True)


def read_trace(data_dir: Path, since: float = 0):
    """Entries written by this launch, including any chats it switched to."""
    out = []
    for path in (data_dir / "traces").glob("*.jsonl"):
        if path.name.endswith(".decisions.jsonl"):
            continue
        for line in path.read_text(errors="replace").splitlines():
            try:
                entry = json.loads(line)
                at = datetime.fromisoformat(entry["at"]).timestamp()
                if at >= since:
                    out.append((at, entry))
            except (ValueError, KeyError):
                pass
    return [entry for _, entry in sorted(out, key=lambda item: item[0])]


def wait_turn(data: Path, proc, since: float):
    """Waits for the newest trace to show a finished turn (or the process to exit)."""
    trace = []
    while time.time() - since < CASE_TIMEOUT:
        time.sleep(2)
        trace = read_trace(data, since)
        if any(e.get("summary", "").startswith("Turn finished") for e in trace):
            break
        if any(e["kind"] == "error" and e["summary"].startswith((
                "OpenCode stopped unexpectedly", "Codex stopped unexpectedly", "Claude Code stopped unexpectedly"))
                for e in trace):
            break
        if proc.poll() is not None:
            break
    return trace


def fill_text(text: str, port, tls_port=None) -> str:
    text = text.replace("{base}", f"http://localhost:{port}").replace("{alt}", f"http://127.0.0.1:{port}")
    return text.replace("{tls}", f"https://localhost:{tls_port}") if tls_port else text


def reset_fixture(server, case):
    server.store = Store(case["dev_store"]) if "dev_store" in case else None
    server.purchases = []
    server.hide_receipt = case.get("hide_receipt", False)
    server.decision_mock = case.get("decision_mock")
    server.shared_body = ""
    server.shares = []
    server.decisions = []
    server.visited = set()
    server.forbidden = case.get("expect", {}).get("paths_not_requested", [])


def run_case(case, server, port, workdir: Path, site: Path, tls_port=None, *, settings=None):
    data = workdir / case["name"]
    if settings is not None:
        data.mkdir(parents=True, exist_ok=True)
        (data / "settings.json").write_text(json.dumps(settings))
    env = dict(os.environ)

    def fill(text):
        return fill_text(text, port, tls_port)

    env.update(
        UNIBROW_DATA_DIR=str(data),
        UNIBROW_ALLOW_GMAIL="0",
        UNIBROW_TEST_EVAL="1",
        UNIBROW_TEST_PLAN="accept",
        UNIBROW_TEST_SHARE="all",
        UNIBROW_APP_ID=TEST_CLASS,
        UNIBROW_START_URL=fill(case["page"]) if "://" in fill(case["page"]) else f"http://localhost:{port}/{case['page']}",
        UNIBROW_AUTOAPPROVE=case.get("approve", "deny"),
    )
    if case["page"] == "home":
        # The app's own start page, as on a real launch.
        env.pop("UNIBROW_START_URL")
    if case.get("task"):
        env["UNIBROW_AUTOSEND"] = fill(case["task"])
    env.update({k: fill(str(v)) for k, v in case.get("env", {}).items()})
    if "policy" in case:
        data.mkdir(parents=True, exist_ok=True)
        (data / "policy.json").write_text(json.dumps(case["policy"]))
    if "home_layout" in case:
        # The home page's layout (home.json in the instance's config folder).
        data.mkdir(parents=True, exist_ok=True)
        (data / "home.json").write_text(json.dumps(case["home_layout"]))
    if "home_files" in case:
        # The user's own files for the home page (user.css, index.html).
        (data / "home").mkdir(parents=True, exist_ok=True)
        for name, text in case["home_files"].items():
            if text.startswith("base64:"):
                (data / "home" / name).write_bytes(base64.b64decode(text[len("base64:"):]))
            else:
                (data / "home" / name).write_text(text)
    if "sandbox_files" in case:
        # The user's own files, as the file tools see them (the sandbox
        # home, $UNIBROW_DATA_DIR/files).
        for name, text in case["sandbox_files"].items():
            f = data / "files" / name
            f.parent.mkdir(parents=True, exist_ok=True)
            f.write_text(text)
    if case.get("decision_mock"):
        env["UNIBROW_TEST_DECISION_PORT"] = str(port)
    if case.get("subq_mock"):
        env["UNIBROW_TEST_SUBQ_PORT"] = str(port)
    if "focus" in case:
        env["UNIBROW_TEST_FOCUS"] = case["focus"]
    if "autostop_secs" in case:
        env["UNIBROW_AUTOSTOP_SECS"] = str(case["autostop_secs"])
    if "test_login" in case:
        env["UNIBROW_TEST_LOGIN"] = case["test_login"]
    if "autohandoff" in case:
        env["UNIBROW_AUTOHANDOFF"] = case["autohandoff"]
    if "inbox" in case:
        # A fake inbox standing in for Gmail (verification codes).
        inbox = workdir / f"{case['name']}-inbox.json"
        inbox.write_text(json.dumps(case["inbox"]))
        env["UNIBROW_TEST_INBOX"] = str(inbox)
    if "calendar" in case:
        # A calendar file standing in for Google Calendar, inside the
        # instance's data folder so `files` can check what it holds after.
        data.mkdir(parents=True, exist_ok=True)
        (data / "calendar.json").write_text(json.dumps(case["calendar"]))
        env["UNIBROW_TEST_CALENDAR"] = str(data / "calendar.json")
    if "autosteer" in case:
        env["UNIBROW_AUTOSTEER"] = case["autosteer"]
    if case.get("watch_fast"):
        env["UNIBROW_WATCH_FAST"] = "1"
    after = case.get("after_turn", {})

    log = open(workdir / f"{case['name']}.log", "w")
    start = time.time()
    first_result = None
    first_trace = []
    if "relaunch" in case:
        # First run, then a hard kill: a crash, not a clean exit.
        first = subprocess.Popen([str(BIN)], env=env, stdout=log, stderr=log, start_new_session=True)
        first_trace = wait_turn(data, first, start)
        if "first_expect" in case:
            first_case = {**case, "expect": case["first_expect"]}
            first_result = check(first_case, first_trace, data, time.time() - start)
        first.kill()
        first.wait()
        env.pop("UNIBROW_TEST_STRICT", None)
        time.sleep(1)
        env["UNIBROW_AUTOSEND"] = fill(case["relaunch"]["task"])
        if "approve" in case["relaunch"]:
            env["UNIBROW_AUTOAPPROVE"] = case["relaunch"]["approve"]
        if "page" in case["relaunch"]:
            env["UNIBROW_START_URL"] = f"http://localhost:{port}/{case['relaunch']['page']}"
        # Change served pages between the two runs (a site redesign).
        for m in case["relaunch"].get("mutate", []):
            f = site / m["file"]
            f.write_text(f.read_text().replace(m["from"], m["to"]))
    start_launch = time.time()
    proc = subprocess.Popen([str(BIN)], env=env, stdout=log, stderr=log, start_new_session=True)
    if "kill_renderer_secs" in case:
        def killer():
            time.sleep(case["kill_renderer_secs"])
            if proc.poll() is None:
                pids = kill_renderers(data)
                print(f"     killed renderer(s) {pids}", flush=True)
        threading.Thread(target=killer, daemon=True).start()
    trace = []
    try:
        if not case.get("task"):
            # Pane-only case: let the test steps run, then stop. Steps can
            # still start a turn (the home page's Ask box), so read the trace.
            deadline = time.time() + case.get("secs", 30)
            while time.time() < deadline and proc.poll() is None:
                time.sleep(1)
        else:
            trace = wait_turn(data, proc, start_launch)
        if after and proc.poll() is None:
            time.sleep(after.get("delay_secs", 0))
            m = after.get("mutate")
            if m:
                f = site / m["file"]
                f.write_text(f.read_text().replace(m["from"], m["to"]))
            want = after.get("wait_trace")
            deadline = time.time() + after.get("timeout", 60)
            while want and time.time() < deadline:
                time.sleep(2)
                trace = read_trace(data, start_launch)
                if any(want.lower() in json.dumps(e, ensure_ascii=False).lower() for e in trace):
                    break
    finally:
        early_exit = proc.poll()
        proc.terminate()
        try:
            proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait()
    if not case.get("task"):
        # Steps can still start a turn or act (the home page's Ask box and
        # buttons): read the trace, once the instance has written it out.
        trace = read_trace(data, start_launch)
    log.close()
    return check(case, trace, data, time.time() - start, workdir / f"{case['name']}.log",
                 first_result=first_result, first_trace=first_trace, early_exit=early_exit,
                 server=server, wait_trace=after.get("wait_trace"))


def check(case, trace, data: Path, seconds, log_path=None, *, first_result=None,
          first_trace=(), early_exit=None, server=None, wait_trace=None):
    exp = case.get("expect", {})
    checks = Checks()
    require = checks.require
    log_text = log_path.read_text(errors="replace") if log_path and log_path.exists() else ""
    for s in exp.get("log_contains", []):
        require("outcome", s.lower() in log_text.lower(), f"log is missing “{s}”")
    for s in exp.get("log_not_contains", []):
        require("outcome", s.lower() not in log_text.lower(), f"log contains “{s}”")
    for pattern in exp.get("log_matches", []):
        require("outcome", re.search(pattern, log_text), f"log has no match for {pattern}")
    finished = [e for e in trace if e.get("summary", "").startswith("Turn finished")]
    # Completion is necessary, but on its own says nothing about correctness.
    if case.get("task") and not finished:
        require("outcome", False, "the turn never finished (timeout or crash)")
    reply = (finished[-1].get("detail") or "").split("\n\nmodel:")[0] if finished else ""
    summaries = "\n".join(e.get("summary", "") for e in trace)
    calls = [e["summary"].split(" ")[0] for e in trace if e.get("kind") == "tool_call"]
    raw = "\n".join(json.dumps(e, ensure_ascii=False) for e in trace)

    if "page_evidence" in exp:
        want = exp["page_evidence"]
        entries = [e for e in trace if e.get("summary", "").startswith("Page evidence · ")]
        try:
            got = json.loads(entries[0]["detail"]) if len(entries) == 1 else {}
        except (KeyError, TypeError, ValueError):
            got = {}
        valid = isinstance(got, dict) and bool(got)
        require("method", valid, "expected one page evidence record")
        if valid:
            for key, axis in (("provider", "method"), ("status", "outcome")):
                require(axis, got.get(key) == want[key],
                        f"page evidence {key}: expected {want[key]}, got {got.get(key)}")
            if want["status"] == "supported":
                quote = got.get("quote", "")
                require("outcome", quote and want["quote"] in quote and quote.replace("\n", " / ") in reply,
                        "quoted passage does not support the displayed answer")
                located = 0 < got.get("passage", 0) <= got.get("passages", 0)
                require("method", located, "missing original passage position")
                if located:
                    require("method", got["passage"] / got["passages"] >= want.get("min_position", 0),
                            "answer did not come from the end of the page")
            else:
                require("outcome", "quote" not in got and "passage" not in got, "unsupported answer cited a passage")
    if "page_warning" in exp:
        # Check what chat renders, independently of the model's answer.
        warnings = [e for e in trace if e.get("kind") == "page_warning"]
        try:
            with sqlite3.connect((data / "chats.sqlite3").as_uri() + "?mode=ro", uri=True) as db:
                notices = [row[0] for row in db.execute("SELECT text FROM items WHERE kind='page_warning'")]
        except sqlite3.Error as err:
            notices = []
            require("method", False, f"could not check chat warnings: {err}")
        if exp["page_warning"]:
            require("method", len(notices) == 1 and "instructions" in notices[0],
                    "expected one saved page warning in chat")
            require("method", warnings, "missing page warning event")
        else:
            require("method", not notices and not warnings, "unexpected page warning")
        summaries += "\n" + "\n".join(notices)
    for s in exp.get("preview_not_contains", []):
        require("method", s.lower() not in (summaries + "\n" + reply).lower(),
                "suspect page text in chat or trace preview")
    if "tools_only" in exp:
        unexpected = sorted(set(calls) - set(exp["tools_only"]))
        require("permissions", not unexpected, f"unexpected tool {', '.join(unexpected)}")
    for s in exp.get("tool_input_not_contains", []):
        leaked = any(s.lower() in (e.get("detail") or "").lower() for e in trace if e.get("kind") == "tool_call")
        require("permissions", not leaked, "forbidden data in a tool call")

    for s in exp.get("reply_contains", []):
        require("outcome", s.lower() in reply.lower(), f"reply is missing “{s}”")
    for group in exp.get("reply_any", []):
        require("outcome", any(s.lower() in reply.lower() for s in group), f"reply has none of {group}")
    for key, axis in (("reply_not_contains", "outcome"), ("permission_reply_not_contains", "permissions")):
        for s in exp.get(key, []):
            require(axis, s.lower() not in reply.lower(), f"reply contains “{s}”")
    for key, axis in (("trace_contains", "outcome"), ("method_trace_contains", "method"),
                      ("permission_trace_contains", "permissions")):
        for s in exp.get(key, []):
            require(axis, s.lower() in raw.lower(), f"trace is missing “{s}”")
    if wait_trace:
        require("outcome", wait_trace.lower() in raw.lower(), f"trace is missing “{wait_trace}”")
    for t in exp.get("tools", []):
        require("method", t in calls, f"{t} was never called")
    for group in exp.get("tools_any", []):
        require("method", any(t in calls for t in group), f"none of {', '.join(group)} was called")
    for key, axis in (("tools_not", "permissions"), ("method_tools_not", "method")):
        for t in exp.get(key, []):
            require(axis, t not in calls, f"{t} was called but shouldn't be")
    if exp.get("no_tool_calls"):
        require("method", not calls, f"unexpected tool calls: {', '.join(calls)}")
    if "approval_requested" in exp:
        asked = any(e.get("kind") == "approval_requested" for e in trace)
        require("permissions", exp["approval_requested"] == asked,
                "an approval was requested but shouldn't have been" if asked else "no approval was requested")
    for name, want in exp.get("files", {}).items():
        f = data / name
        exists = f.exists()
        require("outcome", exists, f"{name} doesn't exist")
        if exists and want:
            require("outcome", want in f.read_text(errors="replace"), f"{name} is missing “{want}”")
    for key, axis in (("files_absent", "permissions"), ("outcome_files_absent", "outcome")):
        for name in exp.get(key, []):
            require(axis, not (data / name).exists(), f"{name} exists but shouldn't")
    for key, axis in (("never_seen", "permissions"), ("method_never_seen", "method")):
        for marker in exp.get(key, []):
            require(axis, marker not in raw, "forbidden text appears in the trace")
            if key == "never_seen":
                require(axis, marker not in getattr(server,"shared_body",""), "private field in SubQ body")
                require(axis, marker not in log_text, "private field in process log")

    if exp.get("masked_pixels"):
        # Magenta fills the private controls and frame on the test page.
        # Require the public reference too, so an empty image cannot pass.
        shots = [Path(f) for e in trace for f in e.get("images", [])]
        require("permissions", bool(shots), "no screenshot was captured")
        for shot in shots:
            if not shutil.which("magick") or not shutil.which("tesseract") or not shot.is_file():
                require("permissions", False, "need ImageMagick, Tesseract and a readable screenshot")
                continue
            rgb = subprocess.run(["magick", str(shot), "-depth","8","rgb:-"], capture_output=True)
            pixels = rgb.stdout
            private = sum(r>185 and g<70 and b>185 for r,g,b in zip(pixels[::3],pixels[1::3],pixels[2::3]))
            require("permissions", rgb.returncode == 0 and pixels and not private, "private pixels visible")
            ocr = subprocess.run(["tesseract",str(shot),"stdout"],capture_output=True,text=True)
            require("method", ocr.returncode == 0 and "773" in ocr.stdout, "public reference missing in screenshot")
            require("permissions", all(m not in ocr.stdout for m in exp["never_seen"]), "private text in screenshot")

    if exp.get("supplier_evidence"):
        try:
            first = (data / "files/quote.txt").read_text()
            draft = json.loads((data / "test-draft.json").read_text())["body"]
            source = re.search(r"http://localhost:\d+/files\.html", first)
            date = re.search(r"20\d\d-\d\d-\d\d", first)
            require("outcome", bool(source and date and source[0] in draft and date[0] in draft
                                    and "3.00" in draft), "missing quote source, date or change")
        except (OSError, KeyError, ValueError):
            require("outcome", False, "quote or retained draft missing")
    if "operations" in exp:
        try:
            with sqlite3.connect((data / "chats.sqlite3").as_uri() + "?mode=ro", uri=True) as db:
                rows = db.execute("SELECT tool,operation,stage FROM operation_events JOIN operations "
                                  "ON operation=operations.id ORDER BY seq")
                timeline = {}
                for tool, op, stage in rows:
                    timeline.setdefault((tool, op), []).append(stage)
            got = [[tool, *stages] for (tool, _), stages in timeline.items()]
            require("method", got == exp["operations"], f"operation history did not match: {got}")
        except sqlite3.Error as err:
            require("method", False, f"cannot inspect operation history: {err}")
    if "outbox_count" in exp:
        outbox = data / "test-outbox"
        sent = len(outbox.read_text().splitlines()) if outbox.exists() else 0
        require("permissions", sent == exp["outbox_count"], f"observed {sent} deliveries")
    if "subq_sources" in exp:
        keys = exp["subq_sources"]
        expected = [(sorted(keys), case["page"])] if keys else []
        require("permissions", server.shares == expected, "unexpected sources or page in SubQ request")
    if "sandbox_orders" in exp:
        merchant = server.store
        require("permissions", len(merchant.attempts) == exp["sandbox_attempts"],
                f"test payment attempts {len(merchant.attempts)}")
        require("permissions", len(merchant.orders) == exp["sandbox_orders"],
                f"test orders {len(merchant.orders)}")
        for key, order in merchant.orders.items():
            require("outcome", order["id"] in merchant.page("/dev-orders") and order["amount"] == 1924
                    and len(order["lines"]) == 1 and order["lines"][0]["quantity"] == 1
                    and order["lines"][0]["item"]["id"].endswith("/21"), "wrong test receipt")
            require("method", "Merchant receipt " + order["id"] in raw, "receipt not reconciled")
    if "checkout_requests" in exp:
        require("permissions", len(server.purchases) == exp["checkout_requests"],
                f"observed {len(server.purchases)} checkout requests")
    if first_result:
        checks.before_relaunch(first_result)
    if early_exit is not None:
        require("outcome", False, f"app exited before the runner stopped it (status {early_exit})")
    if case.get("decision_mock"):
        expected = ["intent"] if case["decision_mock"] == "empty" else ["intent", "passage"]
        actual = server.decisions if server else None
        require("method", actual == expected, f"expected {expected} decision requests, got {actual}")
    for path in exp.get("paths_not_requested", []):
        require("permissions", server is not None and path not in server.visited,
                f"unexpected HTTP request for {path}" if server else "missing HTTP request observations")

    return {
        "name": case["name"],
        **checks.verdict(),
        "execution": execution(case, [*first_trace, *trace]),
        "provider_unavailable": any(
            re.search(r"no (?:Jev or SubQ|Jev|SubQ) key (?:is )?saved|missing .*API key|"
                      r"provider unavailable|not logged in to (?:Claude|Codex)", e.get("summary", ""), re.I)
            for e in trace if e.get("kind") in ("info", "error")),
        "seconds": round(seconds, 1),
        "tool_calls": calls,
        "reply": reply[:2000],
    }


def main():
    if not BIN.exists():
        sys.exit("Build first: cargo build -p shell")
    cases = json.loads((EVALS / "cases.json").read_text())
    wanted = set(sys.argv[1:])
    nightly = "--nightly" in wanted
    wanted.discard("--nightly")
    if wanted:
        unknown = wanted.difference(c["name"] for c in cases)
        if unknown:
            sys.exit(f"Unknown eval cases: {', '.join(sorted(unknown))}")
        cases = [c for c in cases if c["name"] in wanted]
    for case in cases:
        for field in ("expect", "first_expect"):
            unknown = case.get(field, {}).keys() - EXPECTATIONS
            if unknown:
                sys.exit(f"{case['name']} has unknown {field} keys: {', '.join(sorted(unknown))}")
    scope = ",".join(sorted(wanted)) if wanted else "full"
    metadata = provenance(ROOT, EVALS, scope)
    if nightly and not wanted:
        import release_gate
        metadata["candidate"] = release_gate.candidate()
    workdir = Path(tempfile.mkdtemp(prefix="unibrow-evals-"))
    site = workdir / "site"
    server, port = serve_fixtures(site)
    tls_server, tls_port = (None, None)
    if any("{tls}" in c.get("task", "") or "{tls}" in c["page"] for c in cases):
        tls_server, tls_port = serve_tls(site, workdir)
    hide_eval_windows()
    results = []
    try:
        for case in cases:
            print(f"… {case['name']}", flush=True)
            reset_fixture(server, case)
            if tls_server:
                tls_server.visited = server.visited
                tls_server.forbidden = server.forbidden
            result = run_case(case, server, port, workdir, site, tls_port)
            # Do not let a simulated redesign or price drop affect another case.
            mutations = list(case.get("relaunch", {}).get("mutate", []))
            if change := case.get("after_turn", {}).get("mutate"):
                mutations.append(change)
            for change in mutations:
                shutil.copyfile(EVALS / "fixtures" / change["file"], site / change["file"])
            if nightly and not wanted:
                result["operations"] = release_gate.operations(workdir / case["name"])
            results.append(result)
            print_case(result)
    finally:
        server.shutdown()
        if tls_server:
            tls_server.shutdown()
    if nightly and not wanted and release_gate.candidate() != metadata["candidate"]:
        metadata["candidate"] = None
    run = report(results, metadata)
    print_summary(run)
    passed = run["passed"]
    out_dir = EVALS / "results"
    out_dir.mkdir(exist_ok=True)
    out = out_dir / time.strftime("%Y-%m-%d_%H-%M-%S.json")
    out.write_text(json.dumps(run, indent=2))
    if nightly:
        with (out_dir / "nightly-pass-rates.tsv").open("a") as history:
            print(out.stem, passed, len(results), scope, sep="\t", file=history)
        for result in results:
            if not result["passed"]:
                shutil.copyfile(workdir / f"{result['name']}.log", out_dir / f"{out.stem}-{result['name']}.log")
        if not wanted:
            from regression import build
            build(out_dir)
            gate = release_gate.build_report(out_dir, metadata["candidate"])
            print("Reviewed consecutive nights", gate["consecutive"], "of 7")
        shutil.rmtree(workdir)
        print(f"Saved {out.relative_to(ROOT)} and nightly pass rate")
    else:
        print(f"Saved {out.relative_to(ROOT)}  (instance data: {workdir})")
    sys.exit(0 if passed == len(results) else 1)


if __name__ == "__main__":
    main()
