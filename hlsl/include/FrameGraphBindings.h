// ============================================================================
// RuntimeCore D3D12 Enhanced-Barrier FrameGraph & Multi-Queue Schedule Mapping
// Target: C++20 | D3D12 Agility SDK Enhanced Barriers | Shader Model 6.6
// ============================================================================
#pragma once

#include <array>
#include <cstdint>
#include <string_view>

#include "SharedTypes.hlsli"

namespace RuntimeCore::FrameGraph
{
    enum class QueueType : std::uint8_t
    {
        Graphics     = 0,
        AsyncCompute = 1,
        Copy         = 2
    };

    // ------------------------------------------------------------------------
    // Explicit Timeline Fence Synchronization Points (F0 - F8)
    // Coordinates Graphics <-> Async Compute overlap without idle bubbles.
    // ------------------------------------------------------------------------
    enum class FencePoint : std::uint8_t
    {
        None                         = 0,
        F0_FrameUploadReady          = 1, // Copy/Host -> Graphics & AsyncCompute: FrameConstants, InstanceData, Colliders ready
        F1_AsyncSnowDeformReady      = 2, // AsyncCompute signals after TerrainSnowDeformation + SnowNormals
        F2_AsyncVegetationReady      = 3, // AsyncCompute signals after VegetationWind vertex deformation
        F3_Phase1MainCullReady       = 4, // Graphics internal: Phase-1 DrawIndexedIndirectArgs ready
        F4_CurrentHiZPyramidReady    = 5, // Graphics signals after Phase-1 G-Buffer + Current-Frame Hi-Z build
        F5_Phase2GBufferComplete     = 6, // Graphics internal: Phase-2 disoccluded G-Buffer draws complete
        F6_AsyncParticlesReady       = 7, // AsyncCompute signals after CS_Emit + CS_Simulate + CS_BuildParticleIndirectArgs
        F7_DeferredLightingComplete  = 8, // Graphics signals after Tiled Compute Deferred Lighting HDR output
        F8_FrameHistoryHandOff       = 9  // End-of-frame Hi-Z & DeformedVertex history rotation ready for next frame
    };

    // ------------------------------------------------------------------------
    // D3D12 Enhanced Barrier Bitmasks (1:1 Binary Parity with Agility SDK)
    // ------------------------------------------------------------------------
    enum class BarrierSync : std::uint32_t
    {
        None                 = 0x00000000u,
        All                  = 0x00000001u,
        Draw                 = 0x00000002u,
        IndexInput           = 0x00000004u,
        VertexShading        = 0x00000008u,
        PixelShading         = 0x00000010u,
        DepthStencil         = 0x00000020u,
        RenderTarget         = 0x00000040u,
        ComputeShading       = 0x00000080u,
        Copy                 = 0x00000100u,
        ExecuteIndirect      = 0x00000400u
    };

    constexpr BarrierSync operator|(BarrierSync a, BarrierSync b) noexcept
    {
        return static_cast<BarrierSync>(static_cast<std::uint32_t>(a) | static_cast<std::uint32_t>(b));
    }

    enum class BarrierAccess : std::uint32_t
    {
        Common                  = 0x00000000u,
        VertexBuffer            = 0x00000001u,
        ConstantBuffer          = 0x00000002u,
        IndexBuffer             = 0x00000004u,
        RenderTarget            = 0x00000008u,
        UnorderedAccess         = 0x00000010u,
        DepthStencilWrite       = 0x00000020u,
        DepthStencilRead        = 0x00000040u,
        ShaderResource          = 0x00000080u,
        IndirectArgument        = 0x00000200u,
        CopyDest                = 0x00000400u,
        CopySource              = 0x00000800u,
        NoAccess                = 0x80000000u
    };

    constexpr BarrierAccess operator|(BarrierAccess a, BarrierAccess b) noexcept
    {
        return static_cast<BarrierAccess>(static_cast<std::uint32_t>(a) | static_cast<std::uint32_t>(b));
    }

