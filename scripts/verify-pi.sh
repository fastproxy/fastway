#!/usr/bin/env bash
set -euo pipefail
stage="${1:?Usage: verify-pi.sh BUILD_DIRECTORY}"
engine="$stage/target/release/fastway-core"
profile="$HOME/.config/legacy-proxy/config.yaml"
controller="$XDG_RUNTIME_DIR/fastway-candidate/control.sock"
"$engine" -t -d "$HOME/.config/legacy-proxy" -f "$profile"
python3 "$stage/verify-core.py" "$engine" --benchmark --reference-proxy 7890 --verify-refresh
systemd-run --user --quiet --collect --unit=fastway-candidate -p RuntimeDirectory=fastway-candidate \
    -p RuntimeDirectoryMode=0700 -p UMask=0077 \
    "$engine" --config "$profile" --state-dir "$stage/candidate-cache" \
    --proxy-port 17890 --control-socket "$controller"
trap 'systemctl --user stop fastway-candidate.service >/dev/null 2>&1 || true' EXIT
for ((attempt=0; attempt<60; attempt++)); do
    if curl -fsS --unix-socket "$controller" http://localhost/version >/dev/null 2>&1; then break; fi
    sleep 1
done
python3 - "$controller" <<'PY'
import contextlib, http.client, json, socket, sys, urllib.parse
class Connection(http.client.HTTPConnection):
    def connect(self):
        self.sock = socket.socket(socket.AF_UNIX)
        self.sock.settimeout(20)
        self.sock.connect(sys.argv[1])
def fetch(path, method="GET"):
    with contextlib.closing(Connection("localhost", timeout=20)) as conn:
        conn.request(method, path)
        response = conn.getresponse()
        content = response.read()
        assert 200 <= response.status < 300, (path,response.status)
        return json.loads(content) if content else None
fetch("/providers/proxies/legacy-proxy","PUT")
provider=fetch("/providers/proxies/legacy-proxy")
assert provider["subscriptionInfo"] and provider["proxies"]
status=fetch("/status")
group=next(g for g in status["groups"] if "OpenAI / Codex" in g["name"])
assert status["unsupportedCount"] == 0
assert len(group["nodes"]) > 0
rules=fetch("/rules")["rules"]
openai_rules=[r for r in rules if r["proxy"] == group["name"]]
assert len(openai_rules)==6
assert fetch("/configs")["mode"]=="rule"
assert fetch("/connections")["connections"]==[]
assert fetch("/proxies/"+urllib.parse.quote(group["name"], safe=""))["all"]
print("Pi live subscription:",len(provider["proxies"]),"nodes; OpenAI group:",len(group["nodes"]),"nodes and",len(openai_rules),"rules")
PY
for attempt in 1 2 3; do
    code="$(curl -sS --noproxy '' --proxy http://127.0.0.1:17890 --max-time 20 -o /dev/null -w '%{http_code}' https://api.openai.com/v1/models)" || code=000
    if [[ "$code" == 401 ]]; then
        printf '%s\n' "Pi candidate OpenAI HTTPS returned 401 as expected."
        break
    fi
    if [[ "$attempt" == 3 ]]; then printf 'OpenAI test returned HTTP %s\n' "$code"; exit 1; fi
    sleep 3
done
systemctl --user show fastway-candidate -p MemoryCurrent -p MainPID

for url in https://www.gstatic.com/generate_204 https://www.youtube.com; do
    code="$(curl -sS --noproxy '' --proxy http://127.0.0.1:17890 --connect-timeout 8 --max-time 25 -o /dev/null -w '%{http_code}' "$url")"
    case "$code" in 200|204) printf 'Pi candidate %s returned HTTP %s\n' "$url" "$code" ;; *) exit 1 ;; esac
done
