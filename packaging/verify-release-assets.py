"""Check the documents and embedded assets in an unpacked release package."""

import hashlib
import os
from pathlib import Path
import re
import sys
import tarfile


ROOT = Path(__file__).resolve().parent.parent
DOCUMENTS = (
    "LICENSE", "LICENSE-APACHE", "NOTICE",
    "THIRD-PARTY-NOTICES.txt", "RUST-STDLIB-COPYRIGHT.html",
)
FONT_EXTENSIONS = {".ttf", ".otf", ".ttc", ".woff", ".woff2", ".pfb", ".pfa", ".bdf", ".pcf"}


def same_file(expected, packaged):
    if expected.read_bytes() != packaged.read_bytes():
        raise ValueError(f"{packaged} differs from {expected}")


def executable_arch(data):
    # Both Windows on ARM and Apple Silicon can run Intel apps via translation.
    # Check the payload itself, even after a successful native launch test.
    if data.startswith(b"MZ"):
        offset = int.from_bytes(data[60:64], "little")
        if data[offset:offset + 4] != b"PE\0\0":
            raise ValueError("Missing PE signature")
        return {0x8664: "x86_64", 0xAA64: "aarch64"}.get(
            int.from_bytes(data[offset + 4:offset + 6], "little"))
    if data.startswith(b"\x7fELF\x02\x01"):
        return {62: "x86_64", 183: "aarch64"}.get(int.from_bytes(data[18:20], "little"))
    if data.startswith(b"\xcf\xfa\xed\xfe"):
        return {0x1000007: "x86_64", 0x100000C: "aarch64"}.get(int.from_bytes(data[4:8], "little"))
    raise ValueError("Unsupported executable format")


def verify(package, documents, binary, source_archive=None):
    for filename in DOCUMENTS:
        original = ROOT / ("target/release" if filename not in DOCUMENTS[:3] else "")
        same_file(original / filename, documents / filename)

    shared_libraries = set()
    for path in package.rglob("*"):
        if path.is_file() and path.suffix.lower() in FONT_EXTENSIONS:
            raise ValueError(f"Review the license of the packaged font: {path}")
        if path.is_file() and re.search(r'\.(dll|dylib|so(?:\.\d+)*)$', path.name, re.IGNORECASE):
            shared_libraries.add(path)

    icon_source = (ROOT / "crates/termior-ui-kit/src/icon.rs").read_text(encoding="utf-8")
    icons = re.findall(r'\w+\s*=>\s*"([a-z-]+)",', icon_source)
    data = binary.read_bytes()
    expected_arch = os.environ.get("TERMIOR_ARCH")
    if expected_arch and executable_arch(data) != expected_arch:
        raise ValueError(f"{binary} does not match the {expected_arch} package")
    for icon in icons:
        artwork = (ROOT / f"assets/icons/ui/{icon}.svg").read_bytes()
        if artwork not in data:
            raise ValueError(f"{binary} is missing embedded UI icon {icon}")
    for icon in package.rglob("app.termior.Termior.*"):
        if icon.suffix in {".png", ".svg"} and "hicolor" in icon.parts:
            marker = icon.parts.index("hicolor")
            expected = ROOT / "assets/icons" / Path(*icon.parts[marker:])
            same_file(expected, icon)
    if binary.suffix == ".exe":
        same_file(ROOT / "assets/icons/termior.ico", binary.with_name("termior.ico"))
    elif binary.parent.name == "MacOS":
        same_file(ROOT / "assets/icons/termior.icns", documents / "termior.icns")
    else:
        icon_path = Path("share/icons/hicolor/256x256/apps/app.termior.Termior.png")
        bundled_icon = binary.parent.parent / icon_path
        same_file(ROOT / "assets/icons/hicolor/256x256/apps/app.termior.Termior.png", bundled_icon)
        if source_archive:
            same_file(bundled_icon, package / bundled_icon.name)
    print(f"Verified {len(icons)} embedded icons and {len(DOCUMENTS)} notices in {package}")

    native = documents / "appimage-licenses"
    recorded = set()
    if source_archive:
        expected_sources = set()
        for line in (native / "ubuntu-libraries.tsv").read_text().splitlines()[1:]:
            filename, binary_package, _, source, version, sha256 = line.split("\t")
            path = package / "usr/lib" / filename
            if hashlib.sha256(path.read_bytes()).hexdigest() != sha256:
                raise ValueError(f"{filename} differs from its audited Ubuntu file")
            if not (native / f"{binary_package.split(':')[0]}.copyright").stat().st_size:
                raise ValueError(f"{filename} has an empty copyright file")
            expected_sources.add((source, version))
            recorded.add(path)
        with tarfile.open(source_archive) as archive:
            sources = set()
            for member in archive:
                if member.name.startswith("third-party-sources/ubuntu/") and member.name.endswith(".dsc"):
                    data = archive.extractfile(member).read().decode()
                    source = re.search(r"^Source: ([^\s]+)$", data, re.MULTILINE).group(1)
                    version = re.search(r"^Version: ([^\s]+)$", data, re.MULTILINE).group(1)
                    sources.add((source, version))
            if sources != expected_sources:
                raise ValueError(f"Ubuntu corresponding source versions differ: {sources ^ expected_sources}")
        print(f"Verified {len(recorded)} AppImage shared libraries and source packages")
    if shared_libraries != recorded:
        raise ValueError(f"Review the package's shared library inventory: {shared_libraries ^ recorded}")


if __name__ == "__main__":
    verify(*(Path(arg) for arg in sys.argv[1:]))
