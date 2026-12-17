"""Stage an unpacked Termior distribution, upgrade it, then check native startup.

Usage: python scripts/verify-upgrade.py CURRENT_DIRECTORY [--previous OLD_DIRECTORY]
Never modifies the source installations. Each run owns a fresh profile.
"""
import argparse
import filecmp
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


def executable():
    if sys.platform == "win32":
        return Path("termior.exe")
    if sys.platform == "darwin":
        return Path("Termior.app/Contents/MacOS/termior")
    return Path("bin/termior")


class InjectedFailure(Exception):
    """A failed startup after profile migration."""


def smoke(source, scratch, label, inject=False):
    install = scratch / "installed"
    source = source.resolve(strict=True)
    binary = source / executable()
    if not binary.is_file():
        raise FileNotFoundError(binary)
    # Replace the app tree independently of user data, just as portable
    # distributions do. Keep rollback possible until first paint succeeds.
    staged = scratch / "next"
    shutil.copytree(source, staged, symlinks=True)
    old = scratch / "old"
    profile = scratch / "profile"
    backup = scratch / "saved-profile"
    if install.exists():
        shutil.copytree(profile, backup, symlinks=True)
        install.rename(old)
    try:
        staged.rename(install)
        check_startup(scratch, label, binary)
        if inject:
            (profile / "Termior-settings.json").write_bytes(b"bad migration")
            raise InjectedFailure()
    except BaseException:
        if old.exists():
            if install.exists():
                install.rename(scratch / "rejected")
            old.rename(install)
            profile.rename(scratch / "rejected-profile")
            backup.rename(profile)
            check_startup(scratch, "rollback", install / executable())
        raise


def check_startup(scratch, label, binary):
    app = scratch / "installed" / executable()
    with app.open("rb") as f:
        digest = hashlib.file_digest(f, "sha256").hexdigest()
    print(f"{label} {digest}  {binary}", flush=True)
    profile = scratch / "profile"
    project = scratch / "project"
    env = {k: v for k, v in os.environ.items() if not k.startswith("TERMIOR_")}
    env.update(TERMIOR_DATA_DIR=str(profile), TERMIOR_SMOKE_TEST="1")
    output = subprocess.run(
        [str(app), "--workspace", str(project)], cwd=project, env=env,
        capture_output=True, timeout=60, check=False,
    )
    if output.returncode or b"TERMIOR_SMOKE_OK" not in output.stdout:
        raise RuntimeError(f"startup {output.returncode}: {output.stderr[-2000:]!r}")
    if (project / "中文.txt").read_text(encoding="utf8") != "Termior\n":
        raise RuntimeError("project modified")
    for key, value in (("language", "zh-CN"), ("vim_mode", True)):
        settings = json.loads((profile / "Termior-settings.json").read_text(encoding="utf8"))
        if settings.get(key) != value:
            raise RuntimeError(f"lost preference {key}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("current", type=Path)
    parser.add_argument("--previous", type=Path)
    parser.add_argument("--prove-rollback", action="store_true")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="termior upgrade ") as tmp:
        scratch = Path(tmp)
        profile = scratch / "profile"
        project = scratch / "project"
        profile.mkdir()
        project.mkdir()
        (project / "中文.txt").write_text("Termior\n", encoding="utf8")
        (profile / "Termior-settings.json").write_text(
            json.dumps({"language": "zh-CN", "vim_mode": True}), encoding="utf8"
        )
        smoke(args.previous or args.current, scratch, "install")
        if args.prove_rollback:
            try:
                smoke(args.current, scratch, "trial", inject=True)
            except InjectedFailure:
                if not filecmp.cmp(
                    scratch / "installed" / executable(),
                    (args.previous or args.current) / executable(), shallow=False,
                ):
                    raise RuntimeError("rollback binary differs from previous version")
                print("TERMIOR_ROLLBACK_SMOKE_OK")
        smoke(args.current, scratch, "upgrade" if args.previous else "reinstall")
        print("TERMIOR_UPGRADE_SMOKE_OK")


if __name__ == "__main__":
    main()
