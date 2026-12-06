# VODKA

VODKA (by **skuza**) is a high-performance standalone Windows x64 fork of `larp`, an Xbox Series compatibility layer. It runs the title from a copy you supply and focuses on pushing rendered frame rates, VRAM stability, and effortless PC setup.

**This repository and its release ZIP contain no original game files, game code, game assets, saves, caches, or proprietary SDK binaries.** Supply your own copy of the Xbox Series title. The project is independent of the game's developer and publisher. The layer uses replacement HLSL written by hand or adapted from the layer's own shader translation output. See `shaders/replace/README.md` in the source tree.

## Requirements

- Windows 10 or 11 x64 and an x86-64-v3 CPU with AVX2.
- A Direct3D 12 GPU and driver with Shader Model 6.6, Resource Binding Tier 3 for direct descriptor indexing, and support for 32-lane waves. Hardware ray tracing requires DXR. The benchmark below used an RTX 3070 and the Series S preset. Other GPUs, drivers, and the Series X preset may behave differently. [Direct3D 12 descriptor indexing requirements](https://microsoft.github.io/DirectX-Specs/d3d/HLSL_SM_6_6_DynamicResources.html#device-capability).
- Microsoft Direct3D 12 Agility SDK 1.620.2 beside the executable. The downloader also offers DLSS, FidelityFX, Streamline, and SDL3 for the features you use.

## Quick start

Download `vodka-win64.zip` and `SHA256SUMS.txt` from the same release. Compare the listed hash with the output of `Get-FileHash -Algorithm SHA256 .\vodka-win64.zip`, then extract the ZIP to a writable folder outside your game directory.

### GUI launcher

Keep `vodka-launcher.exe` beside `vodka.exe` and open it. Point it to your game folder, install the verified runtimes (including NVIDIA Streamline and built-in **MFG-Unlocker** for RTX 20/30/40 DLSS Frame Generation), adjust your quick graphics settings on the Play screen, and hit **Play**. Settings auto-save directly to `settings.ini` and the launcher config, and the launcher automatically checks GitHub Releases for SHA-256-verified updates. The launcher uses Microsoft Edge WebView2.

### Command line

Open PowerShell in the extracted folder. This example downloads the Direct3D runtime, DLSS, Streamline, MFG-Unlocker (for RTX 20/30/40 DLSS Frame Generation), FidelityFX, and SDL3. Use `-Components D3D12` for the Direct3D runtime alone. The downloader verifies pinned SHA-256 digests and saves upstream license terms beside them.

```powershell
.\scripts\get-runtimes.ps1 -Components D3D12,DLSS,Streamline,MFG,FSR,SDL3
$env:LARP_DLSS_PATH = Join-Path $PWD.Path 'dlss'
$env:LARP_STREAMLINE_DIR = Join-Path $PWD.Path 'streamline'
$env:LARP_MFG_UNLOCKER = Join-Path $PWD.Path 'mfg\MFGUnlocker.dll'
$env:LARP_FSR_PATH = Join-Path $PWD.Path 'fsr'
$env:LARP_RESOLUTION = '1920x1080'
$env:LARP_FRAME_RATE = '60'
.\vodka.exe run 'F:\Games\Xbox Series Title\game_scarlett_master.exe' --execute --console series-s
```

Run `.\vodka.exe config` to see the active data and cache paths. On Windows they default to `%LOCALAPPDATA%\larp\data` and `%LOCALAPPDATA%\larp\cache`. Set `LARP_DATA_DIR` and `LARP_CACHE_DIR` to use other locations outside the source checkout.

### Native DLSS Frame Generation on RTX 20/30/40/50 (Built-in MFG-Unlocker)

On NVIDIA RTX GPUs (including RTX 20/30/40 series), the launcher integrates [Universal MFG-Unlocker v1.7.3](https://github.com/dashdogy/MFG-Unlocker) directly alongside NVIDIA Streamline so you get **native DLSS Frame Generation (2×–4×) + NVIDIA Reflex** with much higher visual quality than FSR Frame Generation:

```ini
upscaler = dlss
upscaler_mode = quality
frame_generator = dlss
frame_generation = 2x
reflex = on
```

On AMD and Intel GPUs, select **FSR** for both upscaler and frame generator (`frame_generator = fsr`, `frame_generation = 2x`). The benchmark figures below count native rendered frames with frame generation disabled.

### Post-Processing & Screen Effects

In **Settings → Graphics → Post-Processing & Screen Effects** (also in `settings.ini` and the in-game `F10` menu), you can toggle:

- **Motion Blur** (`motion_blur`) — camera and object motion blur.
- **Depth of Field** (`depth_of_field` / `LARP_DEPTH_OF_FIELD=0`) — *experimental*; disables depth-of-field blur so everything stays in focus.
- **Vignette** (`vignette` / `LARP_VIGNETTE=0`) — *experimental*; disables final-pass corner darkening (re-translates only the ~13 composite shaders on next launch).
- **Aim & Speed Vignette** (`aim_vignette` / `LARP_AIM_VIGNETTE=0`) — *experimental, build 1.0.2.1*; disables the extra dark vignette and exposure shift while aiming or driving fast.
- **Dark Screen Edges** (`dark_edges` / `LARP_DARK_EDGES=0`) — *experimental, partial*; disables the dark top/bottom/side screen gradients in both the composite and local-exposure grid.
- **Heat Haze** (`heat_haze` / `LARP_HEAT_HAZE=0`) — *experimental*; takes the built-in zero-heat-haze skip path in `PS_EarlyComposite_HeatHaze_*` and `CS_*ApplyDiffusionInScattering_HeatHaze`, removing heat shimmer distortion while keeping sky and atmospheric scattering intact.

All five shader/hook toggles default to **On** (leaving the title's look and full shader cache untouched until toggled off).

## Performance

Measured apples-to-apples on the deterministic **Prologue cutscene benchmark** (**RTX 3070 8 GB**, Xbox Series S preset, **1920×1080**, **DLSS Quality**, **Hardware Ray Tracing ON**, **Native / Frame Generation OFF**, 8 subrender workers, warm cache, `-NoCardTimes`, 15 s warmup + 120 s measurement):

| Metric / Draw Band | Original `cnf` v2 (`ce75e9b`) | **VODKA** (`x86-64-v3`) | Gain |
| --- | --- | --- | --- |
| **Overall Median FPS** | `40.20 fps` (`25.60 ms`) | **`49.70 fps`** (`20.10 ms`) | **+23.6%** (`-5.50 ms`) |
| **Overall Mean FPS** | `36.34 fps` | **`45.59 fps`** | **+25.5%** |
| **500–2000 draws** (interior / close-ups) | `43.80 fps` (`23.90 ms`) | **`52.50 fps`** (`19.10 ms`) | **+19.9%** (`-4.80 ms`) |
| **2000–3000 draws** (medium outdoor) | `32.70 fps` (`35.00 ms`) | **`47.90 fps`** (`20.90 ms`) | **+46.5%** (`-14.10 ms`) |
| **3000–4500 draws** (heavy outdoor / water) | `27.60 fps` (`36.20 ms`) | **`35.90 fps`** (`27.80 ms`) | **+30.1%** (`-8.40 ms`) |
| **4500–7000 draws** (peak complexity) | `31.50 fps` (`31.70 ms`) | **`35.90 fps`** (`27.80 ms`) | **+14.0%** (`-3.90 ms`) |
| **Time to World Entry** | `60.5 s` | **`52.4 s`** | **-13.4%** (`-8.1 s`) |
| **Peak VRAM** | `7511 MB` | **`7428 MB`** | **-83 MB** |

Sprints 1–8 reduced D3D12 command-list submissions from **152.5 to 78 lists per frame**, deduplicated per-submission buffer uploads, eliminated read-only depth-twin synchronization, made NIS sharpening zero-copy, and trimmed VRAM reservations. Level 1–5 DXIL compiler passes removed **more than 28,000 static instructions** from the benchmark shader corpus while preserving bit-exact unfused `SV_Position` invariance across depth pre-pass and G-buffer passes. The release also includes 110 native Shader Model 6.6 HLSL replacements, offline `larp prepare-shaders` cache prewarming, post-processing screen-effect toggles, and a standalone desktop launcher (`vodka-launcher.exe`). See the [changelog](CHANGELOG.md) for full details.

### Offline shader prewarming

To pre-translate shaders into the active `LARP_CACHE_DIR\shaders` cache before launching (also integrated into the GUI launcher):

```powershell
.\vodka.exe prepare-shaders 'F:\Games\Xbox Series Title' --pipelines
```

## Build from source

Install Rust via rustup, Visual Studio Build Tools with the C++ x64 workload and Windows SDK, and an x64 DirectX Shader Compiler. This checkout specifies its Rust toolchain in `rust-toolchain.toml`. The packaging script looks for DXC in `DXC`, the Windows Kits, the Vulkan SDK under `C:\VulkanSDK`, and PATH, in that order. Set `DXC` explicitly if you need a specific compiler version.

```powershell
.\scripts\build-release.ps1
```

The script builds `vodka.exe` with `-C target-cpu=x86-64-v3`, compiles the replacement shaders through Cargo, and writes `dist\vodka-win64`, its ZIP, and `dist\SHA256SUMS.txt`. Use `-TargetDir` to choose the Cargo output location or `-SkipBuild` to repackage an existing compatible release build. To run a source build, extract the resulting ZIP outside the checkout and follow the quick start.

For a launcher build, install Node.js, pnpm, and WebView2. In `launcher\`, run `pnpm install` and `pnpm tauri build`. The packager bundles the launcher as `vodka-launcher.exe` when available.

## License and credits

VODKA is licensed under **GPL-3.0-or-later**. Third-party source retains its upstream notices. Publish each binary release alongside equivalent access to the complete corresponding source for that exact build at no additional charge, including its build scripts, shader sources, and launcher sources when applicable. See [LICENSE](LICENSE) and [GPLv3 section 6](https://www.gnu.org/licenses/gpl-3.0.html#section6).

- **VIctory**, by Marvisak and contributors, provides the original Xbox Series compatibility layer. [VIctory](https://github.com/Marvisak/VIctory).
- **XCL**, by ivall and contributors, served as a reference for title behavior. The resulting fixes were written in VIctory's code. [XCL](https://github.com/ivall/xcl).
- **Darner**, by TrustNo1 and contributors, provided mouse and keyboard bindings, 1:1 mouse look, map and menu hooks, and post-processing shader/hook strips (`depth_of_field`, `vignette`, `aim_vignette`, `dark_edges`, originally by way of VIda and ZiZc3's VI-Patch) ported from `v2026.12.04.01`. Darner also provided the benchmark baseline. [Darner](https://git.gtahub.st/TrustNo1/Darner).
- **larp (CNF build)** and its contributors provided the direct source base for this fork. [CNF-larp-GTA-6](https://github.com/roystonfernz21/CNF-larp-GTA-6).
- **Community Enhanced larp** (`gamingwithhomie/larp`) and its contributors provided several ported correctness, stability, performance, and screen-effect toggles (save recovery, indirect-record validation, BC7 dictionary decoding, GPU buffer sync/readback, `Wait32BitValueX` mask, Chapter 1 hang fix, upload deduplication, VRAM/RT/query optimizations, and PR #591 screen-effect wiring). [gamingwithhomie/larp](https://github.com/gamingwithhomie/larp).
- **Universal MFG-Unlocker** (`dashdogy/MFG-Unlocker`), downloaded on demand with pinned SHA-256 verification by the launcher and `scripts/get-runtimes.ps1`, unlocks native Streamline DLSS Frame Generation on RTX 20/30/40 GPUs. [dashdogy/MFG-Unlocker](https://github.com/dashdogy/MFG-Unlocker).
- **OceanDrive**, by SpaYco and contributors (GPL-3.0), provided async depth-tested geometry / depth-only / shadow / quad-mask PSO compilation, slow PSO stall diagnostics, Series S native TAAU upscaler fallback, and automatic NVIDIA shader-heap profile setup. [OceanDrive](https://oceanport.site/SpaYco/OceanDrive).
