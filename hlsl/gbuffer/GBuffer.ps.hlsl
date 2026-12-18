// ============================================================================
// STEP 5.3: Compact Deferred G-Buffer Pixel Shader + Snow/Wetness Blending
// Features:
//   - Bindless SM 6.6 material texture indexing (space1) with NonUniformResourceIndex
//   - Screen-space derivative Cotangent-Frame TBN fallback + Gram-Schmidt TBN
//   - Dynamic snow cover, tire/foot compaction wetness & deformed snow normal
//     blending directly from STEP 3.1 TerrainSnowDeformation textures
//   - Compact 4-MRT output + TAA/DLSS/FSR jitter-cancelled motion vectors
// Target: HLSL Shader Model 6.6 (-T ps_6_6 -HV 2021) | Queue: Graphics
// ============================================================================
#include "MaterialEncoding.hlsli"

ConstantBuffer<FrameConstants>      g_Frame              : register(b0, space0);

StructuredBuffer<MaterialConstants> g_Materials          : register(t0, space0);
Texture2D<float2>                   g_SnowStateTex       : register(t1, space0);
Texture2D<float4>                   g_SnowNormalTex      : register(t2, space0);

// Bindless Material Texture Table in space1
Texture2D<float4>                   g_BindlessTextures[] : register(t0, space1);

SamplerState                        g_AnisoWrapSampler   : register(s0, space0);
SamplerState                        g_LinearClampSampler : register(s1, space0);

static const uint MAT_FLAG_HAS_ALBEDO_TEX  = (1u << 0);
static const uint MAT_FLAG_HAS_NORMAL_TEX  = (1u << 1);
static const uint MAT_FLAG_HAS_ARM_TEX     = (1u << 2);
static const uint MAT_FLAG_RECEIVE_SNOW    = (1u << 3);
static const uint MAT_FLAG_ALPHA_CLIP      = (1u << 4);

struct GBufferPSInput
{
    float4 svPosition         : SV_Position;
    float3 posCamRel          : TEXCOORD0;
    float3 worldNormal        : TEXCOORD1;
    float4 worldTangent       : TEXCOORD2;
    float2 uv                 : TEXCOORD3;
    float4 currClipUnjittered : TEXCOORD4;
    float4 prevClipUnjittered : TEXCOORD5;
    nointerpolation uint materialId    : BLENDINDICES0;
    nointerpolation uint instanceFlags : BLENDINDICES1;
    bool   isFrontFace        : SV_IsFrontFace;
};

struct GBufferPSOutput
{
    float4 rt0AlbedoAO        : SV_Target0; // RGBA8_UNORM
    float2 rt1OctNormal       : SV_Target1; // RG16_UNORM
    float4 rt2PbrParams       : SV_Target2; // RGBA8_UNORM
    float2 rt3MotionVector    : SV_Target3; // RG16_FLOAT
};

// ----------------------------------------------------------------------------
// Derivative-Based Cotangent Frame (Mikkelsen / Christian Schuler)
// Provides stable TBN even when mesh lacks authored tangents, while honoring
// authored Gram-Schmidt vertex tangents when valid.
// ----------------------------------------------------------------------------
float3 PerturbNormalTBN(
    float3 geomNormal,
    float4 vertexTangent,
    float3 posCamRel,
    float2 uv,
    float3 tsNormal)
{
    float3 N = geomNormal;
    float tangentLenSq = dot(vertexTangent.xyz, vertexTangent.xyz);

    if (tangentLenSq > 0.25f)
    {
        float3 T = vertexTangent.xyz - N * dot(vertexTangent.xyz, N);
        float tLenSq = dot(T, T);
        if (tLenSq > RC_EPSILON_NORMAL)
        {
            T *= rsqrt(tLenSq);
            float signB = (vertexTangent.w >= 0.0f) ? 1.0f : -1.0f;
            float3 B = cross(N, T) * signB;
            return SafeNormalize(T * tsNormal.x + B * tsNormal.y + N * tsNormal.z, N);
        }
    }

    // Screen-space derivative cotangent fallback
    float3 dp1  = ddx_fine(posCamRel);
    float3 dp2  = ddy_fine(posCamRel);
    float2 duv1 = ddx_fine(uv);
    float2 duv2 = ddy_fine(uv);

    float3 dp2perp = cross(dp2, N);
    float3 dp1perp = cross(N, dp1);

    float3 T = dp2perp * duv1.x + dp1perp * duv2.x;
    float3 B = dp2perp * duv1.y + dp1perp * duv2.y;

    float maxLenSq = max(dot(T, T), dot(B, B));
    if (maxLenSq < RC_EPSILON_NORMAL)
    {
        return N;
    }

    float invMax = rsqrt(maxLenSq);
    return SafeNormalize(T * (tsNormal.x * invMax) + B * (tsNormal.y * invMax) + N * tsNormal.z, N);
}

