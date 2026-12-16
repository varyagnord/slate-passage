"""Offline integrity check for the security review instructions, not an app audit."""
import hashlib
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
AGENTS = ROOT / ".agents"
SKILLS = AGENTS / "skills"
LOCAL = "miro-security-audit"
EXTERNAL = {"rust-review", "sharp-edges", "differential-review",
            "audit-context-building", "security-threat-model"}


def require(valid, message):
    if not valid:
        sys.exit(message)


def main():
    for directory in (AGENTS, SKILLS):
        require(not directory.is_symlink(), f"Unexpected link: {directory}")
    registered = set()
    for line in (AGENTS / "sources.txt").read_text().splitlines():
        _, rev, *paths = line.split()
        require(len(rev) == 40 and all(c in "0123456789abcdef" for c in rev),
                "Expected a full Git commit hash")
        for path in paths:
            name = Path(path).name
            require(name not in registered, f"Duplicate skill: {name}")
            registered.add(name)
    require(EXTERNAL <= registered and LOCAL not in registered, "Check security skill registry")
    expected = {}
    for line in (AGENTS / "security-skills.sha256").read_text().splitlines():
        digest, name = line.split("  ", 1)
        require(name not in expected, f"Duplicate file: {name}")
        expected[name] = digest
    actual = {"@sources": hashlib.sha256((AGENTS / "sources.txt").read_bytes()).hexdigest()}
    for name in sorted(EXTERNAL | {LOCAL}):
        folder = SKILLS / name
        require(not folder.is_symlink() and (folder / "SKILL.md").is_file(),
                f"Missing or linked skill: {name}")
        for path in folder.rglob("*"):
            require(not path.is_symlink(), f"Unexpected link: {path}")
            if path.is_dir():
                continue
            require(path.is_file() and not path.stat().st_mode & 0o111,
                    f"Unexpected file type or executable: {path}")
            actual[path.relative_to(SKILLS).as_posix()] = hashlib.sha256(path.read_bytes()).hexdigest()
    changes = sorted(k for k in actual.keys() | expected.keys() if actual.get(k) != expected.get(k))
    require(not changes, f"Review security skill files: {changes}")
    print(f"Verified {len(EXTERNAL)+1} security skills, {len(actual)-1} files and source registry")


if __name__ == "__main__":
    main()
