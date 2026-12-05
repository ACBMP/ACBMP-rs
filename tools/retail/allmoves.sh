ACBCTL=${ACBCTL:-$HOME/Music/acb2/acb2/tools/acbctl}
C="python3 $ACBCTL/acbctl.py --sandbox --raw"
HERE=$(cd "$(dirname "$0")" && pwd)
RETAIL=${RETAIL:?set RETAIL to the output directory}
N=${N:-2}
for m in "$@"; do for n in $(seq 1 $N); do
  [ -s $RETAIL/$m-$n.csv ] && grep -q "^wrote" $RETAIL/$m-$n.log 2>/dev/null && continue
  ok=0
  for try in 1 2 3; do
    i=0
    until $C wait match 4000 >/dev/null 2>&1; do
      i=$((i+1)); [ $i -gt 15 ] && break
      gt=$($C status | python3 -c "import json,sys;print(json.load(sys.stdin)['game_thread'])")
      [ "$gt" = "False" ] && { echo "menu: match over"; exit 2; }
      $C press a 150 >/dev/null
    done
    E=$($C status | python3 -c "import json,sys;print(json.load(sys.stdin).get('local_entity',''))")
    [ -z "$E" ] && continue
    $C press x 150 >/dev/null; CAM=$(python3 $HERE/findcam.py $E) || continue
    if sh $ACBCTL/sandbox.sh exec python3 $HERE/retail_move.py --cam $CAM $E $m $RETAIL/$m-$n.csv > $RETAIL/$m-$n.log 2>&1 \
       && $C status | python3 -c "import json,sys;d=json.load(sys.stdin);sys.exit(0 if d['in_match'] else 1)"; then ok=1; break; fi
    mv $RETAIL/$m-$n.log $RETAIL/$m-$n.fail 2>/dev/null
  done
  echo "$m-$n: $(tail -2 $RETAIL/$m-$n.log 2>/dev/null | tr '\n' ' ')"
done; done
