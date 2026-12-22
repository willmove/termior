#!/usr/bin/env bash
# Run only on a disposable GitHub-hosted macOS runner.
set -euo pipefail

if [[ $# -ne 1 || ! -f "$1" ]]; then
  echo "usage: $0 <signed-and-notarized.dmg>" >&2
  exit 2
fi
if [[ "${GITHUB_ACTIONS:-}" != true || "${RUNNER_ENVIRONMENT:-}" != github-hosted ]]; then
  echo "Offline launch test requires a disposable GitHub-hosted runner." >&2
  exit 1
fi

image=$1
scratch=$(mktemp -d "${RUNNER_TEMP:?Missing runner temp directory}/termior-offline.XXXXXXXX")
mount="$scratch/mount"
app="$scratch/Termior.app"
services=()
network_disabled=0
watchdog=""
mounted=0

restore_network() {
  for service in "${services[@]}"; do
    sudo -n networksetup -setnetworkserviceenabled "$service" on || true
  done
}

runner_is_offline() {
  for service in "${services[@]}"; do
    if [[ "$(networksetup -getnetworkserviceenabled "$service")" != Disabled ]]; then
      echo "Network service is still enabled: $service" >&2
      return 1
    fi
  done
  if netstat -rn -f inet | awk '$1 == "default" {found=1} END {exit !found}'; then
    echo "An IPv4 default route is still present." >&2
    return 1
  fi
  if curl -fsS --connect-timeout 3 --max-time 4 -o /dev/null https://www.apple.com/ 2>/dev/null; then
    echo "Apple is still reachable." >&2
    return 1
  fi
  return 0
}

cleanup() {
  if (( network_disabled )); then restore_network; fi
  if [[ -n "$watchdog" ]]; then kill "$watchdog" 2>/dev/null || true; fi
  if (( mounted )); then hdiutil detach -quiet "$mount" >/dev/null 2>&1 || true; fi
  rm -rf "$scratch"
}
trap cleanup EXIT

sudo -n true
spctl --status | grep -F 'assessments enabled'
curl -fsS --retry 3 --connect-timeout 5 --max-time 15 -o /dev/null https://www.apple.com/
mkdir "$mount"
hdiutil attach -quiet -readonly -nobrowse -mountpoint "$mount" "$image"
mounted=1
ditto "$mount/Termior.app" "$app"
hdiutil detach -quiet "$mount"
mounted=0

# Match a newly downloaded app before its first Launch Services assessment.
xattr -r -w com.apple.quarantine "0081;$(printf '%x' "$(date +%s)");Safari;" "$app"
xattr -p com.apple.quarantine "$app"
while IFS= read -r service; do
  [[ -z "$service" || "$service" == \** ]] && continue
  services+=("$service")
done < <(networksetup -listallnetworkservices | tail -n +2)
(( ${#services[@]} > 0 ))

# Restore even if the test is interrupted or exceeds the launch timeout.
(sleep 100; restore_network) &
watchdog=$!
network_disabled=1
for service in "${services[@]}"; do
  sudo -n networksetup -setnetworkserviceenabled "$service" off
done
sleep 4
if ! runner_is_offline; then
  echo "The runner is not offline." >&2
  exit 1
fi
echo "No default route; Apple is unreachable."

perl -e 'alarm shift; exec @ARGV' 65 /usr/bin/open -n -W \
  --env TERMIOR_SMOKE_TEST=1 --stdout "$scratch/stdout" --stderr "$scratch/stderr" "$app" &
opener=$!
confirmed=0
for ((attempt = 0; attempt < 20; attempt++)); do
  if perl -e 'alarm shift; exec @ARGV' 3 /usr/bin/osascript -e \
    'tell application "System Events" to tell process "CoreServicesUIAgent" to click button "Open" of window 1' \
    >/dev/null 2>&1; then
    confirmed=1
    break
  fi
  sleep 1
done
if ! wait "$opener"; then
  cat "$scratch/stdout" "$scratch/stderr" 2>/dev/null || true
  echo "Offline first launch failed or timed out." >&2
  exit 1
fi
cat "$scratch/stdout" "$scratch/stderr"
if (( ! confirmed )); then
  echo "The expected first-open confirmation was not observed." >&2
  exit 1
fi
grep -F 'TERMIOR_SMOKE_OK' "$scratch/stdout"
spctl --assess --type execute --verbose=4 "$app"
if ! runner_is_offline; then
  echo "Network returned before the offline launch finished." >&2
  exit 1
fi
echo "The quarantined app passed Gatekeeper and started while offline."

restore_network
network_disabled=0
kill "$watchdog" 2>/dev/null || true
watchdog=""
for ((attempt = 0; attempt < 20; attempt++)); do
  if curl -fsS --connect-timeout 3 --max-time 5 -o /dev/null https://www.apple.com/ 2>/dev/null; then
    echo "Network restored."
    exit 0
  fi
  sleep 2
done
echo "The runner network did not recover after the test." >&2
exit 1
