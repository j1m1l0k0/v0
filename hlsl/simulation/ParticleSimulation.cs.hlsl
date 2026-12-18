// ============================================================================
// STEP 3.2: Two-Kernel GPU Particle Pipeline + Indirect Argument Builder
// Kernels: CS_Emit, CS_Simulate, CS_BuildParticleIndirectArgs
// Target: HLSL Shader Model 6.6 (-T cs_6_6 -HV 2021) | Queue: Async Compute
// ============================================================================
#include "../include/SharedTypes.hlsli"

ConstantBuffer<FrameConstants>        g_Frame             : register(b0, space0);
ConstantBuffer<ParticlePassConstants> g_ParticlePass      : register(b1, space0);

// Scene depth & snow deformation heightfield for collision response
Texture2D<float>                      g_SceneDepthHiZ     : register(t0, space0);
Texture2D<float>                      g_SnowNetHeightTex  : register(t1, space0);
SamplerState                          g_LinearClampSampler: register(s0, space0);

// Particle SOA/AOS pool + ping-pong alive index lists + dead free-list stack
RWStructuredBuffer<Particle>          g_ParticlePool      : register(u0, space0);
RWStructuredBuffer<uint>              g_DeadList          : register(u1, space0);
RWStructuredBuffer<uint>              g_AliveListCurr     : register(u2, space0);
RWStructuredBuffer<uint>              g_AliveListNext     : register(u3, space0);

// Counter layout in g_ParticleCounters (16 bytes):
//   Offset  0: deadCount       (uint / int guarded)
//   Offset  4: aliveCountCurr  (uint)
//   Offset  8: aliveCountNext  (uint)
//   Offset 12: actualEmitted   (uint telemetry)
RWByteAddressBuffer                   g_ParticleCounters  : register(u4, space0);

// Indirect execution buffers populated by CS_BuildParticleIndirectArgs
RWStructuredBuffer<DispatchIndirectArgs>      g_SimDispatchArgs : register(u5, space0);
RWStructuredBuffer<DrawInstancedIndirectArgs> g_DrawArgs        : register(u6, space0);

static const uint COUNTER_OFFSET_DEAD       = 0u;
static const uint COUNTER_OFFSET_ALIVE_CURR = 4u;
static const uint COUNTER_OFFSET_ALIVE_NEXT = 8u;
static const uint COUNTER_OFFSET_EMITTED    = 12u;

// ----------------------------------------------------------------------------
// 3D Value-Gradient Noise & Divergence-Free Analytical Curl-Noise Field
// ----------------------------------------------------------------------------
float Hash31(float3 p)
{
    float3 q = frac(p * float3(0.1031f, 0.1030f, 0.0973f));
    q += dot(q, q.yxz + 33.33f);
    return frac((q.x + q.y) * q.z);
}

float ValueNoise3D(float3 x)
{
    float3 i = floor(x);
    float3 f = frac(x);
    float3 u = f * f * (3.0f - 2.0f * f);

    float n000 = Hash31(i + float3(0.0f, 0.0f, 0.0f));
    float n100 = Hash31(i + float3(1.0f, 0.0f, 0.0f));
    float n010 = Hash31(i + float3(0.0f, 1.0f, 0.0f));
    float n110 = Hash31(i + float3(1.0f, 1.0f, 0.0f));
    float n001 = Hash31(i + float3(0.0f, 0.0f, 1.0f));
    float n101 = Hash31(i + float3(1.0f, 0.0f, 1.0f));
    float n011 = Hash31(i + float3(0.0f, 1.0f, 1.0f));
    float n111 = Hash31(i + float3(1.0f, 1.0f, 1.0f));

    float nx00 = lerp(n000, n100, u.x);
    float nx10 = lerp(n010, n110, u.x);
    float nx01 = lerp(n001, n101, u.x);
    float nx11 = lerp(n011, n111, u.x);

    float nxy0 = lerp(nx00, nx10, u.y);
    float nxy1 = lerp(nx01, nx11, u.y);

    return lerp(nxy0, nxy1, u.z) * 2.0f - 1.0f;
}

float3 PotentialPsi(float3 p)
{
    return float3(
        ValueNoise3D(p),
        ValueNoise3D(p + float3(31.416f, -47.853f, 12.793f)),
        ValueNoise3D(p + float3(-93.189f, 15.732f, 68.421f))
    );
}

