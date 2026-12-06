# Retail movement traces with acbctl (Wave C on this machine)

Records the capture-protocol moves (`docs/capture-protocol.md`) in the real
`ACBMP.exe` under Wine, driven by acb2's agent control (`acbctl`), so no human
and no second machine is needed. NOTES "Retail traces with acbctl" has the
findings and the memory layout these scripts rely on.

Needs the acbctl local test loop running (acb2 `tools/acbctl/README.md`,
"Fully local test loop": headless weston, the sandbox, the clang-cl
`patch.asi` with `[AgentControl] Enabled=true`) and acb-bot (`~/Music/acb-bot`)
as the second player.

```sh
W=~/.cache/acbmp-re/retail-work; export OUT=$W RETAIL=$W/retail
mkdir -p $RETAIL
sh tools/retail/restart.sh          # game + idle bot, Private Match, Escort on San Donato, in play
sh tools/retail/allmoves.sh walk run sprint climb eject   # 2 takes each (N=3 for more)
tools/trace-ours.sh $W/ours walk run sprint climb eject  # ours, same spots and inputs
(cd $W && python3 $OLDPWD/tools/retail/cmp.py sprint)    # retail/<move>-N.csv vs ours/<move>.csv
tools/tracecmp.py --min-seg 2 $W/retail/eject-1.csv $W/ours/eject.csv  # state table: each context's start/duration
```

Needs `cargo build --release -p acb-trace` (retail_move.py runs `target/release/acb-trace`).

A match is two 4.3 min Escort rounds; `allmoves.sh` stops with "menu: match
over" and the bot can't relaunch from the lobby, so run `restart.sh` again.
Finished takes are skipped on the next run.

| File | What |
|---|---|
| `retail_move.py` | One take: teleport to the start (CharacterController proxy), face the yaw, play the script with the stick steered against the live camera yaw, record it with `acb-trace record --entity` (60 Hz, fills `retail_state`; t = 0 is 0.25 s before the first input). Rejects takes that start off the spot, off the yaw or with a jump in position. `--trace ''` records positions only (the old Python sampler). `--shot T:PATH` screenshots at script time T. |
| `mem.py` | `/proc/<pid>/mem` reader; module base from `/proc/<pid>/maps` (ACBMP.exe is DYNAMICBASE). |
| `findcam.py ENTITY` | Finds the camera matrix (heap scan near the player, roll-free, 1.2-4 m above). |
| `allmoves.sh MOVE...` | Takes with retries; gets back into play from the profile screen. |
| `restart.sh` | Full restart into a San Donato match (the bot's log of the last match is kept as `bot-<time>.jsonl`). |
| `to_lobby.sh` | acb2's `two_player.sh` up to the lobby (bot `--move none`). |
| `cmp.py MOVE [times]` | Onset-aligned table: along/lateral/height/speed for each retail take and ours. |
| `states.py BOT.jsonl TAKE...` | Retail m20/m21 transitions from the bot's log mapped onto the takes. Only arrives while the bot is relevant to us (near), so mostly empty. |

Gotchas:
- Teleport only works on the ground: hanging or in the air the controller isn't
  driving and the matrix write gets swept along. `retail_move.py` presses B
  (let go) and retries.
- The 9.5 m roof of the `roll` start has no retail collision under the spot,
  and the `sidejump` start is a hang: both can't be recorded this way.
- Never `pkill -f` with a pattern that also appears in your own command line.
