// ============================================================================
// STEP 3.1: Async Compute Terrain / Snow / Mud Deformation
// Target: HLSL Shader Model 6.6 (-T cs_6_6 -HV 2021) | Queue: Async Compute
// ============================================================================
#include "../include/SharedTypes.hlsli"

ConstantBuffer<FrameConstants>          g_Frame         : register(b0, space0);
ConstantBuffer<SnowDeformPassConstants> g_SnowPass      : register(b1, space0);

StructuredBuffer<DeformCollider>        g_Colliders     : register(t0, space0);

// RG16_FLOAT: .x = depression depth [0..baseSnowHeight], .y = positive berm height [0..maxBerm]
RWTexture2D<float2>                     g_SnowStateRW   : register(u0, space0);
// R16_FLOAT: net displaced snow surface height in meters [0..2*baseSnowHeight]
RWTexture2D<float>                      g_NetHeightRW   : register(u1, space0);
// RGBA8_UNORM or RG16_SNORM/RGBA16_FLOAT: xyz = packed/world normal, w = compaction/wetness factor
RWTexture2D<float4>                     g_SnowNormalRW  : register(u2, space0);

// ----------------------------------------------------------------------------
// Signed Distance Primitives (3D World Space)
// Negative inside collider volume, positive outside.
// ----------------------------------------------------------------------------
float SdfSphere(float3 samplePos, float3 center, float radius)
{
    return length(samplePos - center) - radius;
}

float SdfCapsule(float3 samplePos, float3 center, float4 rotQuat, float halfHeight, float radius)
{
    float3 axisDir = QuatRotateVector(rotQuat, float3(0.0f, 1.0f, 0.0f));
    float3 a = center - axisDir * halfHeight;
    float3 b = center + axisDir * halfHeight;

    float3 pa = samplePos - a;
    float3 ba = b - a;
    float baLenSq = max(dot(ba, ba), RC_EPSILON_DIV);
    float h = saturate(dot(pa, ba) / baLenSq);
    return length(pa - ba * h) - radius;
}

float SdfOrientedBoxRounded(float3 samplePos, float3 center, float4 rotQuat, float3 halfExtents, float cornerRadius)
{
    float3 localP = QuatInverseRotateVector(rotQuat, samplePos - center);
    float3 shrunkExtents = max(halfExtents - cornerRadius.xxx, 0.0f.xxx);
    float3 q = abs(localP) - shrunkExtents;
    float outsideDist = length(max(q, 0.0f.xxx));
    float insideDist  = min(max(q.x, max(q.y, q.z)), 0.0f);
    return outsideDist + insideDist - cornerRadius;
}

float EvaluateColliderSdf(DeformCollider col, float3 sampleWorldPos, float3 interpPos, float4 interpRot)
{
    float r = max(col.radius, 1.0e-3f);
    if (col.colliderType == RC_COLLIDER_CAPSULE)
    {
        return SdfCapsule(sampleWorldPos, interpPos, interpRot, max(col.halfHeight, 0.0f), r);
    }
    else if (col.colliderType == RC_COLLIDER_OBB_WHEEL_FOOT)
    {
        float cornerR = min(r, min(col.obbHalfExtents.x, min(col.obbHalfExtents.y, col.obbHalfExtents.z)) * 0.5f);
        return SdfOrientedBoxRounded(sampleWorldPos, interpPos, interpRot, max(col.obbHalfExtents, 1.0e-3f.xxx), max(cornerR, 0.0f));
    }
    return SdfSphere(sampleWorldPos, interpPos, r);
}

// ----------------------------------------------------------------------------
// Central-Difference Normal Derivative Helper
// Computes world-space unit normal from net snow heightfield with edge clamping.
// ----------------------------------------------------------------------------
float3 ComputeHeightfieldNormal(uint2 texel, uint2 dims, float invTwoDx)
{
    uint2 left  = uint2((texel.x > 0u) ? (texel.x - 1u) : 0u, texel.y);
    uint2 right = uint2(min(texel.x + 1u, dims.x - 1u), texel.y);
    uint2 down  = uint2(texel.x, (texel.y > 0u) ? (texel.y - 1u) : 0u);
    uint2 up    = uint2(texel.x, min(texel.y + 1u, dims.y - 1u));

    float hL = g_NetHeightRW[left];
    float hR = g_NetHeightRW[right];
    float hD = g_NetHeightRW[down];
    float hU = g_NetHeightRW[up];

    float dHdX = (hR - hL) * invTwoDx;
    float dHdZ = (hU - hD) * invTwoDx;

    return SafeNormalize(float3(-dHdX, 1.0f, -dHdZ), float3(0.0f, 1.0f, 0.0f));
}

