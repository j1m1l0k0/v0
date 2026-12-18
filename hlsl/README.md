# RuntimeCore HLSL SM 6.6+ GPU-Driven Rendering & Async Compute Foundation

Self-contained Direct3D 12 (Enhanced Barriers) + HLSL Shader Model 6.6 (`-HV 2021`) + C++20 host-interop shader architecture covering Async Compute world simulation, Two-Phase Hi-Z GPU-driven visibility culling, and Tiled Compute Cook-Torrance GGX / Split-Sum IBL deferred lighting.

---

## Directory Layout

```text
D:\games\hlsl\
├── include\
│   ├── SharedTypes.hlsli             # Dual C++20 / HLSL 2021 structs + static_assert parity
│   └── FrameGraphBindings.h          # Queue assignments, F0-F8 fences, D3D12 enhanced barriers, root slots
├── simulation\
│   ├── TerrainSnowDeformation.cs.hlsl# Swept capsule/sphere/OBB SDF snow depression, volume-conserving berm & normals
│   ├── ParticleSimulation.cs.hlsl    # Wave-batched dead/alive stack emit, curl-noise sim, height/Hi-Z collision, indirect args
│   └── VegetationWind.cs.hlsl        # Gust field, cantilever trunk + phase-shifted branches w/ length-preserving arc projection
├── visibility\
│   ├── HiZPyramid.cs.hlsl            # Conservative reversed-Z min pyramid reducer (NPOT 2x2/3x2/2x3/3x3 edge-safe)
│   └── GpuCulling.cs.hlsl            # Two-phase Hi-Z occlusion + 6-plane frustum + LOD + wave-coalesced indirect compaction
├── gbuffer\
│   ├── MaterialEncoding.hlsli        # Octahedral normal (RG16_UNORM / R10G10B10A2), PBR F0/ARM, jitter-cancelled velocity
│   ├── GBuffer.vs.hlsl               # Camera-relative affine 3x4 transform, ExecuteIndirect instance stream, vegetation motion
│   ├── GBuffer.ps.hlsl               # Bindless SM 6.6 textures, derivative/Gram-Schmidt TBN, dynamic snow & wetness blend
│   └── DeferredLighting.cs.hlsl      # 8x8 LDS tiled punctual light culling, Cook-Torrance GGX, Burley diffuse, Split-Sum IBL
├── compile_validate.ps1              # Automated DXC (-WX -O3 -HV 2021) + MSVC C++20 (/W4 /WX) validation script
└── README.md
```

---

## Unified Root Signature & Register Convention

| Root Slot | HLSL Register | Space | Binding Type | Purpose |
| :--- | :--- | :--- | :--- | :--- |
| `0` | `b0` | `space0` | Root CBV | `ConstantBuffer<FrameConstants>` (720 B, camera-relative matrices, wind, jitter, Hi-Z) |
| `1` | `b1` | `space0` | Root CBV | Pass-specific 16-byte aligned constants (`SnowDeform`, `Particle`, `Culling`, `Lighting`, etc.) |
| `2` | `t0..t7` | `space0` | Descriptor Table (SRV) | Structured buffers (`InstanceData`, `MeshLodDescriptor`, `DeformCollider`) & pass textures |
| `3` | `u0..u6` | `space0` | Descriptor Table (UAV) | Read/Write simulation textures, indirect argument buffers, alive/dead queues, HDR output |
| `4` | `t0[]` | `space1` | Unbounded Table (SRV) | SM 6.6 Bindless Material Textures (`NonUniformResourceIndex`) |
| Static | `s0, s1` | `space0` | Static Samplers | `s0`: Anisotropic Wrap (PS) / Linear Clamp (CS); `s1`: Bilinear Clamp |

---

## Resource Formats & Memory Footprint

