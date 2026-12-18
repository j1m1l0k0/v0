// ============================================================================
// STEP 4.2: Two-Phase GPU-Driven Frustum, LOD & Hi-Z Occlusion Culling
// Kernels:
//   1. CS_ResetIndirectAndCullCounters - Initializes DrawIndexedIndirectArgs & counters
//   2. CS_CullMainPass                 - Frustum + LOD + Phase-1 Prev-Frame Hi-Z test;
//                                        occluded/uncertain instances queued for Phase 2
//   3. CS_BuildCullIndirectArgs        - Builds Phase-2 DispatchIndirectArgs & resets Phase-2 draws
//   4. CS_CullPostPass                 - Tests Phase-2 queue against Current-Frame Hi-Z
//                                        to eliminate 1-frame disocclusion popping
// Target: HLSL Shader Model 6.6 (-T cs_6_6 -HV 2021) | Queue: Graphics
// ============================================================================
#include "../include/SharedTypes.hlsli"

ConstantBuffer<FrameConstants>       g_Frame                : register(b0, space0);
ConstantBuffer<CullingPassConstants> g_CullPass             : register(b1, space0);

StructuredBuffer<InstanceData>       g_Instances            : register(t0, space0);
StructuredBuffer<MeshLodDescriptor>  g_MeshLodTable         : register(t1, space0);
Texture2D<float>                     g_HiZPyramid           : register(t2, space0);

// Indirect DrawIndexed commands & visible instance indirection stream
RWStructuredBuffer<DrawIndexedIndirectArgs> g_IndirectDrawArgs  : register(u0, space0);
RWStructuredBuffer<VisibleInstanceRef>      g_VisibleInstances  : register(u1, space0);

// Phase-2 disocclusion candidate queue (stores uint2(instanceId, selectedLod))
RWStructuredBuffer<uint2>                   g_Phase2Queue       : register(u2, space0);

// Counter buffer layout (16 bytes):
//   Offset  0: phase2CandidateCount
//   Offset  4: phase1VisibleTotal (telemetry)
//   Offset  8: phase2VisibleTotal (telemetry)
//   Offset 12: frustumCulledTotal (telemetry)
RWByteAddressBuffer                         g_CullCounters      : register(u3, space0);
RWStructuredBuffer<DispatchIndirectArgs>    g_Phase2DispatchArgs: register(u4, space0);

static const uint CULL_CNT_PHASE2_QUEUE = 0u;
static const uint CULL_CNT_PHASE1_VIS   = 4u;
static const uint CULL_CNT_PHASE2_VIS   = 8u;
static const uint CULL_CNT_FRUSTUM_OUT  = 12u;

static const uint VIS_PHASE1_FLAG = 0u;
static const uint VIS_PHASE2_FLAG = 1u;

// ----------------------------------------------------------------------------
// Compute Camera-Relative World Bounds from Affine 3x4 Instance Matrix
// ----------------------------------------------------------------------------
void ComputeWorldBounds(
    InstanceData inst,
    out float3 outCenterCamRel,
    out float3 outExtentsWorld,
    out float  outScaledRadius)
{
    outCenterCamRel = TransformPoint3x4(inst.worldRow0, inst.worldRow1, inst.worldRow2, inst.localBoundsCenter);

    // Exact world-space AABB extents of transformed local OBB: |M_3x3| * localExtents
    float3 absR0 = abs(inst.worldRow0.xyz);
    float3 absR1 = abs(inst.worldRow1.xyz);
    float3 absR2 = abs(inst.worldRow2.xyz);

    outExtentsWorld = float3(
        dot(absR0, inst.localBoundsExtents),
        dot(absR1, inst.localBoundsExtents),
        dot(absR2, inst.localBoundsExtents)
    );

    // Conservative max singular-value upper bound from column lengths of 3x3 linear basis
    float3 col0 = float3(inst.worldRow0.x, inst.worldRow1.x, inst.worldRow2.x);
    float3 col1 = float3(inst.worldRow0.y, inst.worldRow1.y, inst.worldRow2.y);
    float3 col2 = float3(inst.worldRow0.z, inst.worldRow1.z, inst.worldRow2.z);
    float maxAxisScale = sqrt(max(dot(col0, col0), max(dot(col1, col1), dot(col2, col2))));

    outScaledRadius = inst.localBoundsRadius * max(maxAxisScale, 1.0e-4f);
}