float3 EvaluateCurlNoise(float3 worldPos, float freq, float timeSec)
{
    float3 p = worldPos * max(freq, 1.0e-4f) + float3(0.0f, -0.35f, 0.2f) * timeSec;
    const float e = 0.05f;
    const float invTwoE = 1.0f / (2.0f * e);

    float3 dxPos = PotentialPsi(p + float3(e, 0.0f, 0.0f));
    float3 dxNeg = PotentialPsi(p - float3(e, 0.0f, 0.0f));
    float3 dyPos = PotentialPsi(p + float3(0.0f, e, 0.0f));
    float3 dyNeg = PotentialPsi(p - float3(0.0f, e, 0.0f));
    float3 dzPos = PotentialPsi(p + float3(0.0f, 0.0f, e));
    float3 dzNeg = PotentialPsi(p - float3(0.0f, 0.0f, e));

    float dPsiZ_dy = (dyPos.z - dyNeg.z) * invTwoE;
    float dPsiY_dz = (dzPos.y - dzNeg.y) * invTwoE;
    float dPsiX_dz = (dzPos.x - dzNeg.x) * invTwoE;
    float dPsiZ_dx = (dxPos.z - dxNeg.z) * invTwoE;
    float dPsiY_dx = (dxPos.y - dxNeg.y) * invTwoE;
    float dPsiX_dy = (dyPos.x - dyNeg.x) * invTwoE;

    return float3(
        dPsiZ_dy - dPsiY_dz,
        dPsiX_dz - dPsiZ_dx,
        dPsiY_dx - dPsiX_dy
    );
}

// ----------------------------------------------------------------------------
// Analytical + Snow Clipmap Heightfield Sample
// ----------------------------------------------------------------------------
float SampleGroundHeightAndNormal(float3 worldPos, out float3 outGroundNormal)
{
    float groundY = g_ParticlePass.terrainBaseHeight;
    outGroundNormal = float3(0.0f, 1.0f, 0.0f);

    if ((g_Frame.frameFlags & RC_FRAME_FLAG_SNOW_ENABLED) != 0u &&
        g_Frame.snowClipmapOriginAndScale.z > 0.0f)
    {
        float2 snowUV = (worldPos.xz - g_Frame.snowClipmapOriginAndScale.xy) *
                        g_Frame.snowClipmapOriginAndScale.z;
        if (all(snowUV > 0.01f.xx) && all(snowUV < 0.99f.xx))
        {
            float snowH = g_SnowNetHeightTex.SampleLevel(g_LinearClampSampler, snowUV, 0.0f);
            groundY += snowH;

            float du = 1.0f / 512.0f;
            float hR = g_SnowNetHeightTex.SampleLevel(g_LinearClampSampler, snowUV + float2(du, 0.0f), 0.0f);
            float hU = g_SnowNetHeightTex.SampleLevel(g_LinearClampSampler, snowUV + float2(0.0f, du), 0.0f);
            float worldStep = max(du / max(g_Frame.snowClipmapOriginAndScale.z, RC_EPSILON_DIV), 1.0e-2f);
            outGroundNormal = SafeNormalize(
                float3(-(hR - snowH) / worldStep, 1.0f, -(hU - snowH) / worldStep),
                float3(0.0f, 1.0f, 0.0f));
        }
    }
    return groundY;
}

