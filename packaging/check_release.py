"""Check a GitHub draft against the exact files that passed the Windows tests."""
import hashlib
import json
from pathlib import Path
import re
import sys

FILES = {"Etcher-Setup-x64.exe", "Etcher.streamDeckPlugin", "Etcher-source.zip"}


def verify(release, tag, commit, expected):
    if not release["draft"] or release["tag_name"] != tag or release["target_commitish"] != commit:
        raise ValueError("Wrong draft, tag or commit")
    assets = {item["name"]: item for item in release["assets"]}
    if set(assets) != FILES | {"SHA256SUMS.txt"} or set(expected) != FILES:
        raise ValueError("Unexpected or missing files")
    for name, item in assets.items():
        if item["state"] != "uploaded" or item["size"] <= 0:
            raise ValueError("Incomplete download: " + name)
    lines = release["body"].splitlines()
    start = lines.index("<!-- release-scan:start -->")
    end = lines.index("<!-- release-scan:end -->", start + 1)
    alerts = []
    for name in sorted(FILES):
        digest = expected[name]
        if not re.fullmatch("[a-f0-9]{64}", digest) or assets[name]["digest"] != "sha256:" + digest:
            raise ValueError("Unexpected file contents: " + name)
        prefix = f"| `{name}` | `{digest}` | "
        rows = [s[len(prefix):] for s in lines[start:end] if s.startswith(prefix)]
        link = re.escape(f"(https://www.virustotal.com/gui/file/{digest}) |")
        match = re.fullmatch(r"\[(\d+) of ([1-9]\d*) flagged\]" + link, rows[0]) if len(rows) == 1 else None
        if not match or int(match[1]) != 0:
            alerts.append(name)
    if alerts:
        raise ValueError("Review required for " + ", ".join(alerts))


if __name__ == "__main__":
    release = json.load(sys.stdin)
    directory = Path(sys.argv[3])
    expected = {name: hashlib.sha256((directory / name).read_bytes()).hexdigest() for name in FILES}
    checksums = (directory / "SHA256SUMS.txt").read_bytes()
    manifest = {name: sha for sha, name in (line.split() for line in checksums.decode().splitlines())}
    if manifest != expected or release["assets"] == []:
        raise ValueError("Checksums disagree with tested files")
    verify(release, sys.argv[1], sys.argv[2], expected)
    published = next(i for i in release["assets"] if i["name"] == "SHA256SUMS.txt")
    if published["digest"] != "sha256:" + hashlib.sha256(checksums).hexdigest():
        raise ValueError("Checksum download differs from the verified list")
    print("Draft contents, checksums and scan results verified")