// ----------------------------------------------------------------------------
// Entry Point 1: CS_UpdateSnowDeformation
// Evaluates toroidal scroll reset, exponential snowfall recovery, and swept
// sub-stepped collider SDFs with volume-conserving lateral berm accumulation.
// ----------------------------------------------------------------------------
[numthreads(8, 8, 1)]
void CS_UpdateSnowDeformation(uint3 dispatchThreadId : SV_DispatchThreadID)
{
    uint2 dims = g_SnowPass.textureResolution;
    if (dispatchThreadId.x >= dims.x || dispatchThreadId.y >= dims.y)
    {
        return;
    }

    uint2 texel = dispatchThreadId.xy;
    float2 state = g_SnowStateRW[texel]; // .x = depression, .y = berm

    // Guard against any prior NaN/Inf corruption in persistent UAV
    if (isnan(state.x) || isinf(state.x)) { state.x = 0.0f; }
    if (isnan(state.y) || isinf(state.y)) { state.y = 0.0f; }

    // Clear newly scrolled toroidal clipmap borders when clipmap shifts
    if (g_SnowPass.clearOnScrollMask != 0u)
    {
        int2 shift = g_SnowPass.clipmapToroidalShiftTexels;
        bool clearX = (shift.x > 0 && int(texel.x) >= int(dims.x) - shift.x) ||
                      (shift.x < 0 && int(texel.x) < -shift.x);
        bool clearY = (shift.y > 0 && int(texel.y) >= int(dims.y) - shift.y) ||
                      (shift.y < 0 && int(texel.y) < -shift.y);
        if (clearX || clearY)
        {
            state = float2(0.0f, 0.0f);
        }
    }

    // Frame-rate independent exponential snow refill & berm settling
    float dt = max(g_Frame.deltaTime, 0.0f);
    float depressionKeep = exp(-max(g_SnowPass.recoveryRatePerSec, 0.0f) * dt);
    float bermKeep       = exp(-max(g_SnowPass.bermDecayRatePerSec, 0.0f) * dt);

    float depression = max(0.0f, state.x * depressionKeep - g_SnowPass.snowfallAccumRate * dt);
    float berm       = max(0.0f, state.y * bermKeep);

    float maxSnowDepth = max(g_SnowPass.baseSnowHeightMeters, 1.0e-3f);
    float2 worldXZ = g_SnowPass.tileWorldOriginXZ + (float2(texel) + 0.5f.xx) * g_SnowPass.texelSizeMeters;

    // Current snow surface world Y (relative to local terrain datum Y = 0)
    float currentSurfaceY = maxSnowDepth - depression + berm;
    float3 sampleWorldPos = float3(worldXZ.x, currentSurfaceY, worldXZ.y);

    uint colliderCount = min(g_SnowPass.activeColliderCount, g_Frame.colliderCount);
    uint maxSubSteps   = clamp(g_SnowPass.maxSweepSubSteps, 1u, 32u);
    float bermWidthMul = max(g_SnowPass.bermWidthMultiplier, 0.15f);

    for (uint i = 0u; i < colliderCount; ++i)
    {
        DeformCollider col = g_Colliders[i];
        if ((col.flags & RC_COLLIDER_FLAG_ACTIVE) == 0u)
        {
            continue;
        }

        // Broadphase 2D XZ swept bounding-box rejection before sub-stepping
        float effectiveExtent = max(col.radius, max(col.halfHeight + col.radius,
            length(col.obbHalfExtents) + col.radius));
        float bermBand = max(col.radius * bermWidthMul, g_SnowPass.texelSizeMeters * 1.5f);
        float broadRadius = effectiveExtent + bermBand;

        float2 minXZ = min(col.prevWorldPos.xz, col.currWorldPos.xz) - broadRadius.xx;
        float2 maxXZ = max(col.prevWorldPos.xz, col.currWorldPos.xz) + broadRadius.xx;
        if (worldXZ.x < minXZ.x || worldXZ.x > maxXZ.x ||
            worldXZ.y < minXZ.y || worldXZ.y > maxXZ.y)
        {
            continue;
        }

        // Vertical reach check against snow layer [0, maxSnowDepth * 2]
        float minColY = min(col.prevWorldPos.y, col.currWorldPos.y) - effectiveExtent;
        if (minColY > maxSnowDepth * 2.0f)
        {
            continue;
        }

        float sweepDist = length(col.currWorldPos - col.prevWorldPos);
        float stepQuantum = max(min(col.radius * 0.4f, g_SnowPass.texelSizeMeters), 1.0e-2f);
        uint subSteps = clamp(uint(ceil(sweepDist / stepQuantum)), 1u, maxSubSteps);
        float invSubSteps = 1.0f / float(subSteps);

        float minSdf = 1.0e6f;
        for (uint s = 0u; s <= subSteps; ++s)
        {
            float t = (subSteps == 1u && sweepDist < 1.0e-4f) ? 1.0f : (float(s) * invSubSteps);
            float3 interpPos = lerp(col.prevWorldPos, col.currWorldPos, t);
            float4 interpRot = QuatNlerpShortest(col.prevRotationQuat, col.currRotationQuat, t);

            float d = EvaluateColliderSdf(col, sampleWorldPos, interpPos, interpRot);
            minSdf = min(minSdf, d);
        }

        if (minSdf < 0.0f)
        {
            // Direct contact footprint: compact snow downward & flatten any old berm
            float rawPenetration = -minSdf;
            float hardnessPower  = clamp(col.hardness, 0.1f, 8.0f);
            float normPen        = saturate(rawPenetration / max(col.radius, 1.0e-3f));
            float shapedFactor   = 1.0f - pow(max(1.0f - normPen, 0.0f), hardnessPower);
            float targetDepth    = min(maxSnowDepth, rawPenetration * saturate(col.pressure) * (0.5f + 0.5f * shapedFactor));

            depression = max(depression, targetDepth);
            berm *= saturate(1.0f - shapedFactor * saturate(col.pressure));
        }
        else if (minSdf < bermBand && col.bermDisplacement > 0.0f)
        {
            // Annular lateral rim: smooth raised bell profile conserving displaced volume
            // Profile 4*u*(1-u) peaks at u = 0.5 (mid-rim) and vanishes smoothly at u=0 and u=1
            float u = saturate(minSdf / max(bermBand, RC_EPSILON_DIV));
            float bellProfile = 4.0f * u * (1.0f - u);
            float contactDepthEst = min(maxSnowDepth, max(0.0f, maxSnowDepth - col.currWorldPos.y + col.radius * 0.5f));
            // Ratio of contact area to annular rim area approximates volume conservation
            float rInner = max(col.radius, g_SnowPass.texelSizeMeters);
            float rOuter = rInner + bermBand;
            float areaConservation = saturate((rInner * rInner) / max(rOuter * rOuter - rInner * rInner, RC_EPSILON_DIV));

            float rimAddition = contactDepthEst * bellProfile * saturate(col.bermDisplacement) *
                                saturate(col.pressure) * clamp(areaConservation, 0.15f, 0.75f);
            berm = min(maxSnowDepth * 0.65f, max(berm, rimAddition));
        }
    }

    depression = clamp(depression, 0.0f, maxSnowDepth);
    berm       = clamp(berm, 0.0f, maxSnowDepth * 0.65f);
    float netHeight = max(0.0f, maxSnowDepth - depression + berm);

    g_SnowStateRW[texel] = float2(depression, berm);
    g_NetHeightRW[texel] = netHeight;
}

// ----------------------------------------------------------------------------
// Entry Point 2: CS_ComputeSnowNormals
// Generates analytical central-difference world normals & compaction wetness
// from g_NetHeightRW + g_SnowStateRW after UAV barrier.
// ----------------------------------------------------------------------------
[numthreads(8, 8, 1)]
void CS_ComputeSnowNormals(uint3 dispatchThreadId : SV_DispatchThreadID)
{
    uint2 dims = g_SnowPass.textureResolution;
    if (dispatchThreadId.x >= dims.x || dispatchThreadId.y >= dims.y)
    {
        return;
    }

    uint2 texel = dispatchThreadId.xy;
    float invTwoDx = 0.5f * g_SnowPass.invTexelSizeMeters;
    float3 worldNormal = ComputeHeightfieldNormal(texel, dims, invTwoDx);

    float2 state = g_SnowStateRW[texel];
    float maxSnowDepth = max(g_SnowPass.baseSnowHeightMeters, 1.0e-3f);
    float compactionRatio = saturate(state.x / maxSnowDepth);

    // Pack normal in [0..1] for UNORM targets (or direct float4 for FP16 targets)
    g_SnowNormalRW[texel] = float4(worldNormal * 0.5f + 0.5f, compactionRatio);
}
