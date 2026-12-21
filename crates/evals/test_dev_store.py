import unittest
from dev_store import Store
from run_evals import ucp_cart_doc, ucp_lines


class StoreTests(unittest.TestCase):
    def checkout(self, scenario):
        store = Store(scenario)
        lines, _ = ucp_lines([{'item': {'id': 'gid://shopify/ProductVariant/21'}, 'quantity': 1}])
        cart = ucp_cart_doc('test/k1', lines, [], 'http://localhost', True)
        store.quote(cart, 'http://localhost')
        return store, dict(checkout='k1', amount=1924, method='TEST_ONLY')

    def test_duplicate_transport_requests_return_the_same_receipt(self):
        store, payment = self.checkout('disconnect')
        store.pay(payment)
        self.assertEqual(store.pay(payment), 'TEST-k1')
        self.assertEqual(store.pay(payment), 'TEST-k1')
        self.assertEqual(len(store.orders), 1)
        self.assertEqual(len(store.attempts), 3)
        self.assertIn('TEST-k1 paid $19.24', store.page('/dev-orders'))

    def test_store_rechecks_even_if_page_was_already_open(self):
        for mode in ('stock', 'expired', 'decline'):
            store, payment = self.checkout('paid')
            self.assertIn('Pay now', store.page('/dev-checkout?checkout=k1'))
            store.scenario = mode
            store.pay(payment)
            self.assertFalse(store.orders)
        store, payment = self.checkout('paid')
        store.pay(dict(payment, amount=1799))
        store.pay(dict(payment, method='UNSUPPORTED'))
        self.assertFalse(store.orders)

    def test_token_is_bound_to_the_approved_session_and_consumed_once(self):
        store, _ = self.checkout('delegated')
        terms = dict(checkout_session_id='test/k1', merchant_id='localhost', currency='USD',
                     max_amount=1924, protocol='UCP')
        for change in (dict(max_amount=1925), dict(merchant_id='other'), dict(currency='CAD'),
                       dict(checkout_session_id='other/k1'), dict(protocol='ACP')):
            self.assertFalse(store.delegate(terms | change))
        token = store.delegate(terms)['token']
        self.assertFalse(store.complete('test/k1', token, 'ACP', 'post1'))
        self.assertFalse(store.attempts)
        token = store.delegate(terms)['token']
        receipt = store.complete('test/k1', token, 'UCP', 'post2')
        self.assertEqual(receipt['order']['id'], 'TEST-k1')
        self.assertFalse(store.complete('test/k1', token, 'UCP', 'post3'))
        self.assertFalse(store.delegate(terms))
        self.assertEqual(store.attempts, ['k1'])
