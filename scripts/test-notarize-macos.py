#!/usr/bin/env python3
"""Exercise the notarization script without Apple credentials or network access."""

import base64
import os
from pathlib import Path
import subprocess
import tempfile
import unittest


SCRIPT = Path(__file__).with_name("notarize-macos.sh")


class NotarizationScriptTest(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.tools = self.root / "bin"
        self.tools.mkdir()
        self.calls = self.root / "calls"
        for name, body in {
            "codesign": 'printf "codesign\\n" >> "$CALLS"',
            "ditto": 'printf "ditto\\n" >> "$CALLS"; touch "${@: -1}"',
            "xcrun": """
printf '%s %s\n' "$1" "$2" >> "$CALLS"
case "$1 $2" in
  "notarytool submit")
    if [[ "${FAIL_SUBMIT:-}" == 1 ]]; then exit 1; fi
    case "$3" in
      *.zip) echo "submission app" >> "$CALLS";;
      *.dmg) echo "submission dmg" >> "$CALLS";;
      *) exit 1;;
    esac
    printf '{"id":"test-id","status":"%s"}\n' "${NOTARY_STATUS:-Accepted}"
    ;;
  "notarytool log") echo '{"status":"Accepted","issues":null}';;
  "stapler staple") test "${FAIL_STAPLE:-}" != 1;;
  "stapler validate") test "${FAIL_VALIDATE:-}" != 1;;
  *) exit 1;;
esac
""",
        }.items():
            command = self.tools / name
            command.write_text("#!/usr/bin/env bash\nset -euo pipefail\n" + body + "\n")
            command.chmod(0o755)
        self.env = {
            "PATH": f"{self.tools}:{os.environ['PATH']}",
            "RUNNER_TEMP": str(self.root),
            "CALLS": str(self.calls),
            "APPLE_API_KEY_ID": "key-id",
            "APPLE_API_ISSUER_ID": "issuer-id",
            "APPLE_API_PRIVATE_KEY_BASE64": base64.b64encode(b"test-key").decode(),
        }

    def run_script(self, name, *, expected_success=True, extra_env=None):
        target = self.root / name
        if target.suffix == ".app":
            target.mkdir()
        else:
            target.touch()
        env = self.env | (extra_env or {})
        result = subprocess.run(
            ["bash", str(SCRIPT), str(target)],
            env=env,
            text=True,
            capture_output=True,
            check=False,
        )
        self.assertEqual(result.returncode == 0, expected_success, result.stderr)
        self.assertFalse(list(self.root.glob("termior-notary.*")))
        return self.calls.read_text() if self.calls.exists() else ""

    def test_app_is_submitted_as_zip_then_stapled(self):
        calls = self.run_script("Termior.app")
        self.assertIn("ditto\n", calls)
        self.assertIn("submission app\n", calls)
        self.assertIn("stapler staple\nstapler validate\n", calls)

    def test_dmg_is_submitted_directly(self):
        calls = self.run_script("Termior.dmg")
        self.assertIn("submission dmg\n", calls)
        self.assertNotIn("ditto\n", calls)

    def test_notary_rejection_prevents_stapling(self):
        calls = self.run_script(
            "Termior.app", expected_success=False, extra_env={"NOTARY_STATUS": "Invalid"}
        )
        self.assertIn("notarytool log\n", calls)
        self.assertNotIn("stapler staple\n", calls)

    def test_submit_and_staple_errors_fail(self):
        for flag in ("FAIL_SUBMIT", "FAIL_STAPLE", "FAIL_VALIDATE"):
            with self.subTest(flag=flag):
                self.calls.unlink(missing_ok=True)
                self.run_script(
                    f"{flag}.dmg", expected_success=False, extra_env={flag: "1"}
                )

    def test_partial_api_credentials_do_not_fall_back(self):
        calls = self.run_script(
            "Termior.app", expected_success=False,
            extra_env={
                "APPLE_API_ISSUER_ID": "",
                "APPLE_ID": "test",
                "APPLE_APP_SPECIFIC_PASSWORD": "test",
                "APPLE_TEAM_ID": "test",
            },
        )
        self.assertNotIn("notarytool submit\n", calls)

    def test_apple_id_fallback(self):
        calls = self.run_script(
            "Termior.dmg",
            extra_env={
                "APPLE_API_KEY_ID": "",
                "APPLE_API_ISSUER_ID": "",
                "APPLE_API_PRIVATE_KEY_BASE64": "",
                "APPLE_ID": "test",
                "APPLE_APP_SPECIFIC_PASSWORD": "test",
                "APPLE_TEAM_ID": "test",
            },
        )
        self.assertIn("notarytool submit\n", calls)


if __name__ == "__main__":
    unittest.main()