// ----------------------------------------------------------------------------
// 6-Plane Camera-Relative Frustum Test (Sphere + Exact AABB Plane Test)
// Plane convention: dot(plane.xyz, posCamRel) + plane.w >= 0 is inside.
// ----------------------------------------------------------------------------
bool IsInsideFrustum(float3 centerCamRel, float3 extentsWorld, float radiusWorld)
{
    [unroll]
    for (uint i = 0u; i < 6u; ++i)
    {
        float4 plane = g_CullPass.frustumPlanes[i];
        float signedDist = dot(plane.xyz, centerCamRel) + plane.w;

        // Fast bounding sphere reject
        if (signedDist < -radiusWorld)
        {
            return false;
        }

        // Tight world AABB box-plane reject
        float boxProjRadius = dot(abs(plane.xyz), extentsWorld);
        if (signedDist < -boxProjRadius)
        {
            return false;
        }
    }
    return true;
}

// ----------------------------------------------------------------------------
// Screen-Space Projected Diameter & Discrete LOD Selection
// Returns false if projected screen height falls below small-feature cull threshold.
// ----------------------------------------------------------------------------
bool SelectLodAndCullSmall(InstanceData inst, float3 centerCamRel, float radiusWorld, out uint outLodIndex)
{
    outLodIndex = 0u;
    float distSq = dot(centerCamRel, centerCamRel);
    float dist   = sqrt(max(distSq, RC_EPSILON_NORMAL));

    // Inside or touching near volume -> force highest detail LOD 0
    float effectiveDist = max(dist - radiusWorld, g_CullPass.nearClipZ);
    float projectedScreenHeight = (2.0f * radiusWorld * abs(g_CullPass.projScaleY)) / max(effectiveDist, RC_EPSILON_DIV);

    // Small-feature threshold stored in .w (0 disables small-feature culling)
    if (projectedScreenHeight < inst.lodScreenSizeThresholds.w)
    {
        return false;
    }

    uint maxLod = (inst.lodCount > 0u) ? min(inst.lodCount - 1u, 3u) : 0u;
    uint lod = 0u;
    if (projectedScreenHeight < inst.lodScreenSizeThresholds.x) { lod = 1u; }
    if (projectedScreenHeight < inst.lodScreenSizeThresholds.y) { lod = 2u; }
    if (projectedScreenHeight < inst.lodScreenSizeThresholds.z) { lod = 3u; }

    outLodIndex = min(lod, maxLod);
    return true;
}