// ----------------------------------------------------------------------------
// Kernel 1: CS_Emit
// Pops free slots from g_DeadList and appends spawned particles to g_AliveListCurr
// using WaveActiveCountBits / WavePrefixCountBits to batch global atomics to 1/wave.
// ----------------------------------------------------------------------------
[numthreads(64, 1, 1)]
void CS_Emit(uint3 dispatchThreadId : SV_DispatchThreadID)
{
    uint emitIdx = dispatchThreadId.x;
    bool wantsEmit = (emitIdx < g_ParticlePass.emitCountThisFrame);

    uint waveRequestCount = WaveActiveCountBits(wantsEmit);
    if (waveRequestCount == 0u)
    {
        return;
    }

    uint lanePrefix = WavePrefixCountBits(wantsEmit);
    uint waveDeadStart = 0u;
    uint waveActualAllocated = 0u;

    if (WaveIsFirstLane())
    {
        // Atomically reserve up to waveRequestCount slots from dead stack with underflow recovery
        uint prevDeadCount = 0u;
        g_ParticleCounters.InterlockedAdd(COUNTER_OFFSET_DEAD, uint(-int(waveRequestCount)), prevDeadCount);

        if (int(prevDeadCount) <= 0)
        {
            // Pool completely exhausted: restore counter cleanly
            g_ParticleCounters.InterlockedAdd(COUNTER_OFFSET_DEAD, waveRequestCount);
            waveActualAllocated = 0u;
        }
        else if (prevDeadCount < waveRequestCount)
        {
            // Partial allocation: refund excess subtracted slots
            uint refund = waveRequestCount - prevDeadCount;
            g_ParticleCounters.InterlockedAdd(COUNTER_OFFSET_DEAD, refund);
            waveActualAllocated = prevDeadCount;
            waveDeadStart = 0u;
        }
        else
        {
            waveActualAllocated = waveRequestCount;
            waveDeadStart = prevDeadCount - waveRequestCount;
        }
    }

    waveDeadStart       = WaveReadLaneFirst(waveDeadStart);
    waveActualAllocated = WaveReadLaneFirst(waveActualAllocated);

    bool spawned = wantsEmit && (lanePrefix < waveActualAllocated);

    // Batch alive-list append across actually spawned lanes
    uint waveSpawnedCount = WaveActiveCountBits(spawned);
    if (waveSpawnedCount == 0u)
    {
        return;
    }

    uint alivePrefix = WavePrefixCountBits(spawned);
    uint waveAliveBase = 0u;
    if (WaveIsFirstLane())
    {
        g_ParticleCounters.InterlockedAdd(COUNTER_OFFSET_ALIVE_CURR, waveSpawnedCount, waveAliveBase);
        g_ParticleCounters.InterlockedAdd(COUNTER_OFFSET_EMITTED, waveSpawnedCount);
    }
    waveAliveBase = WaveReadLaneFirst(waveAliveBase);

    if (!spawned)
    {
        return;
    }

    uint particleIndex = g_DeadList[waveDeadStart + lanePrefix];

    // Deterministic per-particle PRNG seeded by frameIndex & emitIdx
    uint rng = PcghHash(emitIdx ^ (g_Frame.frameIndex * 1664525u + 1013904223u) ^ particleIndex);

    // Uniform sphere sampling via spherical coordinates + cube-root radius
    float u1    = NextRandomFloat01(rng);
    float u2    = NextRandomFloat01(rng);
    float u3    = NextRandomFloat01(rng);
    float cosTh = 1.0f - 2.0f * u1;
    float sinTh = sqrt(max(0.0f, 1.0f - cosTh * cosTh));
    float phi   = RC_TWO_PI * u2;
    float rad   = g_ParticlePass.emitterRadius * pow(max(u3, 1.0e-6f), 1.0f / 3.0f);
    float3 unitDir = float3(sinTh * cos(phi), cosTh, sinTh * sin(phi));

    float3 worldSpawnPos  = g_ParticlePass.emitterWorldPos + unitDir * rad;
    float3 camRelSpawnPos = worldSpawnPos - g_Frame.cameraRelativeOrigin;

    float vRand = NextRandomFloat01(rng);
    float3 initVel = g_ParticlePass.emitterVelocity + unitDir * (g_ParticlePass.velocitySpread * (0.25f + 0.75f * vRand));

    Particle p;
    p.position = camRelSpawnPos;
    p.age      = 0.0f;
    p.velocity = initVel;
    p.lifetime = max(lerp(g_ParticlePass.minLifetime, g_ParticlePass.maxLifetime, NextRandomFloat01(rng)), 1.0e-2f);
    p.size     = max(lerp(g_ParticlePass.minInitialSize, g_ParticlePass.maxInitialSize, NextRandomFloat01(rng)), 1.0e-4f);
    p.seed     = rng;
    p.flags    = g_ParticlePass.emitParticleFlags | RC_PARTICLE_FLAG_ALIVE;
    p.buoyancy = lerp(-0.15f, 0.35f, NextRandomFloat01(rng));

    g_ParticlePool[particleIndex] = p;
    g_AliveListCurr[waveAliveBase + alivePrefix] = particleIndex;
}

