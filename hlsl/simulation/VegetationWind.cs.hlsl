// ============================================================================
// STEP 3.3: Hierarchical Vegetation Wind & Interactive Foliage Deformation
// Features:
//   1. Travelling 3D spatial-temporal gust wave field
//   2. Trunk primary cantilever beam curve + length-preserving arc projection
//   3. Branch secondary phase-shifted oscillation + length-preserving arc projection
//   4. Leaf high-frequency flutter + analytical normal/tangent rotation
//   5. Player / vehicle capsule & sphere bend-away interaction
// Target: HLSL Shader Model 6.6 (-T cs_6_6 -HV 2021) | Queue: Async Compute
// ============================================================================
#include "../include/SharedTypes.hlsli"

ConstantBuffer<FrameConstants>              g_Frame             : register(b0, space0);
ConstantBuffer<VegetationWindPassConstants> g_WindPass          : register(b1, space0);

StructuredBuffer<VegetationInstanceWindData>g_VegInstances      : register(t0, space0);
StructuredBuffer<VegetationVertex>          g_RestVertices      : register(t1, space0);
StructuredBuffer<uint>                      g_VertexInstanceMap : register(t2, space0);
StructuredBuffer<DeformCollider>            g_Colliders         : register(t3, space0);

RWStructuredBuffer<VegetationVertex>        g_DeformedVertices  : register(u0, space0);
RWStructuredBuffer<VegetationVertex>        g_PrevDeformedVerts : register(u1, space0);

// ----------------------------------------------------------------------------
// Rotate a vector from oldDir onto newDir via shortest-arc quaternion
// Preserves orthonormal frame of vertex normal & tangent during bending.
// ----------------------------------------------------------------------------
float4 ShortestArcQuat(float3 fromUnit, float3 toUnit)
{
    float cosTheta = dot(fromUnit, toUnit);
    if (cosTheta > 0.99999f)
    {
        return float4(0.0f, 0.0f, 0.0f, 1.0f);
    }
    if (cosTheta < -0.9999f)
    {
        float3 ortho = abs(fromUnit.x) < 0.9f ? float3(1.0f, 0.0f, 0.0f) : float3(0.0f, 1.0f, 0.0f);
        float3 axis = SafeNormalize(cross(fromUnit, ortho), float3(0.0f, 0.0f, 1.0f));
        return float4(axis, 0.0f);
    }
    float3 crossVec = cross(fromUnit, toUnit);
    return QuatNormalizeSafe(float4(crossVec, 1.0f + cosTheta));
}

// ----------------------------------------------------------------------------
// Length-Preserving Arc Projection
// Projects displaced vector (pivot -> displacedPos) back onto the sphere of
// radius |pivot -> restPos| so neither trunks nor branches ever stretch!
// ----------------------------------------------------------------------------
float3 ApplyLengthPreservingArc(float3 pivot, float3 restPos, float3 lateralOffset, out float4 outBendQuat)
{
    float3 restVec = restPos - pivot;
    float restLenSq = dot(restVec, restVec);
    if (restLenSq < RC_EPSILON_NORMAL)
    {
        outBendQuat = float4(0.0f, 0.0f, 0.0f, 1.0f);
        return restPos;
    }

    float restLen = sqrt(restLenSq);
    float3 restDir = restVec / restLen;

    float3 targetVec = restVec + lateralOffset;
    float3 targetDir = SafeNormalize(targetVec, restDir);

    outBendQuat = ShortestArcQuat(restDir, targetDir);
    return pivot + targetDir * restLen;
}

// ----------------------------------------------------------------------------
// Spatial-Temporal Travelling Gust Wave Evaluation
// ----------------------------------------------------------------------------
float3 EvaluateGustField(float3 worldPos, float timeSec, float phaseSeed)
{
    float3 windDir = SafeNormalize(g_Frame.windDirection, float3(1.0f, 0.0f, 0.0f));
    float  windSpd = max(g_Frame.windSpeed, 0.0f);

    float gustFreq  = g_Frame.windGustParams.x;
    float gustAmp   = g_Frame.windGustParams.y;
    float gustTurb  = g_Frame.windGustParams.z;
    float waveScale = g_Frame.windGustParams.w;

    float phaseAlongWind = dot(worldPos, windDir) * waveScale - timeSec * gustFreq * RC_TWO_PI + phaseSeed;
    float crossAxisPhase = dot(worldPos, cross(float3(0.0f, 1.0f, 0.0f), windDir)) * (waveScale * 1.73f);

    // Multi-harmonic travelling gust envelope (non-negative wind surge + oscillatory sway)
    float primaryGust   = sin(phaseAlongWind) * 0.5f + 0.5f;
    float secondaryGust = sin(phaseAlongWind * 2.17f + crossAxisPhase) * 0.5f + 0.5f;
    float gustEnvelope  = 1.0f + gustAmp * (0.65f * primaryGust + 0.35f * secondaryGust);

    // Cross-wind turbulent eddy component
    float3 sideDir = SafeNormalize(cross(float3(0.0f, 1.0f, 0.0f), windDir), float3(0.0f, 0.0f, 1.0f));
    float eddy = sin(phaseAlongWind * 1.61f - crossAxisPhase * 1.31f) * gustTurb;

    return (windDir * gustEnvelope + sideDir * eddy) * windSpd;
}