// ----------------------------------------------------------------------------
// Conservative Reversed-Z Screen-Space AABB Hi-Z Occlusion Query
// Projects 8 corners of world AABB through viewProjOrReprojMatrix:
//   outClippedOrOffscreen = true  -> crosses near plane or outside [0,1]^2 UV
//   returns true                  -> VISIBLE (not proven occluded by Hi-Z)
//   returns false                 -> OCCLUDED (strictly behind Hi-Z occluders)
// ----------------------------------------------------------------------------
bool TestHiZVisibility(
    float3   centerCamRel,
    float3   extentsWorld,
    float4x4 targetViewProj,
    out bool outClippedOrOffscreen)
{
    outClippedOrOffscreen = false;

    if (g_CullPass.enableOcclusionCulling == 0u ||
        g_Frame.hiZDimensions.x == 0u ||
        g_Frame.hiZDimensions.y == 0u ||
        g_Frame.hiZMipCount == 0u)
    {
        return true;
    }

    float2 minUV = float2(1.0e6f, 1.0e6f);
    float2 maxUV = float2(-1.0e6f, -1.0e6f);
    float  nearestReversedZ = 0.0f; // Reversed-Z: 1.0 is nearest, 0.0 is farthest

    [unroll]
    for (uint corner = 0u; corner < 8u; ++corner)
    {
        float3 signs = float3(
            (corner & 1u) != 0u ? 1.0f : -1.0f,
            (corner & 2u) != 0u ? 1.0f : -1.0f,
            (corner & 4u) != 0u ? 1.0f : -1.0f
        );
        float3 worldCorner = centerCamRel + extentsWorld * signs;
        float4 clip = mul(targetViewProj, float4(worldCorner, 1.0f));

        // Any corner straddling or behind the near clip plane cannot be conservatively bounded in 2D NDC
        if (clip.w <= g_CullPass.nearClipZ)
        {
            outClippedOrOffscreen = true;
            return true;
        }

        float invW = 1.0f / clip.w;
        float3 ndc = clip.xyz * invW;
        float2 uv  = float2(ndc.x * 0.5f + 0.5f, -ndc.y * 0.5f + 0.5f);

        minUV = min(minUV, uv);
        maxUV = max(maxUV, uv);
        nearestReversedZ = max(nearestReversedZ, saturate(ndc.z));
    }

    // Check if projected box falls partly outside previous/current viewport history
    if (any(minUV < 0.0f.xx) || any(maxUV > 1.0f.xx))
    {
        outClippedOrOffscreen = true;
    }

    minUV = saturate(minUV);
    maxUV = saturate(maxUV);

    float2 hiZSizeF   = float2(g_Frame.hiZDimensions);
    float2 boxPixels  = max((maxUV - minUV) * hiZSizeF, float2(1.0f, 1.0f));
    float  maxSpanPx  = max(boxPixels.x, boxPixels.y);

    // Select mip level where projected AABB spans <= 2x2 texels so 4 corner loads cover it conservatively
    float rawMip = ceil(log2(max(maxSpanPx * 0.5f, 1.0f)));
    uint  mip    = min(uint(max(rawMip, 0.0f)), g_Frame.hiZMipCount - 1u);

    uint2 mipDims = uint2(
        max(1u, g_Frame.hiZDimensions.x >> mip),
        max(1u, g_Frame.hiZDimensions.y >> mip)
    );
    float2 maxCoordF = float2(mipDims - uint2(1u, 1u));

    int2 cMin = int2(clamp(floor(minUV * float2(mipDims)), 0.0f.xx, maxCoordF));
    int2 cMax = int2(clamp(floor(maxUV * float2(mipDims)), 0.0f.xx, maxCoordF));

    float d00 = g_HiZPyramid.Load(int3(cMin.x, cMin.y, int(mip)));
    float d10 = g_HiZPyramid.Load(int3(cMax.x, cMin.y, int(mip)));
    float d01 = g_HiZPyramid.Load(int3(cMin.x, cMax.y, int(mip)));
    float d11 = g_HiZPyramid.Load(int3(cMax.x, cMax.y, int(mip)));

    // Farthest occluder depth across the 4 covered Hi-Z texels
    float minOccluderReversedZ = min(min(d00, d10), min(d01, d11));

    // Reversed-Z: instance is visible if its nearest point + bias >= farthest occluder depth
    return (nearestReversedZ + g_CullPass.depthBias) >= minOccluderReversedZ;
}

