# Where the limits are (2026-11-28)

**Short version: on this PC no change available today moves the frame rate in a meaningful way.**

The PC is a Ryzen 7 9800X3D and RX 9070 XT running Windows 11, with the Series S profile. VIopus runs the open-world city at about 20 fps standing and 21–28 fps on foot. Two days of measured experiments, listed below, found nothing that moves that by more than a few percent:

- **The layer's own levers are spent.** Each is worth a few percent at most.
- **The levers that would be worth a lot are blocked**, by the Windows graphics stack and by how the game is written.
- **Every other public fork reports the same wall** on comparable scenes.

All results are clean alternating A/B runs with `tools\bench7.ps1`. Each launch starts from cleared settings, and every run's log is checked for its switch. `tools\memguard.ps1` (on branch `core-rebuild`) watched every run.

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
