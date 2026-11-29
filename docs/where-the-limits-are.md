# Where the limits are (2026-11-28)

**Update, 2026-11-28 night: a GPU profile showed the card is not the wall, and gave a first +9%.** See [the section at the end](#update-a-gpu-profile-2026-11-28-night). The rest of this page is the state before it.

**Short version (before the profile): on this PC no change available today moves the frame rate in a meaningful way.**

The PC is a Ryzen 7 9800X3D and RX 9070 XT running Windows 11, with the Series S profile. VIopus runs the open-world city at about 20 fps standing and 21–28 fps on foot. Two days of measured experiments, listed below, found nothing that moves that by more than a few percent:

- **The layer's own levers are spent.** Each is worth a few percent at most.
- **The levers that would be worth a lot are blocked**, by the Windows graphics stack and by how the game is written.
- **Every other public fork reports the same wall** on comparable scenes.

All results are clean alternating A/B runs with `tools\bench7.ps1`. Each launch starts from cleared settings, and every run's log is checked for its switch. `tools\memguard.ps1` watched every run.

## What a frame is made of

These figures come from frame traces (`VICTORY_TIMELINE`), per-thread CPU time and per-command card timing, standing in the city at about 48 ms a frame.

| Part | Time | Notes |
|---|---|---|
| The game's own code on the critical path | 13–17 ms | Its main thread runs 20–24 ms a frame; about 18% of that is kernel time our memory tracking causes |
| The layer's work on the critical path | ~15–20 ms | Keeping two copies of memory in step: refreshes, write watch, copy-back, constant copies, descriptor mirroring |
| Threads waiting for a core, and the game's own short sleeps | ~6 ms | |
| The card | busy 27–28 ms a frame | Mostly in parallel with the rest; only 1–8 ms of it is on the critical path |

**The submit thread's ~45 ms of work a frame:**

- buffer refreshes: 15 ms (about 9,800 items, 97% of which find nothing to copy);
- copy-back of what the card wrote: ~12 ms;
- constant buffer copies: ~5 ms;
- write-watch queries: ~4 ms;
- descriptor mirroring and the rest.

The heavy parts already run on helper threads. All of this exists only because the console has one memory shared by CPU and GPU, and a PC has two.

## What was tried

| Approach | Result |
|---|---|
| **One copy, with a page table in the translated shaders** (`VICTORY_POOL_COMMIT`, `VICTORY_DIRECT`, branch `core-rebuild`) | Works, with the picture almost right. But only **7%** of the refresh work could ever be left out: 60% is for buffers the card writes, 27% is memory outside the pool. **The AMD driver also leaks ~4.3 GB of commit charge per run** when the pool is opened as card heaps, until a reboot. Stopped. |
| **The game's memory in VRAM through Resizable BAR** (D3D12 `GPU_UPLOAD` heap) | ReBAR is on. CPU writes 22 GB/s, the card reads 10× faster than from PC RAM, CPU reads 0.01 GB/s. **Blocked:** Windows maps CPU-visible VRAM only above 1 TB (1.6–2.8 TB seen), and the game cannot use addresses there. Its own crash reporter fired, even with plain RAM at the same address; it reports a 128 GB address window. The AMD Windows driver has no placed mapping (`VK_EXT_map_memory_placed`), and the address is chosen in Windows' kernel graphics stack (`dxgkrnl`), which cannot be patched. |
| **The game's own page allocators**, reverse-engineered locally and rebuilt to hand out contiguous pages | Both rebuilds run the game normally, but there is **no fps or in-place change**. The big pool holds streamed textures, which always need a converted copy, and the buffers that stay scattered are not caused by these allocators. |
| **An engine-aware layer** that hooks the code writing graphics memory | A write census found the game writes graphics memory through generic copy helpers from many subsystems, not a few allocators. There are no few points to hook. |
| **Lazy copy-back** (upper bound: copy-back switched off entirely) | Submit thread 45 → 33 ms, fps 20.8 against ~19.5–20. **At most +1–2 fps.** |
| **The constant ring read in place** (upper bound: no constant copies) | The ring works in place, with about 800 more constant buffers a frame and no fps change. Even no constant copies at all would save **~5 ms** of preparation. |
| **More parallelism on the submit thread:** helpers that spin instead of sleeping, 8 helpers instead of 4, queuing a frame ahead | **No gain.** The frame is held by dependencies (the game's main thread, waits for copy-back, the card), not by the submit thread's throughput. |
| **The card's 28 ms** | Spread over ~10,000 small indirect draws and ~1,600 dispatches, with no hot shader. **Removing all barriers saves at most 2 ms.** |
| **Vice-Tay's placed-fill redirect** (`VICTORY_PLACED_ORDER=1`, `VICTORY_PLACED_FILL_REDIRECT=1`; −14% on an RTX 4090) | **No change on the RX 9070 XT:** 16.2 against 16.3 fps standing. Here only about 1 fill a frame is redirected. |
| **The Series X profile** | Needs more RAM than 32 GB with today's layer. Free RAM reached 0.1 GB while it loaded. |

## Other forks (as reported on 2026-11-28)

- **No public fork reports a stable 30 fps in the open-world city.**
- **The two fastest AMD forks,** VIctory-7900XTX and Belobug-AMD (about 16 and 22 fps), were removed by GitHub on 2026-11-27, together with cool_fox.
- **On the RX 9070 XT:**
  - klbf-lab reports 16.4 fps (Series X) and 18.5 fps (Series S);
  - SlaktarnVI reports 19–25 fps under Linux and Proton.
- **Near-30 results** are from lighter scenes (rooms, the prison walk, the boat) on NVIDIA cards.
- **Vice-Tay reports a 21.1 fps median** over a 30-minute playtest on a Ryzen 9 9950X3D with an RTX 4090. Its frame is 47.3 ms, of which 33.7 ms is CPU-side submission preparation: the same wall as here, on faster hardware. Vice-Tay's current `main` measures about 16 fps on this PC.

## What would change it

None of these is available now:

1. **The game's source code,** for a real port in which the engine places its own data for a PC's two memories.
2. **Windows and the AMD driver letting a program map VRAM at an address it chooses.** That would allow one shared copy of memory, like the console's. The VRAM test is worth repeating if that ever ships.
3. **Rebuilding the layer on Vulkan under Linux,** where that mapping exists. That is a project of months.

The reverse-engineering details of the game's code stay private and are not in this repository.


## Update: a GPU profile (2026-11-28, night)

**How it was taken.** AMD's Radeon Developer Tool Suite (a portable zip). `RadeonDeveloperPanelCLI.exe -m profiling -p victory -o <file>.rgp --rgp-capture-mode frame` is started before the game, with its input redirected; typing `c` takes a capture of one frame. (From PowerShell, send an empty line first: the first line arrives with a byte-order mark.) The Radeon GPU Profiler needs about 10 GB of RAM to open a 250 MB capture, so close it before running the game.

**What it showed:**

| Question | Answer |
|---|---|
| Is the card the limit? | **No.** With `VICTORY_CARD_AWAKE=0` the profiler says "CPU bound", card idle 41%. The card's real work is about 24–28 ms a frame, spread over ~1,500 pipelines with no hot one. |
| What were the 5 ms single-group dispatches on the compute queue? | VIctory's own keep-awake shader (`host/awake.rs`). It keeps the clocks up and costs nothing, but it makes the card look busy in a profile. It is worth +6% here (19.5 vs 18.1–18.4 fps), so it stays on. |
| Are translated shaders slow? | They have about 1.7× the console's instructions (static count, 60 compute shaders), but removing a fifth of them saved only about 4% of the card's time. Not the lever now. |
| Is the game's main thread the limit? | No. It spends about two thirds of its time waiting for GPU fences. |
| What leaves the card idle? | The layer's hand-offs between submissions. Per frame, about 16 ms: copy-back, thread wake-ups, refreshes, job hand-offs, `VirtualProtect`. One submission a frame waited 8–10 ms for every flight to land. |

**The fix for that wait** (`VICTORY_CARD_STEPS_INPLACE=1`, on in `tools/settings.cmd`):

- **The cause.** One 20 KB buffer copy a frame reads the graphics heap, which is held in place. The card steps (`VICTORY_CARD_STEPS=2`) refused it with "no host copy holds all of it", so the whole submission waited for the card.
- **Why reading on the card is correct.** Memory in place is what the earlier work writes, in queue order, so a copy done on the card reads the bytes the wait would have given.
- **The result.** Clean alternating A/B: 20.99 and 20.88 fps on, against 19.29 and 19.10 off. The picture is unchanged, and a moving run was stable.

**What is left.** About 5 ms a frame of waiting remains: a small constant fill reads bytes that a copy done on the card wrote, through another host copy. Doing that refresh on the card too is the next step.


## Update: what does not move the frame (2026-11-29)

Clean alternating A/B runs, 40 s standing, after a reboot:

| Change | Result |
|---|---|
| Half the rendered pixels (`VICTORY_UPSCALER=6` with `VICTORY_RENDER_SCALE=0.5`, against `VICTORY_UPSCALER=6` alone) | 21.1 vs 20.5 fps (+3%). Shading is not the limit. (`VICTORY_OUTPUT=1280x720` crashes: FidelityFX's jitter phase count comes out 0 and the title divides by it.) |
| Hot guarded blocks left unguarded longer (`VICTORY_GUARD_HOT=100`) | 19.2 vs 20.5 fps: worse. Faults fall 18%, but the refreshes' guard work doubles. The idea of upstream PR #3615 (write-watch instead of guards for hot pages) does not carry over here: our hot faults are on mapped views, which Windows will not write-watch. |
| No copy-back of what the card writes to the 1,277 MB write-combined pool (local test switch) | 20.8 and 20.25 vs 20.2 and 20.3 fps: noise. The card waits fall from 9.5 to 4.6 ms a frame, and the picture is unchanged. |
| The last card-steps settle removed (`VICTORY_CARD_STEPS_INPLACE=2`) | Noise, two pairs. |

**Why removing waits does not help: the frame's rhythm.** Per-frame traces show frames alternating:

- **Heavy frames:** about 61 ms, the card busy about 54 ms without a break.
- **Light frames:** about 35 ms, the card done after about 11 ms and then idle.

Per-command card timing split by even and odd frames shows the game's own card work is the same on both (18.1 vs 17.2 ms). So the alternation comes from the pipeline, not from extra work:

- The game waits, at the end of each frame, for the card to finish the frame before it.
- The card works in bursts.

On average the card works about 32 ms a frame and idles about a third of the time.

A third frame in flight would smooth this out. Patching the game's frame sync to allow one tripped the game's GPU watchdog in one run and lost the card device in another. Either way the game needs more than that one change.

**A warning for anyone testing on AMD:** after a lost device (a GPU hang), this RX 9070 XT refuses new D3D12 devices (`E_OUTOFMEMORY`) until Windows restarts. The layer used to fall back in silence to the integrated GPU, whose first present then failed. It now prints a warning instead.

**Profiling note:** VIctory's keep-awake shader (`VICTORY_CARD_AWAKE`) makes Radeon GPU Profiler show the card as about 95% busy. Capture with it off to see real idle time. It is still worth about +6% in play.
