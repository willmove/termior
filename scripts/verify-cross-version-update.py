"""Download two published portable releases, verify their checksums, then run the
cross-version upgrade smoke test (including rollback proof) between them.

Usage:
    python scripts/verify-cross-version-update.py --from 0.4.2 --to 0.4.3 \
        --platform linux --arch x86_64
"""
import argparse
import hashlib
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile
import urllib.request
import zipfile


def asset_name(version, platform, arch):
    ext = "zip" if platform == "windows" else "tar.gz"
    return f"termior-{version}-{platform}-{arch}.{ext}"


def download(url, dest):
    request = urllib.request.Request(url, headers={"User-Agent": "Termior-update-verification"})
    print(f"downloading {url}", flush=True)
    with urllib.request.urlopen(request, timeout=120) as response, dest.open("wb") as out:
        total = 0
        while True:
            chunk = response.read(256 * 1024)
            if not chunk:
                break
            out.write(chunk)
            total += len(chunk)
            if total % (8 * 1024 * 1024) < 256 * 1024:
                print(f"  {dest.name}: {total} bytes", flush=True)


def verify_sha256(path, sidecar):
    fields = sidecar.read_text(encoding="utf8").split()
    if len(fields) != 2 or fields[1].lstrip("*") != path.name:
        raise RuntimeError(f"malformed checksum sidecar: {sidecar}")
    digest = hashlib.file_digest(path.open("rb"), "sha256").hexdigest()
    if digest != fields[0]:
        raise RuntimeError(f"checksum mismatch for {path.name}")
    print(f"verified {digest}  {path.name}", flush=True)


def extract(archive, dest):
    if archive.suffix == ".zip":
        with zipfile.ZipFile(archive) as zf:
            zf.extractall(dest)
    else:
        with tarfile.open(archive, "r:gz") as tf:
            tf.extractall(dest, filter="data")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--from", dest="old", required=True)
    parser.add_argument("--to", dest="new", required=True)
    parser.add_argument("--platform", required=True)
    parser.add_argument("--arch", required=True)
    parser.add_argument("--repo", default="willmove/termior")
    args = parser.parse_args()

    base = f"https://github.com/{args.repo}/releases/download"
    with tempfile.TemporaryDirectory(prefix="termior update verification ") as tmp:
        scratch = Path(tmp)
        unpacked = {}
        for version in (args.old, args.new):
            name = asset_name(version, args.platform, args.arch)
            tag = f"v{version}"
            archive = scratch / name
            sidecar = scratch / f"{name}.sha256"
            download(f"{base}/{tag}/{name}", archive)
            download(f"{base}/{tag}/{name}.sha256", sidecar)
            verify_sha256(archive, sidecar)
            print(f"extracting {name}", flush=True)
            out = scratch / f"unpacked-{version}"
            out.mkdir()
            extract(archive, out)
            candidates = list(out.iterdir())
            if len(candidates) != 1 or not candidates[0].is_dir():
                raise RuntimeError(f"unexpected archive layout in {name}")
            unpacked[version] = candidates[0]
        print("running cross-version upgrade smoke", flush=True)
        cmd = [
            sys.executable,
            "scripts/verify-upgrade.py",
            str(unpacked[args.new]),
            "--previous",
            str(unpacked[args.old]),
            "--prove-rollback",
        ]
        subprocess.run(cmd, check=True)


if __name__ == "__main__":
    main()
