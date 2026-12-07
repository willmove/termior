"""Check the documents and embedded assets in an unpacked release package."""

import hashlib
from pathlib import Path
import re
import sys


ROOT = Path(__file__).resolve().parent.parent
DOCUMENTS = (
    "LICENSE", "LICENSE-APACHE", "NOTICE",
    "THIRD-PARTY-NOTICES.txt", "RUST-STDLIB-COPYRIGHT.html",
)
FONT_EXTENSIONS = {".ttf", ".otf", ".ttc", ".woff", ".woff2", ".pfb", ".pfa", ".bdf", ".pcf"}


def same_file(expected, packaged):
    if expected.read_bytes() != packaged.read_bytes():
        raise ValueError(f"{packaged} differs from {expected}")


def verify(package, documents, binary):
    for filename in DOCUMENTS:
        original = ROOT / ("target/release" if filename not in DOCUMENTS[:3] else "")
        same_file(original / filename, documents / filename)

    for path in package.rglob("*"):
        if path.is_file() and path.suffix.lower() in FONT_EXTENSIONS:
            raise ValueError(f"Review the license of the packaged font: {path}")

    icon_source = (ROOT / "crates/termior-ui-kit/src/icon.rs").read_text(encoding="utf-8")
    icons = re.findall(r'\w+\s*=>\s*"([a-z-]+)",', icon_source)
    data = binary.read_bytes()
    for icon in icons:
        artwork = (ROOT / f"assets/icons/ui/{icon}.svg").read_bytes()
        if artwork not in data:
            raise ValueError(f"{binary} is missing embedded UI icon {icon}")
    for icon in package.rglob("app.termior.Termior.*"):
        if icon.suffix in {".png", ".svg"} and "hicolor" in icon.parts:
            marker = icon.parts.index("hicolor")
            expected = ROOT / "assets/icons" / Path(*icon.parts[marker:])
            same_file(expected, icon)
    for filename in ("termior.icns", "termior.ico"):
        for icon in package.rglob(filename):
            same_file(ROOT / "assets/icons" / filename, icon)
    print(f"Verified {len(icons)} embedded icons and {len(DOCUMENTS)} notices in {package}")

    native = documents / "appimage-licenses"
    if native.is_dir():
        recorded = set()
        for line in (native / "ubuntu-libraries.tsv").read_text().splitlines()[1:]:
            filename, binary_package, _, source, _, sha256 = line.split("\t")
            path = package / "usr/lib" / filename
            if hashlib.sha256(path.read_bytes()).hexdigest() != sha256:
                raise ValueError(f"{filename} differs from its audited Ubuntu file")
            if not (native / f"{binary_package.split(':')[0]}.copyright").stat().st_size:
                raise ValueError(f"{filename} has an empty copyright file")
            if not any((ROOT / "target/third-party-sources/ubuntu" / source).glob("*.dsc")):
                raise ValueError(f"{filename} is missing its source package")
            recorded.add(path)
        libraries = set((package / "usr/lib").iterdir())
        if libraries != recorded:
            raise ValueError(f"AppImage library inventory differs: {libraries ^ recorded}")
        print(f"Verified {len(recorded)} AppImage shared libraries and source packages")


if __name__ == "__main__":
    verify(*(Path(arg) for arg in sys.argv[1:]))
