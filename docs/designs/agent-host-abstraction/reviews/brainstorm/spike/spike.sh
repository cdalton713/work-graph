#!/bin/bash
# Runs under launchd with launchd's own environment (no HERDR_*, minimal PATH).
H=/opt/homebrew/bin/herdr
S=(--session wgspike)
CWD=${1:?usage: spike.sh <path of a git checkout to open in herdr>}
exec >/tmp/herdr-spike/out.log 2>&1
echo "== env"; for v in HERDR_ENV HERDR_PANE_ID HERDR_SESSION HERDR_SOCKET_PATH ORCA_AGENT_SESSION_ID ORCA_TERMINAL_HANDLE TERM_PROGRAM; do if [ -n "$(printenv "$v")" ]; then echo "$v=set"; else echo "$v=unset"; fi; done; echo "pid $$ ppid $PPID"
echo "== status (default session)"; $H status server
echo "== workspace list (wgspike)"; $H "${S[@]}" workspace list
echo "== workspace create"; WS=$($H "${S[@]}" workspace create --cwd "$CWD" --label wg-spike --no-focus); echo "$WS"
P=$(echo "$WS" | /usr/bin/python3 -c 'import json,sys;print(json.load(sys.stdin)["result"]["root_pane"]["pane_id"])')
echo "pane $P"; sleep 2
echo "== agent start"; $H "${S[@]}" agent start wgspike1 --kind claude --pane "$P" --timeout 90000
echo "== agent get"; $H "${S[@]}" agent get wgspike1
echo "== agent prompt"; $H "${S[@]}" agent prompt wgspike1 "Reply with the single word ok. Do not run any tool." --wait --timeout 120000
echo "== agent get after"; $H "${S[@]}" agent get wgspike1
echo "== agent read"; $H "${S[@]}" agent read wgspike1 --source recent-unwrapped --lines 15
echo "== agent list"; $H "${S[@]}" agent list
echo "== pane env check"; $H "${S[@]}" agent send-keys wgspike1 ctrl+c; sleep 1; $H "${S[@]}" agent send-keys wgspike1 ctrl+c; sleep 2
$H "${S[@]}" pane run "$P" 'for v in HERDR_ENV HERDR_PANE_ID HERDR_SESSION HERDR_SOCKET_PATH; do if [ -n "$(printenv "$v")" ]; then echo "$v=set"; fi; done > /tmp/herdr-spike/pane-env.txt'; sleep 2; cat /tmp/herdr-spike/pane-env.txt
echo "== close"; $H "${S[@]}" workspace close "$(echo "$WS" | /usr/bin/python3 -c 'import json,sys;print(json.load(sys.stdin)["result"]["workspace"]["workspace_id"])')"
echo "== done"
