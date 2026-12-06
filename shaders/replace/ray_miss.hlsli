// ray_miss.hlsli: every host ray query of a replacement as a miss, for a host GPU below
// ray-tracing tier 1.1 (GTX 10 and 16 series: tier 1.0, no inline ray queries). The build
// (apps/larp/build.rs) compiles each replacement that traces a second time with this file
// before it, into shader-replace/ray-miss; crates/larp-gpu/src/shader_replace.rs picks those.
//
// A miss is what a title view with no host structure already gives (README, "Ray tracing").
// The getters' values are never read: a replacement reads them only of a candidate or a hit.
#ifndef LARP_RAY_MISS
#define LARP_RAY_MISS 1
template<uint F> struct MissQuery {
  void TraceRayInline(RaytracingAccelerationStructure s, uint f, uint m, RayDesc r) {}
  bool Proceed() { return false; }
  void Abort() {}
  void CommitNonOpaqueTriangleHit() {}
  uint CommittedStatus() { return COMMITTED_NOTHING; }
  uint CandidateType() { return CANDIDATE_NON_OPAQUE_TRIANGLE; }
  float CommittedRayT() { return 0; }
  float CandidateTriangleRayT() { return 0; }
  float2 CommittedTriangleBarycentrics() { return 0; }
  float2 CandidateTriangleBarycentrics() { return 0; }
  bool CommittedTriangleFrontFace() { return true; }
  bool CandidateTriangleFrontFace() { return true; }
  uint CommittedGeometryIndex() { return 0; }
  uint CandidateGeometryIndex() { return 0; }
  uint CommittedPrimitiveIndex() { return 0; }
  uint CandidatePrimitiveIndex() { return 0; }
  uint CommittedInstanceIndex() { return 0; }
  uint CommittedInstanceID() { return 0; }
  uint CandidateInstanceID() { return 0; }
  uint CommittedInstanceContributionToHitGroupIndex() { return 0; }
  uint CandidateInstanceContributionToHitGroupIndex() { return 0; }
  float3x4 CommittedObjectToWorld3x4() { return (float3x4)0; }
};
#define RayQuery MissQuery
#endif
