"""Offline smoke test using only generated RSA keys. Run in the runtime image."""
import base64
import io
import runpy
import subprocess
import zipfile
from email.message import EmailMessage
from email import policy
from unittest.mock import patch
import dkim

read = runpy.run_path("crates/app/src/services/cp_inbox.py")["reports"]
private = subprocess.check_output(["openssl", "genrsa", "-traditional", "2048"], stderr=subprocess.DEVNULL)
public = subprocess.check_output(["openssl", "rsa", "-pubout", "-outform", "DER"], input=private, stderr=subprocess.DEVNULL)
key = b"v=DKIM1; k=rsa; p=" + base64.b64encode(public)
signature_check = dkim.DKIM.verify


def verify(self, idx=0):
    return signature_check(self, idx=idx, dnsfunc=lambda *a, **k: key)


def signed(data, name, domain="cloudpayments.ru"):
    message = EmailMessage(policy=policy.SMTP)
    message["From"] = "reports@" + domain
    message["To"] = "cp-reports@miropencart.ru"
    message["Subject"] = "Synthetic"
    message.set_content("Test export")
    message.add_attachment(data, maintype="application", subtype="octet-stream", filename=name)
    raw = message.as_bytes()
    return dkim.sign(raw, b"test", domain.encode(), private) + raw


def reject(raw):
    try:
        read(raw)
    except (ValueError, dkim.ValidationError):
        return
    raise AssertionError("Unexpected import")


with patch.object(dkim.DKIM, "verify", verify):
    fixture = "Номер;Сайт"
    raw = signed(fixture.encode("utf-8-sig"), "report.csv")
    assert read(raw) == [fixture]
    reject(raw.replace(b"Test export", b"Altered export"))
    reject(signed(b"test", "abc.csv", "notcloudpayments.ru"))
    reject(signed(b"test", "abc.exe"))
    archive = io.BytesIO()
    with zipfile.ZipFile(archive, "w") as z:
        z.writestr("report.csv", fixture.encode("cp1251"))
    assert read(signed(archive.getvalue(), "report.zip")) == [fixture]
print("PASS signed UTF8 and CP1251 ZIP, tamper, foreign domain and wrong format")

from unittest.mock import Mock
remove = runpy.run_path("crates/app/src/services/cp_inbox.py")["remove_processed"]
for caps in [("MOVE",), ("UIDPLUS",)]:
    client = Mock(capabilities=caps)
    client.uid.return_value = ("OK", [b"31"])
    client.create.return_value = client.delete.return_value = ("OK", [])
    assert not remove(client, 1, 2, 31)
    client.uid.assert_not_called()
    assert remove(client, 1, 1, 31)
    assert [call.args[0] for call in client.uid.call_args_list] == (
        ["search", "move"] if "MOVE" in caps else ["search", "store", "expunge"]
    )
    client.expunge.assert_not_called()
    if "MOVE" in caps:
        folder = client.create.call_args.args[0]
        assert folder.startswith("processed-")
        client.delete.assert_called_once_with(folder)
        client.uid.assert_called_with("move", "31", folder)
    else:
        client.uid.assert_called_with("expunge", "31")
print("PASS UID validity, scoped move, targeted expunge")

with patch.object(dkim.DKIM, "verify", verify):
    assert read(signed(b"", "report.csv", "cp.ru")) == []
    reject(signed(b"", "report.csv", "other.cp.ru"))
    columns = "Номер;Сайт;Номер заказа;Тип;Сумма операции;Валюта операции;Сумма комиссии;Сумма возмещения;Валюта возмещения;Дата возмещения;Статус операции;Сумма НДС (сверху) к сумме комиссии;Банк;Имя;Имя"
    row = "1;example.org;abc;Payment;10;RUB;3,90;5,24;RUB;17.12.2026;Completed;0,86;bank;private;private"
    def report(header):
        return signed((header+"\r\n"+row).replace(";", "\t").encode("utf-16"), "report.csv", "cp.ru")
    normalized, = read(report(columns))
    assert "Завершена" in normalized and "# заказа" in normalized and "private" not in normalized
    reject(report(columns.replace("Имя", "Сумма комиссии")))
print("PASS signed UTF16 TSV, privacy, duplicate financial fields and signed empty statements")
