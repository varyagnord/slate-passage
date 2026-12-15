"""Loopback-free CloudPayments fixtures, including a simulated API transport."""
from datetime import date
import io
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import cloudpayments_register as cp


DAY = date(2026, 12, 14)
ORDER = "019af100-0000-7000-8000-000000000001"
SOURCE = (";".join(cp.FIELDS) + "\n"
          f"123;{ORDER};Оплата;RUB;100,10;2.01;98.09\n"
          f"126;{ORDER};Возврат;RUB;-20;-0.40;-19.60\n")


def register(s=SOURCE):
    return cp.normalize(io.StringIO(s), {k: k for k in cp.FIELDS}, ";", "cp_01", DAY, 7849)


def events():
    common = dict(InvoiceId=ORDER, Currency="RUB", Status="Completed", TestMode=False, PublicId="merchant")
    return [dict(common, TransactionId=123, Amount=100.10, PayoutAmount=98.09),
            dict(common, TransactionId=126, Amount=20, OriginalTransactionId=123)]


class RegisterTest(unittest.TestCase):
    def test_normalize(self):
        rows = register()
        self.assertEqual(rows["126"][5:], (-2000, -40, -1960))
        with tempfile.TemporaryDirectory() as d:
            output = Path(d) / "one.csv"
            cp.save(rows, output)
            self.assertEqual(output.stat().st_mode & 0o777, 0o600)
            self.assertEqual(output.read_text().splitlines()[1], f"cp_01,2026-12-14,123,{ORDER},payment,10010,201,9809")
            with self.assertRaises(FileExistsError):
                cp.save(rows, output)

    def test_reject(self):
        for invalid in [SOURCE.replace("126;", "123;"), SOURCE.replace("RUB", "USD"),
                        SOURCE.replace("100,10", "100.101"), SOURCE.replace("2.01", "2.02"),
                        SOURCE.replace("Возврат", "CardPayout"), SOURCE.splitlines()[0],
                        SOURCE.replace(ORDER, "=1+2"), SOURCE.replace("-20;-0.40;-19.60", "-21;-0.40;-20.60")]:
            with self.assertRaises(cp.Invalid):
                register(invalid)

    def test_pagination(self):
        calls = []

        def page(params):
            calls.append(params["PageNumber"])
            data = events()
            if params["PageNumber"] == 1:
                return dict(Success=True, Model=[data[0]] + [dict(TransactionId=i) for i in range(1, 100)])
            return dict(Success=True, Model=[data[1]])

        cp.verify(register(), "merchant", DAY, DAY, page)
        self.assertEqual(calls, [1, 2])

    def test_incomplete_or_conflicting_api(self):
        for change in (dict(PublicId="other"), dict(TestMode=True), dict(Amount=20.99),
                       dict(OriginalTransactionId=None), dict(InvoiceId=None), dict(Status="Authorized"),
                       dict(PayoutAmount=-18.01), dict(TransactionId=123), dict(TransactionId=127)):
            items = events()
            items[1].update(change)
            with self.assertRaises(cp.Invalid):
                cp.verify(register(), "merchant", DAY, DAY, lambda _: dict(Success=True, Model=items))

    @patch("cloudpayments_register.http.client.HTTPSConnection")
    def test_post_only_list_and_no_redirects(self, transport):
        conn = transport.return_value
        reply = conn.getresponse.return_value
        reply.status = 200
        reply.read.return_value = json.dumps(dict(Success=True, Model=events())).encode()
        get_page = cp.fetcher(b"merchant", b"fake-secret")
        cp.verify(register(), "merchant", DAY, DAY, get_page)
        transport.assert_called_once_with("api.cloudpayments.ru", timeout=25)
        self.assertEqual(conn.request.call_args.args[:2], ("POST", "/v2/payments/list"))
        reply.status = 302
        with self.assertRaises(cp.Invalid):
            get_page({})
        self.assertEqual(conn.request.call_count, 2)


if __name__ == "__main__":
    unittest.main()