    enum class BarrierLayout : std::uint32_t
    {
        Undefined               = 0xFFFFFFFFu,
        Common                  = 0u,
        Present                 = 0u,
        GenericRead             = 1u,
        RenderTarget            = 2u,
        UnorderedAccess         = 3u,
        DepthStencilWrite       = 4u,
        DepthStencilRead        = 5u,
        ShaderResource          = 6u,
        CopySource              = 7u,
        CopyDest                = 8u,
        DirectQueueCommon       = 19u,
        DirectQueueGenericRead  = 20u,
        DirectQueueUnorderedAccess = 21u,
        DirectQueueShaderResource  = 22u,
        ComputeQueueCommon         = 25u,
        ComputeQueueUnorderedAccess= 27u,
        ComputeQueueShaderResource = 28u
    };

    // ------------------------------------------------------------------------
    // Unified Root Signature Convention (Shared across Compute & Graphics)
    //   space0 : Explicit Per-Frame & Per-Pass Bindings
    //   space1 : SM 6.6 Bindless Texture Heap Table (t0[], space1)
    // ------------------------------------------------------------------------
    enum class RootParameterSlot : std::uint32_t
    {
        FrameConstantsCBV_b0_space0      = 0u, // Root CBV: ConstantBuffer<FrameConstants> (b0, space0)
        PassConstantsCBV_b1_space0       = 1u, // Root CBV: Pass-specific 16B-aligned constants (b1, space0)
        PassSrvTable_t0_t7_space0        = 2u, // Descriptor Table: t0..t7, space0
        PassUavTable_u0_u6_space0        = 3u, // Descriptor Table: u0..u6, space0
        BindlessTexturesTable_t0_space1  = 4u, // Unbounded Descriptor Table: Texture2D[] (t0, space1)
        Count                            = 5u
    };

    // Static Samplers in Unified Root Signature:
    //   s0, space0 : Anisotropic 16x Wrap (GBuffer materials) / Linear Clamp (Compute passes)
    //   s1, space0 : Bilinear Clamp (Clipmap & LUT sampling)

    struct ResourceAccessState
    {
        std::string_view resourceName;
        BarrierSync      sync;
        BarrierAccess    access;
        BarrierLayout    layout;
    };

    struct PassScheduleDescriptor
    {
        std::string_view passName;
        std::string_view shaderRelativePath;
        std::string_view entryPoint;
        std::string_view targetProfile;
        std::uint32_t    groupSizeX;
        std::uint32_t    groupSizeY;
        std::uint32_t    groupSizeZ;
        QueueType        queue;
        FencePoint       waitFence;
        FencePoint       signalFence;
        BarrierSync      primarySyncStage;
        BarrierAccess    primaryReadAccess;
        BarrierAccess    primaryWriteAccess;
    };

