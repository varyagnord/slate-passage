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
