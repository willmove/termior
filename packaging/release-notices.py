"""Generate the release notices for one Cargo target from the locked desktop graph."""

import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import tomllib
from urllib.parse import quote


ROOT = Path(__file__).resolve().parent.parent
VERSION = "0.9.3"
TOOLS = {
    "aarch64-pc-windows-msvc": "f05a79c38eeffa45098091f6325682ef0801a1078b4e706e024585fa2bfb641b",
    "aarch64-unknown-linux-musl": "eb4d9ff6ebd2518152a8308729431a04b3836e71d2bd5ead7aea69f91a71162e",
    "aarch64-apple-darwin": "45520df8680978a6e7c4023ace0e3f311c73efc208cd68e5a7f4ed4822fa0349",
    "x86_64-unknown-linux-musl": "3ad1e94ea1e63d69d1961f4fb15ccbbe9575d906111f96d2cb4dce6df48f71b4",
    "x86_64-pc-windows-msvc": "9e2942533ef1c592c4a70bdb384cae1550a3f5fc9ae40379b6662e3d2f16fe02",
}
SOURCE_DIR = ROOT / "target/third-party-sources/rust"
NATIVE_NOTICES = {
    "libgit2-sys": (
        "libgit2/COPYING",
        "libgit2/AUTHORS",
        "libgit2/deps/llhttp/LICENSE-MIT",
        "libgit2/deps/pcre2/LICENCE.md",
        "libgit2/deps/winhttp/COPYING.LGPL",
        "libgit2/deps/xdiff/xdiffi.c",
        "libgit2/deps/xdiff/xhistogram.c",
    ),
    "libz-sys": ("src/zlib/LICENSE",),
    "ring": ("LICENSE", "LICENSE-BoringSSL", "LICENSE-other-bits"),
}
COPYRIGHT = re.compile(r"^\s*(?://!?|/\*+|\*|#)?\s*Copyright\s+.*$", re.IGNORECASE)


def run(*args):
    return subprocess.check_output(args, cwd=ROOT, encoding="utf-8")


def download(url, path, sha256):
    subprocess.run(
        ["curl", "--fail", "--location", "--silent", "--show-error",
         "--retry", "3", "--max-time", "120", "--output", str(path), url],
        check=True,
    )
    if hashlib.sha256(path.read_bytes()).hexdigest() != sha256:
        raise ValueError(f"SHA-256 mismatch for {url}")


def cargo_about(directory):
    host = next(line[6:] for line in run("rustc", "-vV").splitlines() if line.startswith("host: "))
    if host == "x86_64-apple-darwin":
        # Upstream provides no Intel Mac binary for this version.
        subprocess.run(
            ["cargo", "install", "--locked", "--debug", "--root", str(directory),
             "cargo-about", "--version", f"={VERSION}", "--features", "cli"],
            cwd=ROOT, check=True,
        )
        return directory / "bin/cargo-about"
    tool_target = host.replace("-unknown-linux-gnu", "-unknown-linux-musl")
    asset = f"cargo-about-{VERSION}-{tool_target}.tar.gz"
    archive = directory / asset
    download(
        f"https://github.com/EmbarkStudios/cargo-about/releases/download/{VERSION}/{asset}",
        archive, TOOLS[tool_target],
    )
    tool_name = "cargo-about.exe" if os.name == "nt" else "cargo-about"
    with tarfile.open(archive) as packaged:
        member, = [entry for entry in packaged.getmembers()
                   if entry.isfile() and Path(entry.name).name == tool_name]
        tool = directory / tool_name
        tool.write_bytes(packaged.extractfile(member).read())
        tool.chmod(0o755)
    return tool


def crate_source(package, lock):
    name, version = package["name"], package["version"]
    source = package["source"]
    if source != "registry+https://github.com/rust-lang/crates.io-index":
        raise ValueError(f"Review corresponding source delivery for {name} {version} from {source}")
    key = (name, version)
    entry = lock[key]
    archive = f"{name}-{version}.crate"
    url = f"https://static.crates.io/crates/{name}/{quote(archive)}"
    return url, archive, entry["checksum"]


def crate_attributions(package):
    # Preserve copyright headers when a registry package only declares a
    # license identifier and the report has to use a standard license text.
    root = Path(package["manifest_path"]).parent
    notices = set()
    for path in root.iterdir():
        if path.is_file() and path.name.upper().startswith(
            ("COPYRIGHT", "LICENCE", "LICENSE", "NOTICE", "COPYING")
        ):
            notices.add(path.read_text(encoding="utf-8", errors="replace").strip())
    if not notices:
        for path in root.glob("src/**/*.rs"):
            for line in path.read_text(encoding="utf-8", errors="replace").splitlines()[:25]:
                if match := COPYRIGHT.match(line):
                    notices.add(match.group().strip("/#*! "))
    return sorted(notices)