    // ------------------------------------------------------------------------
    // Complete Canonical Frame Schedule (15 Entry Points Across 3 Subsystems)
    //
    // Timeline Overlap Diagram:
    //   [Copy/Upload] --(F0)-->+
    //   [AsyncCompute]         |-- SnowDeform -> SnowNormals (F1) --> VegetationWind (F2) ---------(wait F4)---> ParticleEmit -> ParticleSim -> ParticleArgs (F6)
    //   [Graphics]             |-- ResetCull -> CullMainPass (F3) --(wait F1,F2)--> GBufferPhase1 -> HiZMip0..N (F4) -> BuildCullArgs -> CullPostPass -> GBufferPhase2 (F5) -> DeferredLighting (F7) -> (wait F6) ParticlesForward (F8)
    // ------------------------------------------------------------------------
    inline constexpr std::array<PassScheduleDescriptor, 15> kCanonicalFramePasses =
    {{
        // --- STEP 3: ASYNC COMPUTE SIMULATION ---
        {
            "SnowDeformation_Update",
            "simulation/TerrainSnowDeformation.cs.hlsl",
            "CS_UpdateSnowDeformation",
            "cs_6_6",
            8u, 8u, 1u,
            QueueType::AsyncCompute,
            FencePoint::F0_FrameUploadReady,
            FencePoint::None,
            BarrierSync::ComputeShading,
            BarrierAccess::ConstantBuffer | BarrierAccess::ShaderResource,
            BarrierAccess::UnorderedAccess
        },
        {
            "SnowDeformation_Normals",
            "simulation/TerrainSnowDeformation.cs.hlsl",
            "CS_ComputeSnowNormals",
            "cs_6_6",
            8u, 8u, 1u,
            QueueType::AsyncCompute,
            FencePoint::None,
            FencePoint::F1_AsyncSnowDeformReady,
            BarrierSync::ComputeShading,
            BarrierAccess::ConstantBuffer | BarrierAccess::UnorderedAccess,
            BarrierAccess::UnorderedAccess
        },
        {
            "VegetationWind_Deform",
            "simulation/VegetationWind.cs.hlsl",
            "CS_DeformVegetation",
            "cs_6_6",
            64u, 1u, 1u,
            QueueType::AsyncCompute,
            FencePoint::F0_FrameUploadReady,
            FencePoint::F2_AsyncVegetationReady,
            BarrierSync::ComputeShading,
            BarrierAccess::ConstantBuffer | BarrierAccess::ShaderResource,
            BarrierAccess::UnorderedAccess
        },

        // --- STEP 4 (PHASE 1): VISIBILITY & MAIN CULL ---
        {
            "GpuCulling_ResetCounters",
            "visibility/GpuCulling.cs.hlsl",
            "CS_ResetIndirectAndCullCounters",
            "cs_6_6",
            64u, 1u, 1u,
            QueueType::Graphics,
            FencePoint::F0_FrameUploadReady,
            FencePoint::None,
            BarrierSync::ComputeShading,
            BarrierAccess::ConstantBuffer | BarrierAccess::ShaderResource,
            BarrierAccess::UnorderedAccess
        },
        {
            "GpuCulling_MainPass_Phase1",
            "visibility/GpuCulling.cs.hlsl",
            "CS_CullMainPass",
            "cs_6_6",
            64u, 1u, 1u,
            QueueType::Graphics,
            FencePoint::None,
            FencePoint::F3_Phase1MainCullReady,
            BarrierSync::ComputeShading,
            BarrierAccess::ConstantBuffer | BarrierAccess::ShaderResource,
            BarrierAccess::UnorderedAccess
        },

        // --- STEP 5 (PHASE 1): G-BUFFER RASTERIZATION ---
        {
            "GBuffer_RasterPhase1_VS",
            "gbuffer/GBuffer.vs.hlsl",
            "VS_GBufferMain",
            "vs_6_6",
            0u, 0u, 0u,
            QueueType::Graphics,
            FencePoint::F2_AsyncVegetationReady,
            FencePoint::None,
            BarrierSync::VertexShading | BarrierSync::ExecuteIndirect,
            BarrierAccess::VertexBuffer | BarrierAccess::IndexBuffer | BarrierAccess::IndirectArgument | BarrierAccess::ShaderResource,
            BarrierAccess::Common
        },
        {
            "GBuffer_RasterPhase1_PS",
            "gbuffer/GBuffer.ps.hlsl",
            "PS_GBufferMain",
            "ps_6_6",
            0u, 0u, 0u,
            QueueType::Graphics,
            FencePoint::F1_AsyncSnowDeformReady,
            FencePoint::None,
            BarrierSync::PixelShading | BarrierSync::RenderTarget | BarrierSync::DepthStencil,
            BarrierAccess::ConstantBuffer | BarrierAccess::ShaderResource,
            BarrierAccess::RenderTarget | BarrierAccess::DepthStencilWrite
        },

        // --- STEP 4 (HI-Z REBUILD & PHASE 2 DISOCCLUSION CULL) ---
        {
            "HiZPyramid_CopyDepthMip0",
            "visibility/HiZPyramid.cs.hlsl",
            "CS_CopyDepthToHiZMip0",
            "cs_6_6",
            8u, 8u, 1u,
            QueueType::Graphics,
            FencePoint::None,
            FencePoint::None,
            BarrierSync::ComputeShading,
            BarrierAccess::DepthStencilRead | BarrierAccess::ShaderResource,
            BarrierAccess::UnorderedAccess
        },
        {
            "HiZPyramid_DownsampleMips",
            "visibility/HiZPyramid.cs.hlsl",
            "CS_BuildHiZMip",
            "cs_6_6",
            8u, 8u, 1u,
            QueueType::Graphics,
            FencePoint::None,
            FencePoint::F4_CurrentHiZPyramidReady,
            BarrierSync::ComputeShading,
            BarrierAccess::ShaderResource,
            BarrierAccess::UnorderedAccess
        },
        {
            "GpuCulling_BuildPhase2IndirectArgs",
            "visibility/GpuCulling.cs.hlsl",
            "CS_BuildCullIndirectArgs",
            "cs_6_6",
            64u, 1u, 1u,
            QueueType::Graphics,
            FencePoint::F4_CurrentHiZPyramidReady,
            FencePoint::None,
            BarrierSync::ComputeShading,
            BarrierAccess::ShaderResource | BarrierAccess::UnorderedAccess,
            BarrierAccess::UnorderedAccess
        },
        {
            "GpuCulling_PostPass_Phase2",
            "visibility/GpuCulling.cs.hlsl",
            "CS_CullPostPass",
            "cs_6_6",
            64u, 1u, 1u,
            QueueType::Graphics,
            FencePoint::None,
            FencePoint::F5_Phase2GBufferComplete,
            BarrierSync::ComputeShading | BarrierSync::ExecuteIndirect,
            BarrierAccess::IndirectArgument | BarrierAccess::ShaderResource,
            BarrierAccess::UnorderedAccess
        },

        // --- STEP 3.2: ASYNC PARTICLE PIPELINE (OVERLAPPED WITH PHASE 2 & LIGHTING) ---
        {
            "Particles_Emit",
            "simulation/ParticleSimulation.cs.hlsl",
            "CS_Emit",
            "cs_6_6",
            64u, 1u, 1u,
            QueueType::AsyncCompute,
            FencePoint::F1_AsyncSnowDeformReady,
            FencePoint::None,
            BarrierSync::ComputeShading,
            BarrierAccess::ConstantBuffer,
            BarrierAccess::UnorderedAccess
        },
        {
            "Particles_Simulate",
            "simulation/ParticleSimulation.cs.hlsl",
            "CS_Simulate",
            "cs_6_6",
            64u, 1u, 1u,
            QueueType::AsyncCompute,
            FencePoint::F4_CurrentHiZPyramidReady,
            FencePoint::None,
            BarrierSync::ComputeShading | BarrierSync::ExecuteIndirect,
            BarrierAccess::IndirectArgument | BarrierAccess::ConstantBuffer | BarrierAccess::ShaderResource,
            BarrierAccess::UnorderedAccess
        },
        {
            "Particles_BuildIndirectArgs",
            "simulation/ParticleSimulation.cs.hlsl",
            "CS_BuildParticleIndirectArgs",
            "cs_6_6",
            1u, 1u, 1u,
            QueueType::AsyncCompute,
            FencePoint::None,
            FencePoint::F6_AsyncParticlesReady,
            BarrierSync::ComputeShading,
            BarrierAccess::UnorderedAccess,
            BarrierAccess::UnorderedAccess
        },

        // --- STEP 5.4: TILED COMPUTE DEFERRED LIGHTING ---
        {
            "DeferredLighting_TiledGGX_IBL",
            "gbuffer/DeferredLighting.cs.hlsl",
            "CS_DeferredLightingMain",
            "cs_6_6",
            8u, 8u, 1u,
            QueueType::Graphics,
            FencePoint::F5_Phase2GBufferComplete,
            FencePoint::F7_DeferredLightingComplete,
            BarrierSync::ComputeShading,
            BarrierAccess::ConstantBuffer | BarrierAccess::ShaderResource | BarrierAccess::DepthStencilRead,
            BarrierAccess::UnorderedAccess
        }
    }};

    static_assert(kCanonicalFramePasses.size() == 15, "All 15 RuntimeCore shader kernels must be mapped");
} // namespace RuntimeCore::FrameGraph