// ----------------------------------------------------------------------------
// Kernel 2: CS_Simulate
// Updates all alive particles (including newly emitted ones), tests heightfield
// & reversed-Z screen-space depth collisions, and wave-compacts survivors into
// g_AliveListNext while returning dead slots to g_DeadList.
// ----------------------------------------------------------------------------
[numthreads(64, 1, 1)]
void CS_Simulate(uint3 dispatchThreadId : SV_DispatchThreadID)
{
    uint aliveCount = min(g_ParticleCounters.Load(COUNTER_OFFSET_ALIVE_CURR), g_Frame.maxParticles);
    uint listIdx = dispatchThreadId.x;
    bool activeThread = (listIdx < aliveCount);

    uint particleIndex = 0u;
    Particle p = (Particle)0;
    bool survived = false;

    if (activeThread)
    {
        particleIndex = g_AliveListCurr[listIdx];
        p = g_ParticlePool[particleIndex];

        float dt = max(g_Frame.deltaTime, 0.0f);
        p.age += dt;

        if (p.age < p.lifetime && (p.flags & RC_PARTICLE_FLAG_ALIVE) != 0u)
        {
            survived = true;

            // Shift stored camera-relative position to current frame's camera origin
            p.position -= g_Frame.prevCameraOriginDelta;
            float3 worldPos = p.position + g_Frame.cameraRelativeOrigin;

            // Forces: gravity + buoyancy + wind coupling + divergence-free curl turbulence
            float3 curlForce = EvaluateCurlNoise(worldPos, g_ParticlePass.turbulenceFrequency, g_Frame.totalTime)
                             * g_ParticlePass.turbulenceStrength;
            float3 windVel   = g_Frame.windDirection * g_Frame.windSpeed;
            float3 relVel    = windVel - p.velocity;
            float  dragRate  = max(g_ParticlePass.dragCoefficient, 0.0f);

            float3 accel = g_ParticlePass.gravityVector * (1.0f - p.buoyancy)
                         + curlForce
                         + relVel * dragRate;

            // Symplectic Euler integration with exponential drag damping stability guard
            p.velocity += accel * dt;
            if (any(isnan(p.velocity)) || any(isinf(p.velocity)))
            {
                p.velocity = float3(0.0f, 0.0f, 0.0f);
            }

            float3 predictedCamRelPos = p.position + p.velocity * dt;
            float3 predictedWorldPos  = predictedCamRelPos + g_Frame.cameraRelativeOrigin;

            // 1) Analytical + Snow Deformation Heightfield Collision
            float3 groundNormal;
            float groundY = SampleGroundHeightAndNormal(predictedWorldPos, groundNormal);
            float clearance = (predictedWorldPos.y - p.size) - groundY;

            if (clearance < 0.0f)
            {
                predictedWorldPos -= groundNormal * clearance;
                predictedCamRelPos = predictedWorldPos - g_Frame.cameraRelativeOrigin;

                float vn = dot(p.velocity, groundNormal);
                if (vn < 0.0f)
                {
                    float3 vNormal  = groundNormal * vn;
                    float3 vTangent = p.velocity - vNormal;
                    p.velocity = vTangent * saturate(1.0f - g_ParticlePass.surfaceFriction)
                               - vNormal  * saturate(g_ParticlePass.restitution);
                }
                p.flags |= RC_PARTICLE_FLAG_COLLIDED;
            }

            // 2) Reversed-Z Screen-Space Hi-Z Depth Collision (thin shell guard)
            if (g_Frame.hiZDimensions.x > 0u && g_Frame.hiZDimensions.y > 0u)
            {
                float4 clipPos = mul(g_Frame.viewProjMatrix, float4(predictedCamRelPos, 1.0f));
                if (clipPos.w > g_Frame.cameraNearFarAndPrevJitter.x)
                {
                    float3 ndc = clipPos.xyz / clipPos.w;
                    float2 uv  = float2(ndc.x * 0.5f + 0.5f, -ndc.y * 0.5f + 0.5f);

                    if (all(uv >= 0.01f.xx) && all(uv <= 0.99f.xx) && ndc.z > 0.0f && ndc.z < 1.0f)
                    {
                        int2 hiZCoord = clamp(int2(uv * float2(g_Frame.hiZDimensions)),
                                              int2(0, 0), int2(g_Frame.hiZDimensions) - int2(1, 1));
                        float sceneDepth = g_SceneDepthHiZ.Load(int3(hiZCoord, 0));

                        // Reversed-Z: sceneDepth > ndc.z means particle is behind foreground occluder
                        if (sceneDepth > ndc.z && sceneDepth < 1.0f)
                        {
                            // Reconstruct linear view Z for both particle and scene surface
                            float nearZ = max(g_Frame.cameraNearFarAndPrevJitter.x, 1.0e-3f);
                            float sceneViewZ = nearZ / max(sceneDepth, RC_EPSILON_DIV);
                            float partViewZ  = clipPos.w;
                            float penetrationDepth = partViewZ - sceneViewZ;

                            if (penetrationDepth > 0.0f && penetrationDepth < g_ParticlePass.depthCollisionThickness)
                            {
                                // Estimate screen-space normal toward camera & bounce
                                float3 toCam = SafeNormalize(-predictedCamRelPos, float3(0.0f, 1.0f, 0.0f));
                                predictedCamRelPos += toCam * penetrationDepth;

                                float vn = dot(p.velocity, toCam);
                                if (vn < 0.0f)
                                {
                                    float3 vN = toCam * vn;
                                    float3 vT = p.velocity - vN;
                                    p.velocity = vT * saturate(1.0f - g_ParticlePass.surfaceFriction)
                                               - vN * saturate(g_ParticlePass.restitution);
                                }
                                p.flags |= RC_PARTICLE_FLAG_COLLIDED;
                            }
                        }
                    }
                }
            }

            p.position = predictedCamRelPos;
            g_ParticlePool[particleIndex] = p;
        }
        else
        {
            p.flags &= ~RC_PARTICLE_FLAG_ALIVE;
            g_ParticlePool[particleIndex].flags = p.flags;
        }
    }

    // Wave-aggregated compaction of surviving particles into g_AliveListNext
    uint waveSurviveCount = WaveActiveCountBits(survived);
    if (waveSurviveCount > 0u)
    {
        uint survivePrefix = WavePrefixCountBits(survived);
        uint waveNextBase = 0u;
        if (WaveIsFirstLane())
        {
            g_ParticleCounters.InterlockedAdd(COUNTER_OFFSET_ALIVE_NEXT, waveSurviveCount, waveNextBase);
        }
        waveNextBase = WaveReadLaneFirst(waveNextBase);

        if (survived)
        {
            g_AliveListNext[waveNextBase + survivePrefix] = particleIndex;
        }
    }

    // Wave-aggregated return of expired particles to g_DeadList
    bool died = activeThread && !survived;
    uint waveDiedCount = WaveActiveCountBits(died);
    if (waveDiedCount > 0u)
    {
        uint diedPrefix = WavePrefixCountBits(died);
        uint waveDeadBase = 0u;
        if (WaveIsFirstLane())
        {
            g_ParticleCounters.InterlockedAdd(COUNTER_OFFSET_DEAD, waveDiedCount, waveDeadBase);
        }
        waveDeadBase = WaveReadLaneFirst(waveDeadBase);

        if (died)
        {
            g_DeadList[waveDeadBase + diedPrefix] = particleIndex;
        }
    }
}