// ----------------------------------------------------------------------------
// Wave-Coalesced Multi-Batch Visible Instance Emission
// Groups all active lanes in the wave that share the same indirectBatchIndex
// into a SINGLE InterlockedAdd on g_IndirectDrawArgs[batchIdx].instanceCount!
// ----------------------------------------------------------------------------
void EmitVisibleInstanceWaveCoalesced(
    bool            isVisible,
    uint            instanceId,
    uint            lodIndex,
    uint            meshDescIdx,
    MeshLodDescriptor meshDesc,
    uint            phaseFlag)
{
    // Telemetry counter aggregated once per wave
    uint totalVisInWave = WaveActiveCountBits(isVisible);
    if (totalVisInWave == 0u)
    {
        return;
    }

    if (WaveIsFirstLane())
    {
        uint counterOffset = (phaseFlag == VIS_PHASE1_FLAG) ? CULL_CNT_PHASE1_VIS : CULL_CNT_PHASE2_VIS;
        g_CullCounters.InterlockedAdd(counterOffset, totalVisInWave);
    }

    bool remaining = isVisible;

    // Bounded scalarization loop across unique indirectBatchIndex values in this wave (max 64 lanes)
    for (uint iter = 0u; iter < 64u; ++iter)
    {
        if (!WaveActiveAnyTrue(remaining))
        {
            break;
        }

        uint candidateBatch = 0u;
        if (remaining)
        {
            candidateBatch = meshDesc.indirectBatchIndex;
        }

        // Elect lowest batch index among remaining active lanes via WaveActiveMin
        uint electedBatch = WaveActiveMin(remaining ? candidateBatch : 0xFFFFFFFFu);

        bool matchesBatch = remaining && (candidateBatch == electedBatch);
        uint batchWaveCount = WaveActiveCountBits(matchesBatch);
        uint batchLanePrefix = WavePrefixCountBits(matchesBatch);

        // Elect lowest matching lane to perform the single atomic increment on DrawIndexedIndirectArgs
        uint matchingMinLane = WaveActiveMin(matchesBatch ? WaveGetLaneIndex() : 0xFFFFFFFFu);
        uint baseInstanceSlot = 0u;
        if (matchesBatch && (WaveGetLaneIndex() == matchingMinLane))
        {
            InterlockedAdd(g_IndirectDrawArgs[electedBatch].instanceCount, batchWaveCount, baseInstanceSlot);
        }
        // Broadcast baseInstanceSlot from matchingMinLane to all matching lanes
        baseInstanceSlot = WaveReadLaneAt(baseInstanceSlot, matchingMinLane);

        if (matchesBatch)
        {
            uint localSlot = baseInstanceSlot + batchLanePrefix;
            if (localSlot < meshDesc.maxInstancesInBatch)
            {
                VisibleInstanceRef visRef;
                visRef.instanceId          = instanceId;
                visRef.lodIndex            = lodIndex;
                visRef.meshDescriptorIndex = meshDescIdx;
                visRef.flags               = phaseFlag;

                g_VisibleInstances[meshDesc.batchInstanceBaseOffset + localSlot] = visRef;
            }
            else
            {
                // Clamp indirect instanceCount on overflow to prevent out-of-bounds VS reads
                uint dummyPrev;
                InterlockedMin(g_IndirectDrawArgs[electedBatch].instanceCount, meshDesc.maxInstancesInBatch, dummyPrev);
            }
            remaining = false;
        }
    }
}

// ----------------------------------------------------------------------------
// Kernel 1: CS_ResetIndirectAndCullCounters
// Resets DrawIndexedIndirectArgs templates from g_MeshLodTable and zeroes counters.
// ----------------------------------------------------------------------------
[numthreads(64, 1, 1)]
void CS_ResetIndirectAndCullCounters(uint3 dispatchThreadId : SV_DispatchThreadID)
{
    uint idx = dispatchThreadId.x;

    if (idx == 0u)
    {
        g_CullCounters.Store4(0u, uint4(0u, 0u, 0u, 0u));
    }

    if (idx < g_CullPass.totalIndirectBatches)
    {
        MeshLodDescriptor desc = g_MeshLodTable[idx];
        DrawIndexedIndirectArgs args;
        args.indexCountPerInstance = desc.indexCountPerInstance;
        args.instanceCount         = 0u;
        args.startIndexLocation    = desc.startIndexLocation;
        args.baseVertexLocation    = desc.baseVertexLocation;
        args.startInstanceLocation = desc.batchInstanceBaseOffset;
        g_IndirectDrawArgs[desc.indirectBatchIndex] = args;
    }
}

