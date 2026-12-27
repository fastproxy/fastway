#!/usr/bin/env bash
set -euo pipefail
stage="${1:?Usage: install-pi.sh BUILD_DIRECTORY}"
units="$HOME/.config/systemd/user"
socket="$XDG_RUNTIME_DIR/fastway/control.sock"
monitor="${FASTWAY_MONITOR_URL:-http://127.0.0.1:8080/status/network}"
dropin="$units/network-monitor.service.d/50-fastway.conf"
engine="$HOME/.local/bin/fastway-core"
old_unit="$units/legacy-proxy.service"
old_engine="$HOME/.local/lib/legacy-proxy/mihomo"
monitor_unit="$units/network-monitor.service"
new_unit="$units/fastway.service"
candidate="$stage/target/release/fastway-core"
umask 077

die() { printf 'Fastway: %s\n' "$*" >&2; exit 1; }
for file in "$candidate" "$stage/fastway.service" "$stage/network-monitor-fastway.conf" \
            "$old_engine" "$old_unit" "$monitor_unit"; do
    [[ -f "$file" && -s "$file" && -r "$file" && ! -L "$file" ]] || die "Missing or unreadable file: $file"
done
[[ -x "$candidate" && -x "$old_engine" ]] || die "Both proxy programs must be executable."
for path in "$new_unit" "$dropin"; do
    [[ ! -e "$path" && ! -L "$path" ]] || die "Already installed: $path"
done
[[ ! -L "$engine" && ( ! -e "$engine" || -f "$engine" ) ]] || die "Invalid destination: $engine"
[[ -w "$stage" && -w "$units" && -w "$(dirname "$old_engine")" ]] || die "Deployment directories must be writable."
for tool in python3 systemctl curl install mktemp cmp; do
    command -v "$tool" >/dev/null || die "Missing command: $tool"
done

# This migration only applies to a running pair. Do not start inactive
# services just to make a cutover possible.
systemctl --user is-active --quiet legacy-proxy.service
systemctl --user is-active --quiet network-monitor.service
enabled_state() {
    local state
    if state=$(systemctl --user is-enabled "$1"); then
        printf '%s\n' "${state:-enabled}"
    else
        [[ "$state" == disabled ]] || return 1
        printf '%s\n' "$state"
    fi
}
old_state=$(enabled_state legacy-proxy.service) || die "Cannot determine the original service state."
case "$old_state" in enabled|enabled-runtime|disabled|static|indirect) ;; *) die "Unsupported service state: $old_state" ;; esac

backup=""
temporary=""
modified=0
unit_loaded=0
switching=0
old_removed=0
had_engine=0
created_bin=0
created_dropin=0
rollback_failed=0

# Rename files within their destination directory. A failed install never
# truncates the running program or the monitor's base unit.
publish() {
    local source=$1 dest=$2 mode=$3
    temporary=$(mktemp "$dest.XXXXXXXX")
    install -m "$mode" "$source" "$temporary"
    mv -f -- "$temporary" "$dest"
    temporary=""
}

recover_step() {
    if ! "$@"; then
        rollback_failed=1
        printf 'Recovery step failed: %s\n' "$*" >&2
    fi
}

restore_file() {
    local source=$1 dest=$2 temp
    if ! temp=$(mktemp "$dest.XXXXXXXX") || ! cp -a -- "$source" "$temp" || ! mv -f -- "$temp" "$dest"; then
        rollback_failed=1
        printf 'Cannot restore %s from %s\n' "$dest" "$source" >&2
        [[ -z "$temp" ]] || recover_step rm -f -- "$temp"
        return
    fi
    recover_step cmp -s -- "$source" "$dest"
}

rollback() {
    local rc=$?
    trap - EXIT INT TERM HUP
    set +e
    [[ -z "$temporary" ]] || recover_step rm -f -- "$temporary"
    if (( modified )); then
        if (( unit_loaded )); then
            recover_step systemctl --user disable --now fastway.service
        fi
        recover_step rm -f -- "$dropin" "$new_unit"
        restore_file "$backup/network-monitor.service" "$monitor_unit"
        if (( had_engine )); then
            restore_file "$backup/fastway-core" "$engine"
        else
            recover_step rm -f -- "$engine"
        fi
        if (( old_removed )); then
            restore_file "$backup/mihomo" "$old_engine"
            restore_file "$backup/legacy-proxy.service" "$old_unit"
        fi
        if (( unit_loaded )); then
            recover_step systemctl --user daemon-reload
        fi
        if (( switching )); then
            case "$old_state" in
                enabled) recover_step systemctl --user enable legacy-proxy.service ;;
                enabled-runtime) recover_step systemctl --user enable --runtime legacy-proxy.service ;;
                disabled) recover_step systemctl --user disable legacy-proxy.service ;;
            esac
            recover_step systemctl --user start legacy-proxy.service
            recover_step systemctl --user restart network-monitor.service
        fi
        recover_step systemctl --user is-active --quiet legacy-proxy.service
        recover_step systemctl --user is-active --quiet network-monitor.service
        recover_step test "$(enabled_state legacy-proxy.service)" = "$old_state"
        if (( unit_loaded )) && systemctl --user is-active --quiet fastway.service; then
            rollback_failed=1
            printf '%s\n' 'Fastway service is still active.' >&2
        fi
    fi
    if (( created_dropin )); then recover_step rmdir "$units/network-monitor.service.d"; fi
    if (( created_bin )); then recover_step rmdir "$HOME/.local/bin"; fi
    if (( rollback_failed )); then
        printf 'Cutover failed. Recovery incomplete. Original files retained at %s\n' "$backup" >&2
    else
        [[ -z "$backup" ]] || rm -rf -- "$backup" || printf 'Cannot remove backup at %s\n' "$backup" >&2
        if (( modified )); then printf '%s\n' 'Cutover failed. Original files and services verified.' >&2; fi
    fi
    exit "$rc"
}