// ----------------------------------------------------------------------------
// Closest Point on Capsule Segment for Foliage Bend-Away Interaction
// ----------------------------------------------------------------------------
float3 ClosestPointOnSegment(float3 p, float3 a, float3 b)
{
    float3 ab = b - a;
    float lenSq = max(dot(ab, ab), RC_EPSILON_DIV);
    float t = saturate(dot(p - a, ab) / lenSq);
    return a + ab * t;
}

[numthreads(64, 1, 1)]
void CS_DeformVegetation(uint3 dispatchThreadId : SV_DispatchThreadID)
{
    uint globalVertIdx = dispatchThreadId.x;
    if (globalVertIdx >= g_WindPass.totalVertexDispatchCount)
    {
        return;
    }

    uint vegInstanceIdx = g_VertexInstanceMap[globalVertIdx];
    if (vegInstanceIdx >= g_WindPass.activeVegetationInstances)
    {
        return;
    }

    VegetationInstanceWindData inst = g_VegInstances[vegInstanceIdx];
    uint restIdx = inst.sourceVertexOffset + (globalVertIdx - inst.destVertexOffset);
    VegetationVertex vRest = g_RestVertices[restIdx];

    // Save previous frame's deformed vertex for exact skinned/deformed motion vectors
    g_PrevDeformedVerts[globalVertIdx] = g_DeformedVertices[globalVertIdx];

    float3 upAxis     = SafeNormalize(inst.localUpAxis, float3(0.0f, 1.0f, 0.0f));
    float  stiffness  = max(inst.stiffness, 0.15f);
    float  treeHeight = max(inst.treeHeight, 0.25f);
    float  t          = g_Frame.totalTime;

    float3 localRootPivot = upAxis * vRest.rootHeight;
    float  heightAboveRoot = max(0.0f, dot(vRest.position - localRootPivot, upAxis));
    float  hNorm = saturate(heightAboveRoot / treeHeight);

    // Euler-Bernoulli cantilever beam deflection shape: h^2 * (3 - h) * 0.5
    float cantileverCurve = (hNorm * hNorm) * (1.5f - 0.5f * hNorm) * saturate(vRest.trunkFlexibility);

    // 1. Primary Trunk Wind + Low-Frequency Sway
    float3 worldTreePos = inst.instanceWorldOrigin + vRest.position;
    float3 localWindVec = EvaluateGustField(inst.instanceWorldOrigin, t, inst.instancePhaseSeed);
    float  trunkSwayOsc = 0.85f + 0.15f * sin(t * g_WindPass.trunkOscillationFreq * RC_TWO_PI + inst.instancePhaseSeed);

    // Horizontal wind bending force projected perpendicular to trunk upAxis
    float3 lateralWind = localWindVec - upAxis * dot(localWindVec, upAxis);
    float3 trunkOffset = (lateralWind / stiffness) * (0.08f * treeHeight * cantileverCurve * trunkSwayOsc);

    // 2. Player / Vehicle Capsule & Sphere Bend-Away Interaction
    uint colliderCount = g_Frame.colliderCount;
    float radiusScale = max(g_WindPass.interactionRadiusScale, 0.5f);

    for (uint c = 0u; c < colliderCount; ++c)
    {
        DeformCollider col = g_Colliders[c];
        if ((col.flags & RC_COLLIDER_FLAG_ACTIVE) == 0u)
        {
            continue;
        }

        float interactRadius = max(col.radius * radiusScale, 0.25f);
        float3 closestCenter = col.currWorldPos;

        if (col.colliderType == RC_COLLIDER_CAPSULE && col.halfHeight > 0.0f)
        {
            float3 axisDir = QuatRotateVector(col.currRotationQuat, float3(0.0f, 1.0f, 0.0f));
            closestCenter = ClosestPointOnSegment(
                worldTreePos,
                col.currWorldPos - axisDir * col.halfHeight,
                col.currWorldPos + axisDir * col.halfHeight);
        }

        float3 awayVec = worldTreePos - closestCenter;
        // Project away horizontally so foliage parts outward & downward rather than floating upward
        awayVec.y *= 0.25f;
        float distSq = dot(awayVec, awayVec);
        if (distSq < interactRadius * interactRadius)
        {
            float dist = sqrt(max(distSq, RC_EPSILON_NORMAL));
            float3 pushDir = (dist > 1.0e-4f) ? (awayVec / dist) : float3(1.0f, 0.0f, 0.0f);
            float u = 1.0f - saturate(dist / interactRadius);
            // Smooth cubic Hermite falloff
            float pushWeight = u * u * (3.0f - 2.0f * u);
            float bendAllowance = max(cantileverCurve, saturate(vRest.branchFlexibility));
            trunkOffset += pushDir * (pushWeight * interactRadius * g_WindPass.interactionStrength * bendAllowance);
        }
    }

    // Apply length-preserving arc projection to trunk displacement
    float4 trunkRotQuat;
    float3 posAfterTrunk = ApplyLengthPreservingArc(localRootPivot, vRest.position, trunkOffset, trunkRotQuat);
    float3 anchorAfterTrunk = localRootPivot + QuatRotateVector(trunkRotQuat, vRest.branchAnchor - localRootPivot);

    // 3. Secondary Branch Phase-Shifted Oscillation (Length-Preserving around Displaced Branch Anchor)
    float4 branchRotQuat = float4(0.0f, 0.0f, 0.0f, 1.0f);
    float3 posAfterBranch = posAfterTrunk;

    if (vRest.branchFlexibility > 1.0e-4f)
    {
        float branchPhaseRad = (vRest.branchPhase * RC_TWO_PI) + inst.instancePhaseSeed * 1.7f;
        float branchTime = t * g_WindPass.branchOscillationFreq * RC_TWO_PI + branchPhaseRad;

        float3 windUnit = SafeNormalize(lateralWind, float3(1.0f, 0.0f, 0.0f));
        float3 sideUnit = SafeNormalize(cross(upAxis, windUnit), float3(0.0f, 0.0f, 1.0f));
        float  windMag  = length(lateralWind);

        float oscAlong = sin(branchTime) * 0.65f + sin(branchTime * 2.13f) * 0.35f;
        float oscVert  = cos(branchTime * 1.37f + 0.8f) * 0.5f;
        float oscSide  = sin(branchTime * 1.79f - 0.5f) * 0.35f;

        float branchAmp = (0.04f + 0.03f * windMag / stiffness) * vRest.branchFlexibility;
        float3 branchOffset = (windUnit * oscAlong + upAxis * oscVert + sideUnit * oscSide) * branchAmp;

        posAfterBranch = ApplyLengthPreservingArc(anchorAfterTrunk, posAfterTrunk, branchOffset, branchRotQuat);
    }

    // Compose trunk & branch rotations for vertex normal and tangent
    float3 deformedNormal  = QuatRotateVector(branchRotQuat, QuatRotateVector(trunkRotQuat, vRest.normal));
    float3 deformedTangent = QuatRotateVector(branchRotQuat, QuatRotateVector(trunkRotQuat, vRest.tangent.xyz));

    // 4. Tertiary High-Frequency Leaf Edge Flutter
    float3 finalPos = posAfterBranch;
    if (vRest.leafFlutterWeight > 1.0e-4f)
    {
        float leafPhase = dot(vRest.position, float3(13.7f, 19.3f, 23.1f)) + inst.instancePhaseSeed;
        float flutterT  = t * g_WindPass.leafFlutterFreq * RC_TWO_PI + leafPhase;
        float windScale = saturate(length(lateralWind) * 0.12f) + 0.1f;
        float flutterAmp = g_WindPass.leafFlutterAmplitude * vRest.leafFlutterWeight * windScale;

        float3 binormal = cross(deformedNormal, deformedTangent) * vRest.tangent.w;
        float nWave = sin(flutterT) * cos(flutterT * 0.73f);
        float tWave = cos(flutterT * 1.41f) * 0.4f;

        finalPos += (deformedNormal * nWave + binormal * tWave) * flutterAmp;
        deformedNormal = SafeNormalize(deformedNormal + deformedTangent * (nWave * 0.15f * vRest.leafFlutterWeight), deformedNormal);
        // Re-orthogonalize tangent via Gram-Schmidt
        deformedTangent = SafeNormalize(deformedTangent - deformedNormal * dot(deformedTangent, deformedNormal), deformedTangent);
    }

    VegetationVertex vOut = vRest;
    vOut.position = finalPos;
    vOut.normal   = SafeNormalize(deformedNormal, float3(0.0f, 1.0f, 0.0f));
    vOut.tangent  = float4(SafeNormalize(deformedTangent, float3(1.0f, 0.0f, 0.0f)), vRest.tangent.w);

    g_DeformedVertices[globalVertIdx] = vOut;
}
