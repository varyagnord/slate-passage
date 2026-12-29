"""One bounded upstream check. No DB credentials, checkout, filesystem extraction or shell."""

import base64
import datetime
import hashlib
import io
import json
import re
import resource
import stat
import sys
import urllib.error
import urllib.parse
import urllib.request
import zipfile

MB = 1024**2
SHA = re.compile(r"[0-9a-f]{40}")
NAME = re.compile(r"[a-zA-Z0-9_-][a-zA-Z0-9_.-]{0,99}")


class Stop(Exception):
    pass


def require(ok, text):
    if not ok:
        raise Stop(text)


def number(tag):
    if isinstance(tag, str) and re.fullmatch(
        r"v?(?:0|[1-9]\d{0,4})(?:\.(?:0|[1-9]\d{0,4})){2,3}", tag, re.ASCII
    ):
        return tuple(map(int, tag.lstrip("v").split(".")))
    return ()


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args):
        return None


def read(url, token="", etag="", data=None, limit=2 * MB, binary=False):
    parsed = urllib.parse.urlsplit(url)
    require(
        parsed.scheme == "https"
        and parsed.netloc in ("api.github.com", "gitlab.com", "codeload.github.com"),
        "Недопустимый адрес",
    )
    headers = {
        "User-Agent": "MiroOpenCart/1.0",
        "Accept": "application/octet-stream" if binary else "application/json",
    }
    if token and parsed.netloc != "codeload.github.com":
        headers["Authorization"] = "Bearer " + token
    if etag:
        headers["If-None-Match"] = etag
    if data:
        headers["Content-Type"] = "application/json"
    req = urllib.request.Request(
        url, headers=headers, data=json.dumps(data).encode() if data else None
    )
    try:
        with urllib.request.build_opener(
            urllib.request.ProxyHandler({}), NoRedirect()
        ).open(req, timeout=12) as res:
            content = res.read(limit + 1)
            require(len(content) <= limit, "Ответ превышает лимит")
            return (content if binary else json.loads(content)), res.headers.get(
                "ETag", ""
            )[:256]
    except urllib.error.HTTPError as ex:
        if ex.code == 304 and etag:
            return None, etag
        if ex.code == 404 and not data and not binary:
            return {}, ""
        if ex.code in (403, 429):
            raise Stop("Сервис ограничил запросы. Проверка отложена")
        raise Stop("Сервис вернул ошибку HTTP " + str(ex.code))


def inspect(blob, expanded):
    files, licenses, controls = {}, {}, []
    with zipfile.ZipFile(io.BytesIO(blob)) as archive:
        entries = archive.infolist()
        require(
            0 < len(entries) <= 3000
            and sum(f.file_size for f in entries) <= expanded * MB,
            "Превышен размер распакованного архива",
        )
        roots = {f.filename.split("/")[0] for f in entries}
        require(len(roots) == 1, "Нужна проверка структуры архива")
        seen = set()
        for f in entries:
            name = f.filename
            require(
                f.orig_filename == name
                and stat.S_IFMT(f.external_attr >> 16)
                in (0, stat.S_IFDIR, stat.S_IFREG),
                "Некорректная запись в архиве",
            )
            parts = name.rstrip("/").split("/")
            require(
                not (f.flag_bits & 1)
                and not stat.S_ISLNK(f.external_attr >> 16)
                and all(p not in ("", ".", "..") for p in parts)
                and not re.search(r"[\\:\x00-\x1f]", name)
                and len(name) <= 300
                and name.casefold() not in seen
                and f.file_size <= 16 * MB
                and f.compress_type in (0, 8),
                "Небезопасный путь, тип или размер файла",
            )
            seen.add(name.casefold())
            if f.is_dir():
                continue
            path = "/".join(parts[1:])
            # Rebuild from source. Never expand or ship prebuilt packages.
            if "/" not in path and path.lower().endswith(".ocmod.zip"):
                continue
            require(
                path
                and not path.lower().endswith(
                    (".zip", ".tar", ".gz", ".exe", ".so", ".phar")
                ),
                "Нужна ручная проверка вложенных файлов",
            )
            body = archive.read(f)
            if path.lower().endswith(".json") and "/language/" in path:
                require(
                    isinstance(json.loads(body), dict), "Некорректный файл переводов"
                )
            files[path] = hashlib.sha256(body).hexdigest()
            if re.fullmatch(r"(LICENSE|NOTICE)(\.md|\.txt)?", path, re.I):
                require(body.strip(), "Пустой файл лицензии")
                licenses[path] = files[path]
            if (
                path.lower().endswith(("composer.json", "package.json"))
                and len(body) < 100000
            ):
                doc = json.loads(body)
                for key in ("require", "dependencies"):
                    controls.extend(str(k)[:100] for k in doc.get(key, {}))
    return files, licenses, sorted(set(controls))[:100]


