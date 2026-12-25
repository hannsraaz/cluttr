"""Publish an already-tested MSI from the tag workflow. Requires Python 3.11+."""
import hashlib
import http.client
import json
import os
from pathlib import Path
import re
import sys
import tomllib

GUIDE = Path(__file__).resolve().parent.parent / "Cluttr-User-Guide.pdf"


def version_tuple(tag):
    if not re.fullmatch(r"v(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)", tag, re.ASCII):
        raise ValueError(f"Expected a stable vMAJOR.MINOR.PATCH tag, got {tag!r}")
    return tuple(map(int, tag[1:].split(".")))


def check_version():
    version = tomllib.loads(Path("Cargo.toml").read_text("utf-8"))["workspace"]["package"]["version"]
    version_tuple("v" + version)
    if os.environ["GITHUB_REF_TYPE"] == "tag" and os.environ["GITHUB_REF_NAME"] != "v" + version:
        raise ValueError(f"Tag must match the workspace version v{version}")
    return version


def api(method, path, body=None):
    binary = isinstance(body, bytes)
    host = "uploads.github.com" if binary else "api.github.com"
    headers = {"Authorization": "Bearer " + os.environ["GH_TOKEN"],
               "User-Agent": "Cluttr-release", "Accept": "application/vnd.github+json"}
    if binary:
        headers["Content-Type"] = "application/pdf" if path.endswith(".pdf") else "application/octet-stream"
    elif body is not None:
        headers["Content-Type"] = "application/json"
        body = json.dumps(body).encode()
    conn = http.client.HTTPSConnection(host, timeout=90)
    try:
        conn.request(method, f"/repos/{os.environ['GITHUB_REPOSITORY']}/{path}", body, headers)
        response = conn.getresponse()
        data = json.load(response)
        if not 200 <= response.status < 300:
            raise RuntimeError(f"{method} {path}: {response.status} {data.get('message')}")
        return data
    finally:
        conn.close()


def publish(tag, payload, expected, commit):
    digest = hashlib.sha256(payload).hexdigest()
    if digest != expected:
        raise ValueError("Downloaded MSI does not match the verified build")
    latest = api("GET", "releases/latest")["tag_name"]
    if version_tuple(tag) <= version_tuple(latest):
        raise ValueError(f"{tag} must be newer than {latest}")
    # Resolve lightweight and annotated tags to the tested commit.
    if api("GET", f"commits/{tag}")["sha"] != commit:
        raise ValueError("The release tag moved after the build started")
    name = "Cluttr-x64.msi"
    guide = GUIDE.read_bytes()
    repo = os.environ["GITHUB_REPOSITORY"]
    notes = (f"[Download Cluttr for Windows x64](https://github.com/{repo}/releases/download/{tag}/{name})\n\n"
             f"[User guide (PDF)](https://github.com/{repo}/releases/download/{tag}/{GUIDE.name})\n\n"
             "Choose **Set up Downloads** to sort existing files and start monitoring. "
             "When upgrading, quit Cluttr from the tray first. This installer is unsigned.\n\n"
             f"SHA-256 for both installer filenames\n\n```text\n{digest}\n```\n")
    release = api("POST", "releases", {
        "tag_name": tag, "target_commitish": commit, "draft": True,
        "name": f"Cluttr {tag}", "generate_release_notes": True, "body": notes,
    })
    path = f"releases/{release['id']}"
    print(f"Created draft {release['id']}. If upload fails, inspect it before retrying.")
    for filename, data in ((name, payload), (f"Cluttr-{tag[1:]}-x64.msi", payload), (GUIDE.name, guide)):
        asset = api("POST", f"{path}/assets?name={filename}", data)
        if (asset["state"], asset["name"], asset["digest"]) != ("uploaded", filename, "sha256:" + hashlib.sha256(data).hexdigest()):
            raise RuntimeError(f"GitHub did not verify {filename}. Release left as a draft.")
    published = api("PATCH", path, {"draft": False, "make_latest": "true"})
    print(published["html_url"])


if __name__ == "__main__":
    version = check_version()
    if sys.argv[1:] == ["--check"]:
        print("version=" + version)
    elif (not sys.argv[1:] and os.environ["GITHUB_EVENT_NAME"] == "push"
          and os.environ["GITHUB_REF_TYPE"] == "tag"):
        msi = Path(f"dist/Cluttr-{version}-x64.msi")
        publish("v" + version, msi.read_bytes(), os.environ["MSI_SHA256"], os.environ["GITHUB_SHA"])
    else:
        sys.exit("Publishing requires a version tag push.")
