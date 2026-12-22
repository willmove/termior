#!/usr/bin/env bash
# Submit an app or disk image and attach its Apple notarization ticket.
set -euo pipefail

if [[ $# -ne 1 ]]; then
  echo "usage: $0 <application.app|disk-image.dmg>" >&2
  exit 2
fi

target=$1
if [[ ! -e "$target" ]]; then
  echo "Notarization target does not exist: $target" >&2
  exit 1
fi

umask 077
scratch=$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/termior-notary.XXXXXXXX")
trap 'rm -rf "$scratch"' EXIT

if [[ -n "${APPLE_API_KEY_ID:-}${APPLE_API_ISSUER_ID:-}${APPLE_API_PRIVATE_KEY_BASE64:-}" ]]; then
  : "${APPLE_API_KEY_ID:?Missing App Store Connect key ID}"
  : "${APPLE_API_ISSUER_ID:?Missing App Store Connect issuer ID}"
  : "${APPLE_API_PRIVATE_KEY_BASE64:?Missing App Store Connect private key}"
  key="$scratch/AuthKey.p8"
  printf '%s' "$APPLE_API_PRIVATE_KEY_BASE64" | base64 --decode > "$key"
  auth=(--key "$key" --key-id "$APPLE_API_KEY_ID" --issuer "$APPLE_API_ISSUER_ID")
else
  auth=(--apple-id "${APPLE_ID:?Missing Apple ID}"
        --password "${APPLE_APP_SPECIFIC_PASSWORD:?Missing app-specific password}"
        --team-id "${APPLE_TEAM_ID:?Missing team ID}")
fi

codesign --verify --deep --strict "$target"
case "$target" in
  *.app)
    submission="$scratch/application.zip"
    ditto -c -k --keepParent "$target" "$submission"
    ;;
  *.dmg)
    submission=$target
    ;;
  *)
    echo "Unsupported notarization target: $target" >&2
    exit 2
    ;;
esac

result=$(xcrun notarytool submit "$submission" "${auth[@]}" --wait --output-format json)
jq '{id, status, message}' <<< "$result"
submission_id=$(jq -r '.id // empty' <<< "$result")
if [[ -n "$submission_id" ]]; then
  # Apple may report warnings even for an accepted submission.
  if xcrun notarytool log "$submission_id" "${auth[@]}" > "$scratch/log.json"; then
    jq '{status, statusSummary, issues}' "$scratch/log.json"
  else
    echo "Unable to retrieve notarization log for $submission_id" >&2
  fi
fi
if ! jq -e '.status == "Accepted"' <<< "$result" >/dev/null; then
  echo "Apple did not accept $target for notarization" >&2
  exit 1
fi
xcrun stapler staple "$target"
xcrun stapler validate "$target"
codesign --verify --deep --strict "$target"