def generate(target, collect_sources):
    subprocess.run(["cargo", "fetch", "--locked"], cwd=ROOT, check=True)
    # Windows scanners can retain a handle to the tool after it has exited.
    with tempfile.TemporaryDirectory(ignore_cleanup_errors=os.name == "nt") as temp:
        tool = cargo_about(Path(temp))
        report_path = Path(temp) / "licenses.json"
        run(
            str(tool), "about", "generate", "--locked", "--offline", "--fail", "--target", target,
            "--manifest-path", "crates/termior/Cargo.toml",
            "--config", "packaging/about.toml", "--format", "json", "-o", str(report_path),
        )
        report = json.loads(report_path.read_text(encoding="utf-8"))
    lock = {(entry["name"], entry["version"]): entry
            for entry in tomllib.loads((ROOT / "Cargo.lock").read_text())["package"]}
    sections = [
        f"Termior third-party notices — {target}",
        "The termior-<version>-third-party-sources.tar.gz asset accompanies these packages "
        "on the same GitHub Releases page. It includes this release's Termior source, "
        "the Cargo sources, x86_64 AppImage sources and rebuild instructions. "
        "ARM64 AppImage sources are in termior-<version>-linux-aarch64-appimage-sources.tar.gz. "
        "Termior's own MIT terms are in LICENSE.",
        "Font rendering uses fonts installed on the host. These packages do not include font files.",
        "Lucide icons and Feather-derived icons: the upstream ISC and MIT texts follow.",
        (ROOT / "assets/icons/ui/LICENSE.lucide").read_text(),
    ]
    if target.endswith("windows-msvc"):
        sections.extend([
            "The Windows setup executable is produced with Inno Setup 6.7.1. "
            "The following Inno Setup and LZMA notices apply to the installer.",
            (ROOT / "packaging/windows/LICENSE-Inno-Setup.txt").read_text(),
            (ROOT / "packaging/windows/LICENSE-LZMA-SDK.txt").read_text(),
        ])
    sources = {}
    for grant in report["licenses"]:
        users = sorted((item["crate"] for item in grant["used_by"]),
                       key=lambda package: (package["name"], package["version"]))
        sections.extend([
            f'{grant["id"]}: ' + ", ".join(
                f'{package["name"]} {package["version"]}' for package in users
            ),
            grant["text"].strip(),
        ])
        for package in users:
            if grant["id"] == "MPL-2.0" or package["name"] == "libgit2-sys":
                url, archive, sha256 = crate_source(package, lock)
                sources[archive] = (url, sha256)
            if not grant.get("source_path") and package["source"]:
                attributions = crate_attributions(package)
                origin = package.get("repository") or package["source"]
                authors = ", ".join(package["authors"])
                sections.extend([
                    f'{package["name"]} {package["version"]} — {origin}',
                    *(["Upstream authors: " + authors] if authors else []),
                    *attributions,
                ])

    for item in report["crates"]:
        package = item["package"]
        if package["name"] in NATIVE_NOTICES:
            package_path = Path(package["manifest_path"]).parent
            for name in NATIVE_NOTICES[package["name"]]:
                text = (package_path / name).read_text(encoding="utf-8")
                if "/xdiff/" in name:
                    text = text.split("*/", 1)[0] + "*/"
                sections.extend([f'{package["name"]} {package["version"]}: {name}',
                                 text])

    rust_notices = Path(run("rustc", "--print", "sysroot").strip()) / "share/doc/rust/COPYRIGHT-library.html"
    if not rust_notices.is_file():
        subprocess.run(["rustup", "component", "add", "rust-docs"], cwd=ROOT, check=True)
    output = ROOT / "target/release"
    output.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(rust_notices, output / "RUST-STDLIB-COPYRIGHT.html")
    sections.extend(["Matching sources for this target:", *(
        f"{archive}  SHA-256 {sha256}  {url}"
        for archive, (url, sha256) in sorted(sources.items())
    )])
    (output / "THIRD-PARTY-NOTICES.txt").write_text(
        "\n\n".join(section.rstrip() for section in sections) + "\n",
        encoding="utf-8", newline="\n",
    )
    if collect_sources:
        SOURCE_DIR.mkdir(parents=True, exist_ok=True)
        for archive, (url, sha256) in sources.items():
            download(url, SOURCE_DIR / archive, sha256)
    print(f"Generated {target} notices for {len(report['crates'])} Cargo packages")


if __name__ == "__main__":
    generate(sys.argv[1], "--collect-sources" in sys.argv[2:])
