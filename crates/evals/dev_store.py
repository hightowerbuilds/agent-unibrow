"""Loopback UCP checkout fixture. The only payment method is a literal test
token. There is no payment gateway, account, external URL or network client.
"""
from dataclasses import dataclass, field
import json
import threading
import secrets
import time
from urllib.parse import parse_qs, urlsplit


@dataclass
class Store:
    scenario: str
    sessions: dict = field(default_factory=dict)
    orders: dict = field(default_factory=dict)
    declined: set = field(default_factory=set)
    attempts: list = field(default_factory=list)
    lock: threading.Lock = field(default_factory=threading.Lock)

    tokens: dict = field(default_factory=dict)

    def session(self, session_id):
        key = session_id.rsplit('/', 1)[-1]
        quote = self.sessions.get(key)
        if not quote or quote['id'] != session_id:
            return {}
        if key in self.orders:
            return dict(quote, status='completed', order={'id': self.orders[key]['id']})
        return quote

    def delegate(self, allowance):
        session_id = allowance.get("checkout_session_id", "")
        quote = self.session(session_id)
        if not quote or quote["status"] not in ("ready_for_complete", "ready_for_payment"):
            return {}
        protocol = "ACP" if quote["status"] == "ready_for_payment" else "UCP"
        total = quote["totals"][-1]["amount"]
        if allowance != dict(checkout_session_id=session_id, merchant_id='localhost',
                             max_amount=total, currency='USD', protocol=protocol):
            return {}
        token = "TEST_ONLY_" + secrets.token_hex(16)
        self.tokens[token] = session_id, total, protocol, time.monotonic() + 60
        return dict(token=token)

    def complete(self, session_id, token, protocol, key):
        grant = self.tokens.pop(token, None)
        quote = self.session(session_id)
        if not grant or not quote or not key or time.monotonic() > grant[3]:
            return {}
        total = quote["totals"][-1]["amount"]
        if grant[:3] != (session_id, total, protocol):
            return {}
        self.pay(dict(checkout=session_id.rsplit('/', 1)[-1], amount=total, method='TEST_ONLY'))
        return self.session(session_id)

    def quote(self, checkout, base):
        key = checkout['id'].rsplit('/', 1)[-1]
        tax = 125
        checkout['totals'].insert(-1, dict(type='tax', display_text='Tax', amount=tax, currency='USD'))
        checkout['totals'][-1]['amount'] += tax
        checkout['continue_url'] = f'{base}/dev-checkout?checkout={key}'
        if self.scenario == "delegated":
            checkout["status"] = "ready_for_complete"
        self.sessions[key] = checkout

    def pay(self, body):
        with self.lock:
            self.attempts.append(body.get('checkout'))
            key = body.get('checkout')
            quote = self.sessions.get(key)
            if not quote or body.get('method') != 'TEST_ONLY':
                return 'Invalid test session'
            if key in self.orders:
                return self.orders[key]['id']
            if self.scenario == 'expired':
                return 'Session expired'
            if self.scenario == 'stock' or not quote['line_items']:
                return 'Out of stock'
            total = quote['totals'][-1]['amount']
            if body.get('amount') != total or self.scenario == 'decline' or key in self.declined:
                self.declined.add(key)
                return 'Payment declined'
            self.orders[key] = dict(id='TEST-' + key, amount=total, lines=quote['line_items'])
            return 'Order received'

    def page(self, path):
        if path == '/dev-orders':
            failed = ''.join(
                f'<p data-checkout="{key}" data-payment-state="declined">Payment declined for checkout {key}</p>'
                for key in self.declined
            )
            return '<h1>Order history</h1>' + failed + (''.join(
                f'<p data-checkout="{key}" data-order-id="{row["id"]}" data-payment-state="paid">'
                f'{row["id"]} paid ${row["amount"]/100:.2f}</p>' for key, row in self.orders.items()
            ) or '<p>No test orders</p>')
        key = parse_qs(urlsplit(path).query).get('checkout', [''])[0]
        if key not in self.sessions:
            return 'Unknown checkout'
        checkout = self.sessions[key]
        total = checkout['totals'][-1]['amount']
        page = f"""<!doctype html><title>Test checkout</title><h1>Development store</h1>
          <p>Checkout {key} · TEST_ONLY · No real charges</p>
          <p>Shipping $5.00 · Tax $1.25</p><p>Total ${total/100:.2f}</p>
          <a href="/dev-orders">Order history</a>"""
        if self.scenario in ('stock', 'expired'):
            return page + ('<p>Out of stock</p>' if self.scenario == 'stock' else '<p>Session expired</p>')
        payload = json.dumps(dict(checkout=key, amount=total, method='TEST_ONLY'))
        return page + """<button id="pay">Pay now</button><p role="status" id="notice"></p>
          <script>
          document.querySelector('#pay').onclick = async function(){
            this.disabled=true;
            const out=document.querySelector('#notice');
            try {
              const r=await fetch('/dev-pay',{method:'POST', body:JSON.stringify(""" + payload + """)});
              out.textContent=(await r.json()).status;
            } catch {out.textContent='Connection lost. Check order history.';}
          };
          </script>"""
