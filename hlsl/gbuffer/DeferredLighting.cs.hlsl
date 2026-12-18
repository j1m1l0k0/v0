// ============================================================================
// STEP 5.4: Tiled Compute Deferred Cook-Torrance GGX + Split-Sum IBL Lighting
// Features:
//   - Reversed-Z camera-relative world reconstruction
//   - Cooperative 8x8 tile min/max depth bounds & punctual light culling in groupshared LDS
//   - Energy-conserving Cook-Torrance GGX (D_GGX + Height-Correlated Smith V + Schlick F)
//     + Burley diffuse + snow subsurface wrap scatter
//   - Split-sum prefiltered specular cubemap + diffuse irradiance cubemap + BRDF LUT
//     with multi-scattering energy compensation & Lagarde specular horizon AO
// Target: HLSL Shader Model 6.6 (-T cs_6_6 -HV 2021) | Queue: Graphics
// ============================================================================
#include "MaterialEncoding.hlsli"

ConstantBuffer<FrameConstants>            g_Frame              : register(b0, space0);
ConstantBuffer<DeferredLightingConstants> g_LightPass          : register(b1, space0);

Texture2D<float4>                         g_GBufferRT0AlbedoAO : register(t0, space0);
Texture2D<float2>                         g_GBufferRT1Normal   : register(t1, space0);
Texture2D<float4>                         g_GBufferRT2Pbr      : register(t2, space0);
Texture2D<float>                          g_SceneDepth         : register(t3, space0);

StructuredBuffer<PunctualLight>           g_PunctualLights     : register(t4, space0);

TextureCube<float4>                       g_SpecularIBLCube    : register(t5, space0);
TextureCube<float4>                       g_DiffuseIrradCube   : register(t6, space0);
Texture2D<float2>                         g_BrdfIntegrationLut : register(t7, space0);

SamplerState                              g_LinearClampSampler : register(s0, space0);

RWTexture2D<float4>                       g_LitSceneHdrRW      : register(u0, space0);

static const uint TILE_SIZE       = 8u;
static const uint MAX_TILE_LIGHTS = 64u;

groupshared uint gs_MinDepthBits;
groupshared uint gs_MaxDepthBits;
groupshared uint gs_TileLightCount;
groupshared uint gs_TileLightIndices[MAX_TILE_LIGHTS];

// ----------------------------------------------------------------------------
// Microfacet Cook-Torrance GGX & Burley Diffuse BRDF Primitives
// ----------------------------------------------------------------------------
float Pow5(float x)
{
    float x2 = x * x;
    return x2 * x2 * x;
}

float3 F_Schlick(float3 f0, float f90, float u)
{
    return f0 + (f90.xxx - f0) * Pow5(saturate(1.0f - u));
}

float D_GGX(float NdotH, float alphaRoughness)
{
    // Walter et al. / Filament numerically guarded formulation
    float a2 = alphaRoughness * alphaRoughness;
    float d  = (NdotH * a2 - NdotH) * NdotH + 1.0f;
    return a2 / max(RC_PI * d * d, 1.0e-7f);
}

float V_SmithGGXCorrelated(float NdotV, float NdotL, float alphaRoughness)
{
    float a2 = alphaRoughness * alphaRoughness;
    float lambdaV = NdotL * sqrt(max((NdotV - a2 * NdotV) * NdotV + a2, 1.0e-7f));
    float lambdaL = NdotV * sqrt(max((NdotL - a2 * NdotL) * NdotL + a2, 1.0e-7f));
    return 0.5f / max(lambdaV + lambdaL, 1.0e-5f);
}

float Fd_Burley(float NdotV, float NdotL, float LdotH, float perceptualRoughness)
{
    float f90 = 0.5f + 2.0f * perceptualRoughness * LdotH * LdotH;
    float lightScatter = 1.0f + (f90 - 1.0f) * Pow5(saturate(1.0f - NdotL));
    float viewScatter  = 1.0f + (f90 - 1.0f) * Pow5(saturate(1.0f - NdotV));
    return lightScatter * viewScatter * RC_INV_PI;
}

float ComputeSpecularAO(float NdotV, float ao, float alphaRoughness)
{
    // Lagarde & de Carpentier 2014 specular occlusion
    return saturate(pow(max(NdotV + ao, 1.0e-4f), exp2(-16.0f * alphaRoughness - 1.0f)) - 1.0f + ao);
}

