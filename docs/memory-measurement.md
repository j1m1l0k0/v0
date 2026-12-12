# Measuring the memory profiles (P0)

The acceptance criteria need real runs on an 8 GB RTX card; this is how to
collect the numbers the layer already logs. Nothing has to be rebuilt for a
comparison: the profile can be pinned off with an environment variable.

## What to run

Same save, same route, warm shader cache, two builds of the same binary:

| Run | Environment | What it is |
|-----|-------------|------------|
| baseline | `LARP_VRAM_PROFILE=t3` | the large-card behavior, as before the profile |
| profile | (nothing, or `LARP_VRAM_PROFILE=auto`) | the tier the budget gives (T1 on 8 GB) |
| RAM strict | the same, on a 16 GiB machine | AutoTrim's strict band |
| RAM relaxed | the same, on a 32 GiB machine | balanced/relaxed band |

```powershell
$env:LARP_MEM_LOG = '1'
# $env:LARP_VRAM_PROFILE = 't3'   # baseline only
# $env:LARP_RAM_AUTOTRIM = '0'    # RAM baseline only
.\vodka.exe <the usual launch arguments>
```

Keep each run 120 s for the short benchmark and 60+ minutes for the long
session. For the stress test, launch a memory-hungry process (a browser with
many tabs, a build) halfway through and close it later.

## What to collect from the log

- `card memory summary` (about every 30 s): `card_mb`, `budget_mb`,
  `target_mb`, `kept_mb`, `pools`, `refused`, `level`, `profile`, `ram`.
- `vram profile:` lines: tier changes, pressure changes, warnings.
- `host RAM trend:` (every 10 min): private, working set, available, band
  position, actions, trimmed, regretted, page faults.
- `host RAM: the band trimmed the caches`: one line per trim with the
  requested and freed MB.
- Frametimes: the layer's own hitch counters (`LARP_HITCH_MS`) or a capture
  with PresentMon.

## What is judged

| Figure | Target |
|--------|--------|
| Peak VRAM and % of time above budget | about 0 |
| Median frametime, p99 / 1% low | not worse than baseline |
| Hitches > 50 ms per hour | not worse |
| Re-streamed bytes per minute | not worse (spurious trims) |
| Process private bytes and working set over 60+ min | a plateau, inside the band |
| Available physical RAM | never below the floor in normal load |
| Hard page-fault rate and regretted bytes | not worse than baseline |
| Trim events vs frametime | no spike at the trim |
| `DEVICE_REMOVED` / OOM in the long session | zero |

With the numbers in hand, the P2 knobs (stream budget per tier, staging
caps, shader cache limits) are decided one at a time; nothing is tuned on
intuition.
