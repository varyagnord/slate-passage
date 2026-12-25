import io
import unittest
import zipfile

from release_docs_draft import scan


def archive(name, value):
    out = io.BytesIO()
    with zipfile.ZipFile(out, "w") as z:
        z.writestr(name, value)
    return out.getvalue()


class DraftTest(unittest.TestCase):
    def test_oc4_wrapper(self):
        blob = archive(
            "example.ocmod.zip", archive("catalog/a.js", '"Подтвердите номер"')
        )
        files, labels = scan(blob)
        self.assertIn("catalog/a.js", files)
        self.assertEqual(list(labels.values()), ["Подтвердите номер"])

    def test_unsafe_members(self):
        for name in ("../outside", "/absolute", "a\\b", "extra.zip"):
            with self.assertRaises(ValueError):
                scan(archive(name, "data"))
        inner = archive("one.ocmod.zip", archive("ok.php", "data"))
        with self.assertRaises(ValueError):
            scan(archive("two.ocmod.zip", inner))

    def test_no_execution_or_contacts(self):
        files, labels = scan(
            archive(
                "upload/admin/language/ru-ru/x.php",
                """<?php $_['entry_phone'] = 'Позвоните 79000000000'; exit;""",
            )
        )
        self.assertFalse(labels)
        self.assertIn("admin/language/ru-ru/x.php", files)


if __name__ == "__main__":
    unittest.main()