def package(blob):
    # Only called after inspect validated the exact source bytes.
    with zipfile.ZipFile(io.BytesIO(blob)) as src, io.BytesIO() as buf:
        with zipfile.ZipFile(buf, "w", zipfile.ZIP_DEFLATED) as out:
            for f in src.infolist():
                if f.is_dir():
                    continue
                path = f.filename.split("/", 1)[1]
                if "/" not in path and path.lower().endswith(".ocmod.zip"):
                    continue
                out.writestr(path, src.read(f))
        return buf.getvalue()


def tree(files):
    return hashlib.sha256(json.dumps(files, sort_keys=True).encode()).hexdigest()


def compare(old, new, expanded, license_id):
    before, lic, prior = inspect(old, expanded)
    after, current, deps = inspect(new, expanded)
    require(
        any(k.upper().startswith("LICENSE") for k in current)
        and lic == current
        and (
            license_id != "Apache-2.0"
            or any(k.upper().startswith("NOTICE") for k in current)
        ),
        "Изменилась лицензия или отсутствуют обязательные файлы",
    )
    changed = sorted(
        k for k in before.keys() | after.keys() if after.get(k) != before.get(k)
    )
    docs = all(k.lower().endswith((".md", ".rst", ".txt")) for k in changed)
    return dict(
        changed=len(changed),
        paths=changed[:60],
        dependencies=deps,
        added=sorted(set(deps) - set(prior)),
        docs=docs,
        baseline=tree(before),
        tree=tree(after),
        layout=any(k.startswith("upload/") for k in after) or "install.json" in after,
        safe=bool(changed)
        and all(
            re.fullmatch(r"(?:upload/)?(?:admin|catalog)/language/[\w./-]+\.json", k)
            and k in before
            and k in after
            for k in changed
        ),
    )


def github_installation(api, app, repository):
    """Short-lived GitHub App access to a single public repository."""
    import subprocess
    import time

    def segment(buf):
        return base64.urlsafe_b64encode(buf).rstrip(b"=")

    now = int(time.time())
    claims = {"iat": now - 60, "exp": now + 480, "iss": app["id"]}
    unsigned = (
        segment(b'{"alg":"RS256","typ":"JWT"}')
        + b"."
        + segment(json.dumps(claims).encode())
    )
    signature = subprocess.run(
        ["/usr/bin/openssl", "dgst", "-sha256", "-sign", app["key"]],
        input=unsigned,
        capture_output=True,
        check=True,
        timeout=4,
    ).stdout
    jwt = (unsigned + b"." + segment(signature)).decode("ascii")
    installation = read(api + "/installation", jwt)[0]
    require(installation.get("id"), "Установите GitHub App в проекте автора")
    grant = read(
        "https://api.github.com/app/installations/"
        + str(int(installation["id"]))
        + "/access_tokens",
        jwt,
        data={
            "repository_ids": [int(repository)],
            "permissions": {"issues": "write"},
        },
    )[0]
    return grant["token"]


def feedback(api, token, gh, job):
    iid = int(job.get("resolve") or job["issue"])
    require(iid > 0 and not job["send"], "Проверьте номер обращения")
    endpoint = api + "/issues/" + str(iid)
    issue = read(endpoint, token)[0]
    require(
        issue
        and not issue.get("pull_request")
        and not issue.get("confidential")
        and int(issue["number" if gh else "iid"]) == iid,
        "Проверьте номер обращения",
    )
    if job.get("resolve"):
        require(
            "<!-- miro:" + job["module_id"] + " -->"
            in (issue.get("body" if gh else "description") or ""),
            "Это другое обращение",
        )
        return {"issue": iid}
    notes = read(
        endpoint + ("/comments?per_page=30" if gh else "/notes?per_page=30"), token
    )[0]
    require(isinstance(notes, list), "Не удалось загрузить обсуждение")
    texts = []
    for item in notes:
        if item.get("system") or item.get("internal") or item.get("confidential"):
            continue
        if gh and item.get("author_association") not in (
            "OWNER",
            "MEMBER",
            "COLLABORATOR",
        ):
            continue
        if (
            not gh
            and item.get("author", {}).get("username", "").lower()
            != job["repo"].split("/")[3].lower()
        ):
            continue
        texts.append(str(item.get("body", ""))[:800])
    return {"comments": texts[:6]}