// ----------------------------------------------------------------------------
// Direct Radiance Contribution for a Single Light Direction
// Includes multi-scattering GGX energy compensation & snow subsurface scatter
// ----------------------------------------------------------------------------
float3 EvaluateSurfaceDirectBRDF(
    DecodedGBuffer surf,
    float3         V,
    float3         L,
    float3         lightRadiance,
    float          multiScatterComp,
    float          NdotV)
{
    float3 N = surf.worldNormal;
    float rawNdotL = dot(N, L);
    float NdotL = saturate(rawNdotL);

    float3 totalLo = float3(0.0f, 0.0f, 0.0f);

    if (NdotL > 0.0f)
    {
        float3 H = SafeNormalize(V + L, N);
        float NdotH = saturate(dot(N, H));
        float LdotH = saturate(dot(L, H));

        float alpha = max(surf.perceptualRoughness * surf.perceptualRoughness, 0.0016f);

        float  D = D_GGX(NdotH, alpha);
        float  V_vis = V_SmithGGXCorrelated(NdotV, NdotL, alpha);
        float3 F = F_Schlick(surf.f0, 1.0f, LdotH);

        float3 specularBrdf = (D * V_vis) * F * multiScatterComp;
        float3 diffuseBrdf  = surf.diffuseColor * (1.0f.xxx - F) *
                              Fd_Burley(NdotV, NdotL, LdotH, surf.perceptualRoughness);

        totalLo += (diffuseBrdf + specularBrdf) * lightRadiance * NdotL;
    }

    // Subtle wrap subsurface scattering on snow-covered surfaces
    if (surf.snowWeight > 1.0e-3f)
    {
        const float wrap = 0.35f;
        float wrapNdotL = saturate((rawNdotL + wrap) / ((1.0f + wrap) * (1.0f + wrap)));
        float3 snowSssTint = float3(0.68f, 0.82f, 0.96f);
        totalLo += surf.diffuseColor * snowSssTint * (wrapNdotL * RC_INV_PI * 0.22f * surf.snowWeight) * lightRadiance;
    }

    return totalLo;
}

// ----------------------------------------------------------------------------
// Smooth Windowed Inverse-Square + Spot Cone Attenuation (Frostbite / Karis)
// ----------------------------------------------------------------------------
float EvaluatePunctualLightAttenuation(PunctualLight light, float3 toLightVec, float distSq, float3 L)
{
    float factor = distSq * light.invRangeSq;
    float smoothFactor = saturate(1.0f - factor * factor);
    float distAtten = (smoothFactor * smoothFactor) / max(distSq, 1.0e-2f);

    if (light.spotAngleScale > 0.0f)
    {
        float cd = dot(light.spotDirection, -L);
        float angularAtten = saturate(cd * light.spotAngleScale + light.spotAngleOffset);
        distAtten *= (angularAtten * angularAtten);
    }

    return distAtten;
}

// ----------------------------------------------------------------------------
// Procedural Sky Hemisphere Fallback + Environment Evaluation
// ----------------------------------------------------------------------------
float3 EvaluateSkyHemisphere(float3 dir)
{
    float upFactor   = saturate(dir.y);
    float downFactor = saturate(-dir.y);
    float3 sky = lerp(g_LightPass.skyHorizonColor.rgb, g_LightPass.skyZenithColor.rgb, pow(upFactor, 0.6f));
    return lerp(sky, g_LightPass.groundBounceColor.rgb, pow(downFactor, 0.75f));
}

