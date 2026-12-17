"""One bounded IMAP fetch with targeted retention. No disk attachments or external links."""
import csv
import email.policy
import imaplib
import io
import json
import re
import secrets
import ssl
import sys
import zipfile
from email.parser import BytesParser
from pathlib import Path

LIMIT = 8 * 1024 * 1024
ADDRESS = "cp-reports@miropencart.ru"


def authentic(message, raw):
    import dkim
    if len(message.get_all("from", [])) != 1 or message["from"].defects:
        return False
    senders = message["from"].addresses
    if len(senders) != 1:
        return False
    domain = senders[0].domain.lower()
    if not (domain in ("cloudpayments.ru", "cp.ru") or domain.endswith(".cloudpayments.ru")):
        return False
    for i, signature in enumerate(message.get_all("dkim-signature", [])[:4]):
        fields = dict(re.findall(r"(?:^|;)\s*([a-z]+)\s*=\s*([^;]+)", str(signature)))
        signer = fields.get("d", "").strip().lower()
        if signer not in ((domain,) if domain == "cp.ru" else ("cloudpayments.ru", domain)) or "l" in fields:
            continue
        if dkim.DKIM(raw, timeout=5).verify(idx=i):
            return True
    return False


def mail_export(data):
    # The e-mail report has duplicate personal fields. Never forward them to Rust.
    text = data.decode("utf-16")
    if "\0" in text:
        raise ValueError()
    csv.field_size_limit(131072)
    records = csv.reader(io.StringIO(text, newline=""), delimiter="\t", strict=True)
    header = [name.strip() for name in next(records)]
    fields = ["Номер", "Сайт", "Номер заказа", "Тип", "Сумма операции",
              "Валюта операции", "Сумма комиссии", "Сумма возмещения",
              "Валюта возмещения", "Дата возмещения", "Статус операции",
              "Сумма НДС (сверху) к сумме комиссии", "Банк"]
    if any(header.count(name) != 1 for name in fields):
        raise ValueError()
    indices = [header.index(name) for name in fields]
    out = io.StringIO(newline="")
    writer = csv.writer(out, delimiter=";")
    fields[2], fields[5], fields[10] = "# заказа", "Валюта", "Статус"
    writer.writerow(fields)
    for i, record in enumerate(records):
        if i >= 10000 or len(record) != len(header):
            raise ValueError()
        row = [record[k].strip() for k in indices]
        row[10] = {"Completed":"Завершена", "Declined":"Отклонена"}.get(row[10], row[10])
        writer.writerow(row)
    return out.getvalue()


def reports(raw):
    if not raw or len(raw) > LIMIT:
        raise ValueError()
    mail = BytesParser(policy=email.policy.default).parsebytes(raw)
    if not authentic(mail, raw):
        raise ValueError()
    files = []
    empty = False
    remaining = LIMIT

    def add(data):
        nonlocal remaining
        if not data or len(data) > remaining or len(files) >= 31:
            raise ValueError()
        remaining -= len(data)
        if data.startswith((b"\xff\xfe", b"\xfe\xff")):
            files.append(mail_export(data))
            return
        if b"\0" in data:
            raise ValueError()
        try:
            files.append(data.decode("utf-8-sig"))
        except UnicodeDecodeError:
            files.append(data.decode("cp1251"))

    for part in mail.walk():
        if part.is_multipart():
            continue
        name = (part.get_filename() or "").lower()
        if not name and part.get_content_disposition() != "attachment":
            continue
        if part.get_content_disposition() == "inline" and part.get_content_maintype() == "image":
            continue
        data = part.get_payload(decode=True)
        if name.endswith(".csv") and data == b"" and not part.defects:
            empty = True
            continue
        if name.endswith((".csv", ".txt")):
            add(data)
        elif name.endswith(".zip"):
            with zipfile.ZipFile(io.BytesIO(data)) as archive:
                if len(archive.infolist()) > 31:
                    raise ValueError()
                for item in archive.infolist():
                    if item.is_dir():
                        continue
                    if (item.file_size > remaining or not item.filename.lower().endswith((".txt", ".csv"))
                            or item.compress_type not in (0, 8) or item.flag_bits & 1):
                        raise ValueError()
                    with archive.open(item) as file:
                        add(file.read(remaining + 1))
        else:
            raise ValueError()
    if not files and not empty:
        raise ValueError()
    return files


def remove_processed(client, current, expected, uid):
    if current != expected or uid <= 0:
        return False
    ok, found = client.uid("search", None, "UID", str(uid))
    if ok != "OK":
        return False
    if not found[0]:
        return True
    if found[0].split() != [str(uid).encode()]:
        return False
    if "UIDPLUS" not in client.capabilities:
        # Maddy supports UID MOVE but not targeted UID EXPUNGE. Never purge INBOX.
        if "MOVE" not in client.capabilities:
            return False
        folder = "processed-" + secrets.token_hex(16)
        if client.create(folder)[0] != "OK":
            return False
        if client.uid("move", str(uid), folder)[0] != "OK":
            return False
        return client.delete(folder)[0] == "OK"
    if client.uid("store", str(uid), "+FLAGS.SILENT", r"(\Deleted)")[0] != "OK":
        return False
    return client.uid("expunge", str(uid))[0] == "OK"


def fetch(previous, last, expired=0):
    with imaplib.IMAP4_SSL("mail.master83.ru", 993, ssl_context=ssl.create_default_context(), timeout=12) as client:
        client.login(ADDRESS, Path("/run/secrets/miro-cp-imap").read_text().strip())
        if client.select("INBOX", readonly=not expired)[0] != "OK":
            raise RuntimeError()
        epoch = int(client.response("UIDVALIDITY")[1][0])
        removed = False
        if expired:
            try:
                removed = remove_processed(client, epoch, previous, expired)
            except imaplib.IMAP4.error:
                pass
        last = last if previous == epoch else 0
        ok, data = client.uid("search", None, "UID", str(last + 1) + ":*")
        if ok != "OK":
            raise RuntimeError()
        uid = min((n for n in map(int, data[0].split()) if n > last), default=0)
        if not uid:
            return dict(epoch=epoch, removed=removed, uid=0, files=[])
        ok, data = client.uid("fetch", str(uid), "(RFC822.SIZE)")
        if ok != "OK":
            raise RuntimeError()
        size = int(re.search(rb"RFC822.SIZE (\d+)", data[0]).group(1))
        files = []
        empty = False
        if size <= LIMIT:
            ok, data = client.uid("fetch", str(uid), "(BODY.PEEK[]<0.8388608>)")
            if ok != "OK" or len(data[0][1]) != size:
                raise RuntimeError()
            try:
                files = reports(data[0][1])
                empty = not files
            except Exception:
                # The original stays in the mailbox for review.
                pass
        return dict(epoch=epoch, removed=removed, uid=uid, files=files, empty=empty)


if __name__ == "__main__":
    try:
        print(json.dumps(fetch(*map(int, sys.argv[1:])), ensure_ascii=False))
    except Exception:
        sys.exit(1)