// ----------------------------------------------------------------------------
// Kernel 2: CS_CullMainPass (Phase 1)
// Performs frustum + LOD culling, tests survivors against Previous-Frame Hi-Z,
// draws previously visible instances immediately, and queues occluded / offscreen
// candidates for Phase-2 Current-Frame Hi-Z verification.
// ----------------------------------------------------------------------------
[numthreads(64, 1, 1)]
void CS_CullMainPass(uint3 dispatchThreadId : SV_DispatchThreadID)
{
    uint instanceId = dispatchThreadId.x;
    bool validThread = (instanceId < min(g_CullPass.totalInstanceCount, g_Frame.instanceCount));

    bool emitPhase1 = false;
    bool queuePhase2 = false;
    bool frustumRejected = false;
    uint selectedLod = 0u;
    uint meshDescIdx = 0u;
    MeshLodDescriptor meshDesc = (MeshLodDescriptor)0;

    if (validThread)
    {
        InstanceData inst = g_Instances[instanceId];
        if ((inst.instanceFlags & RC_INSTANCE_FLAG_VISIBLE) != 0u && inst.lodCount > 0u)
        {
            float3 centerCamRel;
            float3 extentsWorld;
            float  radiusWorld;
            ComputeWorldBounds(inst, centerCamRel, extentsWorld, radiusWorld);

            if (IsInsideFrustum(centerCamRel, extentsWorld, radiusWorld) &&
                SelectLodAndCullSmall(inst, centerCamRel, radiusWorld, selectedLod))
            {
                meshDescIdx = inst.lod0MeshIndex + selectedLod;
                meshDesc    = g_MeshLodTable[meshDescIdx];

                bool hasPrevHiZ = (g_Frame.frameFlags & RC_FRAME_FLAG_HAS_PREV_HIZ) != 0u;
                if (!hasPrevHiZ || g_CullPass.enableOcclusionCulling == 0u)
                {
                    emitPhase1 = true;
                }
                else
                {
                    bool prevClippedOrOffscreen = false;
                    bool visInPrevHiZ = TestHiZVisibility(
                        centerCamRel,
                        extentsWorld,
                        g_Frame.prevReprojMatrix,
                        prevClippedOrOffscreen);

                    if (visInPrevHiZ && !prevClippedOrOffscreen)
                    {
                        // Confirmed visible in previous frame -> render in Phase 1
                        emitPhase1 = true;
                    }
                    else
                    {
                        // Previously occluded or newly entering screen -> defer to Phase-2 Hi-Z check
                        queuePhase2 = true;
                    }
                }
            }
            else
            {
                frustumRejected = true;
            }
        }
    }

    // Wave-aggregated frustum-cull telemetry
    uint frustumOutWave = WaveActiveCountBits(frustumRejected);
    if (frustumOutWave > 0u && WaveIsFirstLane())
    {
        g_CullCounters.InterlockedAdd(CULL_CNT_FRUSTUM_OUT, frustumOutWave);
    }

    // Wave-coalesced Phase-1 visible draw compaction
    EmitVisibleInstanceWaveCoalesced(emitPhase1, instanceId, selectedLod, meshDescIdx, meshDesc, VIS_PHASE1_FLAG);

    // Wave-aggregated Phase-2 candidate queue append
    uint phase2WaveCount = WaveActiveCountBits(queuePhase2);
    if (phase2WaveCount > 0u)
    {
        uint phase2Prefix = WavePrefixCountBits(queuePhase2);
        uint phase2Base = 0u;
        if (WaveIsFirstLane())
        {
            g_CullCounters.InterlockedAdd(CULL_CNT_PHASE2_QUEUE, phase2WaveCount, phase2Base);
        }
        phase2Base = WaveReadLaneFirst(phase2Base);

        if (queuePhase2)
        {
            uint dstIdx = phase2Base + phase2Prefix;
            if (dstIdx < g_CullPass.maxPhase2QueueCapacity)
            {
                g_Phase2Queue[dstIdx] = uint2(instanceId, selectedLod);
            }
        }
    }
}

