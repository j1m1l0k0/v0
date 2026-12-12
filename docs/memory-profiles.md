# Memory profiles and the RAM AutoTrim

The layer sizes its memory by what the host reports, not by constants. Two
independent profiles exist: one for the card's memory (VRAM) and one for the
PC's memory (RAM).

## VRAM: the card's budget and its tier

The source of truth is the system's **budget** for this process
(`IDXGIAdapter3::QueryVideoMemoryInfo`, LOCAL segment), not the card's
physical size: the budget already accounts for what Windows, other
programs and the compositor take. It is re-read every 250 ms on a dedicated
thread (`larp-vram-monitor`) and at once when DXGI signals a budget change
(`RegisterVideoMemoryBudgetChangeNotificationEvent`).

| Tier | Budget | Meaning |
|------|--------|---------|
| T0 | < 6 GiB | emergency |
| T1 | 6-10 GiB | 8 GB class |
| T2 | 10-12 GiB | large |
| T3 | >= 12 GiB | very large |

The tier moves with **hysteresis**: a 512 MiB margin must be crossed before
changing, so a budget that wobbles around a boundary does not flap. T2/T3
keep the previous behavior exactly; T1 is the 8 GB profile (smaller heaps,
shared alias pool, compact texture blocks, scaled pager categories).

The layer aims to stay under a **target** = budget - margin. The margin is
`budget/32` (at least 160 MiB) on T2/T3, 512 MiB on T1 and 768 MiB on T0 -
unless overridden.

If DXGI cannot be asked, the layer assumes **T1** and logs why.

### Settings

| Setting | Values | Default |
|---------|--------|---------|
| `LARP_VRAM_PROFILE` | `auto`, `t0`-`t3`, `0`-`3` | `auto` |
| `LARP_VRAM_MARGIN_MB` | MiB kept free below the budget | per tier |
| `LOW_VRAM` / `LARP_LOW_VRAM` | `auto`, `0`, `1` | `auto` (on for T0/T1) |

An explicit `LARP_VRAM_PROFILE` wins over detection; `LOW_VRAM=1` asks for
the low-VRAM behavior on any card, `0` turns it off. The same choice is in
the settings file as `low_vram` (auto/on/off); the environment variable wins
where both are given.

### Pressure

An 8 GB card legitimately runs at 90-98% of its budget, so a high percentage
alone never triggers anything. The pressure state machine
(`NORMAL -> PRESSURE -> CRITICAL`) rises only when the use stays **above the
budget** for 2 s (CRITICAL when 5% or 256 MiB past it), and falls back only
after 5 s under budget minus a margin. Actions are graduated and reversible:
idle heap spares first, then retained mip levels; the idle grace before a
mapped sparse/tiled chunk is unmapped also drops from 2 s to 400 ms (100 ms
at CRITICAL). A warning is logged only after CRITICAL has lasted 3 minutes.

## RAM: the AutoTrim controller

`LARP_RAM_AUTOTRIM=auto` (the default) starts a low-priority thread
(`larp-ram-trim`) that samples every 500 ms. It never runs on the render
path and always keeps the process inside a **target band** of private bytes:
above the high watermark it shrinks toward the middle of the band, below the
low one it lets caches grow, and inside it it does nothing.

Caches register through one trait (`name`, current bytes, protected minimum,
rebuild cost, last used, `trim(bytes) -> bytes freed`), so new caches plug in
without touching the controller. Registered today: the kept mip textures,
the fully free upload heaps, and the streamed arena's pages kept committed
for reuse (`LARP_ARENA_KEEP`).

The controller holds off during **critical windows**: a world load, a shader
compile burst (compiled blobs queued for the writer), or the seconds after a
VRAM budget change. Freeing RAM there would just be asked back at once, and
the page faults would be the title's. It resumes on its own when the window
ends.

Trimming is rate limited (a fraction of the RAM per second) and cooled down
between actions. **Regret protection** watches whether a cache rebuilds what
was just freed: a cache that regrows within 10 s gets a larger protected
minimum and a slower trim, and the protection decays after 5 minutes clean.
Every trim honors the cache's protected minimum and the layer's fence-gated
retirement (nothing the GPU may still use is freed).

### Settings

| Setting | Values | Default |
|---------|--------|---------|
| `LARP_RAM_AUTOTRIM` | `0`, `1`, `auto` | `auto` (on) |
| `LARP_RAM_AUTOTRIM_DRYRUN` | `1` logs decisions without acting | off |
| `LARP_HOST_RAM_FLOOR_MB` | available physical RAM kept free | per RAM tier |
| `LARP_RAM_BAND_MB` | width of the target band | `total/8` (512 MiB-4 GiB) |
| `LARP_RAM_BAND_LOW_MB` | low watermark override | derived |
| `LARP_RAM_BAND_HIGH_MB` | high watermark override | derived |
| `LARP_RAM_AUTOTRIM_RATE_MB` | most bytes trimmed per second | `total/64` (32-256) |
| `LARP_RAM_AUTOTRIM_MS` | sampling interval (250-2000) | `500` |
| `LARP_RAM_AUTOTRIM_LOG` | `1` logs every decision | off |

The settings file offers the same choices as `low_vram` (VRAM profile),
`ram_autotrim` and `ram_autotrim_dry_run`; an environment variable of the
same meaning wins over the file.

RAM tiers: `<= 16 GiB` strict, `16-32 GiB` balanced, `> 32 GiB` relaxed.
The floor defaults to 2 GiB, 1.5 GiB and 1 GiB respectively; the band is
`total - floor - total/8` high, and a width of `total/8` below it. On a
machine with abundant RAM the process stays inside the band and the
controller is effectively idle.

## Logs

`LARP_MEM_LOG=1` enables the memory lines. On startup the layer logs the
GPU, budget, VRAM tier and margin (with origin), total RAM, RAM tier, floor,
band and rate. The card memory summary (about every 30 s) and a RAM trend
line (every 10 min) carry the current figures; every trim decision is logged
when it acts (always) or at every sample (`LARP_RAM_AUTOTRIM_LOG=1`).

## Not covered here

The measured acceptance criteria (frametime, re-streamed bytes, fault rates
on an 8 GB RTX card with 16 and 32 GiB RAM, and Arc A770 validation) need
hardware runs; the layer exposes the figures above for those runs.
