// ============================================================================
// STEP 5.1: G-Buffer Material, Octahedral Normal & Motion Vector Encoding
// Target: HLSL Shader Model 6.6 (-HV 2021)
//
// G-Buffer Render Target Layout:
//   RT0 (RGBA8_UNORM)  : rgb = Linear BaseColor/Albedo, a = Ambient Occlusion
//   RT1 (RG16_UNORM)   : xy  = Octahedral Unit World Normal in [0..1]^2
//   RT2 (RGBA8_UNORM)  : x   = Metallic, y = Perceptual Roughness,
//                        z   = Dielectric Reflectance, w = Snow/Subsurface Weight
//   RT3 (RG16_FLOAT)   : xy  = Jitter-Cancelled UV Motion Vector (currUV - prevUV)
// ============================================================================
#ifndef RUNTIMECORE_MATERIAL_ENCODING_HLSLI
#define RUNTIMECORE_MATERIAL_ENCODING_HLSLI

#include "../include/SharedTypes.hlsli"

struct DecodedGBuffer
{
    float3 albedo;
    float  ao;
    float3 worldNormal;
    float  metallic;
    float  perceptualRoughness;
    float  reflectance;
    float  snowWeight;
    float3 f0;
    float3 diffuseColor;
};

// ----------------------------------------------------------------------------
// HLSL-2021 Safe Componentwise Sign-Not-Zero Helper (No vector ternary)
// ----------------------------------------------------------------------------
float2 OctSignNotZero(float2 v)
{
    return float2(
        (v.x >= 0.0f) ? 1.0f : -1.0f,
        (v.y >= 0.0f) ? 1.0f : -1.0f
    );
}

// ----------------------------------------------------------------------------
// Unit Normal <-> Octahedral [0..1]^2 Encoding (Cigolle et al. JCGT 2014)
// Max angular error in RG16_UNORM < 0.003 degrees; zero trig calls.
// ----------------------------------------------------------------------------
float2 EncodeNormalOctahedral(float3 unitNormal)
{
    float3 n = SafeNormalize(unitNormal, float3(0.0f, 1.0f, 0.0f));
    float invL1Norm = 1.0f / max(abs(n.x) + abs(n.y) + abs(n.z), RC_EPSILON_DIV);
    float2 oct = n.xy * invL1Norm;

    if (n.z < 0.0f)
    {
        oct = (1.0f.xx - abs(oct.yx)) * OctSignNotZero(oct);
    }

    return saturate(oct * 0.5f + 0.5f);
}

float3 DecodeNormalOctahedral(float2 encoded01)
{
    float2 f = encoded01 * 2.0f - 1.0f;
    float3 n = float3(f.x, f.y, 1.0f - abs(f.x) - abs(f.y));
    float t = saturate(-n.z);

    n.x += (n.x >= 0.0f) ? -t : t;
    n.y += (n.y >= 0.0f) ? -t : t;

    return SafeNormalize(n, float3(0.0f, 1.0f, 0.0f));
}

// Optional R10G10B10A2_UNORM Octahedral + 10-bit Roughness + 2-bit ShadingModel helper
float4 PackNormalRoughnessR10G10B10A2(float3 unitNormal, float perceptualRoughness, uint shadingModelId2Bit)
{
    float2 oct = EncodeNormalOctahedral(unitNormal);
    float  r   = clamp(perceptualRoughness, 0.04f, 1.0f);
    float  id  = float(shadingModelId2Bit & 3u) * (1.0f / 3.0f);
    return float4(oct.x, oct.y, r, id);
}

// ----------------------------------------------------------------------------
// PBR Metallic / Perceptual Roughness / Dielectric F0 / Snow Packing
// Dielectric F0 follows Filament/Frostbite parameterization:
//   f0_dielectric = 0.16 * reflectance^2  (reflectance = 0.5 -> F0 = 0.04)
// ----------------------------------------------------------------------------
float4 PackPbrMaterialRT2(float metallic, float perceptualRoughness, float reflectance, float snowWeight)
{
    return float4(
        saturate(metallic),
        clamp(perceptualRoughness, 0.04f, 1.0f),
        saturate(reflectance),
        saturate(snowWeight)
    );
}

