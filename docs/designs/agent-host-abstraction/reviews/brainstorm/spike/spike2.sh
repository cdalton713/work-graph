#!/bin/bash
H=/opt/homebrew/bin/herdr
S=(--session wgspike)
CWD=/tmp/herdr-spike/trustme
J() { /usr/bin/python3 -c "import json,sys;d=json.load(sys.stdin);print(eval('d'+sys.argv[1]))" "$1"; }
exec >/tmp/herdr-spike/out2.log 2>&1
WS=$($H "${S[@]}" workspace create --cwd "$CWD" --label wg-spike2 --no-focus); P=$(echo "$WS" | J '["result"]["root_pane"]["pane_id"]'); W=$(echo "$WS" | J '["result"]["workspace"]["workspace_id"]')
sleep 2
echo "== pane env"; $H "${S[@]}" pane run "$P" 'for v in HERDR_ENV HERDR_PANE_ID HERDR_SESSION HERDR_SOCKET_PATH TERM_PROGRAM ORCA_AGENT_SESSION_ID ORCA_TERMINAL_HANDLE; do if [ -n "$(printenv "$v")" ]; then echo "$v=set"; fi; done > /tmp/herdr-spike/pane-env.txt'; sleep 2; cat /tmp/herdr-spike/pane-env.txt
echo "== agent start"; $H "${S[@]}" agent start wgspike2 --kind claude --pane "$P" --timeout 60000
$H "${S[@]}" agent get wgspike2 | J '["result"]["agent"]["agent_status"]'
echo "== accept trust of scratch dir"; $H "${S[@]}" agent send-keys wgspike2 down; sleep 1; $H "${S[@]}" agent send-keys wgspike2 enter
echo "== wait idle"; $H "${S[@]}" agent wait wgspike2 --until idle --timeout 60000
echo "== prompt"; $H "${S[@]}" agent prompt wgspike2 "Reply with the single word ok. Do not run any tool." --wait --timeout 120000
echo "== state"; $H "${S[@]}" agent get wgspike2 | J '["result"]["agent"]'
echo "== read tail"; $H "${S[@]}" agent read wgspike2 --source recent-unwrapped --lines 8
echo "== second prompt while idle, no wait (nudge test)"; $H "${S[@]}" agent prompt wgspike2 "wg: new mail. Reply with the single word noted."
sleep 15; $H "${S[@]}" agent read wgspike2 --source recent-unwrapped --lines 6
echo "== close"; $H "${S[@]}" agent send-keys wgspike2 ctrl+c; sleep 1; $H "${S[@]}" agent send-keys wgspike2 ctrl+c; sleep 2; $H "${S[@]}" workspace close "$W"
echo "== done"
