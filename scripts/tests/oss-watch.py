"""Offline OSS provider contract and bounded package checks. No external writes."""

import base64
import hashlib
import importlib.util
import io
import statistics
import time
import unittest
import zipfile
from pathlib import Path
from unittest.mock import patch

spec = importlib.util.spec_from_file_location(
    "watch",
    Path(__file__).resolve().parents[2] / "crates/app/src/services/oss_watch.py",
)
watch = importlib.util.module_from_spec(spec)
spec.loader.exec_module(watch)


def archive(files):
    stream = io.BytesIO()
    with zipfile.ZipFile(stream, "w", zipfile.ZIP_DEFLATED) as z:
        for path, body in files.items():
            z.writestr("src/" + path, body)
    return stream.getvalue()


class Watch(unittest.TestCase):
    def test_build_only_from_sources(self):
        blob = archive({**self.src, "setup.ocmod.zip": b"not installed"})
        self.assertEqual(watch.inspect(blob, 20), watch.inspect(self.old, 20))
        with zipfile.ZipFile(io.BytesIO(watch.package(blob))) as z:
            self.assertEqual(set(z.namelist()), set(self.src))

    def test_app_scope(self):
        import subprocess, tempfile

        with tempfile.TemporaryDirectory() as d:
            key = d + "/app.pem"
            subprocess.run(
                ["openssl", "genrsa", "-out", key, "2048"],
                capture_output=True,
                check=True,
            )
            with patch.object(
                watch, "read", side_effect=[({"id": 8}, ""), ({"token": "short"}, "")]
            ) as api:
                self.assertEqual(
                    watch.github_installation(
                        "https://api.github.com/repos/a/b",
                        {"key": key, "id": "42"},
                        "123",
                    ),
                    "short",
                )
                self.assertEqual(
                    api.call_args.kwargs["data"],
                    {
                        "repository_ids": [123],
                        "permissions": {"issues": "write"},
                    },
                )
                self.assertEqual(len(api.call_args.args[1].split(".")), 3)
                self.assertTrue(
                    api.call_args.args[0].endswith("/installations/8/access_tokens")
                )

    def test_resolve_only_matching_issue(self):
        for desc, ok in [("<!-- miro:fixture -->", True), ("unrelated", False)]:
            with patch.object(
                watch, "read", return_value=({"body": desc, "number": 5}, "")
            ):
                args = ("api", "", True, dict(self.job, resolve=5))
                if ok:
                    self.assertEqual(watch.feedback(*args), {"issue": 5})
                else:
                    self.assertRaises(watch.Stop, watch.feedback, *args)

    def test_only_public_maintainer_replies(self):
        for gh in (True, False):
            issue = {"number": 2, "iid": 2}
            owner = {
                "author_association": "OWNER",
                "author": {"username": "acme"},
                "body": "ok",
            }
            with patch.object(
                watch,
                "read",
                side_effect=[
                    (issue, ""),
                    ([owner, dict(owner, internal=True), {"body": "outsider"}], ""),
                ],
            ):
                self.assertEqual(
                    watch.feedback("api", "", gh, dict(self.job, issue=2)),
                    {"comments": ["ok"]},
                )

    def setUp(self):
        self.src = {
            "LICENSE": "MIT",
            "upload/admin/language/en/a.json": '{"key":"abc"}',
        }
        self.old = archive(self.src)
        self.new = archive(
            {**self.src, "upload/admin/language/en/a.json": '{"key":"xyz"}'}
        )
        self.job = dict(
            repo="https://github.com/acme/demo",
            module_id="fixture",
            upstream_provider="github",
            provider_id="1",
            requested=False,
            snapshot={},
            prepare=True,
            current_version="1.0.0",
            settings=dict(contact="off", limit=4, expanded=16),
            issue=None,
            send=False,
            upstream_commit_sha="b" * 40,
            spdx_license="MIT",
        )

    def get(self, url, *args, **kw):
        if kw.get("binary"):
            return (self.old if url.endswith("b" * 40) else self.new), ""
        if "/releases?per_page=1" in url:
            return [dict(tag_name="v1.0.1")], "new"
        if "/releases/" in url:
            return dict(tag_name="v1.0.1"), "new"
        if "/commits/" in url:
            return dict(id="c" * 40, sha="c" * 40), ""
        if url.endswith("/issues"):
            self.assertEqual(kw["data"]["body"], "notice\n\n<!-- miro:fixture -->")
            return dict(number=123), ""
        return dict(
            id=1,
            full_name="acme/demo",
            path_with_namespace="acme/demo",
            default_branch="main",
            private=False,
            visibility="public",
            has_issues=True,
        ), "project"

    def test_providers(self):
        for provider in ("github", "gitlab"):
            job = dict(
                self.job,
                repo=f"https://{provider}.com/acme/demo",
                upstream_provider=provider,
            )
            with patch.object(watch, "read", self.get):
                out = watch.check(job)
                self.assertTrue(out["report"]["safe"])
                self.assertEqual(out["version"], "1.0.1")
                with zipfile.ZipFile(io.BytesIO(base64.b64decode(out["archive"]))) as z:
                    self.assertCountEqual(z.namelist(), self.src)
                self.assertNotIn("archive", watch.check(dict(job, known=out["sha"])))
                moved = watch.check(
                    dict(job, snapshot=dict(tag="v1.0.1", sha="d" * 40))
                )
                self.assertNotIn("archive", moved)
                with self.assertRaises(watch.Stop):
                    watch.check(dict(job, provider_id="2"))

    def test_isolated_machine(self):
        from unittest.mock import mock_open

        job = dict(
            self.job,
            settings={"contact": "auto"},
            send=True,
            consent=False,
            refused=False,
            machine_login="testrobot",
            machine_id="71",
            machine_key="/run/secrets/test",
            snapshot={"tag": "v1.0.1"},
            message="notice",
            evidence={
                "version": "1.0.1",
                "sha": "c" * 40,
                "phase": "install",
                "cms": "3.0",
            },
        )
        posts = []
        problem = ""

        def fake(url, token="", *args, **kw):
            if url.endswith("/user"):
                return dict(login="testrobot", id=71), ""
            if "/contents/" in url:
                return {"name": "security"} if problem == "rules" else {}, ""
            if "/issues?" in url:
                return [{"title": "1.0.1"}] if problem == "duplicate" else [], ""
            if kw.get("data"):
                posts.append(url)
                self.assertEqual(token, "ghp_" + "x" * 36)
            return self.get(url, token, *args, **kw)

        with (
            patch("builtins.open", mock_open(read_data="ghp_" + "x" * 36)),
            patch.object(watch, "read", fake),
        ):
            for bad in (
                dict(machine_login="other"),
                dict(machine_id="72"),
                dict(consent=True),
                dict(refused=True),
                dict(issue=2),
                dict(settings={"contact": "off"}),
                dict(snapshot={"tag": "1.0.2"}),
            ):
                self.assertTrue(watch.check(dict(job, **bad))["not_sent"])
            for problem in ("rules", "duplicate"):
                self.assertTrue(watch.check(job)["not_sent"])
            self.assertFalse(posts)
            problem = ""
            self.assertEqual(watch.check(job)["issue"], 123)
            self.assertEqual(posts, ["https://api.github.com/repos/acme/demo/issues"])

    def test_account_replaces_app_only_for_authorized_messages(self):
        job = dict(
            self.job,
            settings={"contact": "review"},
            send=True,
            consent=True,
            refused=False,
            account={"login": "robot", "id": "123", "key": "unused"},
            app={"key": "unused"},
            message="notice",
        )

        def fake(url, token="", *args, **kw):
            if "creator=" in url:
                return [], ""
            if kw.get("data"):
                self.assertEqual(token, "mock")
            return self.get(url, token, *args, **kw)

        with (
            patch.object(watch, "read", fake),
            patch.object(watch, "verified_account", return_value="mock"),
            patch.object(watch, "github_installation") as app,
        ):
            self.assertEqual(watch.check(job)["issue"], 123)
            self.assertTrue(watch.check(dict(job, consent=False))["not_sent"])
            app.assert_not_called()
        with (
            patch.object(watch, "verified_account", side_effect=watch.Stop("expired")),
            patch.object(watch, "read", fake),
        ):
            self.assertTrue(watch.check(job)["not_sent"])

    def test_complaint_must_be_from_maintainer(self):
        def fake(url, *args, **kw):
            if "/comments?" in url:
                return [
                    {"author_association": role, "body": "Please do not contact us"}
                ], ""
            if url.endswith("/issues/10"):
                return dict(comments=1, state="open"), ""
            return self.get(url, *args, **kw)

        job = dict(self.job, issue=10, stop=True, track=True, refused=False)
        with patch.object(watch, "read", fake):
            for role in ["NONE", "OWNER", "MEMBER", "COLLABORATOR"]:
                state = watch.check(job)["snapshot"]
                self.assertEqual(state["complaint"], role != "NONE")
            self.assertNotIn(
                "complaint",
                watch.check(dict(job, snapshot=state, replies=1))["snapshot"],
            )

    def test_contacts(self):
        job = dict(
            self.job,
            consent=True,
            refused=False,
            send=True,
            message="notice",
            token="fixture",
            settings={"contact": "review"},
        )
        with patch.object(watch, "read", self.get):
            for bad in (
                dict(issue=1),
                dict(consent=False),
                dict(refused=True),
                dict(token=""),
            ):
                with self.assertRaises(watch.Stop):
                    watch.check({**job, **bad})
            self.assertEqual(watch.check(job)["issue"], 123)

    def test_missing_installation_is_not_uncertain(self):
        job = dict(
            self.job,
            consent=True,
            refused=False,
            send=True,
            message="notice",
            token="",
            app={"id": "42"},
            settings={"contact": "review"},
        )
        with (
            patch.object(watch, "read", side_effect=self.get) as read,
            patch.object(
                watch, "github_installation", side_effect=watch.Stop("not installed")
            ),
        ):
            self.assertTrue(watch.check(job)["not_sent"])
            self.assertFalse(
                any(c.args[0].endswith("/issues") for c in read.call_args_list)
            )

    def test_rejections(self):
        for repo in [
            "https://github.com.bad/example/test",
            "http://github.com/a/b",
            "https://github.com/a/../demo",
            "https://gitlab.com/a/b",
        ]:
            with self.assertRaises(watch.Stop):
                watch.check(dict(self.job, repo=repo))
        for extra in [
            {"LICENSE": "other"},
            {"../a": ""},
            {"upload/a.zip": ""},
            {"License": ""},
            {"x": b"a" * 1050000},
        ]:
            with self.assertRaises(watch.Stop):
                watch.compare(self.old, archive({**self.src, **extra}), 1, "MIT")
        self.assertFalse(
            watch.compare(self.old, archive({**self.src, "a.php": "abc"}), 16, "MIT")[
                "safe"
            ]
        )
        for t in ["v2.0.0-beta", "main", "00.1.1", "1.1.1+build", "1.1"]:
            self.assertFalse(watch.number(t))

    def test_conditions_and_invalidation(self):
        with patch.object(watch, "read", self.get):
            first = watch.check(self.job)

        def unchanged(url, token="", etag="", **kw):
            self.assertFalse(kw.get("binary"))
            if "/commits/" in url:
                return dict(sha="c" * 40), ""
            self.assertIn(etag, ("project", "new"))
            return None, etag

        with patch.object(watch, "read", unchanged):
            out = watch.check(
                dict(self.job, snapshot=first["snapshot"], known=first["sha"])
            )
            self.assertNotIn("archive", out)
            self.assertEqual(out["version"], "1.0.1")

    def test_tag_selection_and_branch(self):
        for tags in ([], ["1.2.0", "1.10.0", "2.0.0-rc"]):

            def tagged(url, *args, **kw):
                if "/releases/" in url:
                    return {}, ""
                if "/tags?" in url:
                    return [{"name": t} for t in tags], ""
                return self.get(url, *args, **kw)

            with patch.object(watch, "read", tagged):
                out = watch.check(dict(self.job, prepare=False))
                self.assertEqual(out["snapshot"]["kind"], "tag" if tags else "branch")
                self.assertEqual(out.get("version"), "1.10.0" if tags else None)
                self.assertNotIn("archive", out)

    def test_rules_and_archive_status(self):
        for state in (
            dict(archived=True),
            dict(private=True),
            dict(full_name="different/project"),
        ):

            def blocked(url, *args, **kw):
                project, _ = self.get(url, *args, **kw)
                return {**project, **state}, ""

            with patch.object(watch, "read", blocked), self.assertRaises(watch.Stop):
                watch.check(self.job)

        def rules(url, *args, **kw):
            self.assertIsNone(kw.get("data"))
            if "/contents/" in url:
                return {"name": "CONTRIBUTING.md"}, ""
            return self.get(url, *args, **kw)

        for policy in ("auto", "off", "draft"):
            with patch.object(watch, "read", rules), self.assertRaises(watch.Stop):
                watch.check(
                    dict(
                        self.job,
                        settings=dict(contact=policy),
                        token="fixture",
                        consent=True,
                        refused=False,
                        send=True,
                        message="notice",
                    )
                )

    def test_dependency_changes(self):
        new = archive({**self.src, "composer.json": '{"require":{"vendor/name":"^1"}}'})
        result = watch.compare(self.old, new, 16, "MIT")
        self.assertEqual(result["added"], ["vendor/name"])
        self.assertFalse(result["safe"])
        self.assertNotEqual(result["baseline"], result["tree"])
        with self.assertRaises(watch.Stop):
            watch.compare(self.old, new, 16, "Apache-2.0")
        with self.assertRaises(ValueError):
            watch.compare(
                self.old,
                archive({**self.src, "upload/admin/language/en/a.json": "broken"}),
                16,
                "MIT",
            )

    def test_speed(self):
        one = archive(
            {
                **self.src,
                **{
                    f"upload/catalog/{i}.php": hashlib.shake_128(
                        str(i).encode()
                    ).digest(4096)
                    for i in range(500)
                },
            }
        )
        times = []
        for _ in range(20):
            start = time.monotonic()
            self.assertTrue(watch.compare(one, one, 16, "MIT")["docs"])
            times.append(1000 * (time.monotonic() - start))
        print(
            "2 × 502 files, 20 runs; median %.1f ms; p95 %.1f ms"
            % (statistics.median(times), sorted(times)[18])
        )


if __name__ == "__main__":
    unittest.main()
