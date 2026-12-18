// ============================================================================
// STEP 5.2: GPU-Driven Camera-Relative G-Buffer Vertex Shader
// Features:
//   - Visible-instance indirection via IA Slot 1 per-instance VisibleInstanceRef
//     (natively compatible with D3D12 Multi-Draw ExecuteIndirect StartInstanceLocation)
//   - Seamless integration with STEP 3.3 Deformed Vegetation vertex buffers
//     for both current and previous frame positions (exact wind motion vectors!)
//   - Camera-relative current & previous clip transforms for jitter-free velocity
// Target: HLSL Shader Model 6.6 (-T vs_6_6 -HV 2021) | Queue: Graphics
// ============================================================================
#include "../include/SharedTypes.hlsli"

ConstantBuffer<FrameConstants>        g_Frame             : register(b0, space0);

StructuredBuffer<InstanceData>        g_Instances         : register(t0, space0);
StructuredBuffer<MeshLodDescriptor>   g_MeshLodTable      : register(t1, space0);
StructuredBuffer<VegetationVertex>    g_DeformedVertices  : register(t2, space0);
StructuredBuffer<VegetationVertex>    g_PrevDeformedVerts : register(t3, space0);

struct VSInput
{
    // IA Slot 0: Per-Vertex Geometry Stream
    float3 position     : POSITION0;
    float3 normal       : NORMAL0;
    float4 tangent      : TANGENT0;
    float2 uv           : TEXCOORD0;

    // IA Slot 1: Per-Instance VisibleInstanceRef Stream (backed by g_VisibleInstances)
    //   x: instanceId, y: lodIndex, z: meshDescriptorIndex, w: visibilityPhaseFlags
    uint4  instanceRef  : TEXCOORD4;

    uint   vertexId     : SV_VertexID;
};

struct GBufferVSOutput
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
};

GBufferVSOutput VS_GBufferMain(VSInput input)
{
    GBufferVSOutput output;

    uint instanceId  = input.instanceRef.x;
    uint meshDescIdx = input.instanceRef.z;

    InstanceData inst = g_Instances[instanceId];

    float3 localCurrPos     = input.position;
    float3 localPrevPos     = input.position;
    float3 localNormal      = input.normal;
    float4 localTangent     = input.tangent;
    float2 vertexUV         = input.uv;

    // Fetch deformed wind-animated current & previous vertices for vegetation instances
    if ((inst.instanceFlags & RC_INSTANCE_FLAG_VEGETATION) != 0u)
    {
        MeshLodDescriptor meshDesc = g_MeshLodTable[meshDescIdx];
        if (input.vertexId < meshDesc.vertexCount)
        {
            uint deformedIdx = meshDesc.vertexOffset + input.vertexId;
            VegetationVertex currVeg = g_DeformedVertices[deformedIdx];
            VegetationVertex prevVeg = g_PrevDeformedVerts[deformedIdx];

            localCurrPos = currVeg.position;
            localPrevPos = prevVeg.position;
            localNormal  = currVeg.normal;
            localTangent = currVeg.tangent;
            vertexUV     = currVeg.uv;
        }
    }

    // Current camera-relative world position (affine 3x4 transform)
    float3 currPosCamRel = TransformPoint3x4(
        inst.worldRow0,
        inst.worldRow1,
        inst.worldRow2,
        localCurrPos);

    // Previous camera-relative world position (in previous frame's camera-relative space,
    // directly matching g_Frame.prevUnjitteredViewProjMatrix)
    float3 prevPosPrevCamRel = TransformPoint3x4(
        inst.prevWorldRow0,
        inst.prevWorldRow1,
        inst.prevWorldRow2,
        localPrevPos);

    // Transform normal & tangent using adjoint/cofactor of upper-left 3x3 to handle non-uniform scale
    float3 col0 = float3(inst.worldRow0.x, inst.worldRow1.x, inst.worldRow2.x);
    float3 col1 = float3(inst.worldRow0.y, inst.worldRow1.y, inst.worldRow2.y);
    float3 col2 = float3(inst.worldRow0.z, inst.worldRow1.z, inst.worldRow2.z);

    float3 adjCol0 = cross(col1, col2);
    float3 adjCol1 = cross(col2, col0);
    float3 adjCol2 = cross(col0, col1);

    float3 worldN = SafeNormalize(
        adjCol0 * localNormal.x + adjCol1 * localNormal.y + adjCol2 * localNormal.z,
        float3(0.0f, 1.0f, 0.0f));

    float3 worldT = SafeNormalize(
        TransformVector3x4(inst.worldRow0, inst.worldRow1, inst.worldRow2, localTangent.xyz),
        float3(1.0f, 0.0f, 0.0f));

    float detSign = (dot(col0, adjCol0) < 0.0f) ? -1.0f : 1.0f;

    output.svPosition         = mul(g_Frame.viewProjMatrix, float4(currPosCamRel, 1.0f));
    output.posCamRel          = currPosCamRel;
    output.worldNormal        = worldN;
    output.worldTangent       = float4(worldT, localTangent.w * detSign);
    output.uv                 = vertexUV;
    output.currClipUnjittered = mul(g_Frame.unjitteredViewProjMatrix, float4(currPosCamRel, 1.0f));
    output.prevClipUnjittered = mul(g_Frame.prevUnjitteredViewProjMatrix, float4(prevPosPrevCamRel, 1.0f));
    output.materialId         = inst.materialId;
    output.instanceFlags      = inst.instanceFlags;

    return output;
}