| Resource | Format | Resolution / Stride | Producer -> Consumer |
| :--- | :--- | :--- | :--- |
| `g_SnowStateRW` | `RG16_FLOAT` | Clipmap/Tile (e.g. `1024x1024`) | `TerrainSnowDeformation` -> `GBuffer.ps` (`x`: depression m, `y`: berm m) |
| `g_NetHeightRW` | `R16_FLOAT` | Clipmap/Tile | `TerrainSnowDeformation` -> `ParticleSimulation` height collision |
| `g_SnowNormalRW` | `RGBA8_UNORM` / `RGBA16_FLOAT` | Clipmap/Tile | `CS_ComputeSnowNormals` -> `GBuffer.ps` (`xyz`: normal, `w`: compaction) |
| `SceneDepth` | `D32_FLOAT` | Render Resolution (Reversed-Z) | `GBuffer` Phase 1 & 2 -> `HiZPyramid`, `DeferredLighting` |
| `HiZPyramid` | `R32_FLOAT` | Full Mip Chain (`1.0` near, `0.0` far) | `HiZPyramid` -> `GpuCulling` (Phase 1 prev, Phase 2 curr) & `ParticleSimulation` |
| `GBuffer RT0` | `RGBA8_UNORM` | Render Resolution | `GBuffer.ps` -> `DeferredLighting` (`rgb`: Linear Albedo, `a`: AO) |
| `GBuffer RT1` | `RG16_UNORM` | Render Resolution | `GBuffer.ps` -> `DeferredLighting` (Octahedral Unit World Normal) |
| `GBuffer RT2` | `RGBA8_UNORM` | Render Resolution | `GBuffer.ps` -> `DeferredLighting` (`r`: Metallic, `g`: Roughness, `b`: F0, `a`: Snow) |
| `GBuffer RT3` | `RG16_FLOAT` | Render Resolution | `GBuffer.ps` -> TAA / DLSS / FSR / DLSS-G (`currUV - prevUV`, jitter-cancelled) |
| `LitSceneHDR` | `RGBA16_FLOAT` | Render Resolution | `DeferredLighting.cs` -> ToneMapping / Temporal Upscaler |

---

## Multi-Queue FrameGraph Timeline & Fence Sync (`F0`–`F8`)

```text
Copy / Upload : [Upload FrameConstants, Colliders, Instances] ──(Signal F0)──┐
                                                                             │
Async Compute : (Wait F0)──► [CS_UpdateSnowDeformation]                      │
                             [CS_ComputeSnowNormals] ──(Signal F1)           │
                             [CS_DeformVegetation]   ──(Signal F2)           │
                             ... (Wait F4) ──► [CS_Emit] ──► [CS_Simulate] ──► [CS_BuildParticleIndirectArgs] ──(Signal F6)
                                                                             │
Graphics Queue: (Wait F0)──► [CS_ResetIndirectAndCullCounters]               │
                             [CS_CullMainPass (Prev Hi-Z)] ──(Signal F3)     │
                (Wait F1,F2)►[GBuffer ExecuteIndirect Phase 1]               │
                             [CS_CopyDepthToHiZMip0 + CS_BuildHiZMip] ──(Signal F4)
                             [CS_BuildCullIndirectArgs]
                             [CS_CullPostPass (Curr Hi-Z)]
                             [GBuffer ExecuteIndirect Phase 2] ──(Signal F5)
                             [CS_DeferredLightingMain] ──(Signal F7)
                (Wait F6)──► [Forward Translucent / Particle Indirect Draw] ──(Signal F8)
```

---

## Compilation & Validation

Run the PowerShell validation script to compile all 15 HLSL entry points (`-T cs_6_6` / `vs_6_6` / `ps_6_6 -HV 2021 -O3 -WX -Ges`) and validate C++20 `static_assert` struct size/offset parity:

```powershell
powershell -ExecutionPolicy Bypass -File D:\games\hlsl\compile_validate.ps1
```

Pass `-CleanOutput` to remove generated `.dxil` verification binaries after validation:

```powershell
powershell -ExecutionPolicy Bypass -File D:\games\hlsl\compile_validate.ps1 -CleanOutput
```
