// ============================================================================
// STEP 4.1: Conservative Reversed-Z Hi-Z Depth Pyramid Builder (NPOT-Safe)
// Kernels: CS_CopyDepthToHiZMip0, CS_BuildHiZMip
// Convention: Reversed-Z [1.0 = Near Plane, 0.0 = Far Plane].
//   Conservative occlusion requires storing the FARTHEST surface depth (min)
//   across every source texel covered by a destination mip texel, including
//   3x2 / 2x3 / 3x3 footprints when downsampling odd NPOT dimensions so thin
//   geometry or edges never leak false occlusion.
// Target: HLSL Shader Model 6.6 (-T cs_6_6 -HV 2021) | Queue: Graphics / Compute
// ============================================================================
#include "../include/SharedTypes.hlsli"

ConstantBuffer<HiZPassConstants> g_HiZPass  : register(b1, space0);

Texture2D<float>                 g_SrcDepth : register(t0, space0);
RWTexture2D<float>               g_DstHiZ   : register(u0, space0);

int2 ClampSrcCoord(uint2 coord, uint2 srcDims)
{
    uint maxX = (srcDims.x > 0u) ? (srcDims.x - 1u) : 0u;
    uint maxY = (srcDims.y > 0u) ? (srcDims.y - 1u) : 0u;
    return int2(int(min(coord.x, maxX)), int(min(coord.y, maxY)));
}

// ----------------------------------------------------------------------------
// Kernel 1: CS_CopyDepthToHiZMip0
// Copies hardware depth buffer into Hi-Z Mip 0. If destination Mip 0 differs
// from source depth resolution, performs conservative 2x2 min reduction.
// ----------------------------------------------------------------------------
[numthreads(8, 8, 1)]
void CS_CopyDepthToHiZMip0(uint3 dispatchThreadId : SV_DispatchThreadID)
{
    uint2 dstCoord = dispatchThreadId.xy;
    if (dstCoord.x >= g_HiZPass.dstDimensions.x || dstCoord.y >= g_HiZPass.dstDimensions.y)
    {
        return;
    }

    if (all(g_HiZPass.srcDimensions == g_HiZPass.dstDimensions))
    {
        float d = g_SrcDepth.Load(int3(int2(dstCoord), 0));
        g_DstHiZ[dstCoord] = isnan(d) ? 0.0f : d;
        return;
    }

    // Conservative ratio mapping when Hi-Z Mip 0 is lower resolution than scene depth
    float2 uvMin = float2(dstCoord) / float2(max(g_HiZPass.dstDimensions, uint2(1u, 1u)));
    float2 uvMax = float2(dstCoord + uint2(1u, 1u)) / float2(max(g_HiZPass.dstDimensions, uint2(1u, 1u)));

    uint2 s0 = uint2(floor(uvMin * float2(g_HiZPass.srcDimensions)));
    uint2 s1 = uint2(max(float2(s0), ceil(uvMax * float2(g_HiZPass.srcDimensions)) - 1.0f.xx));

    float d00 = g_SrcDepth.Load(int3(ClampSrcCoord(uint2(s0.x, s0.y), g_HiZPass.srcDimensions), 0));
    float d10 = g_SrcDepth.Load(int3(ClampSrcCoord(uint2(s1.x, s0.y), g_HiZPass.srcDimensions), 0));
    float d01 = g_SrcDepth.Load(int3(ClampSrcCoord(uint2(s0.x, s1.y), g_HiZPass.srcDimensions), 0));
    float d11 = g_SrcDepth.Load(int3(ClampSrcCoord(uint2(s1.x, s1.y), g_HiZPass.srcDimensions), 0));

    float minDepth = min(min(d00, d10), min(d01, d11));
    g_DstHiZ[dstCoord] = isnan(minDepth) ? 0.0f : minDepth;
}

// ----------------------------------------------------------------------------
// Kernel 2: CS_BuildHiZMip
// Downsamples Hi-Z Mip N -> Mip N+1 using conservative reversed-Z min() over
// 2x2 (evenxEven), 3x2 (oddWidth), 2x3 (oddHeight), or 3x3 (oddWidth & oddHeight).
// ----------------------------------------------------------------------------
[numthreads(8, 8, 1)]
void CS_BuildHiZMip(uint3 dispatchThreadId : SV_DispatchThreadID)
{
    uint2 dstCoord = dispatchThreadId.xy;
    if (dstCoord.x >= g_HiZPass.dstDimensions.x || dstCoord.y >= g_HiZPass.dstDimensions.y)
    {
        return;
    }

    uint2 srcDims = g_HiZPass.srcDimensions;
    uint2 baseSrc = dstCoord * 2u;

    // Base 2x2 footprint
    float d00 = g_SrcDepth.Load(int3(ClampSrcCoord(baseSrc + uint2(0u, 0u), srcDims), 0));
    float d10 = g_SrcDepth.Load(int3(ClampSrcCoord(baseSrc + uint2(1u, 0u), srcDims), 0));
    float d01 = g_SrcDepth.Load(int3(ClampSrcCoord(baseSrc + uint2(0u, 1u), srcDims), 0));
    float d11 = g_SrcDepth.Load(int3(ClampSrcCoord(baseSrc + uint2(1u, 1u), srcDims), 0));

    float minDepth = min(min(d00, d10), min(d01, d11));

    // Extra column when source width is odd (floor(srcW / 2) = dstW implies 2*dstW + 1 <= srcW - 1)
    if (g_HiZPass.isOddWidth != 0u)
    {
        float d20 = g_SrcDepth.Load(int3(ClampSrcCoord(baseSrc + uint2(2u, 0u), srcDims), 0));
        float d21 = g_SrcDepth.Load(int3(ClampSrcCoord(baseSrc + uint2(2u, 1u), srcDims), 0));
        minDepth = min(minDepth, min(d20, d21));
    }

    // Extra row when source height is odd
    if (g_HiZPass.isOddHeight != 0u)
    {
        float d02 = g_SrcDepth.Load(int3(ClampSrcCoord(baseSrc + uint2(0u, 2u), srcDims), 0));
        float d12 = g_SrcDepth.Load(int3(ClampSrcCoord(baseSrc + uint2(1u, 2u), srcDims), 0));
        minDepth = min(minDepth, min(d02, d12));
    }

    // Corner texel (+2, +2) when both source dimensions are odd (full 3x3 conservative footprint)
    if (g_HiZPass.isOddWidth != 0u && g_HiZPass.isOddHeight != 0u)
    {
        float d22 = g_SrcDepth.Load(int3(ClampSrcCoord(baseSrc + uint2(2u, 2u), srcDims), 0));
        minDepth = min(minDepth, d22);
    }

    g_DstHiZ[dstCoord] = isnan(minDepth) ? 0.0f : minDepth;
}