DecodedGBuffer UnpackGBuffer(float4 rt0AlbedoAO, float2 rt1OctNormal, float4 rt2Pbr)
{
    DecodedGBuffer g;
    g.albedo              = max(rt0AlbedoAO.rgb, 0.0f.xxx);
    g.ao                  = saturate(rt0AlbedoAO.a);
    g.worldNormal         = DecodeNormalOctahedral(rt1OctNormal);
    g.metallic            = saturate(rt2Pbr.x);
    g.perceptualRoughness = clamp(rt2Pbr.y, 0.04f, 1.0f);
    g.reflectance         = saturate(rt2Pbr.z);
    g.snowWeight          = saturate(rt2Pbr.w);

    float dielectricF0    = 0.16f * g.reflectance * g.reflectance;
    g.f0                  = lerp(dielectricF0.xxx, g.albedo, g.metallic);
    g.diffuseColor        = g.albedo * (1.0f - g.metallic);
    return g;
}

// ----------------------------------------------------------------------------
// TAA / DLSS / FSR / DLSS-G Motion Vector Encoding
// Computes exact screen-space UV velocity = (currUV - prevUV) with sub-pixel
// camera jitter cancelled. Stationary geometry yields exact (0.0, 0.0).
//   prevUV = currUV - velocityUV
// ----------------------------------------------------------------------------
float2 EncodeMotionVectorFromUnjitteredClip(float4 currClipUnjittered, float4 prevClipUnjittered)
{
    float currInvW = (abs(currClipUnjittered.w) > RC_EPSILON_DIV) ? (1.0f / currClipUnjittered.w) : 0.0f;
    float prevInvW = (abs(prevClipUnjittered.w) > RC_EPSILON_DIV) ? (1.0f / prevClipUnjittered.w) : 0.0f;

    float2 currNDC = currClipUnjittered.xy * currInvW;
    float2 prevNDC = prevClipUnjittered.xy * prevInvW;

    float2 deltaNDC = currNDC - prevNDC;
    // NDC [-1,+1] (Y-up) -> D3D12 Texture UV [0,1] (Y-down)
    return float2(deltaNDC.x * 0.5f, -deltaNDC.y * 0.5f);
}

float2 EncodeMotionVectorCancelJitter(
    float4 currClipJittered,
    float4 prevClipJittered,
    float2 currJitterNDC,
    float2 prevJitterNDC)
{
    float currInvW = (abs(currClipJittered.w) > RC_EPSILON_DIV) ? (1.0f / currClipJittered.w) : 0.0f;
    float prevInvW = (abs(prevClipJittered.w) > RC_EPSILON_DIV) ? (1.0f / prevClipJittered.w) : 0.0f;

    float2 currUnjitteredNDC = (currClipJittered.xy * currInvW) - currJitterNDC;
    float2 prevUnjitteredNDC = (prevClipJittered.xy * prevInvW) - prevJitterNDC;

    float2 deltaNDC = currUnjitteredNDC - prevUnjitteredNDC;
    return float2(deltaNDC.x * 0.5f, -deltaNDC.y * 0.5f);
}

// ----------------------------------------------------------------------------
// Reversed-Z Camera-Relative World Position Reconstruction
// ----------------------------------------------------------------------------
float3 ReconstructCamRelWorldPosition(float2 uv, float reversedZDepth, float4x4 invViewProjMatrix)
{
    float2 ndcXY = float2(uv.x * 2.0f - 1.0f, (1.0f - uv.y) * 2.0f - 1.0f);
    float4 clipPos = float4(ndcXY, reversedZDepth, 1.0f);
    float4 homWorld = mul(invViewProjMatrix, clipPos);
    float invW = (abs(homWorld.w) > RC_EPSILON_SMALL) ? (1.0f / homWorld.w) : 0.0f;
    return homWorld.xyz * invW;
}

#endif // RUNTIMECORE_MATERIAL_ENCODING_HLSLI