GBufferPSOutput PS_GBufferMain(GBufferPSInput input)
{
    MaterialConstants mat = g_Materials[input.materialId];
    float2 uv = input.uv * ((mat.uvTiling > 0.0f) ? mat.uvTiling : 1.0f);

    // 1. Sample BaseColor & Optional Alpha-Test Cutout
    float4 baseSample = mat.baseColorFactor;
    if ((mat.materialFlags & MAT_FLAG_HAS_ALBEDO_TEX) != 0u)
    {
        uint texIdx = NonUniformResourceIndex(mat.albedoTexIndex);
        baseSample *= g_BindlessTextures[texIdx].SampleBias(g_AnisoWrapSampler, uv, g_Frame.mipLodBias);
    }

    if ((mat.materialFlags & MAT_FLAG_ALPHA_CLIP) != 0u)
    {
        clip(baseSample.a - 0.5f);
    }

    // 2. Geometric & Tangent-Space Normal Evaluation
    float3 geomN = SafeNormalize(input.worldNormal, float3(0.0f, 1.0f, 0.0f));
    if (!input.isFrontFace && (input.instanceFlags & RC_INSTANCE_FLAG_TWO_SIDED) != 0u)
    {
        geomN = -geomN;
    }

    float3 shadingN = geomN;
    if ((mat.materialFlags & MAT_FLAG_HAS_NORMAL_TEX) != 0u)
    {
        uint normIdx = NonUniformResourceIndex(mat.normalTexIndex);
        float2 rawXY = g_BindlessTextures[normIdx].SampleBias(g_AnisoWrapSampler, uv, g_Frame.mipLodBias).xy * 2.0f - 1.0f;
        rawXY *= mat.normalScale;
        float rawZ = sqrt(max(0.0f, 1.0f - dot(rawXY, rawXY)));
        shadingN = PerturbNormalTBN(geomN, input.worldTangent, input.posCamRel, uv, float3(rawXY, rawZ));
    }

    // 3. Metallic / Roughness / AO Evaluation
    float ao        = 1.0f;
    float roughness = mat.roughnessFactor;
    float metallic  = mat.metallicFactor;

    if ((mat.materialFlags & MAT_FLAG_HAS_ARM_TEX) != 0u)
    {
        uint armIdx = NonUniformResourceIndex(mat.armTexIndex);
        float3 arm = g_BindlessTextures[armIdx].SampleBias(g_AnisoWrapSampler, uv, g_Frame.mipLodBias).rgb;
        ao        = lerp(1.0f, arm.r, saturate(mat.aoStrength));
        roughness = roughness * arm.g;
        metallic  = metallic * arm.b;
    }

    float3 albedo      = baseSample.rgb;
    float  reflectance = (mat.reflectanceF0 > 0.0f) ? mat.reflectanceF0 : 0.5f;
    float  snowWeight  = 0.0f;
    float  wetness     = saturate(mat.wetnessFactor);

    // 4. Dynamic Snow Cover & Compaction Wetness Integration (from STEP 3.1)
    bool receivesSnow = ((mat.materialFlags & MAT_FLAG_RECEIVE_SNOW) != 0u) ||
                        ((input.instanceFlags & RC_INSTANCE_FLAG_SNOW_RECV) != 0u);

    if (receivesSnow && (g_Frame.frameFlags & RC_FRAME_FLAG_SNOW_ENABLED) != 0u &&
        g_Frame.snowClipmapOriginAndScale.z > 0.0f)
    {
        float3 worldPos = input.posCamRel + g_Frame.cameraRelativeOrigin;
        float2 snowUV   = (worldPos.xz - g_Frame.snowClipmapOriginAndScale.xy) *
                          g_Frame.snowClipmapOriginAndScale.z;

        if (all(snowUV >= 0.0f.xx) && all(snowUV <= 1.0f.xx))
        {
            float2 snowState = g_SnowStateTex.SampleLevel(g_LinearClampSampler, snowUV, 0.0f);
            float4 snowNormP = g_SnowNormalTex.SampleLevel(g_LinearClampSampler, snowUV, 0.0f);

            float maxSnowDepth   = max(g_Frame.snowClipmapOriginAndScale.w, 1.0e-3f);
            float netSnowHeight  = max(0.0f, maxSnowDepth - snowState.x + snowState.y);
            float heightCoverage = saturate(netSnowHeight / max(maxSnowDepth * 0.35f, 1.0e-3f));
            float compaction     = saturate(snowNormP.w);

            // Upward-facing slope mask
            float slopeSharpness = max(mat.snowBlendSharpness, 1.0f);
            float upMask = pow(saturate(shadingN.y), slopeSharpness);

            snowWeight = saturate(upMask * heightCoverage);
            wetness    = max(wetness, compaction * saturate(1.0f - heightCoverage * 0.5f));

            float3 snowNormal = SafeNormalize(snowNormP.xyz * 2.0f - 1.0f, float3(0.0f, 1.0f, 0.0f));
            float3 freshSnowAlbedo = float3(0.91f, 0.94f, 0.97f);
            float3 dirtyIceAlbedo  = float3(0.58f, 0.63f, 0.68f);
            float3 targetSnowColor = lerp(freshSnowAlbedo, dirtyIceAlbedo, compaction * 0.65f);

            // Fresh powder is rough (~0.78); compacted tire/foot tracks glaze smoother (~0.32)
            float targetSnowRough  = lerp(0.78f, 0.32f, compaction);

            albedo    = lerp(albedo, targetSnowColor, snowWeight);
            roughness = lerp(roughness, targetSnowRough, snowWeight);
            metallic  = lerp(metallic, 0.0f, snowWeight);
            shadingN  = SafeNormalize(lerp(shadingN, snowNormal, snowWeight * 0.85f), shadingN);
        }
    }

    // 5. Physical Porosity Wetness Darkening & Specular Smoothing (Lagarde)
    if (wetness > 1.0e-3f && snowWeight < 0.99f)
    {
        float effectiveWet = wetness * (1.0f - snowWeight) * (1.0f - metallic);
        // Porous dielectrics darken nonlinearly when wet while F0 approaches water (~0.02..0.04)
        float3 darkenedAlbedo = pow(max(albedo, 1.0e-4f.xxx), lerp(1.0f, 1.85f, effectiveWet));
        albedo      = lerp(albedo, darkenedAlbedo, effectiveWet * 0.75f);
        roughness   = lerp(roughness, max(0.08f, roughness * 0.35f), effectiveWet);
        reflectance = lerp(reflectance, 0.5f, effectiveWet);
    }

    GBufferPSOutput outGBuf;
    outGBuf.rt0AlbedoAO     = float4(saturate(albedo), saturate(ao));
    outGBuf.rt1OctNormal    = EncodeNormalOctahedral(shadingN);
    outGBuf.rt2PbrParams    = PackPbrMaterialRT2(metallic, roughness, reflectance, snowWeight);
    outGBuf.rt3MotionVector = EncodeMotionVectorFromUnjitteredClip(
        input.currClipUnjittered,
        input.prevClipUnjittered);

    return outGBuf;
}