trap rollback EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
trap 'exit 129' HUP
backup=$(mktemp -d "$stage/fastway-backup.XXXXXXXX")
cp -a -- "$old_engine" "$backup/mihomo"
cp -a -- "$old_unit" "$backup/legacy-proxy.service"
cp -a -- "$monitor_unit" "$backup/network-monitor.service"
if [[ -e "$engine" || -L "$engine" ]]; then
    cp -a -- "$engine" "$backup/fastway-core"
    had_engine=1
fi
printf '%s\n' "$old_state" > "$backup/enabled-state"
python3 - "$monitor_unit" "$backup/monitor.new" <<'PY_MONITOR'
import pathlib, re, sys
text = pathlib.Path(sys.argv[1]).read_text()
# Unit dependencies are additive. Preserve other entries in the same list.
def replace(match):
    deps = re.sub(r"(?<!\S)legacy-proxy\.service(?!\S)", "fastway.service", match[2])
    return match[1] + deps
text = re.sub(r"(?m)^([ \t]*(?:Wants|After)[ \t]*=)(.*)$", replace, text)
pathlib.Path(sys.argv[2]).write_text(text)
PY_MONITOR

if [[ ! -d "$HOME/.local/bin" ]]; then mkdir -p "$HOME/.local/bin"; created_bin=1; fi
if [[ ! -d "$units/network-monitor.service.d" ]]; then mkdir "$units/network-monitor.service.d"; created_dropin=1; fi
modified=1
publish "$candidate" "$engine" 755
publish "$stage/fastway.service" "$new_unit" 644
publish "$stage/network-monitor-fastway.conf" "$dropin" 644
publish "$backup/monitor.new" "$monitor_unit" 644
unit_loaded=1
systemctl --user daemon-reload
switching=1
systemctl --user stop legacy-proxy.service
systemctl --user start fastway.service

for ((attempt=0; attempt<45; attempt++)); do
    if curl -fsS --max-time 3 --unix-socket "$socket" http://localhost/version >/dev/null 2>&1; then break; fi
    sleep 1
done
curl -fsS --max-time 3 --unix-socket "$socket" http://localhost/status | python3 -c '
import json,sys
data=json.load(sys.stdin)
if data.get("proxyPort") != 7890: sys.exit("Unexpected proxy port")
if data.get("unsupportedCount") != 0: sys.exit("Unsupported nodes")
if not any("OpenAI / Codex" in group["name"] and group["nodes"] for group in data["groups"]): sys.exit("Missing policy group")
print("Fastway is serving the original proxy port and policy groups.")
'
systemctl --user restart network-monitor.service

for ((attempt=0; attempt<45; attempt++)); do
    if curl -fsS --max-time 2 --noproxy '*' --url "$monitor" | python3 -c '
import json,sys
try:
    data=json.load(sys.stdin)
    sys.exit(0 if data.get("traffic_online") and data.get("metadata_online") else 1)
except ValueError:
    sys.exit(1)
'; then break; fi
    sleep 1
done
curl -fsS --max-time 5 --noproxy '*' --url "$monitor" | python3 -c '
import json,sys
data=json.load(sys.stdin)
if not (data.get("traffic_online") and data.get("metadata_online")): sys.exit("network monitor offline")
if data["metadata"]["total_nodes"] <= 0: sys.exit("No nodes in network monitor")
print("network monitor reports live traffic and", data["metadata"]["total_nodes"], "nodes.")
'
for attempt in 1 2 3; do
    code="$(curl -sS --noproxy '' --proxy http://127.0.0.1:7890 --max-time 20 -o /dev/null -w '%{http_code}' https://api.openai.com/v1/models)" || code=000
    if [[ "$code" == 401 ]]; then break; fi
    if [[ "$attempt" == 3 ]]; then printf 'OpenAI HTTPS failed after cutover (HTTP %s)\n' "$code" >&2; exit 1; fi
    sleep 3
done

for url in https://www.gstatic.com/generate_204 https://www.youtube.com; do
    code="$(curl -sS --noproxy '' --proxy http://127.0.0.1:7890 --connect-timeout 8 --max-time 25 -o /dev/null -w '%{http_code}' "$url")"
    case "$code" in 200|204) printf 'Production %s returned HTTP %s\n' "$url" "$code" ;; *) exit 1 ;; esac
done

systemctl --user enable fastway.service
case "$old_state" in
    enabled) systemctl --user disable legacy-proxy.service ;;
    enabled-runtime) systemctl --user disable --runtime legacy-proxy.service ;;
esac

verify_cutover() {
    test "$(systemctl --user is-enabled fastway.service)" = enabled
    systemctl --user is-active --quiet fastway.service
    systemctl --user is-active --quiet network-monitor.service
    if systemctl --user is-active --quiet legacy-proxy.service; then die "Original proxy is still running."; fi
}
verify_cutover
old_removed=1
rm -- "$old_engine" "$old_unit"
systemctl --user daemon-reload
test ! -e "$old_engine"
test ! -e "$old_unit"
verify_cutover
systemctl --user show fastway.service -p ActiveState -p MainPID -p MemoryCurrent
trap - EXIT INT TERM HUP
printf 'Fastway cutover verified. Original program, units and service state saved at %s\n' "$backup"
