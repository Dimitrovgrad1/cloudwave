"""Build the updater manifest and the public SHA256SUMS from the final assets."""

import argparse
import hashlib
import json
from pathlib import Path
import re
import tomllib


def sha256(path):
    if not path.is_file() or path.is_symlink() or path.stat().st_size == 0:
        raise ValueError(f"Missing, symlink or empty file: {path}")
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def manifest(dist, repository, version, notes):
    if not re.fullmatch(r"[a-zA-Z0-9._-]+/[a-zA-Z0-9._-]+", repository):
        raise ValueError("Invalid GitHub repository")
    if not re.fullmatch(r"\d+\.\d+\.\d+(?:-[a-zA-Z0-9.-]+)?", version):
        raise ValueError("Expected a release version or a prerelease version")
    base = f"https://github.com/{repository}/releases/download/v{version}/"
    release = {
        "version": version,
        "channel": "beta" if "-" in version else "stable",
        "changelog": notes.strip(),
    }
    checksums = {}
    for platform, suffix in (
        ("windows", "x64-setup.exe"),
        ("linux", "linux_x64.tar.gz"),
        ("portable", "x64-portable.zip"),
    ):
        name = f"CloudWave_{version}_{suffix}"
        checksums[name] = sha256(dist / name)
        if platform != "portable":
            release[platform] = {"url": base + name, "sha256": checksums[name]}
    latest = dist / "latest.json"
    latest.write_text(json.dumps(release, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    checksums[latest.name] = sha256(latest)
    (dist / "SHA256SUMS").write_text(
        "".join(f"{digest}  {name}\n" for name, digest in sorted(checksums.items())),
        encoding="ascii",
    )


if __name__ == "__main__":
    cli = argparse.ArgumentParser()
    cli.add_argument("repository")
    cli.add_argument("tag")
    cli.add_argument("notes", type=Path)
    cli.add_argument("--dist", type=Path, default=Path("dist"))
    args = cli.parse_args()
    version = tomllib.loads(Path("Cargo.toml").read_text(encoding="utf-8"))["package"]["version"]
    if args.tag != f"v{version}":
        cli.error("The release tag must match the Cargo.toml version")
    manifest(args.dist, args.repository, version, args.notes.read_text(encoding="utf-8"))
