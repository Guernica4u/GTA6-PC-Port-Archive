// The player's vehicle, for frame generation
// (crates/victory-gpu/src/framegen/vehicle.rs).
//
// The title's stencil (depth plane 1) gives every vehicle the same class:
// 0x42 a vehicle's body, 0x41 a person (drivers, pedestrians), 0x40 on its
// own other loose objects (signs, poles, gantries, a pickup's bed). No stencil
// value is the player's alone, in this or the title's other stencils, so
// the stencil class is ANDed with what is true of the player's vehicle only:
//
//   candidate = body(s) && still(motion) && inWindow(pixel)
//   seed = candidate && about as far from us as the candidate nearest the
//          anchor on screen
//   mark = seed, spread over vehicle(s) runs with no depth jump
//
// body: (s & SeedMask) == SeedValue, a vehicle body; vehicle: s & StencilBits.
// still: moves at most StillPx between real frames (the chase camera keeps
// the vehicle still on screen; traffic at the vanishing point is still too).
// inWindow: the chase camera's vehicle, the middle of the lower screen.
// When the vehicle is stopped, the traffic beside it is still too, and may be nearer:
// so the candidate nearest on screen to Anchor, where the chase camera
// holds the vehicle, picks the vehicle (CSNearest), and the candidates within
// AnchorReach of Anchor about as far from us as it (SeedDepthRatio) seed
// it: all the pieces of a small boat or a scooter, which the spread alone
// does not join across their outlines. On foot a vehicle further off than
// AnchorReach is not ours.
//
// CSRows and CSColumns, run four times in turn, spread the mark over every run
// of vehicle pixels in a row or column that touches it: the far end of a
// yawing vehicle, its driver, a pickup's bed. A run ends where the depth jumps
// (JumpRatio), so another vehicle, a person or a pole touching it on screen
// is not joined to it: a surface changes in depth by under 1% a pixel, the step
// from one vehicle's outline to another behind it by more.
//
// CSField: the distortion field FSR 3 frame generation reads, whose x and y
// offset its lookups by whole pixels. x: how near the vehicle, 1 on it, falling
// toward 0 FeatherPx away; at most half a pixel, so no lookup moves; y: 0.
// The patched disocclusion pass reads it (patches/fsr3-vehicle-mask.patch).
Texture2D<uint2> Stencil : register(t0);
Texture2D<float2> Motion : register(t1);
Texture2D<float> Depth : register(t2);
Texture2D<uint> Marked : register(t3);
RWTexture2D<uint> Mark : register(u0);
RWTexture2D<float2> Field : register(u1);
// [0]: the candidate nearest Anchor, packed (Pack), complemented so that
// zeroed is none.
RWTexture2D<uint> Nearest : register(u2);

cbuffer Settings : register(b0)
{
    float2 MotionScale;   // to render pixels
    uint StencilBits;     // the stencil bits of anything a vehicle is made of
    uint SeedMask;        // (stencil & SeedMask) == SeedValue: a vehicle's body
    uint SeedValue;
    uint DepthInverted;   // 1: depth 1 is near
}

#define ROOT "DescriptorTable(SRV(t0, numDescriptors = 4), UAV(u0, numDescriptors = 3)), RootConstants(num32BitConstants = 6, b0)"

static const float FeatherPx = 24.0f;
// The most a vehicle pixel may move between real frames, in render pixels: in
// two captures the player's vehicle moved 0.7-2.7 px, traffic 9 px and more.
static const float StillPx = 4.0f;
static const int Rings = 6;
// The seed window, in fractions of the screen: left, top, right, bottom.
static const float4 Window = float4(0.2f, 0.35f, 0.8f, 1.0f);
// Where the chase camera holds the vehicle, in fractions of the screen.
static const float2 Anchor = float2(0.5f, 0.75f);
// Seeds: candidates within this ratio of distance from us of the nearest
// to Anchor.
static const float SeedDepthRatio = 1.25f;
// No seed further from Anchor than this, in fractions of the screen's
// height: the chase camera's vehicle covers Anchor; on foot the character
// stands there, never a seed, and a vehicle further off is not ours.
static const float AnchorReach = 0.15f;
// Neighbours further apart in distance than this ratio are not joined.
static const float JumpRatio = 1.04f;

