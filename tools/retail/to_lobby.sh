#!/bin/sh
# Online match with no second game client: the game (acbctl, host) invites
# acb-bot into a Private Match on the sandbox RDV and launches it. Ends in
# the match with the bot's log at $OUT/bot.jsonl (+ bot.out).
#
#   tools/acbctl/scenarios/two_player.sh [OUT_DIR] [acbbot join args...]
#
# Default bot args: --move wander. Example: two_player.sh /tmp/x --move hunt
# Needs ACBCTL_GAME_DIR / ACBCTL_WINEPREFIX (README "Fully local test loop")
# and ~/Music/acb-bot (ACBBOT_DIR). Set DEPLOY=path/to/patch.asi to deploy.
set -e
HERE=${ACBCTL:-$HOME/Music/acb2/acb2/tools/acbctl}
C="python3 $HERE/acbctl.py"
OUT=${1:-${XDG_CACHE_HOME:-$HOME/.cache}/acbctl/two_player}
[ $# -gt 0 ] && shift
BOTARGS=${*:---move wander}
BOT=${ACBBOT_DIR:-$HOME/Music/acb-bot}
mkdir -p "$OUT"
export ACBCTL_SANDBOX=1

shot() { $C --raw screenshot "$OUT/$1.png" 2 >/dev/null; }
press() { for b in "$@"; do $C --raw press "$b" 150 >/dev/null; sleep 0.6; done; }
# main menu: the PLAY list's selected row is dark at (300,160) in a half-size shot
in_menu() { python3 -c "
from PIL import Image; import sys
sys.exit(0 if Image.open('$OUT/menu.png').convert('RGB').getpixel((300,160))[0] < 80 else 1)"; }

$C kill >/dev/null; sleep 2
[ -n "$DEPLOY" ] && $C deploy "$DEPLOY" >/dev/null
$C headless >/dev/null
sh "$HERE/sandbox.sh" start >/dev/null
sh "$HERE/sandbox.sh" exec python3 "$HERE/befriend.py" acbctl acbbot >/dev/null
$C launch >/dev/null
$C up 90 >/dev/null
i=0
until shot menu && in_menu; do
    i=$((i + 1)); [ $i -gt 60 ] && { echo "two_player: no main menu" >&2; exit 1; }
    sleep 3
done

# The bot waits for the invite; it logs in now, so the friends list shows it online.
sh "$HERE/sandbox.sh" exec sh -c "cd '$BOT' && exec python3 -m acbbot join 127.0.0.1 \
    --user acbbot --password ACB --my-ip 127.0.0.1 --port 7918 --checksum FADAFAA2 \
    --play --maps '$BOT/maps' --invite-timeout 300 --seconds 1800 --log '$OUT/bot.jsonl' $BOTARGS" \
    > "$OUT/bot.out" 2>&1 &
sleep 3

press down down down a          # PLAY > PRIVATE MATCH
sleep 8
press a                         # INVITE FRIENDS
sleep 4
press a                         # invite the first friend (acbbot)
i=0
until grep -q "JOIN_RESPONSE" "$OUT/bot.out" 2>/dev/null; do
    i=$((i + 1)); [ $i -gt 30 ] && { shot invite; echo "two_player: bot didn't join (see $OUT/invite.png)" >&2; exit 1; }
    sleep 1
done
press b                         # back to the lobby
sleep 2; shot lobby; echo lobby
