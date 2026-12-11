# Spike scripts and logs

Captured on one machine with herdr 0.9.5. Local paths and terminal ids are replaced with placeholders. The
first run printed the values of `ORCA_*` variables in a herdr pane; those values are redacted in `out2.log`,
and `spike2.sh` now records only whether each variable of a fixed list is set.

## Run

1.  Start a headless herdr server in its own session: `herdr --session wgspike server`.
2.  `mkdir -p /tmp/herdr-spike`, then run `spike.sh <path of a git checkout>` (a checkout that Claude does not
    trust yet shows the trust dialog) and `spike2.sh` (it uses `/tmp/herdr-spike/trustme`) from a launchd job
    whose `ProgramArguments` call the script, so that the scripts get launchd's environment.
3.  Read `/tmp/herdr-spike/out.log` and `out2.log`. Stop the server with `herdr --session wgspike server stop`.

Both scripts record only whether each environment variable of a fixed list is set, never its value.