uint2 Size()
{
    uint2 size;
    Mark.GetDimensions(size.x, size.y);
    return size;
}

uint StencilAt(int2 pixel)
{
    return Stencil.Load(int3(pixel, 0)).g;
}

bool Vehicle(int2 pixel)
{
    return (StencilAt(pixel) & StencilBits) != 0;
}

bool Body(int2 pixel)
{
    return (StencilAt(pixel) & SeedMask) == SeedValue;
}

// Proportional to 1 / distance with either depth direction (a far plane
// far away): only ratios of it are used, so no planes are needed.
float Nearness(int2 pixel)
{
    const float z = Depth.Load(int3(pixel, 0));
    return max(DepthInverted != 0 ? z : 1.0f - z, 1e-12f);
}

bool Joined(float a, float b)
{
    return max(a, b) <= min(a, b) * JumpRatio;
}

bool Still(int2 pixel, uint2 size)
{
    uint2 motionSize;
    Motion.GetDimensions(motionSize.x, motionSize.y);
    const uint2 motionPixel = min(uint2((float2(pixel) + 0.5f) * float2(motionSize) / float2(size)), motionSize - 1);
    const float2 motion = Motion.Load(int3(motionPixel, 0)) * MotionScale;
    return dot(motion, motion) <= StillPx * StillPx;
}

bool InWindow(uint2 pixel, uint2 size)
{
    const float2 at = (float2(pixel) + 0.5f) / float2(size);
    return all(at >= Window.xy) && all(at <= Window.zw);
}

float FromAnchor(uint2 pixel, uint2 size)
{
    return length(float2(pixel) + 0.5f - Anchor * float2(size));
}

bool Candidate(uint2 pixel, uint2 size)
{
    return InWindow(pixel, size) && FromAnchor(pixel, size) <= AnchorReach * float(size.y)
        && Body(int2(pixel)) && Still(int2(pixel), size);
}

// High 12 bits: the screen distance from Anchor in whole pixels (at most
// 4095). Low 20 bits: the top of the nearness's float bits (its sign is 0).
// So packed values order by the distance first.
uint Pack(uint2 pixel, uint2 size)
{
    const uint distance = min(uint(round(FromAnchor(pixel, size))), 4095u);
    return (distance << 20) | (asuint(Nearness(int2(pixel))) >> 11);
}

float PackedNearness(uint packed)
{
    return asfloat((packed & 0xfffffu) << 11);
}

groupshared uint GroupNearest;

[RootSignature(ROOT)]
[numthreads(8, 8, 1)]
void CSNearest(uint2 pixel : SV_DispatchThreadID, uint t : SV_GroupIndex)
{
    if (t == 0)
        GroupNearest = 0;
    GroupMemoryBarrierWithGroupSync();
    const uint2 size = Size();
    if (all(pixel < size) && Candidate(pixel, size))
    {
        // The nearest, the largest complement.
        uint ignored;
        InterlockedMax(GroupNearest, ~Pack(pixel, size), ignored);
    }
    GroupMemoryBarrierWithGroupSync();
    if (t == 0 && GroupNearest != 0)
    {
        uint ignored;
        InterlockedMax(Nearest[uint2(0, 0)], GroupNearest, ignored);
    }
}

[RootSignature(ROOT)]
[numthreads(8, 8, 1)]
void CSMark(uint2 pixel : SV_DispatchThreadID)
{
    const uint2 size = Size();
    if (any(pixel >= size))
        return;
    const uint nearest = Nearest[uint2(0, 0)];
    bool seed = false;
    if (nearest != 0 && Candidate(pixel, size))
    {
        const float a = Nearness(int2(pixel));
        const float b = PackedNearness(~nearest);
        seed = max(a, b) <= min(a, b) * SeedDepthRatio;
    }
    Mark[pixel] = seed ? 1u : 0u;
}

// One row or column per group of 1024 threads, each taking up to 4 pixels
// in a row (lines of at most 4096). A vehicle run's start is the running
// maximum of the starts before a pixel; a marked pixel flags its run.
static const uint LineThreads = 1024;
static const uint PerThread = 4;
groupshared int Carry[LineThreads];
groupshared uint Runs[LineThreads * PerThread / 32];

int2 LinePixel(bool rows, uint lineIndex, uint i)
{
    return rows ? int2(i, lineIndex) : int2(lineIndex, i);
}