[numthreads(TILE_SIZE, TILE_SIZE, 1)]
void CS_DeferredLightingMain(
    uint3 dispatchThreadId : SV_DispatchThreadID,
    uint3 groupId          : SV_GroupID,
    uint  groupIndex       : SV_GroupIndex)
{
    if (groupIndex == 0u)
    {
        gs_MinDepthBits   = 0x7F7FFFFFu;
        gs_MaxDepthBits   = 0u;
        gs_TileLightCount = 0u;
    }
    GroupMemoryBarrierWithGroupSync();

    uint2 viewportDims = uint2(uint(g_Frame.viewportSize.x), uint(g_Frame.viewportSize.y));
    uint2 pixelCoord   = dispatchThreadId.xy;
    bool  inViewport   = (pixelCoord.x < viewportDims.x) && (pixelCoord.y < viewportDims.y);

    float2 pixelUV = (float2(pixelCoord) + 0.5f.xx) * g_Frame.viewportSize.zw;
    float  depth   = inViewport ? g_SceneDepth.Load(int3(int2(pixelCoord), 0)) : 0.0f;
    bool   isGeometry = inViewport && (depth > 0.0f);

    // Non-negative IEEE-754 float bit representation preserves ordering for atomic min/max
    if (isGeometry)
    {
        uint depthBits = asuint(saturate(depth));
        InterlockedMin(gs_MinDepthBits, depthBits);
        InterlockedMax(gs_MaxDepthBits, depthBits);
    }
    GroupMemoryBarrierWithGroupSync();

    // Cooperative 8x8 tile punctual-light sphere vs tile world AABB culling
    uint totalLights = g_LightPass.punctualLightCount;
    if (totalLights > 0u && gs_MaxDepthBits > 0u)
    {
        float minReversedZ = asfloat(gs_MinDepthBits);
        float maxReversedZ = asfloat(gs_MaxDepthBits);

        float2 tileMinUV = float2(groupId.xy * TILE_SIZE) * g_Frame.viewportSize.zw;
        float2 tileMaxUV = min(float2((groupId.xy + uint2(1u, 1u)) * TILE_SIZE) * g_Frame.viewportSize.zw, 1.0f.xx);

        // Reconstruct 8 corners of the tile's active reversed-Z depth slice in camera-relative space
        float3 c00n = ReconstructCamRelWorldPosition(float2(tileMinUV.x, tileMinUV.y), maxReversedZ, g_Frame.invViewProjMatrix);
        float3 c10n = ReconstructCamRelWorldPosition(float2(tileMaxUV.x, tileMinUV.y), maxReversedZ, g_Frame.invViewProjMatrix);
        float3 c01n = ReconstructCamRelWorldPosition(float2(tileMinUV.x, tileMaxUV.y), maxReversedZ, g_Frame.invViewProjMatrix);
        float3 c11n = ReconstructCamRelWorldPosition(float2(tileMaxUV.x, tileMaxUV.y), maxReversedZ, g_Frame.invViewProjMatrix);

        float3 c00f = ReconstructCamRelWorldPosition(float2(tileMinUV.x, tileMinUV.y), minReversedZ, g_Frame.invViewProjMatrix);
        float3 c10f = ReconstructCamRelWorldPosition(float2(tileMaxUV.x, tileMinUV.y), minReversedZ, g_Frame.invViewProjMatrix);
        float3 c01f = ReconstructCamRelWorldPosition(float2(tileMinUV.x, tileMaxUV.y), minReversedZ, g_Frame.invViewProjMatrix);
        float3 c11f = ReconstructCamRelWorldPosition(float2(tileMaxUV.x, tileMaxUV.y), minReversedZ, g_Frame.invViewProjMatrix);

        float3 tileMinPos = min(min(min(c00n, c10n), min(c01n, c11n)), min(min(c00f, c10f), min(c01f, c11f)));
        float3 tileMaxPos = max(max(max(c00n, c10n), max(c01n, c11n)), max(max(c00f, c10f), max(c01f, c11f)));

        for (uint lightIdx = groupIndex; lightIdx < totalLights; lightIdx += (TILE_SIZE * TILE_SIZE))
        {
            PunctualLight light = g_PunctualLights[lightIdx];
            float3 closest = clamp(light.positionCamRel, tileMinPos, tileMaxPos);
            float3 diff    = light.positionCamRel - closest;
            if (dot(diff, diff) <= (light.range * light.range))
            {
                uint dstSlot = 0u;
                InterlockedAdd(gs_TileLightCount, 1u, dstSlot);
                if (dstSlot < MAX_TILE_LIGHTS)
                {
                    gs_TileLightIndices[dstSlot] = lightIdx;
                }
            }
        }
    }
    GroupMemoryBarrierWithGroupSync();

    if (!inViewport)
    {
        return;
    }

    // Background / sky pixel early-out
    if (!isGeometry)
    {
        float3 farPosCamRel = ReconstructCamRelWorldPosition(pixelUV, 1.0e-5f, g_Frame.invViewProjMatrix);
        float3 viewRay = SafeNormalize(farPosCamRel, float3(0.0f, 0.0f, 1.0f));
        float3 skyRadiance = g_SpecularIBLCube.SampleLevel(g_LinearClampSampler, viewRay, 0.0f).rgb
                           + EvaluateSkyHemisphere(viewRay);
        float maxClamp = max(g_LightPass.maxRadianceClamp, 1.0f);
        skyRadiance = clamp(skyRadiance * max(g_LightPass.exposureValue, 0.0f), 0.0f.xxx, maxClamp.xxx);
        g_LitSceneHdrRW[pixelCoord] = float4(skyRadiance, 1.0f);
        return;
    }

    // Unpack G-Buffer & Reconstruct Camera-Relative Position
    float4 rt0 = g_GBufferRT0AlbedoAO.Load(int3(int2(pixelCoord), 0));
    float2 rt1 = g_GBufferRT1Normal.Load(int3(int2(pixelCoord), 0));
    float4 rt2 = g_GBufferRT2Pbr.Load(int3(int2(pixelCoord), 0));

    DecodedGBuffer surf = UnpackGBuffer(rt0, rt1, rt2);
    float3 posCamRel = ReconstructCamRelWorldPosition(pixelUV, depth, g_Frame.invViewProjMatrix);
    float3 V = SafeNormalize(-posCamRel, surf.worldNormal);
    float  NdotV = max(dot(surf.worldNormal, V), 1.0e-4f);

    // Precompute split-sum BRDF LUT & Kulla-Conty multi-scattering energy compensation
    float2 dfg = g_BrdfIntegrationLut.SampleLevel(
        g_LinearClampSampler,
        float2(NdotV, surf.perceptualRoughness),
        0.0f);
    float dfgSum = max(dfg.x + dfg.y, 1.0e-4f);
    float3 energyCompensation = 1.0f.xxx + surf.f0 * ((1.0f / dfgSum) - 1.0f);
    float  scalarEnergyComp   = max(1.0f, dot(energyCompensation, float3(0.333333f, 0.333333f, 0.333333f)));

    float3 totalRadiance = float3(0.0f, 0.0f, 0.0f);

    // 1. Directional Sun Direct Illumination
    float3 sunDir = SafeNormalize(g_Frame.sunDirectionAndIntensity.xyz, float3(0.0f, 1.0f, 0.0f));
    float3 sunRadiance = g_Frame.sunColorAndAmbientIntensity.rgb * max(g_Frame.sunDirectionAndIntensity.w, 0.0f);
    totalRadiance += EvaluateSurfaceDirectBRDF(surf, V, sunDir, sunRadiance, scalarEnergyComp, NdotV);

    // 2. Tiled Punctual Lights Direct Illumination
    uint culledLightCount = min(gs_TileLightCount, MAX_TILE_LIGHTS);
    for (uint i = 0u; i < culledLightCount; ++i)
    {
        PunctualLight light = g_PunctualLights[gs_TileLightIndices[i]];
        float3 toLight = light.positionCamRel - posCamRel;
        float  distSq  = dot(toLight, toLight);
        if (distSq < (light.range * light.range))
        {
            float3 L = toLight * rsqrt(max(distSq, RC_EPSILON_NORMAL));
            float  atten = EvaluatePunctualLightAttenuation(light, toLight, distSq, L);
            if (atten > 1.0e-6f)
            {
                totalRadiance += EvaluateSurfaceDirectBRDF(
                    surf, V, L, light.color * atten, scalarEnergyComp, NdotV);
            }
        }
    }

    // 3. Split-Sum Diffuse & Prefiltered Specular Image-Based Lighting (IBL)
    float3 R = reflect(-V, surf.worldNormal);
    float  maxSpecMip = float((g_LightPass.iblSpecularMipCount > 0u) ? (g_LightPass.iblSpecularMipCount - 1u) : 0u);
    float  specMip    = surf.perceptualRoughness * maxSpecMip;

    float3 prefilteredEnv = g_SpecularIBLCube.SampleLevel(g_LinearClampSampler, R, specMip).rgb
                          + EvaluateSkyHemisphere(R);
    float3 diffuseIrrad   = g_DiffuseIrradCube.SampleLevel(g_LinearClampSampler, surf.worldNormal, 0.0f).rgb
                          + EvaluateSkyHemisphere(surf.worldNormal);

    float3 iblSpecularF = surf.f0 * dfg.x + dfg.y.xxx;
    float  alphaRough   = max(surf.perceptualRoughness * surf.perceptualRoughness, 0.0016f);
    float  specAO       = ComputeSpecularAO(NdotV, surf.ao, alphaRough);
    // Horizon specular reflection fade to suppress light leaking from below geometric horizon
    float  horizonFade  = saturate(1.0f + dot(R, surf.worldNormal));
    specAO *= (horizonFade * horizonFade);

    float3 iblDiffuse  = surf.diffuseColor * diffuseIrrad * (1.0f.xxx - surf.f0 * dfg.x) * surf.ao;
    float3 iblSpecular = prefilteredEnv * iblSpecularF * energyCompensation * specAO;

    float ambientScale = max(g_Frame.sunColorAndAmbientIntensity.w, 0.0f);
    totalRadiance += (iblDiffuse + iblSpecular) * ambientScale;

    // 4. Exposure, NaN/Inf Sanitization & FP16 Firefly Guard
    totalRadiance *= max(g_LightPass.exposureValue, 0.0f);
    if (any(isnan(totalRadiance)) || any(isinf(totalRadiance)))
    {
        totalRadiance = float3(0.0f, 0.0f, 0.0f);
    }
    float maxRadiance = max(g_LightPass.maxRadianceClamp, 1.0f);
    totalRadiance = clamp(totalRadiance, 0.0f.xxx, maxRadiance.xxx);

    g_LitSceneHdrRW[pixelCoord] = float4(totalRadiance, 1.0f);
}
