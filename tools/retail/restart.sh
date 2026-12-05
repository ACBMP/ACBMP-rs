HERE=$(cd "$(dirname "$0")" && pwd)
OUT=${OUT:?set OUT to a work directory (bot log, screenshots)}
ACBCTL=${ACBCTL:-$HOME/Music/acb2/acb2/tools/acbctl}
C="python3 $ACBCTL/acbctl.py --sandbox --raw"
export ACBCTL_GAME_DIR=~/.cache/acbctl/game ACBCTL_WINEPREFIX=~/.cache/acbctl/prefix
for p in $(pgrep -f "python3 -m [a]cbbot"); do kill $p 2>/dev/null; done
sleep 1
[ -f $OUT/bot.jsonl ] && mv $OUT/bot.jsonl $OUT/bot-$(date +%s).jsonl
sh $HERE/to_lobby.sh $OUT --move none >/dev/null 2>&1 || { echo "no lobby"; exit 1; }
# MAP: down x2, A; wheel Right x5 to San Donato; Return
$C press down 150 >/dev/null; sleep 0.7; $C press down 150 >/dev/null; sleep 0.7; $C press a 150 >/dev/null; sleep 2
for i in 1 2 3 4 5; do $C key Right >/dev/null; sleep 1.2; done
$C key Return >/dev/null; sleep 2
# cursor on MAP: LAUNCH is one down
$C press down 150 >/dev/null; sleep 0.7; $C press a 150 >/dev/null; sleep 10
$C press a 150 >/dev/null; sleep 6; $C press a 150 >/dev/null; sleep 6
i=0; until $C wait match 6000 >/dev/null 2>&1; do i=$((i+1)); [ $i -gt 10 ] && { echo "not in play"; exit 1; }; $C press a 150 >/dev/null; done
$C status | python3 -c "import json,sys;d=json.load(sys.stdin);print(d.get('map'),d.get('local_entity'))"