def verified_account(login, account, file):
    with open(file, encoding="ascii") as f:
        token = f.read(256).strip()
    require(
        re.fullmatch(r"ghp_[A-Za-z0-9_]{36,200}", token),
        "Проверьте ключ отправителя",
    )
    who, _ = read("https://api.github.com/user", token)
    require(
        who["login"].casefold() == login.casefold()
        and str(who["id"]) == account
        and login.casefold() != "varyagnord",
        "Служебный аккаунт не совпадает",
    )

    return token


def first_contact(api, job, project):
    """Only this path receives the machine account credential. Never fall back."""
    try:
        ev = job["evidence"]
        login = job["machine_login"]
        require(
            job["send"]
            and not job["issue"]
            and not job["refused"]
            and not job["consent"]
            and job["settings"]["contact"] in ("review", "auto")
            and project.get("has_issues")
            and not project.get("disabled")
            and project.get("private") is False
            and not project.get("fork")
            and not project.get("archived")
            and project.get("visibility") == "public"
            and str(project["id"]) == job["provider_id"]
            and SHA.fullmatch(ev["sha"])
            and number(ev["version"]),
            "Проверьте доступность проекта и версию",
        )
        token = verified_account(login, job["machine_id"], job["machine_key"])

        def fetch(path):
            return read(api + path, token)[0]

        tag = job["snapshot"]["tag"]
        require(
            number(tag) == number(ev["version"])
            and fetch("/commits/" + urllib.parse.quote(tag, safe="")).get("sha")
            == ev["sha"],
            "Версия в репозитории изменилась",
        )
        for path in (
            "CONTRIBUTING",
            "CONTRIBUTING.md",
            "docs/CONTRIBUTING.md",
            ".github/CONTRIBUTING.md",
            ".github/ISSUE_TEMPLATE",
            ".github/ISSUE_TEMPLATE.md",
            "SECURITY.md",
            ".github/SECURITY.md",
        ):
            require(
                not fetch("/contents/" + path),
                "У проекта есть свои правила. Проверьте их вручную",
            )
        existing = fetch(
            "/issues?state=all&per_page=1&creator=" + urllib.parse.quote(login, safe="")
        )
        require(existing == [], "Проверьте предыдущие обращения в проекте")
        recent = fetch("/issues?state=open&per_page=100")
        require(
            isinstance(recent, list)
            and len(recent) < 100
            and not any(
                ev["version"] in str(i.get("title", ""))
                or "opencart compatibility" in str(i.get("title", "")).lower()
                for i in recent
            ),
            "Проверьте похожие обращения в проекте",
        )
        require(
            project.get("full_name") == fetch("")["full_name"]
            and job["message"].strip()
            and len(job["message"]) < 3000,
            "Проверьте получателя и текст",
        )
    except Stop as e:
        return dict(error=str(e), not_sent=True)
    except Exception:
        return dict(
            error="Не удалось проверить служебный аккаунт или репозиторий",
            not_sent=True,
        )
    result = read(
        api + "/issues",
        token,
        data={
            "title": f"OpenCart {ev['cms']} · {ev['phase']} check failed on {ev['version']}",
            "body": job["message"] + "\n\n<!-- miro:" + job["module_id"] + " -->",
        },
    )[0]
    return dict(issue=int(result["number"]), note="Отправлен отчёт RED")


