// ============================================================================
// RuntimeCore HLSL / C++20 Shared Interop Header
// Target: D3D12 Enhanced Barriers | HLSL Shader Model 6.6+ (-HV 2021) | C++20
// ============================================================================
#ifndef RUNTIMECORE_SHARED_TYPES_HLSLI
#define RUNTIMECORE_SHARED_TYPES_HLSLI

#ifdef __cplusplus
    #include <cstdint>
    #include <cstddef>
    #include <type_traits>

    #define RC_ALIGN16 alignas(16)
    #define RC_CONSTEXPR constexpr inline

    namespace RuntimeCore::ShaderInterop
    {
        using uint = std::uint32_t;

        struct float2 { float x, y; };
        struct float3 { float x, y, z; };
        struct float4 { float x, y, z, w; };

        struct uint2  { uint x, y; };
        struct uint3  { uint x, y, z; };
        struct uint4  { uint x, y, z, w; };

        struct int2   { std::int32_t x, y; };
        struct int3   { std::int32_t x, y, z; };
        struct int4   { std::int32_t x, y, z, w; };

        struct RC_ALIGN16 float4x4
        {
            float4 r0;
            float4 r1;
            float4 r2;
            float4 r3;
        };

        static_assert(sizeof(float2) == 8,    "float2 size mismatch");
        static_assert(sizeof(float3) == 12,   "float3 size mismatch");
        static_assert(sizeof(float4) == 16,   "float4 size mismatch");
        static_assert(sizeof(float4x4) == 64, "float4x4 size mismatch");
#else
    #define RC_ALIGN16
    #define RC_CONSTEXPR static const
#endif

// ----------------------------------------------------------------------------
// Numerical Stability & Mathematical Constants
// ----------------------------------------------------------------------------
RC_CONSTEXPR float RC_PI                = 3.14159265358979323846f;
RC_CONSTEXPR float RC_TWO_PI            = 6.28318530717958647692f;
RC_CONSTEXPR float RC_HALF_PI           = 1.57079632679489661923f;
RC_CONSTEXPR float RC_INV_PI            = 0.31830988618379067154f;
RC_CONSTEXPR float RC_EPSILON_SMALL     = 1.0e-6f;
RC_CONSTEXPR float RC_EPSILON_NORMAL    = 1.0e-8f;
RC_CONSTEXPR float RC_EPSILON_DIV       = 1.0e-5f;

// ----------------------------------------------------------------------------
// Collider, Instance, Particle & Material Bitflags
// ----------------------------------------------------------------------------
RC_CONSTEXPR uint RC_COLLIDER_SPHERE          = 0u;
RC_CONSTEXPR uint RC_COLLIDER_CAPSULE         = 1u;
RC_CONSTEXPR uint RC_COLLIDER_OBB_WHEEL_FOOT  = 2u;
RC_CONSTEXPR uint RC_COLLIDER_FLAG_ACTIVE     = (1u << 0);
RC_CONSTEXPR uint RC_COLLIDER_FLAG_WET_TRACK  = (1u << 1);

RC_CONSTEXPR uint RC_INSTANCE_FLAG_VISIBLE    = (1u << 0);
RC_CONSTEXPR uint RC_INSTANCE_FLAG_CAST_SHADOW= (1u << 1);
RC_CONSTEXPR uint RC_INSTANCE_FLAG_VEGETATION = (1u << 2);
RC_CONSTEXPR uint RC_INSTANCE_FLAG_DEFORMABLE = (1u << 3);
RC_CONSTEXPR uint RC_INSTANCE_FLAG_SKINNED    = (1u << 4);
RC_CONSTEXPR uint RC_INSTANCE_FLAG_TWO_SIDED  = (1u << 5);
RC_CONSTEXPR uint RC_INSTANCE_FLAG_SNOW_RECV  = (1u << 6);

RC_CONSTEXPR uint RC_PARTICLE_FLAG_ALIVE      = (1u << 0);
RC_CONSTEXPR uint RC_PARTICLE_FLAG_COLLIDED   = (1u << 1);
RC_CONSTEXPR uint RC_PARTICLE_FLAG_SNOW_SPRAY = (1u << 2);
RC_CONSTEXPR uint RC_PARTICLE_FLAG_EMBER      = (1u << 3);

RC_CONSTEXPR uint RC_FRAME_FLAG_HAS_PREV_HIZ  = (1u << 0);
RC_CONSTEXPR uint RC_FRAME_FLAG_SNOW_ENABLED  = (1u << 1);
RC_CONSTEXPR uint RC_FRAME_FLAG_FREEZE_CULL   = (1u << 2);

// ----------------------------------------------------------------------------
// D3D12 Indirect Command Structures (Exact Hardware Byte Layout)
// ----------------------------------------------------------------------------
struct DrawIndexedIndirectArgs
{
    uint indexCountPerInstance;
    uint instanceCount;
    uint startIndexLocation;
    int  baseVertexLocation;
    uint startInstanceLocation;
};

struct DrawInstancedIndirectArgs
{
    uint vertexCountPerInstance;
    uint instanceCount;
    uint startVertexLocation;
    uint startInstanceLocation;
};

struct DispatchIndirectArgs
{
    uint threadGroupCountX;
    uint threadGroupCountY;
    uint threadGroupCountZ;
};

// ----------------------------------------------------------------------------
// Global Per-Frame Constant Buffer (Bound at b0, space0 across all queues)
// Camera-Relative Rendering Convention:
//   posCamRel = worldPos - cameraRelativeOrigin
//   All viewMatrix / viewProjMatrix translations operate in camera-relative space
//   to preserve full FP32 mantissa precision across multi-kilometer worlds.
// ----------------------------------------------------------------------------
struct RC_ALIGN16 FrameConstants
{
    float4x4 viewMatrix;                    // [0..63]    Camera-relative View
    float4x4 projMatrix;                    // [64..127]  Jittered Reversed-Z Projection
    float4x4 viewProjMatrix;                // [128..191] Jittered Camera-relative ViewProj
    float4x4 unjitteredViewProjMatrix;      // [192..255] Unjittered Current ViewProj
    float4x4 prevUnjitteredViewProjMatrix;  // [256..319] Unjittered Prev ViewProj (in prev cam-rel space)
    float4x4 invProjMatrix;                 // [320..383] Inverse Jittered Projection
    float4x4 invViewProjMatrix;             // [384..447] Inverse Jittered Camera-relative ViewProj
    float4x4 prevReprojMatrix;              // [448..511] Current Cam-Rel World -> Previous Clip Space

    float3   cameraWorldPos;                // [512..523] Absolute world camera position (meters)
    float    deltaTime;                     // [524..527] Frame step (seconds)

    float3   cameraRelativeOrigin;          // [528..539] World-space anchor subtracted from positions
    float    totalTime;                     // [540..543] Wrapped simulation time (seconds)

    float3   prevCameraOriginDelta;         // [544..555] (cameraRelativeOrigin - prevCameraRelativeOrigin)
    float    mipLodBias;                    // [556..559] Texture mip bias for TAA/DLSS/FSR upscaling

    float3   windDirection;                 // [560..571] Normalized global wind direction (world XZ/XYZ)
    float    windSpeed;                     // [572..575] Base wind speed (m/s)

    float4   windGustParams;                // [576..591] x: freq(Hz), y: amp, z: turbulence, w: waveScale(1/m)
    float4   viewportSize;                  // [592..607] x: width, y: height, z: 1/width, w: 1/height
    float4   renderScaleAndCurrJitter;      // [608..623] x: scaleX, y: scaleY, z: currJitterNDC.x, w: currJitterNDC.y
    float4   cameraNearFarAndPrevJitter;    // [624..639] x: nearZ, y: farZ, z: prevJitterNDC.x, w: prevJitterNDC.y

    uint2    hiZDimensions;                 // [640..647] Mip-0 width & height of Hi-Z pyramid
    uint     hiZMipCount;                   // [648..651] Total mip levels in Hi-Z pyramid
    uint     colliderCount;                 // [652..655] Active DeformCollider count

    uint     instanceCount;                 // [656..659] Active scene InstanceData count
    uint     maxParticles;                  // [660..663] Capacity of particle pool
    uint     frameIndex;                    // [664..667] Monotonic frame counter
    uint     frameFlags;                    // [668..671] RC_FRAME_FLAG_* bitmask

    float4   sunDirectionAndIntensity;      // [672..687] xyz: normalized to-sun vector, w: direct lux/intensity
    float4   sunColorAndAmbientIntensity;   // [688..703] rgb: linear sun color, w: IBL ambient scale
    float4   snowClipmapOriginAndScale;     // [704..719] x: originWorldX, y: originWorldZ, z: invExtentMeters, w: maxSnowDepthMeters
};

// ----------------------------------------------------------------------------
// Snow / Mud / Terrain Deformation Collider (96 bytes)
// Supports Sphere, Swept Capsule, and Oriented Wheel/Footprint OBB across
// sub-stepped [prevWorldPos, currWorldPos] trajectories.
// ----------------------------------------------------------------------------
struct RC_ALIGN16 DeformCollider
{
    float3 currWorldPos;        // [0..11]  Current frame center in world space
    float  radius;              // [12..15] Primary contact radius (meters)

    float3 prevWorldPos;        // [16..27] Previous frame center in world space
    float  halfHeight;          // [28..31] Capsule half-axis length along local +Y (meters)

    float4 currRotationQuat;    // [32..47] Unit quaternion (x,y,z,w) current orientation
    float4 prevRotationQuat;    // [48..63] Unit quaternion (x,y,z,w) previous orientation

    float3 obbHalfExtents;      // [64..75] Local half-extents (meters) for wheel/foot OBB
    uint   colliderType;        // [76..79] RC_COLLIDER_SPHERE / CAPSULE / OBB_WHEEL_FOOT

    float  pressure;            // [80..83] Downward compaction strength [0..1+]
    float  hardness;            // [84..87] Contact edge sharpness [0.1..8.0]
    float  bermDisplacement;    // [88..91] Volume-conserving lateral rim factor [0..1]
    uint   flags;               // [92..95] RC_COLLIDER_FLAG_* bitmask
};

// ----------------------------------------------------------------------------
// GPU Particle State (48 bytes)
// Positions are stored in camera-relative space and shifted each frame by
// -prevCameraOriginDelta to eliminate floating-point jitter far from origin.
// ----------------------------------------------------------------------------
struct RC_ALIGN16 Particle
{
    float3 position;            // [0..11]  Camera-relative position (meters)
    float  age;                 // [12..15] Elapsed age (seconds)

    float3 velocity;            // [16..27] World linear velocity (m/s)
    float  lifetime;            // [28..31] Maximum lifetime (seconds)

    float  size;                // [32..35] Billboard radius (meters)
    uint   seed;                // [36..39] Per-particle PRNG state
    uint   flags;               // [40..43] RC_PARTICLE_FLAG_* bitmask
    float  buoyancy;            // [44..47] Thermal lift / mass scale
};

// ----------------------------------------------------------------------------
// GPU Scene Instance Payload (160 bytes)
// Stores 3x4 affine current & previous camera-relative transforms, local bounds,
// LOD thresholds, material ID, and vegetation wind profile ID.
// ----------------------------------------------------------------------------
struct RC_ALIGN16 InstanceData
{
    float4 worldRow0;               // [0..15]   Current cam-rel affine row 0 (Xx, Yx, Zx, Tx)
    float4 worldRow1;               // [16..31]  Current cam-rel affine row 1 (Xy, Yy, Zy, Ty)
    float4 worldRow2;               // [32..47]  Current cam-rel affine row 2 (Xz, Yz, Zz, Tz)

    float4 prevWorldRow0;           // [48..63]  Previous cam-rel affine row 0 (in prev cam-rel space)
    float4 prevWorldRow1;           // [64..79]  Previous cam-rel affine row 1
    float4 prevWorldRow2;           // [80..95]  Previous cam-rel affine row 2

    float3 localBoundsCenter;       // [96..107] Local-space AABB / bounding sphere center
    float  localBoundsRadius;       // [108..111] Local-space bounding sphere radius

    float3 localBoundsExtents;      // [112..123] Local-space AABB positive half-extents
    uint   materialId;              // [124..127] Index into MaterialConstants structured buffer

    uint   lod0MeshIndex;           // [128..131] Base index into MeshLodDescriptor table
    uint   lodCount;                // [132..135] Number of valid LODs [1..4]
    uint   instanceFlags;           // [136..139] RC_INSTANCE_FLAG_* bitmask
    uint   windProfileId;           // [140..143] Index into VegetationInstanceWindData

    float4 lodScreenSizeThresholds; // [144..159] Screen-height thresholds (LOD1, LOD2, LOD3, minScreenSize)
};

// ----------------------------------------------------------------------------
// Mesh LOD & Indirect Batch Descriptor (32 bytes)
// ----------------------------------------------------------------------------
struct RC_ALIGN16 MeshLodDescriptor
{
    uint indexCountPerInstance;     // [0..3]
    uint startIndexLocation;        // [4..7]
    int  baseVertexLocation;        // [8..11]
    uint indirectBatchIndex;        // [12..15] Slot in RWStructuredBuffer<DrawIndexedIndirectArgs>

    uint maxInstancesInBatch;       // [16..19] Capacity reserved in VisibleInstanceRef buffer
    uint batchInstanceBaseOffset;   // [20..23] Start offset in VisibleInstanceRef buffer
    uint vertexOffset;              // [24..27] Base vertex offset for compute deformation
    uint vertexCount;               // [28..31] Vertex count for compute deformation
};

// ----------------------------------------------------------------------------
// Visible Instance Indirection Entry (16 bytes)
// Written by GpuCulling.cs.hlsl, consumed by GBuffer.vs.hlsl via SV_InstanceID.
// ----------------------------------------------------------------------------
struct RC_ALIGN16 VisibleInstanceRef
{
    uint instanceId;                // [0..3]  Index into StructuredBuffer<InstanceData>
    uint lodIndex;                  // [4..7]  Selected LOD [0..3]
    uint meshDescriptorIndex;       // [8..11] Index into StructuredBuffer<MeshLodDescriptor>
    uint flags;                     // [12..15] Visibility phase / debug flags
};

// ----------------------------------------------------------------------------
// Pass-Specific Constant Buffers (All 16-Byte Aligned)
// ----------------------------------------------------------------------------
struct RC_ALIGN16 SnowDeformPassConstants
{
    float2 tileWorldOriginXZ;       // [0..7]   World XZ corner of deformation tile/clipmap
    float  texelSizeMeters;         // [8..11]  Meters per texel
    float  invTexelSizeMeters;      // [12..15] 1.0 / texelSizeMeters

    uint2  textureResolution;       // [16..23] Width & height in texels
    uint   maxSweepSubSteps;        // [24..27] Upper bound on swept collider sub-steps (e.g. 16)
    uint   activeColliderCount;     // [28..31] Active colliders in this tile

    float  baseSnowHeightMeters;    // [32..35] Undisturbed snow depth (meters)
    float  recoveryRatePerSec;      // [36..39] Exponential depression refill rate (1/s)
    float  bermDecayRatePerSec;     // [40..43] Exponential berm settling rate (1/s)
    float  bermWidthMultiplier;     // [44..47] Outer rim width relative to collider radius

    int2   clipmapToroidalShiftTexels; // [48..55] Texel scroll delta since last frame (0,0 if static)
    float  snowfallAccumRate;       // [56..59] Fresh snow accumulation speed (m/s)
    uint   clearOnScrollMask;       // [60..63] 1 = clear newly scrolled toroidal border texels
};

struct RC_ALIGN16 ParticlePassConstants
{
    float3 emitterWorldPos;         // [0..11]  Emitter world-space origin
    float  emitterRadius;           // [12..15] Spawn volume radius (meters)

    float3 emitterVelocity;         // [16..27] Base initial velocity (m/s)
    float  velocitySpread;          // [28..31] Cone/isotropic velocity spread (m/s)

    float3 gravityVector;           // [32..43] Gravity acceleration (e.g., 0, -9.81, 0)
    float  dragCoefficient;         // [44..47] Quadratic/linear air drag (1/s)

    float  minLifetime;             // [48..51] Minimum particle lifetime (s)
    float  maxLifetime;             // [52..55] Maximum particle lifetime (s)
    float  minInitialSize;          // [56..59] Minimum radius (m)
    float  maxInitialSize;          // [60..63] Maximum radius (m)

    float  turbulenceFrequency;     // [64..67] Curl-noise spatial frequency (1/m)
    float  turbulenceStrength;      // [68..71] Curl-noise acceleration strength (m/s^2)
    float  restitution;             // [72..75] Bounce coefficient [0..1]
    float  surfaceFriction;         // [76..79] Tangential collision damping [0..1]

    uint   emitCountThisFrame;      // [80..83] Requested particle spawns this frame
    uint   emitParticleFlags;       // [84..87] Default RC_PARTICLE_FLAG_* on emitted particles
    float  terrainBaseHeight;       // [88..91] Fallback analytical ground plane height (world Y)
    float  depthCollisionThickness; // [92..95] Screen-space depth buffer collision thickness (m)
};

struct RC_ALIGN16 VegetationVertex
{
    float3 position;                // [0..11]  Local or deformed vertex position
    float  trunkFlexibility;        // [12..15] Primary cantilever bend weight [0..1]

    float3 normal;                  // [16..27] Vertex unit normal
    float  branchFlexibility;       // [28..31] Secondary branch oscillation weight [0..1]

    float4 tangent;                 // [32..47] xyz: unit tangent, w: handedness sign (+1/-1)

    float2 uv;                      // [48..55] Primary texture coordinates
    float  branchPhase;             // [56..59] Per-branch phase seed [0..1]
    float  leafFlutterWeight;       // [60..63] High-frequency leaf edge flutter weight [0..1]

    float3 branchAnchor;            // [64..75] Local pivot point of parent branch for arc projection
    float  rootHeight;              // [76..79] Local Y base of trunk root
};

struct RC_ALIGN16 VegetationInstanceWindData
{
    float3 instanceWorldOrigin;     // [0..11]  Absolute world origin of plant/tree
    float  treeHeight;              // [12..15] Total height for normalized cantilever curve

    float3 localUpAxis;             // [16..27] Tree rest-pose up axis in local space
    float  stiffness;               // [28..31] Species stiffness multiplier [0.2..4.0]

    uint   sourceVertexOffset;      // [32..35] Start index in rest-pose vertex buffer
    uint   destVertexOffset;        // [36..39] Start index in deformed vertex buffer
    uint   vertexCount;             // [40..43] Number of vertices in this instance
    float  instancePhaseSeed;       // [44..47] Unique phase offset [0..2*PI]
};

struct RC_ALIGN16 VegetationWindPassConstants
{
    uint   activeVegetationInstances; // [0..3]
    uint   totalVertexDispatchCount;  // [4..7]
    float  trunkOscillationFreq;      // [8..11]  Primary trunk sway frequency (Hz)
    float  branchOscillationFreq;     // [12..15] Secondary branch frequency (Hz)

    float  leafFlutterFreq;           // [16..19] High-frequency leaf flutter (Hz)
    float  leafFlutterAmplitude;      // [20..23] Leaf flutter displacement (meters)
    float  interactionRadiusScale;    // [24..27] Multiplier on collider radius for foliage push-away
    float  interactionStrength;       // [28..31] Push-away bend strength [0..2]
};

struct RC_ALIGN16 HiZPassConstants
{
    uint2  srcDimensions;           // [0..7]   Source mip width & height
    uint2  dstDimensions;           // [8..15]  Destination mip width & height
    float2 invSrcDimensions;        // [16..23] (1.0 / srcWidth, 1.0 / srcHeight)
    uint   isOddWidth;              // [24..27] (srcDimensions.x & 1) != 0 && srcDimensions.x > 1
    uint   isOddHeight;             // [28..31] (srcDimensions.y & 1) != 0 && srcDimensions.y > 1
};

struct RC_ALIGN16 CullingPassConstants
{
    float4 frustumPlanes[6];        // [0..95]  Camera-relative inward-pointing planes (nx, ny, nz, d): dot(n,p)+d >= 0
    uint   totalInstanceCount;      // [96..99] Total instances for Phase 1
    uint   totalIndirectBatches;    // [100..103] Total indirect draw slots
    float  projScaleX;              // [104..107] projMatrix._11
    float  projScaleY;              // [108..111] projMatrix._22
    float  nearClipZ;               // [112..115] Near plane distance (meters)
    float  depthBias;               // [116..119] Conservative reversed-Z depth epsilon
    uint   maxPhase2QueueCapacity;  // [120..123] Capacity of phase-2 disocclusion queue
    uint   enableOcclusionCulling;  // [124..127] 1 = Hi-Z active, 0 = frustum only
};

struct RC_ALIGN16 MaterialConstants
{
    float4 baseColorFactor;         // [0..15]  rgb: linear albedo tint, a: opacity/cutoff
    float  metallicFactor;          // [16..19] [0..1]
    float  roughnessFactor;         // [20..23] [0.04..1]
    float  reflectanceF0;           // [24..27] Dielectric specular reflectance [0..1] (0.5 -> 0.04)
    float  aoStrength;              // [28..31] Ambient occlusion lerp weight [0..1]

    float  normalScale;             // [32..35] Tangent-space normal XY multiplier
    float  snowBlendSharpness;      // [36..39] Upward-facing snow accumulation sharpness
    float  wetnessFactor;           // [40..43] Base porosity wetness [0..1]
    uint   materialFlags;           // [44..47] Bit 0: hasAlbedoTex, Bit 1: hasNormalTex, Bit 2: hasArmTex, Bit 3: receiveSnow

    uint   albedoTexIndex;          // [48..51] Bindless descriptor index (if enabled)
    uint   normalTexIndex;          // [52..55] Bindless descriptor index
    uint   armTexIndex;             // [56..59] Bindless AO/Roughness/Metallic descriptor index
    float  uvTiling;                // [60..63] UV scale factor
};

struct RC_ALIGN16 PunctualLight
{
    float3 positionCamRel;          // [0..11]  Camera-relative light position
    float  range;                   // [12..15] Attenuation cutoff radius (meters)

    float3 color;                   // [16..27] Linear RGB luminous intensity
    float  invRangeSq;              // [28..31] 1.0 / max(range * range, 1e-4)

    float3 spotDirection;           // [32..43] Normalized light-to-target vector (spot lights)
    float  spotAngleScale;          // [44..47] 1.0 / max(cosInner - cosOuter, 1e-4) (-1 for point light)

    float  spotAngleOffset;         // [48..51] -cosOuter * spotAngleScale
    float  specularRadius;          // [52..55] Representative sphere light radius (meters)
    uint   lightFlags;              // [56..59] Bit 0: point, Bit 1: spot
    float  padding0;                // [60..63]
};

struct RC_ALIGN16 DeferredLightingConstants
{
    uint   punctualLightCount;      // [0..3]   Active PunctualLight count
    uint   iblSpecularMipCount;     // [4..7]   Mip count of prefiltered specular environment cubemap
    float  exposureValue;           // [8..11]  Linear exposure multiplier
    float  maxRadianceClamp;        // [12..15] Firefly guard clamp (e.g. 65504.0 for FP16)

    float4 skyZenithColor;          // [16..31] Procedural fallback / sky hemisphere zenith radiance
    float4 skyHorizonColor;         // [32..47] Procedural fallback / sky hemisphere horizon radiance
    float4 groundBounceColor;       // [48..63] Procedural fallback / lower hemisphere bounce albedo
};

#ifndef __cplusplus
// ----------------------------------------------------------------------------
// Shared HLSL Affine 3x4 Transform & Math Helpers
// ----------------------------------------------------------------------------
float3 TransformPoint3x4(float4 r0, float4 r1, float4 r2, float3 p)
{
    return float3(
        dot(r0.xyz, p) + r0.w,
        dot(r1.xyz, p) + r1.w,
        dot(r2.xyz, p) + r2.w
    );
}

float3 TransformVector3x4(float4 r0, float4 r1, float4 r2, float3 v)
{
    return float3(
        dot(r0.xyz, v),
        dot(r1.xyz, v),
        dot(r2.xyz, v)
    );
}

float3 SafeNormalize(float3 v, float3 fallback)
{
    float lenSq = dot(v, v);
    if (lenSq > RC_EPSILON_NORMAL)
    {
        return v * rsqrt(lenSq);
    }
    return fallback;
}

float4 QuatNormalizeSafe(float4 q)
{
    float lenSq = dot(q, q);
    if (lenSq > RC_EPSILON_NORMAL)
    {
        return q * rsqrt(lenSq);
    }
    return float4(0.0f, 0.0f, 0.0f, 1.0f);
}

float4 QuatNlerpShortest(float4 q0, float4 q1, float t)
{
    float4 b = (dot(q0, q1) < 0.0f) ? -q1 : q1;
    return QuatNormalizeSafe(lerp(q0, b, t));
}

float3 QuatRotateVector(float4 q, float3 v)
{
    float3 t = 2.0f * cross(q.xyz, v);
    return v + q.w * t + cross(q.xyz, t);
}

float3 QuatInverseRotateVector(float4 q, float3 v)
{
    float3 t = 2.0f * cross(-q.xyz, v);
    return v + q.w * t + cross(-q.xyz, t);
}

uint PcghHash(uint input)
{
    uint state = input * 747796405u + 2891336453u;
    uint word  = ((state >> ((state >> 28u) + 4u)) ^ state) * 277803737u;
    return (word >> 22u) ^ word;
}

float NextRandomFloat01(inout uint rngState)
{
    rngState = PcghHash(rngState);
    return float(rngState & 0x00FFFFFFu) * (1.0f / 16777216.0f);
}
#endif // !__cplusplus

#ifdef __cplusplus
        // ====================================================================
        // Compile-Time Byte-for-Byte C++ / HLSL Layout Parity Assertions
        // ====================================================================
        static_assert(std::is_standard_layout_v<FrameConstants>, "FrameConstants must be standard layout");
        static_assert(sizeof(DrawIndexedIndirectArgs)   == 20,  "DrawIndexedIndirectArgs must match D3D12 (20B)");
        static_assert(sizeof(DrawInstancedIndirectArgs) == 16,  "DrawInstancedIndirectArgs must match D3D12 (16B)");
        static_assert(sizeof(DispatchIndirectArgs)      == 12,  "DispatchIndirectArgs must match D3D12 (12B)");

        static_assert(sizeof(FrameConstants) == 720, "FrameConstants size must be 720 bytes");
        static_assert(offsetof(FrameConstants, viewMatrix)                  == 0);
        static_assert(offsetof(FrameConstants, projMatrix)                  == 64);
        static_assert(offsetof(FrameConstants, viewProjMatrix)              == 128);
        static_assert(offsetof(FrameConstants, unjitteredViewProjMatrix)    == 192);
        static_assert(offsetof(FrameConstants, prevUnjitteredViewProjMatrix)== 256);
        static_assert(offsetof(FrameConstants, invProjMatrix)               == 320);
        static_assert(offsetof(FrameConstants, invViewProjMatrix)           == 384);
        static_assert(offsetof(FrameConstants, prevReprojMatrix)            == 448);
        static_assert(offsetof(FrameConstants, cameraWorldPos)              == 512);
        static_assert(offsetof(FrameConstants, deltaTime)                   == 524);
        static_assert(offsetof(FrameConstants, cameraRelativeOrigin)        == 528);
        static_assert(offsetof(FrameConstants, prevCameraOriginDelta)       == 544);
        static_assert(offsetof(FrameConstants, windDirection)               == 560);
        static_assert(offsetof(FrameConstants, windGustParams)              == 576);
        static_assert(offsetof(FrameConstants, viewportSize)                == 592);
        static_assert(offsetof(FrameConstants, renderScaleAndCurrJitter)    == 608);
        static_assert(offsetof(FrameConstants, cameraNearFarAndPrevJitter)  == 624);
        static_assert(offsetof(FrameConstants, hiZDimensions)               == 640);
        static_assert(offsetof(FrameConstants, instanceCount)               == 656);
        static_assert(offsetof(FrameConstants, sunDirectionAndIntensity)    == 672);
        static_assert(offsetof(FrameConstants, sunColorAndAmbientIntensity) == 688);
        static_assert(offsetof(FrameConstants, snowClipmapOriginAndScale)   == 704);

        static_assert(sizeof(DeformCollider) == 96, "DeformCollider size must be 96 bytes");
        static_assert(offsetof(DeformCollider, currWorldPos)     == 0);
        static_assert(offsetof(DeformCollider, prevWorldPos)     == 16);
        static_assert(offsetof(DeformCollider, currRotationQuat) == 32);
        static_assert(offsetof(DeformCollider, prevRotationQuat) == 48);
        static_assert(offsetof(DeformCollider, obbHalfExtents)   == 64);
        static_assert(offsetof(DeformCollider, pressure)         == 80);

        static_assert(sizeof(Particle) == 48, "Particle size must be 48 bytes");
        static_assert(offsetof(Particle, position) == 0);
        static_assert(offsetof(Particle, age)      == 12);
        static_assert(offsetof(Particle, velocity) == 16);
        static_assert(offsetof(Particle, lifetime) == 28);
        static_assert(offsetof(Particle, size)     == 32);
        static_assert(offsetof(Particle, flags)    == 40);

        static_assert(sizeof(InstanceData) == 160, "InstanceData size must be 160 bytes");
        static_assert(offsetof(InstanceData, worldRow0)               == 0);
        static_assert(offsetof(InstanceData, prevWorldRow0)           == 48);
        static_assert(offsetof(InstanceData, localBoundsCenter)       == 96);
        static_assert(offsetof(InstanceData, localBoundsExtents)      == 112);
        static_assert(offsetof(InstanceData, materialId)              == 124);
        static_assert(offsetof(InstanceData, lod0MeshIndex)           == 128);
        static_assert(offsetof(InstanceData, lodScreenSizeThresholds) == 144);

        static_assert(sizeof(MeshLodDescriptor)           == 32,  "MeshLodDescriptor size must be 32 bytes");
        static_assert(sizeof(VisibleInstanceRef)          == 16,  "VisibleInstanceRef size must be 16 bytes");
        static_assert(sizeof(SnowDeformPassConstants)     == 64,  "SnowDeformPassConstants size must be 64 bytes");
        static_assert(sizeof(ParticlePassConstants)       == 96,  "ParticlePassConstants size must be 96 bytes");
        static_assert(sizeof(VegetationVertex)            == 80,  "VegetationVertex size must be 80 bytes");
        static_assert(sizeof(VegetationInstanceWindData)  == 48,  "VegetationInstanceWindData size must be 48 bytes");
        static_assert(sizeof(VegetationWindPassConstants) == 32,  "VegetationWindPassConstants size must be 32 bytes");
        static_assert(sizeof(HiZPassConstants)            == 32,  "HiZPassConstants size must be 32 bytes");
        static_assert(sizeof(CullingPassConstants)        == 128, "CullingPassConstants size must be 128 bytes");
        static_assert(sizeof(MaterialConstants)           == 64,  "MaterialConstants size must be 64 bytes");
        static_assert(sizeof(PunctualLight)               == 64,  "PunctualLight size must be 64 bytes");
        static_assert(sizeof(DeferredLightingConstants)   == 64,  "DeferredLightingConstants size must be 64 bytes");
    } // namespace RuntimeCore::ShaderInterop
#endif // __cplusplus

#endif // RUNTIMECORE_SHARED_TYPES_HLSLI