void Spread(bool rows, uint lineIndex, uint t)
{
    const uint2 size = Size();
    const uint length = min(rows ? size.x : size.y, LineThreads * PerThread);
    int start[PerThread];
    bool vehicle[PerThread];
    int run = -1;
    // The pixel before this thread's first: whether a vehicle, its nearness.
    const uint first = t * PerThread;
    bool before = first > 0 && first - 1 < length && Vehicle(LinePixel(rows, lineIndex, first - 1));
    float beforeNear = before ? Nearness(LinePixel(rows, lineIndex, first - 1)) : 0.0f;
    for (uint k = 0; k < PerThread; ++k)
    {
        const uint i = first + k;
        vehicle[k] = i < length && Vehicle(LinePixel(rows, lineIndex, i));
        const float near = vehicle[k] ? Nearness(LinePixel(rows, lineIndex, i)) : 0.0f;
        if (vehicle[k] && (!before || !Joined(near, beforeNear)))
            run = int(i);
        start[k] = run;
        before = vehicle[k];
        beforeNear = near;
    }
    if (t < LineThreads * PerThread / 32)
        Runs[t] = 0;
    Carry[t] = run;
    GroupMemoryBarrierWithGroupSync();
    for (uint offset = 1; offset < LineThreads; offset <<= 1)
    {
        const int earlier = t >= offset ? Carry[t - offset] : -1;
        GroupMemoryBarrierWithGroupSync();
        Carry[t] = max(Carry[t], earlier);
        GroupMemoryBarrierWithGroupSync();
    }
    const int carried = t > 0 ? Carry[t - 1] : -1;
    for (uint m = 0; m < PerThread; ++m)
    {
        start[m] = max(start[m], carried);
        const uint i = first + m;
        if (vehicle[m] && Mark[LinePixel(rows, lineIndex, i)] != 0)
        {
            uint ignored;
            InterlockedOr(Runs[uint(start[m]) >> 5], 1u << (uint(start[m]) & 31), ignored);
        }
    }
    GroupMemoryBarrierWithGroupSync();
    for (uint n = 0; n < PerThread; ++n)
    {
        const uint i = first + n;
        if (vehicle[n] && ((Runs[uint(start[n]) >> 5] >> (uint(start[n]) & 31)) & 1) != 0)
            Mark[LinePixel(rows, lineIndex, i)] = 1u;
    }
}

[RootSignature(ROOT)]
[numthreads(1024, 1, 1)]
void CSRows(uint3 group : SV_GroupID, uint t : SV_GroupIndex)
{
    Spread(true, group.x, t);
}

[RootSignature(ROOT)]
[numthreads(1024, 1, 1)]
void CSColumns(uint3 group : SV_GroupID, uint t : SV_GroupIndex)
{
    Spread(false, group.x, t);
}

[RootSignature(ROOT)]
[numthreads(8, 8, 1)]
void CSField(uint2 pixel : SV_DispatchThreadID)
{
    uint2 size;
    Field.GetDimensions(size.x, size.y);
    // The next frame's CSNearest starts from none.
    if (all(pixel == 0))
        Nearest[uint2(0, 0)] = 0;
    if (any(pixel >= size))
        return;
    float near = Marked.Load(int3(pixel, 0)) != 0 ? 1.0f : 0.0f;
    // Else the nearest ring, of 16 directions, that reaches the vehicle.
    for (int ring = 1; ring <= Rings && near == 0.0f; ++ring)
    {
        const float radius = FeatherPx * ring / Rings;
        for (int k = 0; k < 16; ++k)
        {
            float s, c;
            sincos(k * (6.28318530718f / 16.0f), s, c);
            const int2 at = int2(pixel) + int2(round(float2(c, s) * radius));
            if (all(at >= 0) && all(at < int2(size)) && Marked.Load(int3(at, 0)) != 0)
            {
                // Nearness: 0.99 at the first ring (1 is the vehicle itself),
                // falling toward 0 at FeatherPx; 0 past it.
                near = 0.99f * (1.0f - float(ring - 1) / Rings);
                break;
            }
        }
    }
    // Under half a pixel of offset: x * size < 1 on both axes.
    const float unit = 0.5f / float(max(size.x, size.y));
    Field[pixel] = float2(near * unit, 0.0f);
}