// ----------------------------------------------------------------------------
// Kernel 3: CS_BuildParticleIndirectArgs
// Populates indirect dispatch & billboard draw arguments from aliveCountNext
// and rotates counters for the next frame's ping-pong swap.
// ----------------------------------------------------------------------------
[numthreads(1, 1, 1)]
void CS_BuildParticleIndirectArgs(uint3 dispatchThreadId : SV_DispatchThreadID)
{
    uint survivingCount = min(g_ParticleCounters.Load(COUNTER_OFFSET_ALIVE_NEXT), g_Frame.maxParticles);

    // Prepare next frame's simulation DispatchIndirectArgs (including room for next frame's emits)
    uint maxExpectedNextFrame = min(survivingCount + g_ParticlePass.emitCountThisFrame, g_Frame.maxParticles);
    DispatchIndirectArgs simArgs;
    simArgs.threadGroupCountX = (maxExpectedNextFrame + 63u) / 64u;
    simArgs.threadGroupCountY = 1u;
    simArgs.threadGroupCountZ = 1u;
    g_SimDispatchArgs[0] = simArgs;

    // Prepare current frame's instanced quad/billboard DrawInstancedIndirectArgs (6 verts = 2 tris/quad)
    DrawInstancedIndirectArgs drawArgs;
    drawArgs.vertexCountPerInstance = 6u;
    drawArgs.instanceCount          = survivingCount;
    drawArgs.startVertexLocation    = 0u;
    drawArgs.startInstanceLocation  = 0u;
    g_DrawArgs[0] = drawArgs;

    // Advance counter state for ping-pong list swap on next frame
    g_ParticleCounters.Store(COUNTER_OFFSET_ALIVE_CURR, survivingCount);
    g_ParticleCounters.Store(COUNTER_OFFSET_ALIVE_NEXT, 0u);
    g_ParticleCounters.Store(COUNTER_OFFSET_EMITTED, 0u);
}
