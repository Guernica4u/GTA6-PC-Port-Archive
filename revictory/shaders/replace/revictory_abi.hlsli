// ReVIctory Host Shader ABI Helpers (SM 6.6)
#ifndef REVICTORY_ABI_HLSLI
#define REVICTORY_ABI_HLSLI

#ifndef REVICTORY_VIEW_LIMIT
#define REVICTORY_VIEW_LIMIT 2097151u
#endif

#ifndef REVICTORY_RAW_TWINS
#define REVICTORY_RAW_TWINS 2097152u
#endif

inline uint rv_table_slot(uint table_ud_bytes, uint byte_offset) {
    return min((table_ud_bytes + byte_offset) >> 5u, REVICTORY_VIEW_LIMIT);
}

inline uint rv_raw_slot(uint slot) {
    return min(slot, REVICTORY_VIEW_LIMIT) + REVICTORY_RAW_TWINS;
}

inline uint rv_table_raw_slot(uint table_ud_bytes, uint byte_offset) {
    return rv_raw_slot(rv_table_slot(table_ud_bytes, byte_offset));
}

inline uint rv_sampler_slot(uint sampler_table_ud_bytes, uint byte_offset) {
    return (sampler_table_ud_bytes + byte_offset) >> 4u;
}

#endif // REVICTORY_ABI_HLSLI
