#!/usr/bin/env bash
# Deploy FTor on mf-asus: pull the latest commit of main, build it here, restart.
#
#   ~/ftor/deploy.sh            stop if a download is running
#   ~/ftor/deploy.sh --force    deploy anyway (running downloads are interrupted)
#
# From the Mac, after pushing to main:
#   ssh mf@192.168.0.42 '~/ftor/deploy.sh'
set -euo pipefail

URL=${FTOR_URL:-http://192.168.0.42:3005}
BIN=$HOME/.local/bin/ftor
UNIT=$HOME/.config/systemd/user/ftor.service
VENV=$HOME/.local/share/ftor/tools/venv
export PATH="$HOME/.cargo/bin:$PATH"

say() { printf '==> %s\n' "$*"; }
die() { printf 'Error: %s\n' "$*" >&2; exit 1; }

check_queue() {
    [[ $FORCE == --force ]] && return
    systemctl --user is-active --quiet ftor || return 0
    local busy
    busy=$(curl -fsS -m 10 "$URL/api/downloads" | python3 -c '
import json, sys
print(sum(j["state"] not in ("Ready", "Failed", "Paused") for j in json.load(sys.stdin)))') ||
        die "cannot read the download queue. Use --force to deploy anyway."
    (( busy == 0 )) || die "$busy download(s) still running. Wait, or use --force."
}

answers() {
    for _ in {1..20}; do
        sleep 1
        curl -fsS -m 3 -o /dev/null "$URL/" 2>/dev/null && return
    done
    return 1
}

pull() {
    [[ $(uname) == Linux ]] || die "run this on mf-asus, not here"
    [[ -z $(git status --porcelain) ]] || die "~/ftor has local changes: $(git status --short)"
    check_queue
    say "Pulling the latest commit of main"
    git fetch --quiet --depth 1 origin main
    git reset --quiet --hard FETCH_HEAD
    git log -1 --format='    %h %s'
}

build() {
    say "Testing"
    "$VENV/bin/python" -m unittest -q
    cargo test --release --locked --quiet
    say "Building"
    cargo build --release --locked --quiet
}

install_and_restart() {
    check_queue # a download may have started during the build
    say "Restarting FTor"
    if ! cmp -s ftor.service "$UNIT"; then
        cp ftor.service "$UNIT"
        systemctl --user daemon-reload
    fi
    [[ -f $BIN ]] && cp -p "$BIN" "$BIN.prev"
    # Rename into place: a running binary cannot be overwritten.
    install -m 755 target/release/ftor "$BIN.new"
    mv -f "$BIN.new" "$BIN"
    systemctl --user restart ftor
    if answers; then
        say "Deployed. FTor is answering at $URL"
        return
    fi
    journalctl --user -u ftor -n 20 --no-pager >&2
    [[ -f $BIN.prev ]] || die "FTor did not come back"
    mv -f "$BIN.prev" "$BIN"
    systemctl --user restart ftor
    die "FTor did not come back, so the previous binary was restored"
}

cd "$(dirname "$(readlink -f "$0")")"
FORCE=${1:-}
[[ -z $FORCE || $FORCE == --force ]] || die "unknown option $FORCE"
# After pulling, start again so the newest version of this script does the rest.
if [[ -z ${FTOR_PULLED:-} ]]; then
    pull
    FTOR_PULLED=1 exec ./deploy.sh "$@"
fi
build
install_and_restart