def check(job):
    repo = job["repo"]
    url = urllib.parse.urlsplit(repo)
    repo_path = url.path.strip("/")
    parts = repo_path.split("/")
    gh = url.netloc == "github.com"
    require(
        url.scheme == "https"
        and url.netloc in ("github.com", "gitlab.com")
        and not url.query
        and not url.fragment
        and 2 <= len(parts) <= 8
        and (not gh or len(parts) == 2)
        and all(NAME.fullmatch(p) for p in parts),
        "Проверьте ссылку на репозиторий",
    )
    require(
        job["upstream_provider"] == ("github" if gh else "gitlab"), "Проверьте источник"
    )
    api = (
        "https://api.github.com/repos/" + repo_path
        if gh
        else "https://gitlab.com/api/v4/projects/"
        + urllib.parse.quote(repo_path, safe="")
    )
    token = job.get("token", "")
    get = lambda path: read(api + path, token)[0]
    prev = job["snapshot"]
    project, etag = read(
        api,
        token,
        prev.get("etag", "") if not job["requested"] and not job["send"] else "",
    )
    snap = dict(prev)
    snap.pop("complaint", None)
    if project is not None:
        key = "full_name" if gh else "path_with_namespace"
        require(
            project
            and project.get(key, "").casefold() == repo_path.casefold()
            and not project.get("private", False)
            and (gh or project.get("visibility") == "public"),
            "Репозиторий закрыт, недоступен или перенесён",
        )
        pid = str(project["id"])
        require(
            not job["provider_id"] or job["provider_id"] == pid,
            "У репозитория сменился идентификатор. Нужна проверка владельца",
        )
        snap.update(
            etag=etag,
            provider_id=pid,
            description=str(project.get("description") or "")[:300],
            discussions=bool(project.get("has_discussions")),
            archived=project.get("archived", False),
            branch=project["default_branch"],
            pushed=project.get("pushed_at" if gh else "last_activity_at", ""),
            issues=bool(project.get("has_issues" if gh else "issues_enabled")),
        )
    if snap.get("pushed"):
        snap["age"] = (
            datetime.datetime.now(datetime.timezone.utc)
            - datetime.datetime.fromisoformat(snap["pushed"].replace("Z", "+00:00"))
        ).days
    require(not snap["archived"], "Репозиторий в архиве. Публикация приостановлена")
    if job.get("resolve") or job.get("feedback"):
        return feedback(api, token, gh, job)
    if job.get("machine_key"):
        require(gh, "Только GitHub")
        return first_contact(api, job, project)
    if job["send"]:
        if gh and job.get("account"):
            try:
                acc = job["account"]
                require(
                    job["consent"]
                    and not job["refused"]
                    and not job["issue"]
                    and project.get("private") is False
                    and project.get("visibility") == "public"
                    and job["provider_id"] == str(project["id"])
                    and snap["issues"]
                    and job["settings"]["contact"] in ("review", "auto"),
                    "Нет разрешения",
                )
                token = verified_account(acc["login"], acc["id"], acc["key"])
                require(
                    get(
                        "/issues?state=all&per_page=1&creator="
                        + urllib.parse.quote(acc["login"], safe="")
                    )
                    == [],
                    "Обращение уже существует",
                )
                if job["settings"]["contact"] == "auto":
                    for path in (
                        ".github/ISSUE_TEMPLATE",
                        ".github/ISSUE_TEMPLATE.md",
                        "docs/CONTRIBUTING.md",
                        "CONTRIBUTING.md",
                        ".github/CONTRIBUTING.md",
                        "SECURITY.md",
                    ):
                        require(not get("/contents/" + path), "Изучите правила проекта")
            except Stop as exc:
                return dict(error=str(exc), not_sent=True)
            except Exception:
                return dict(
                    error="Проверьте служебный аккаунт и доступ к репозиторию",
                    not_sent=True,
                )
        require(job["settings"]["contact"] in ("review", "auto"), "Отправка отключена")
        require(
            job["provider_id"]
            and job["consent"]
            and not job["refused"]
            and snap["issues"]
            and (token or (gh and job.get("app")))
            and not job["issue"],
            "Проверьте разрешение на обращения и ключ сервиса",
        )
        if job["settings"]["contact"] == "auto" and not job.get("account"):
            for name in ("CONTRIBUTING.md", ".github/CONTRIBUTING.md", "SECURITY.md"):
                route = (
                    "/contents/" + name
                    if gh
                    else "/repository/files/"
                    + urllib.parse.quote(name, safe="")
                    + "?ref=HEAD"
                )
                require(not get(route), "Сначала прочитайте правила репозитория")
        title = "OpenCart compatibility report · " + job["current_version"]
        body = job["message"] + "\n\n<!-- miro:" + job["module_id"] + " -->"
        data = {"title": title, ("body" if gh else "description"): body}
        # No issue request has been attempted if installation access fails.
        if gh and job.get("app") and not job.get("account"):
            try:
                token = github_installation(api, job["app"], job["provider_id"])
            except Stop as exc:
                return dict(error=str(exc), not_sent=True)
            except Exception:
                return dict(
                    error="Проверьте доступ GitHub App. Обращение не отправлено",
                    not_sent=True,
                )
        result, _ = read(api + "/issues", token, data=data)
        return dict(
            issue=int(result["number" if gh else "iid"]), note="Обращение отправлено"
        )
    if job["issue"] and job.get("track", True) and not job.get("refused"):
        issue = get("/issues/" + str(int(job["issue"])))
        snap.update(
            replies=int(issue.get("comments" if gh else "user_notes_count", 0)),
            issue_state=issue.get("state", ""),
        )
        if gh and job.get("stop") and snap["replies"] > job.get("replies", 0):
            comments = get(
                "/issues/"
                + str(int(job["issue"]))
                + "/comments?per_page=100&page="
                + str((snap["replies"] - 1) // 100 + 1)
            )
            snap["complaint"] = any(
                item.get("author_association") in ("OWNER", "MEMBER", "COLLABORATOR")
                and re.search(
                    r"(?i)\b(spam|unsubscribe|stop contacting|do not contact|don't contact|stop posting|спам|не пишите|не присылайте|отписаться)\b",
                    str(item.get("body", "")),
                )
                for item in comments
            )
    if job["settings"]["contact"] != "off" and (
        not snap.get("rules_checked") or job["requested"] or job["consent"]
    ):
        snap["rules"] = []
        for filename in ["CONTRIBUTING.md", ".github/CONTRIBUTING.md", "SECURITY.md"]:
            path = (
                "/contents/" + filename
                if gh
                else "/repository/files/"
                + urllib.parse.quote(filename, safe="")
                + "?ref=HEAD"
            )
            if get(path):
                snap["rules"].append(filename)
        snap["rules_checked"] = True
    release, release_tag = read(
        api + ("/releases/latest" if gh else "/releases?per_page=1"),
        token,
        prev.get("release_etag", "") if not job["requested"] else "",
    )
    if not gh and release is not None:
        require(isinstance(release, list) or release == {}, "Неожиданный ответ GitLab")
        release = release[0] if release else {}
    tag = release.get("tag_name", "") if release is not None else prev.get("tag", "")
    kind = "release"
    if not number(tag) or (
        release
        and (
            release.get("prerelease")
            or release.get("draft")
            or release.get("upcoming_release")
        )
    ):
        tags = get("/tags?per_page=50" if gh else "/repository/tags?per_page=50")
        tag = max(
            (t["name"] for t in tags if number(t["name"])), key=number, default=""
        )
        kind = "tag"
    version = number(tag)
    ref = urllib.parse.quote(tag or snap["branch"], safe="")
    commit = get(("/commits/" if gh else "/repository/commits/") + ref)
    sha = commit.get("sha" if gh else "id", "")
    require(SHA.fullmatch(sha), "Не удалось подтвердить версию исходников")
    snap.update(
        tag=tag,
        sha=sha,
        kind=kind if tag else "branch",
        release_etag=release_tag if kind == "release" else "",
    )
    current = number(job["current_version"])
    if prev.get("sha") and tag and prev.get("tag") == tag and prev["sha"] != sha:
        snap["moved"] = tag
    if tag and snap.get("moved") == tag:
        return dict(
            snapshot=snap, note="Автор заменил содержимое тега. Проверьте вручную"
        )
    if not tag or not version or not current:
        return dict(
            snapshot=snap,
            note="Нет стабильного номера версии. Сверьте изменения вручную"
            if sha != job["upstream_commit_sha"]
            else "Изменений нет",
        )
    if version <= current:
        return dict(
            snapshot=snap,
            note="Проверьте источник текущей версии"
            if version == current and sha != job["upstream_commit_sha"]
            else "Новых версий нет",
        )
    result = dict(
        snapshot=snap, note="Найдена версия " + tag, version=tag.lstrip("v"), sha=sha
    )
    if not job["prepare"] or job.get("known") == sha:
        return result
    old = job["upstream_commit_sha"]
    require(SHA.fullmatch(old), "Нет подтверждённой исходной версии")

    def archive(h):
        endpoint = (
            "https://codeload.github.com/" + repo_path + "/zip/" + h
            if gh
            else api + "/repository/archive.zip?sha=" + h
        )
        return read(endpoint, "", limit=job["settings"]["limit"] * MB, binary=True)[0]

    blob = archive(sha)
    report = compare(
        archive(old), blob, job["settings"]["expanded"], job["spdx_license"]
    )
    result.update(report=report, digest=hashlib.sha256(blob).hexdigest())
    # Source ZIPs contain an enclosing repository directory. Never install it as-is.
    if not report["docs"] and report["layout"]:
        with io.BytesIO(package(blob)) as buf:
            buf.seek(0, 2)
            require(
                buf.tell() <= job["settings"]["limit"] * MB, "Архив превышает лимит"
            )
            result["archive"] = base64.b64encode(buf.getvalue()).decode()
    return result


if __name__ == "__main__":
    resource.setrlimit(resource.RLIMIT_AS, (512 * MB, 512 * MB))
    resource.setrlimit(resource.RLIMIT_CPU, (20, 20))
    try:
        print(json.dumps(check(json.load(sys.stdin)), ensure_ascii=False))
    except urllib.error.URLError:
        print(json.dumps(dict(error="Нет соединения с источником. Повторим позже")))
    except Stop as exc:
        print(json.dumps(dict(error=str(exc))))
    except Exception:
        print(
            json.dumps(
                dict(error="Источник временно недоступен либо формат ответа изменился")
            )
        )