// ----------------------------------------------------------------------------
// Kernel 3: CS_BuildCullIndirectArgs
// Prepares DispatchIndirectArgs for CS_CullPostPass and resets DrawIndexedIndirectArgs
// instanceCount = 0 (while advancing startInstanceLocation by Phase-1 count!) so
// Phase-2 ExecuteIndirect renders ONLY newly disoccluded instances!
// ----------------------------------------------------------------------------
[numthreads(64, 1, 1)]
void CS_BuildCullIndirectArgs(uint3 dispatchThreadId : SV_DispatchThreadID)
{
    uint idx = dispatchThreadId.x;

    if (idx == 0u)
    {
        uint queuedCount = min(g_CullCounters.Load(CULL_CNT_PHASE2_QUEUE), g_CullPass.maxPhase2QueueCapacity);
        DispatchIndirectArgs disp;
        disp.threadGroupCountX = (queuedCount + 63u) / 64u;
        disp.threadGroupCountY = 1u;
        disp.threadGroupCountZ = 1u;
        g_Phase2DispatchArgs[0] = disp;
    }

    if (idx < g_CullPass.totalIndirectBatches)
    {
        MeshLodDescriptor desc = g_MeshLodTable[idx];
        uint batchIdx = desc.indirectBatchIndex;
        uint phase1Drawn = min(g_IndirectDrawArgs[batchIdx].instanceCount, desc.maxInstancesInBatch);

        // Shift startInstanceLocation past Phase-1 survivors and reset count for Phase-2 survivors
        g_IndirectDrawArgs[batchIdx].startInstanceLocation = desc.batchInstanceBaseOffset + phase1Drawn;
        g_IndirectDrawArgs[batchIdx].instanceCount         = 0u;
    }
}

// ----------------------------------------------------------------------------
// Kernel 4: CS_CullPostPass (Phase 2)
// Tests queued candidates against freshly generated Current-Frame Hi-Z pyramid
// and emits newly disoccluded instances into the remaining batch capacity.
// ----------------------------------------------------------------------------
[numthreads(64, 1, 1)]
void CS_CullPostPass(uint3 dispatchThreadId : SV_DispatchThreadID)
{
    uint queueCount = min(g_CullCounters.Load(CULL_CNT_PHASE2_QUEUE), g_CullPass.maxPhase2QueueCapacity);
    uint qIdx = dispatchThreadId.x;

    bool emitPhase2 = false;
    uint instanceId  = 0u;
    uint selectedLod = 0u;
    uint meshDescIdx = 0u;
    MeshLodDescriptor meshDesc = (MeshLodDescriptor)0;

    if (qIdx < queueCount)
    {
        uint2 entry = g_Phase2Queue[qIdx];
        instanceId  = entry.x;
        selectedLod = entry.y;

        InstanceData inst = g_Instances[instanceId];
        float3 centerCamRel;
        float3 extentsWorld;
        float  radiusWorld;
        ComputeWorldBounds(inst, centerCamRel, extentsWorld, radiusWorld);

        bool currClippedOrOffscreen = false;
        bool visInCurrHiZ = TestHiZVisibility(
            centerCamRel,
            extentsWorld,
            g_Frame.viewProjMatrix,
            currClippedOrOffscreen);

        if (visInCurrHiZ)
        {
            emitPhase2  = true;
            meshDescIdx = inst.lod0MeshIndex + selectedLod;
            meshDesc    = g_MeshLodTable[meshDescIdx];

            // Adjust effective batch offset & remaining capacity to match CS_BuildCullIndirectArgs
            uint currentBase = g_IndirectDrawArgs[meshDesc.indirectBatchIndex].startInstanceLocation;
            uint usedByPhase1 = currentBase - meshDesc.batchInstanceBaseOffset;
            meshDesc.batchInstanceBaseOffset = currentBase;
            meshDesc.maxInstancesInBatch     = (meshDesc.maxInstancesInBatch > usedByPhase1)
                                             ? (meshDesc.maxInstancesInBatch - usedByPhase1)
                                             : 0u;
        }
    }

    EmitVisibleInstanceWaveCoalesced(emitPhase2, instanceId, selectedLod, meshDescIdx, meshDesc, VIS_PHASE2_FLAG);
}
