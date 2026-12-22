/* Curated Bucket #1 C11 + ARM64 NEON kernels for libsims_guest.so (M6).
 * Strictly Bucket #1 entries from docs/POST_M4_HOOK_CATALOG.md (zero Bucket #2 scalar bloat).
 * Compiled at -O3 -mcpu=cortex-a35 -march=armv8-a -mno-outline-atomics -Wall -Wextra -Werror (0 LSE). */
#include "guest_rt.h"
#include <math.h>
#include <string.h>
#if defined(__aarch64__)
#include <arm_neon.h>
#endif

#if defined(__GNUC__) || defined(__clang__)
#define KERN_INLINE static inline __attribute__((unused))
#else
#define KERN_INLINE static inline
#endif

/* Verified Sims.exe Complete Collection static table VAs */
#define KERN_ALPHA_VA       0x6e5c0cu
#define KERN_SOURCE_VA      0x6e5c4cu
#define KERN_PREV_VA        0x6e5d0cu
#define KERN_BLEND_VA       0x6e5e5cu
#define KERN_DATA_BYTES     (KERN_BLEND_VA + 32768u - KERN_ALPHA_VA)
#define KERN_LIT_SHIFT_VA   0x006c66ecu
#define KERN_LIT_TABLES_VA  0x006edef8u
#define KERN_LIT_TABLES_LEN 0x000012a0u
#define CNT_ROT_TABLE_VA    0x006de81cu
#define CNT_ROT_TABLE_LEN   0x00006000u
#define GEOM_XFORM_VA             0x6f76bcu
#define GEOM_PACODE_SRC_STRIDE_VA 0x6d200cu
#define GEOM_PACODE_DST_STRIDE_VA 0x6d2010u
#define GEOM_PACODE_MODE_VA       0x6d2008u
#define GEOM_PACODE_MAT_FN_VA     0x6d2030u
#define GEOM_PACODE_STATE_VA      0x6d21bcu
#define GEOM_PACODE_FLAG_VA       0x6d21d4u
#define SPAN_COLOR_PITCH    0x6f0bbcu
#define SPAN_COLOR_BASE     0x6f0bccu
#define SPAN_Z_BASE         0x6f0bd0u
#define SPAN_Z_PITCH        0x6f0bd4u
#define SPAN_CLIP_TOP       0x6f0bc0u
#define SPAN_CLIP_LEFT      0x6f0bc2u
#define SPAN_CLIP_BOTTOM    0x6f0bc4u
#define SPAN_CLIP_WIDTH     0x6f0bc6u
#define SPAN_BLEND_VA       0x6e5e5cu
#define SPAN_BLEND_LEN      32768u
#define SPAN_MASK_LUT       0x668440u
#define SPAN_MASK_LEN       256u
#define SPAN_SHADOW_LUT     0x6edef8u
#define SPAN_SHADOW_LEN     0x12a0u
#define SPAN_G_SHIFT_VA     0x6c66ecu

KERN_INLINE int kern_within(const GuestCpu *cpu, uint32_t addr, uint32_t len) {
    if (cpu->mem_size == 0ull) return addr >= 0x10000u;
    return addr >= 0x10000u && ((uint64_t)addr + (uint64_t)len) <= cpu->mem_size;
}

KERN_INLINE int kern_disjoint(uint32_t a, uint32_t alen, uint32_t b, uint32_t blen) {
    uint64_t a_end = (uint64_t)a + (uint64_t)alen;
    uint64_t b_end = (uint64_t)b + (uint64_t)blen;
    return a_end <= (uint64_t)b || b_end <= (uint64_t)a;
}

KERN_INLINE int kern_plane_bounds(
    uint32_t base, int32_t pitch, uint32_t row_bytes, uint32_t height, uint64_t mem_len,
    uint32_t *out_min, uint32_t *out_len
) {
    if (height == 0u || row_bytes == 0u) {
        *out_min = base;
        *out_len = 0u;
        return 1;
    }
    int64_t first = (int64_t)base;
    int64_t last = first + (int64_t)(height - 1u) * (int64_t)pitch;
    int64_t min_addr = (first < last) ? first : last;
    int64_t max_end = ((first > last) ? first : last) + (int64_t)row_bytes;
    int64_t min_allowed = 0x10000LL;
    if (min_addr < min_allowed || max_end < min_addr || (mem_len != 0ull && (uint64_t)max_end > mem_len)) {
        return 0;
    }
    *out_min = (uint32_t)min_addr;
    *out_len = (uint32_t)(max_end - min_addr);
    return 1;
}

KERN_INLINE uint8_t kern_r8(const uint8_t *mem, uint32_t addr) { return mem[(uintptr_t)addr]; }
KERN_INLINE uint16_t kern_r16(const uint8_t *mem, uint32_t addr) { uint16_t v; __builtin_memcpy(&v, mem + (uintptr_t)addr, 2); return v; }
KERN_INLINE uint32_t kern_r32(const uint8_t *mem, uint32_t addr) { uint32_t v; __builtin_memcpy(&v, mem + (uintptr_t)addr, 4); return v; }
KERN_INLINE float kern_rf32(const uint8_t *mem, uint32_t addr) { float v; __builtin_memcpy(&v, mem + (uintptr_t)addr, 4); return v; }
KERN_INLINE double kern_rf64(const uint8_t *mem, uint32_t addr) { double v; __builtin_memcpy(&v, mem + (uintptr_t)addr, 8); return v; }
KERN_INLINE void kern_w8(uint8_t *mem, uint32_t addr, uint8_t v) { mem[(uintptr_t)addr] = v; }
KERN_INLINE void kern_w16(uint8_t *mem, uint32_t addr, uint16_t v) { __builtin_memcpy(mem + (uintptr_t)addr, &v, 2); }
KERN_INLINE void kern_w32(uint8_t *mem, uint32_t addr, uint32_t v) { __builtin_memcpy(mem + (uintptr_t)addr, &v, 4); }
KERN_INLINE void kern_wf32(uint8_t *mem, uint32_t addr, float v) { __builtin_memcpy(mem + (uintptr_t)addr, &v, 4); }
KERN_INLINE void kern_wf64(uint8_t *mem, uint32_t addr, double v) { __builtin_memcpy(mem + (uintptr_t)addr, &v, 8); }

KERN_INLINE void kern_fill_u16_span(uint8_t *dst, uint32_t count, uint16_t color) {
    uint32_t i = 0u;
#if defined(__aarch64__)
    if (count >= 8u) {
        uint16x8_t v = vdupq_n_u16(color);
        for (; i + 8u <= count; i += 8u) {
            vst1q_u8(dst + (size_t)i * 2u, vreinterpretq_u8_u16(v));
        }
    }
#endif
    uint32_t pair = (uint32_t)color | ((uint32_t)color << 16);
    for (; i + 2u <= count; i += 2u) {
        __builtin_memcpy(dst + (size_t)i * 2u, &pair, 4);
    }
    if (i < count) {
        __builtin_memcpy(dst + (size_t)i * 2u, &color, 2);
    }
}

KERN_INLINE uint32_t kern_blend_channels(
    const uint8_t *blend_ptr, uint32_t a, uint32_t b, uint32_t t1,
    uint32_t *out_a, uint32_t *out_b, uint32_t *out_t2
) {
    uint32_t t2 = (((a >> 11) & 31u) + t1) << 5;
    uint32_t r = (uint32_t)blend_ptr[t2 + ((b >> 11) & 31u)];
    uint32_t g_row = (((a >> 6) & 31u) + t1) << 5;
    uint32_t g = (uint32_t)blend_ptr[g_row + ((b >> 6) & 31u)];
    uint32_t b_row = ((a & 31u) + t1) << 5;
    uint32_t ob = b & 31u;
    uint32_t oa = (uint32_t)blend_ptr[b_row + ob];
    *out_a = oa;
    *out_b = ob;
    *out_t2 = t2;
    return (((r << 5) | g) << 6) | oa;
}

/* === Bucket 1B: StringHash + Ftol === */
SIMS_HIDDEN int rt_hook_string_hash_005b8dba(GuestCpu *cpu, uint8_t *mem, uint32_t entry_va) {
    (void)entry_va;
    /* Match Sims.exe 0x005b8dba (57-byte signed-byte Jenkins one-at-a-time hash).
       Fall back to pure recompiled C if the string exceeds 4096 bytes or hits OOB
       under SIMS_MEM_CHECKED so checkpoints and fault registers remain exact. */
    uint32_t sp = cpu->regs[4];
#if SIMS_MEM_CHECKED
    if ((uint64_t)sp + 8ULL > cpu->mem_size) return 0;
#endif
    uint32_t ret_va = mem_r32(cpu, mem, sp);
    uint32_t p = mem_r32(cpu, mem, (uint32_t)(sp + 4u));
    if (SIMS_UNLIKELY(cpu->abort_flag != 0u)) return 1;

    uint32_t h = 0u;
    uint32_t cur = p;
    uint32_t b = 0u;
    for (uint32_t i = 0u; i < 4096u; i++) {
#if SIMS_MEM_CHECKED
        if ((uint64_t)cur + 1ULL > cpu->mem_size) return 0;
#endif
        b = mem_r8(cpu, mem, cur);
        if (b == 0u) break;
        h = (uint32_t)(h + (uint32_t)(int32_t)(int8_t)b);
        h = (uint32_t)(h * 0x00000401u);
        h ^= (h >> 6);
        cur = (uint32_t)(cur + 1u);
    }
    if (b != 0u) return 0; /* >4096 bytes without NUL: let pure C run with checkpoints */

    uint32_t ecx = (uint32_t)(h + (h * 8u));
    uint32_t eax = ecx ^ (ecx >> 11);
    int64_t prod = (int64_t)(int32_t)eax * (int64_t)0x00008001;
    uint32_t res = (uint32_t)(uint64_t)prod;

    uint32_t cf_of = (prod != (int64_t)(int32_t)res) ? 1u : 0u;
    uint32_t zf = (res == 0u) ? 0x40u : 0u;
    uint32_t sf = (res >> 31) ? 0x80u : 0u;
    uint32_t pf = rt_get_pf(res & 0xffu) ? 0x4u : 0u;
    uint32_t flags = (cpu->regs[8] & ~0x8d5u) | cf_of | pf | zf | sf | (cf_of << 11);

    cpu->regs[0] = res;
    cpu->regs[1] = ecx;
    cpu->regs[2] = cur;
    cpu->regs[4] = (uint32_t)(sp + 4u);
    cpu->regs[8] = flags;
    cpu->regs[14] = ret_va;
    return 1;
}

SIMS_HIDDEN int rt_hook_ftol_0063604c(GuestCpu *cpu, uint8_t *mem, uint32_t entry_va) {
    (void)mem; (void)entry_va;
    uint32_t ret_va = mem_r32(cpu, mem, cpu->regs[4]);
    if (SIMS_UNLIKELY(cpu->abort_flag != 0u)) return 1;
    rt_ftol(cpu);
    cpu->regs[4] += 4u;
    cpu->regs[14] = ret_va;
    return 1;
}

/* === Bucket 1C: 2D Compositors, RLE8 & Alpha Blit === */
KERN_INLINE uint16_t kern_blend_555_px(
    const uint8_t *blend_ptr, uint32_t src_px, uint32_t dst_px, uint32_t alpha5
) {
    uint32_t base = alpha5 << 5;
    uint32_t r = (uint32_t)blend_ptr[((((src_px >> 10) & 31u) + base) << 5) + ((dst_px >> 10) & 31u)];
    uint32_t g = (uint32_t)blend_ptr[((((src_px >> 5) & 31u) + base) << 5) + ((dst_px >> 5) & 31u)];
    uint32_t b = (uint32_t)blend_ptr[(((src_px & 31u) + base) << 5) + (dst_px & 31u)];
    return (uint16_t)((r << 10) | (g << 5) | b);
}

KERN_INLINE uint16_t kern_lit_rgb_00438f12(
    const uint8_t *SIMS_RESTRICT mem, uint32_t rgb24, uint32_t light_u8
) {
    uint32_t shift_g = (uint32_t)mem[(uintptr_t)KERN_LIT_SHIFT_VA] & 31u;
    uint32_t l5 = (light_u8 & 0xffu) >> 3;
    uint32_t g_in = ((rgb24 >> 8) & 0xffu) >> shift_g;
    uint32_t r_in = (rgb24 >> 19) & 0x1fu;
    uint32_t b_in = (rgb24 >> 3) & 0x1fu;
    uint32_t g_lu = (uint32_t)mem[(uintptr_t)(0x006ee2f8u + (l5 << 6) + g_in)];
    uint32_t r_lu = (uint32_t)mem[(uintptr_t)(0x006eeaf8u + (l5 << 5) + r_in)];
    uint32_t b_lu = (uint32_t)mem[(uintptr_t)(0x006edef8u + (l5 << 5) + b_in)];
    uint16_t g_px = kern_r16(mem, 0x006eef18u + (g_lu << 1));
    uint16_t r_px = kern_r16(mem, 0x006eef98u + (r_lu << 1));
    uint16_t b_px = (uint16_t)mem[(uintptr_t)(0x006eeef8u + b_lu)];
    return (uint16_t)(g_px | r_px | b_px);
}

SIMS_HIDDEN int rt_hook_rle8_00606395(
    GuestCpu *SIMS_RESTRICT cpu, uint8_t *SIMS_RESTRICT mem
) {
    uint32_t ebp = cpu->regs[5];
    uint32_t ebx = cpu->regs[3];
    uint32_t edi = cpu->regs[7];
    if (ebp < 0x28u || !kern_within(cpu, ebp - 0x28u, 0x28u) || !kern_within(cpu, edi, 0x24u)) {
        return 0;
    }

    uint32_t compression = kern_r32(mem, edi + 0x1eu);
    if (compression != 1u) {
        /* Matches `cmp [edi+0x1e], 1; jne 0x6068ff` -> skip blit and jump straight to Unlock. */
        return 1;
    }

    uint8_t  clipped    = kern_r8(mem, ebp - 0x01u);
    uint32_t row_ptr    = kern_r32(mem, ebp - 0x08u);
    int32_t  clip_l     = (int32_t)kern_r32(mem, ebp - 0x0cu);
    int32_t  stride_px  = (int32_t)kern_r32(mem, ebp - 0x10u);
    uint32_t this_ptr   = kern_r32(mem, ebp - 0x14u);
    int32_t  clip_t     = (int32_t)kern_r32(mem, ebp - 0x18u);
    int32_t  clip_b     = (int32_t)kern_r32(mem, ebp - 0x1cu);
    int32_t  clip_r     = (int32_t)kern_r32(mem, ebp - 0x20u);
    uint32_t dst_origin = kern_r32(mem, ebp - 0x28u);

    if (!kern_within(cpu, this_ptr, 0x2cu)) {
        return 0;
    }
    uint32_t pal_ptr    = kern_r32(mem, this_ptr + 0x08u);
    int32_t  bmp_height = (int32_t)kern_r32(mem, this_ptr + 0x24u);
    uint32_t transp_idx = kern_r32(mem, this_ptr + 0x28u);
    if (!kern_within(cpu, pal_ptr, 1024u)) {
        return 0;
    }

    uint16_t pal[256];
    for (uint32_t i = 0u; i < 256u; i++) {
        pal[i] = kern_r16(mem, pal_ptr + (i * 4u));
    }

    uint32_t src = ebx;
    uint32_t stride_bytes = (uint32_t)stride_px * 2u;
    int has_transp = (transp_idx != 0xffffffffu);
    uint8_t transp_u8 = (uint8_t)transp_idx;
    uint32_t ops = 0u;

    if (clipped == 0u) {
        uint32_t cur_dst = row_ptr;
        for (;;) {
            ops++;
            if (ops > 1000000u || !kern_within(cpu, src, 2u)) {
                return 0;
            }
            uint8_t b0 = kern_r8(mem, src);
            uint8_t b1 = kern_r8(mem, src + 1u);
            src += 2u;

            if (b0 != 0u) {
                uint32_t n = (uint32_t)b0;
                uint32_t byte_len = n * 2u;
                if (!has_transp || b1 != transp_u8) {
                    if (!kern_within(cpu, cur_dst, byte_len)) {
                        return 0;
                    }
                    kern_fill_u16_span(mem + (uintptr_t)cur_dst, n, pal[b1]);
                }
                cur_dst += byte_len;
            } else if (b1 == 0u) {
                row_ptr += stride_bytes;
                cur_dst = row_ptr;
            } else if (b1 == 1u) {
                return 1;
            } else if (b1 == 2u) {
                if (!kern_within(cpu, src, 2u)) {
                    return 0;
                }
                int32_t dx = (int32_t)kern_r8(mem, src);
                int32_t dy = (int32_t)kern_r8(mem, src + 1u);
                src += 2u;
                uint32_t dy_px = (uint32_t)dy * (uint32_t)stride_px;
                cur_dst += ((uint32_t)dx + dy_px) * 2u;
                row_ptr += dy_px * 2u;
            } else {
                uint32_t n = (uint32_t)b1;
                uint32_t pad = n & 1u;
                if (!kern_within(cpu, src, n + pad) || !kern_within(cpu, cur_dst, n * 2u)) {
                    return 0;
                }
                const uint8_t *sp = mem + (uintptr_t)src;
                uint8_t *dp = mem + (uintptr_t)cur_dst;
                if (!has_transp) {
                    for (uint32_t i = 0u; i < n; i++) {
                        uint16_t c = pal[sp[i]];
                        __builtin_memcpy(dp + ((size_t)i * 2u), &c, 2);
                    }
                } else {
                    for (uint32_t i = 0u; i < n; i++) {
                        uint8_t idx = sp[i];
                        if (idx != transp_u8) {
                            uint16_t c = pal[idx];
                            __builtin_memcpy(dp + ((size_t)i * 2u), &c, 2);
                        }
                    }
                }
                src += n + pad;
                cur_dst += n * 2u;
            }
        }
    } else {
        int32_t x = 0;
        int32_t y = bmp_height - 1;
        uint32_t cur_dst = row_ptr;
        for (;;) {
            ops++;
            if (ops > 1000000u || !kern_within(cpu, src, 2u)) {
                return 0;
            }
            uint8_t b0 = kern_r8(mem, src);
            uint8_t b1 = kern_r8(mem, src + 1u);
            src += 2u;

            if (b0 != 0u) {
                int32_t n = (int32_t)(uint32_t)b0;
                if (y >= clip_t && y < clip_b) {
                    int32_t lo = (x > clip_l) ? x : clip_l;
                    int32_t end_x = x + n;
                    int32_t hi = (end_x < clip_r) ? end_x : clip_r;
                    if (lo < hi) {
                        uint32_t vis = (uint32_t)(hi - lo);
                        uint32_t byte_len = vis * 2u;
                        if (!has_transp || b1 != transp_u8) {
                            if (!kern_within(cpu, cur_dst, byte_len)) {
                                return 0;
                            }
                            kern_fill_u16_span(mem + (uintptr_t)cur_dst, vis, pal[b1]);
                        }
                        cur_dst += byte_len;
                    }
                }
                x += n;
            } else if (b1 == 0u) {
                if (y >= clip_t && y < clip_b) {
                    row_ptr += stride_bytes;
                    cur_dst = row_ptr;
                }
                y -= 1;
                x = 0;
            } else if (b1 == 1u) {
                return 1;
            } else if (b1 == 2u) {
                if (!kern_within(cpu, src, 2u)) {
                    return 0;
                }
                int32_t dx = (int32_t)kern_r8(mem, src);
                int32_t dy = (int32_t)kern_r8(mem, src + 1u);
                src += 2u;
                x += dx;
                y -= dy;
                if (y >= clip_t && y < clip_b) {
                    uint32_t row_off = ((uint32_t)y * (uint32_t)stride_px + (uint32_t)clip_l) * 2u;
                    row_ptr = dst_origin + row_off;
                    if (x >= clip_l && x < clip_r) {
                        cur_dst = row_ptr + (uint32_t)(x - clip_l) * 2u;
                    }
                }
            } else {
                int32_t n = (int32_t)(uint32_t)b1;
                uint32_t n_u = (uint32_t)b1;
                uint32_t pad = n_u & 1u;
                if (!kern_within(cpu, src, n_u + pad)) {
                    return 0;
                }
                if (y >= clip_t && y < clip_b) {
                    int32_t lo = (x > clip_l) ? x : clip_l;
                    int32_t end_x = x + n;
                    int32_t hi = (end_x < clip_r) ? end_x : clip_r;
                    if (lo < hi) {
                        uint32_t start_i = (uint32_t)(lo - x);
                        uint32_t vis = (uint32_t)(hi - lo);
                        uint32_t byte_len = vis * 2u;
                        if (!kern_within(cpu, cur_dst, byte_len)) {
                            return 0;
                        }
                        const uint8_t *sp = mem + (uintptr_t)src + (size_t)start_i;
                        uint8_t *dp = mem + (uintptr_t)cur_dst;
                        if (!has_transp) {
                            for (uint32_t i = 0u; i < vis; i++) {
                                uint16_t c = pal[sp[i]];
                                __builtin_memcpy(dp + ((size_t)i * 2u), &c, 2);
                            }
                        } else {
                            for (uint32_t i = 0u; i < vis; i++) {
                                uint8_t idx = sp[i];
                                if (idx != transp_u8) {
                                    uint16_t c = pal[idx];
                                    __builtin_memcpy(dp + ((size_t)i * 2u), &c, 2);
                                }
                            }
                        }
                        cur_dst += byte_len;
                    }
                }
                x += n;
                src += n_u + pad;
            }
        }
    }
}

SIMS_HIDDEN int rt_hook_compositor_00498830(
    GuestCpu *SIMS_RESTRICT cpu, uint8_t *SIMS_RESTRICT mem, uint32_t entry_va
) {
    (void)entry_va;
    uint32_t dst_base = cpu->regs[1];
    uint32_t src_base = cpu->regs[2];
    uint32_t esp = cpu->regs[4];
    if (!kern_within(cpu, esp, 0x20u) || !kern_within(cpu, KERN_BLEND_VA, 32768u)) {
        return 0;
    }

    uint32_t ret_addr    = kern_r32(mem, esp);
    uint32_t alpha_base  = kern_r32(mem, esp + 0x04u);
    int32_t  dst_pitch   = (int32_t)kern_r32(mem, esp + 0x08u);
    int32_t  src_pitch   = (int32_t)kern_r32(mem, esp + 0x0cu);
    int32_t  alpha_pitch = (int32_t)kern_r32(mem, esp + 0x10u);
    int32_t  width_i     = (int32_t)kern_r32(mem, esp + 0x14u);
    uint32_t height      = kern_r32(mem, esp + 0x18u);
    int32_t  alpha_bias  = (int32_t)kern_r32(mem, esp + 0x1cu);

    if (height == 0u) {
        cpu->regs[14] = ret_addr;
        cpu->regs[4] = esp + 0x20u;
        return 1;
    }
    if (width_i <= 0) {
        return 0;
    }
    uint32_t width = (uint32_t)width_i;
    if (width > (0xffffffffu / 2u)) {
        return 0;
    }
    uint32_t row_bytes_16 = width * 2u;

    uint32_t dst_min = 0u, dst_len = 0u;
    uint32_t src_min = 0u, src_len = 0u;
    uint32_t alp_min = 0u, alp_len = 0u;
    if (!kern_plane_bounds(dst_base, dst_pitch, row_bytes_16, height, cpu->mem_size, &dst_min, &dst_len)
        || !kern_plane_bounds(src_base, src_pitch, row_bytes_16, height, cpu->mem_size, &src_min, &src_len)
        || !kern_plane_bounds(alpha_base, alpha_pitch, width, height, cpu->mem_size, &alp_min, &alp_len)) {
        return 0;
    }
    if (!kern_disjoint(dst_min, dst_len, src_min, src_len)
        || !kern_disjoint(dst_min, dst_len, alp_min, alp_len)
        || !kern_disjoint(dst_min, dst_len, KERN_BLEND_VA, 32768u)) {
        return 0;
    }

    const uint8_t *blend_ptr = mem + (uintptr_t)KERN_BLEND_VA;
    uint32_t y = height;
    while (y > 0u) {
        y--;
        int64_t yi = (int64_t)(uint64_t)y;
        uint8_t *dst_row = mem + (uintptr_t)((int64_t)dst_base + yi * (int64_t)dst_pitch);
        const uint8_t *src_row = mem + (uintptr_t)((int64_t)src_base + yi * (int64_t)src_pitch);
        const uint8_t *alp_row = mem + (uintptr_t)((int64_t)alpha_base + yi * (int64_t)alpha_pitch);

        uint32_t x = 0u;
#if defined(__aarch64__)
        if (alpha_bias == 0) {
            while (x + 16u <= width) {
                uint8x16_t va = vld1q_u8(alp_row + x);
                if (vmaxvq_u8(va) <= 7u) {
                    x += 16u;
                    continue;
                }
                if (vminvq_u8(va) >= 248u) {
                    const uint8_t *sp = src_row + ((size_t)x * 2u);
                    uint8_t *dp = dst_row + ((size_t)x * 2u);
                    vst1q_u8(dp, vld1q_u8(sp));
                    vst1q_u8(dp + 16u, vld1q_u8(sp + 16u));
                    x += 16u;
                    continue;
                }
                uint32_t end = x + 16u;
                while (x < end) {
                    uint8_t a = alp_row[x];
                    if (a >= 248u) {
                        __builtin_memcpy(dst_row + ((size_t)x * 2u), src_row + ((size_t)x * 2u), 2);
                    } else if (a > 7u) {
                        uint16_t sv = 0u, dv = 0u;
                        __builtin_memcpy(&sv, src_row + ((size_t)x * 2u), 2);
                        __builtin_memcpy(&dv, dst_row + ((size_t)x * 2u), 2);
                        uint32_t oa = 0u, ob = 0u, ot2 = 0u;
                        uint16_t res = (uint16_t)kern_blend_channels(
                            blend_ptr, sv, dv, ((uint32_t)a >> 3) << 5, &oa, &ob, &ot2
                        );
                        __builtin_memcpy(dst_row + ((size_t)x * 2u), &res, 2);
                    }
                    x++;
                }
            }
        }
#endif
        while (x < width) {
            int32_t a = (int32_t)alp_row[x] + alpha_bias;
            if (a >= 248) {
                __builtin_memcpy(dst_row + ((size_t)x * 2u), src_row + ((size_t)x * 2u), 2);
            } else if (a > 7) {
                uint16_t sv = 0u, dv = 0u;
                __builtin_memcpy(&sv, src_row + ((size_t)x * 2u), 2);
                __builtin_memcpy(&dv, dst_row + ((size_t)x * 2u), 2);
                uint32_t oa = 0u, ob = 0u, ot2 = 0u;
                uint16_t res = (uint16_t)kern_blend_channels(
                    blend_ptr, sv, dv, (((uint32_t)a) >> 3) << 5, &oa, &ob, &ot2
                );
                __builtin_memcpy(dst_row + ((size_t)x * 2u), &res, 2);
            }
            x++;
        }
    }

    cpu->regs[14] = ret_addr;
    cpu->regs[4] = esp + 0x20u;
    return 1;
}

SIMS_HIDDEN int rt_hook_compositor_0049892f(
    GuestCpu *SIMS_RESTRICT cpu, uint8_t *SIMS_RESTRICT mem
) {
    uint32_t esi = cpu->regs[6];
    if (esi >= 64u || (esi & 1u) != 0u) {
        return 0;
    }
    uint32_t ebp = cpu->regs[5];
    if (ebp < 12u) {
        return 0;
    }
    uint32_t frame = ebp - 12u;
    if (!kern_within(cpu, KERN_ALPHA_VA, KERN_DATA_BYTES)
        || !kern_within(cpu, frame, 44u)
        || !kern_disjoint(frame, 44u, KERN_ALPHA_VA, KERN_DATA_BYTES)) {
        return 0;
    }

    uint32_t src_slot = ebp + 28u;
    uint32_t src = kern_r32(mem, src_slot);
    uint32_t dst_off = kern_r32(mem, ebp + 8u);
    uint32_t dst = src + dst_off;
    uint32_t bytes = ((64u - esi) >> 1) * 2u;

    if (!kern_within(cpu, src, bytes)
        || !kern_within(cpu, dst, bytes)
        || !kern_disjoint(src, bytes, frame, 44u)
        || !kern_disjoint(dst, bytes, frame, 44u)
        || !kern_disjoint(dst, bytes, KERN_ALPHA_VA, KERN_DATA_BYTES)
        || !kern_disjoint(dst, bytes, src, bytes)) {
        return 0;
    }

    const uint8_t *blend_ptr = mem + (uintptr_t)KERN_BLEND_VA;
    uint32_t idx = esi;
    uint32_t last_t1 = 0u, last_b = 0u, last_t2 = 0u, last_res = 0u;
    while (idx < 64u) {
        uint32_t alpha = (uint32_t)kern_r8(mem, KERN_ALPHA_VA + idx);
        uint32_t t1 = (alpha >> 3) << 5;
        uint32_t a = (uint32_t)kern_r16(mem, src);
        uint32_t b = (uint32_t)kern_r16(mem, KERN_PREV_VA + idx);
        uint32_t oa = 0u;
        uint32_t res = kern_blend_channels(blend_ptr, a, b, t1, &oa, &last_b, &last_t2);
        kern_w16(mem, dst, (uint16_t)res);
        last_t1 = t1;
        last_res = res;
        idx += 2u;
        src += 2u;
        dst += 2u;
    }

    kern_w32(mem, frame, last_t1);
    kern_w32(mem, src_slot, src);
    cpu->regs[0] = dst_off;
    cpu->regs[1] = src - 2u;
    cpu->regs[2] = last_b;
    cpu->regs[3] = last_t2;
    cpu->regs[7] = last_res;
    cpu->regs[6] = 64u;
    cpu->regs[8] = 0x44u;
    return 1;
}

SIMS_HIDDEN int rt_hook_compositor_004989ff(
    GuestCpu *SIMS_RESTRICT cpu, uint8_t *SIMS_RESTRICT mem
) {
    uint32_t esi = cpu->regs[6];
    if (esi >= 64u || (esi & 1u) != 0u) {
        return 0;
    }
    uint32_t ebp = cpu->regs[5];
    if (ebp < 40u) {
        return 0;
    }
    uint32_t frame = ebp - 40u;
    if (!kern_within(cpu, KERN_ALPHA_VA, KERN_DATA_BYTES)
        || !kern_within(cpu, frame, 72u)
        || !kern_disjoint(frame, 72u, KERN_ALPHA_VA, KERN_DATA_BYTES)) {
        return 0;
    }

    uint32_t bit_slot = ebp - 12u;
    uint32_t start_bit = esi >> 1;
    if (kern_r32(mem, bit_slot) != (1u << start_bit)) {
        return 0;
    }

    uint32_t mask = kern_r32(mem, ebp + 28u);
    uint32_t src_slot = ebp - 8u;
    uint32_t src_start = kern_r32(mem, src_slot);
    uint32_t dst_off = kern_r32(mem, ebp + 8u);
    uint32_t dst_start = src_start + dst_off;
    uint32_t bytes = 64u - esi;

    if (!kern_within(cpu, src_start, bytes)
        || !kern_within(cpu, dst_start, bytes)
        || !kern_disjoint(src_start, bytes, frame, 72u)
        || !kern_disjoint(dst_start, bytes, frame, 72u)
        || !kern_disjoint(dst_start, bytes, KERN_ALPHA_VA, KERN_DATA_BYTES)
        || !kern_disjoint(dst_start, bytes, src_start, bytes)) {
        return 0;
    }

    uint32_t active_mask = mask >> start_bit;
    uint32_t check_m = active_mask;
    while (check_m != 0u) {
        uint32_t rel = (uint32_t)__builtin_ctz(check_m);
        if ((uint32_t)kern_r16(mem, KERN_ALPHA_VA + esi + (rel << 1)) > 255u) {
            return 0;
        }
        check_m &= check_m - 1u;
    }

    if (active_mask != 0u) {
        const uint8_t *blend_ptr = mem + (uintptr_t)KERN_BLEND_VA;
        uint32_t m = active_mask;
        uint32_t last_t1 = 0u, last_b = 0u, last_t2 = 0u, last_res = 0u, last_src = 0u;
        while (m != 0u) {
            uint32_t rel = (uint32_t)__builtin_ctz(m);
            uint32_t off = rel << 1;
            uint32_t idx = esi + off;
            uint32_t alpha = (uint32_t)kern_r16(mem, KERN_ALPHA_VA + idx);
            uint32_t t1 = (alpha >> 3) << 5;
            uint32_t s_ptr = src_start + off;
            uint32_t a = (uint32_t)kern_r16(mem, s_ptr);
            uint32_t b = (uint32_t)kern_r16(mem, KERN_PREV_VA + idx);
            uint32_t oa = 0u;
            uint32_t res = kern_blend_channels(blend_ptr, a, b, t1, &oa, &last_b, &last_t2);
            kern_w16(mem, dst_start + off, (uint16_t)res);
            last_t1 = t1;
            last_res = res;
            last_src = s_ptr;
            m &= m - 1u;
        }
        kern_w32(mem, frame, last_t1);
        cpu->regs[1] = last_src;
        cpu->regs[2] = last_b;
        cpu->regs[3] = last_t2;
        cpu->regs[7] = last_res;
    }

    int high_bit = (mask & 0x80000000u) != 0u;
    kern_w32(mem, src_slot, src_start + bytes);
    kern_w32(mem, bit_slot, 0u);
    cpu->regs[0] = high_bit ? dst_off : mask;
    cpu->regs[6] = 64u;
    cpu->regs[8] = 0x44u;
    cpu->regs[11] = high_bit ? 0x498a0bu : 0x498a91u;
    return 1;
}

SIMS_HIDDEN int rt_hook_compositor_00499c44(
    GuestCpu *SIMS_RESTRICT cpu, uint8_t *SIMS_RESTRICT mem
) {
    if (cpu->regs[7] != 31u) {
        return 0;
    }
    uint32_t edx = cpu->regs[2];
    if (edx >= 64u || (edx & 1u) != 0u) {
        return 0;
    }
    uint32_t ebp = cpu->regs[5];
    uint32_t esp = cpu->regs[4];
    if (ebp < 24u || esp < 4u) {
        return 0;
    }
    uint32_t frame = ebp - 24u;
    uint32_t pushed = esp - 4u;
    if (!kern_within(cpu, KERN_ALPHA_VA, KERN_DATA_BYTES)
        || !kern_within(cpu, frame, 52u)
        || !kern_disjoint(frame, 52u, KERN_ALPHA_VA, KERN_DATA_BYTES)
        || !kern_within(cpu, pushed, 4u)
        || !kern_disjoint(pushed, 4u, KERN_ALPHA_VA, KERN_DATA_BYTES)
        || !kern_disjoint(pushed, 4u, frame, 52u)) {
        return 0;
    }

    uint32_t dst_slot = ebp + 24u;
    uint32_t dst = kern_r32(mem, dst_slot);
    uint32_t bytes = 64u - edx;
    if (!kern_within(cpu, dst, bytes)
        || !kern_disjoint(dst, bytes, KERN_ALPHA_VA, KERN_DATA_BYTES)
        || !kern_disjoint(dst, bytes, frame, 52u)
        || !kern_disjoint(dst, bytes, pushed, 4u)) {
        return 0;
    }

    for (uint32_t idx = edx; idx < 64u; idx += 2u) {
        if ((uint32_t)kern_r16(mem, KERN_ALPHA_VA + idx) > 255u) {
            return 0;
        }
    }

    const uint8_t *blend_ptr = mem + (uintptr_t)KERN_BLEND_VA;
    uint32_t last_t1 = 0u, last_b = 0u, last_t2 = 0u, last_res = 0u;
    for (uint32_t idx = edx; idx < 64u; idx += 2u) {
        uint32_t alpha = (uint32_t)kern_r16(mem, KERN_ALPHA_VA + idx);
        uint32_t t1 = (alpha >> 3) << 5;
        if (idx + 2u < 64u && t1 == 0u) {
            uint16_t b = kern_r16(mem, KERN_PREV_VA + idx);
            kern_w16(mem, dst, (uint16_t)(b & 0xf7dfu));
        } else {
            uint32_t a = (uint32_t)kern_r16(mem, KERN_SOURCE_VA + idx);
            uint32_t b = (uint32_t)kern_r16(mem, KERN_PREV_VA + idx);
            uint32_t oa = 0u;
            uint32_t res = kern_blend_channels(blend_ptr, a, b, t1, &oa, &last_b, &last_t2);
            kern_w16(mem, dst, (uint16_t)res);
            last_t1 = t1;
            last_res = res;
        }
        dst += 2u;
    }

    kern_w32(mem, pushed, 31u);
    kern_w32(mem, frame, last_t1);
    kern_w32(mem, dst_slot, dst);
    cpu->regs[0] = dst - 2u;
    cpu->regs[1] = last_b;
    cpu->regs[3] = last_t2;
    cpu->regs[6] = last_res;
    cpu->regs[2] = 64u;
    cpu->regs[8] = 0x44u;
    return 1;
}

SIMS_HIDDEN int rt_hook_compositor_00499b54(
    GuestCpu *SIMS_RESTRICT cpu, uint8_t *SIMS_RESTRICT mem, uint32_t entry_va
) {
    (void)entry_va;
    uint32_t dst_base = cpu->regs[1];
    uint32_t src_base = cpu->regs[2];
    uint32_t esp = cpu->regs[4];
    if (!kern_within(cpu, esp, 0x18u) || !kern_within(cpu, KERN_BLEND_VA, 32768u)) {
        return 0;
    }

    uint32_t ret_addr  = kern_r32(mem, esp);
    uint32_t pal_ptr   = kern_r32(mem, esp + 0x04u);
    int32_t  dst_pitch = (int32_t)kern_r32(mem, esp + 0x08u);
    int32_t  src_pitch = (int32_t)kern_r32(mem, esp + 0x0cu);
    int32_t  width_i   = (int32_t)kern_r32(mem, esp + 0x10u);
    uint32_t height    = kern_r32(mem, esp + 0x14u);

    if (height == 0u || width_i <= 0) {
        cpu->regs[14] = ret_addr;
        cpu->regs[4] = esp + 0x18u;
        return 1;
    }
    uint32_t width = (uint32_t)width_i;
    if (width > (0xffffffffu / 2u)) {
        return 0;
    }
    uint32_t row_bytes_16 = width * 2u;

    uint32_t dst_min = 0u, dst_len = 0u;
    uint32_t src_min = 0u, src_len = 0u;
    if (!kern_plane_bounds(dst_base, dst_pitch, row_bytes_16, height, cpu->mem_size, &dst_min, &dst_len)
        || !kern_plane_bounds(src_base, src_pitch, width, height, cpu->mem_size, &src_min, &src_len)
        || !kern_within(cpu, pal_ptr, 1024u)) {
        return 0;
    }
    if (!kern_disjoint(dst_min, dst_len, src_min, src_len)
        || !kern_disjoint(dst_min, dst_len, pal_ptr, 1024u)
        || !kern_disjoint(dst_min, dst_len, KERN_BLEND_VA, 32768u)) {
        return 0;
    }

    uint32_t pal[256];
    __builtin_memcpy(pal, mem + (uintptr_t)pal_ptr, 1024u);
    const uint8_t *blend_ptr = mem + (uintptr_t)KERN_BLEND_VA;

    uint32_t y = height;
    while (y > 0u) {
        y--;
        int64_t yi = (int64_t)(uint64_t)y;
        uint8_t *dst_row = mem + (uintptr_t)((int64_t)dst_base + yi * (int64_t)dst_pitch);
        const uint8_t *src_row = mem + (uintptr_t)((int64_t)src_base + yi * (int64_t)src_pitch);

        uint32_t x = 0u;
        while (x + 8u <= width) {
            uint64_t w8;
            __builtin_memcpy(&w8, src_row + x, 8u);
            uint32_t p0 = (uint8_t)w8;
            if (w8 == (uint64_t)p0 * 0x0101010101010101ULL) {
                uint32_t e = pal[p0];
                uint32_t a = e >> 16;
                if (a <= 7u) {
                    x += 8u;
                    continue;
                }
                if (a >= 248u) {
                    kern_fill_u16_span(dst_row + (size_t)x * 2u, 8u, (uint16_t)e);
                    x += 8u;
                    continue;
                }
            }
            uint32_t end = x + 8u;
            while (x < end) {
                uint32_t e = pal[src_row[x]];
                uint32_t a = e >> 16;
                if (a >= 248u) {
                    uint16_t px = (uint16_t)e;
                    __builtin_memcpy(dst_row + (size_t)x * 2u, &px, 2);
                } else if (a > 7u) {
                    uint16_t dv = 0u;
                    __builtin_memcpy(&dv, dst_row + (size_t)x * 2u, 2);
                    uint32_t oa = 0u, ob = 0u, ot2 = 0u;
                    uint16_t res = (uint16_t)kern_blend_channels(
                        blend_ptr, e & 0xffffu, dv, (a >> 3) << 5, &oa, &ob, &ot2
                    );
                    __builtin_memcpy(dst_row + (size_t)x * 2u, &res, 2);
                }
                x++;
            }
        }
        while (x < width) {
            uint32_t e = pal[src_row[x]];
            uint32_t a = e >> 16;
            if (a >= 248u) {
                uint16_t px = (uint16_t)e;
                __builtin_memcpy(dst_row + (size_t)x * 2u, &px, 2);
            } else if (a > 7u) {
                uint16_t dv = 0u;
                __builtin_memcpy(&dv, dst_row + (size_t)x * 2u, 2);
                uint32_t oa = 0u, ob = 0u, ot2 = 0u;
                uint16_t res = (uint16_t)kern_blend_channels(
                    blend_ptr, e & 0xffffu, dv, (a >> 3) << 5, &oa, &ob, &ot2
                );
                __builtin_memcpy(dst_row + (size_t)x * 2u, &res, 2);
            }
            x++;
        }
    }

    cpu->regs[14] = ret_addr;
    cpu->regs[4] = esp + 0x18u;
    return 1;
}

SIMS_HIDDEN int rt_hook_compositor_0049911a(
    GuestCpu *SIMS_RESTRICT cpu, uint8_t *SIMS_RESTRICT mem, uint32_t entry_va
) {
    (void)entry_va;
    uint32_t dst_base  = cpu->regs[1];
    uint32_t src0_base = cpu->regs[2];
    uint32_t esp       = cpu->regs[4];
    if (!kern_within(cpu, esp, 0x20u) || !kern_within(cpu, KERN_BLEND_VA, 32768u)) {
        return 0;
    }

    uint32_t ret_addr   = kern_r32(mem, esp);
    uint32_t src1_base  = kern_r32(mem, esp + 0x04u);
    int32_t  dst_pitch  = (int32_t)kern_r32(mem, esp + 0x08u);
    int32_t  src0_pitch = (int32_t)kern_r32(mem, esp + 0x0cu);
    int32_t  src1_pitch = (int32_t)kern_r32(mem, esp + 0x10u);
    uint32_t width      = kern_r32(mem, esp + 0x14u);
    uint32_t height     = kern_r32(mem, esp + 0x18u);
    uint32_t alpha_u8   = kern_r32(mem, esp + 0x1cu) & 0xffu;

    if (height == 0u || width == 0u) {
        cpu->regs[14] = ret_addr;
        cpu->regs[4] = esp + 0x20u;
        return 1;
    }
    if (width > (0xffffffffu / 2u)) {
        return 0;
    }
    uint32_t row_bytes = width * 2u;

    uint32_t dst_min = 0u, dst_len = 0u;
    uint32_t s0_min = 0u, s0_len = 0u;
    uint32_t s1_min = 0u, s1_len = 0u;
    if (!kern_plane_bounds(dst_base, dst_pitch, row_bytes, height, cpu->mem_size, &dst_min, &dst_len)
        || !kern_plane_bounds(src0_base, src0_pitch, row_bytes, height, cpu->mem_size, &s0_min, &s0_len)
        || !kern_plane_bounds(src1_base, src1_pitch, row_bytes, height, cpu->mem_size, &s1_min, &s1_len)) {
        return 0;
    }
    if (!kern_disjoint(dst_min, dst_len, KERN_BLEND_VA, 32768u)) {
        return 0;
    }
    int same_dst_s0 = (dst_base == src0_base && dst_pitch == src0_pitch);
    int same_dst_s1 = (dst_base == src1_base && dst_pitch == src1_pitch);
    if (!kern_disjoint(dst_min, dst_len, s0_min, s0_len) && !same_dst_s0) {
        return 0;
    }
    if (!kern_disjoint(dst_min, dst_len, s1_min, s1_len) && !same_dst_s1) {
        return 0;
    }

    if (alpha_u8 <= 7u) {
        if (!same_dst_s0) {
            uint32_t y = height;
            while (y > 0u) {
                y--;
                int64_t yi = (int64_t)(uint64_t)y;
                uint8_t *dst_row = mem + (uintptr_t)((int64_t)dst_base + yi * (int64_t)dst_pitch);
                const uint8_t *s0_row = mem + (uintptr_t)((int64_t)src0_base + yi * (int64_t)src0_pitch);
                memcpy(dst_row, s0_row, (size_t)row_bytes);
            }
        }
    } else if (alpha_u8 >= 248u) {
        if (!same_dst_s1) {
            uint32_t y = height;
            while (y > 0u) {
                y--;
                int64_t yi = (int64_t)(uint64_t)y;
                uint8_t *dst_row = mem + (uintptr_t)((int64_t)dst_base + yi * (int64_t)dst_pitch);
                const uint8_t *s1_row = mem + (uintptr_t)((int64_t)src1_base + yi * (int64_t)src1_pitch);
                memcpy(dst_row, s1_row, (size_t)row_bytes);
            }
        }
    } else {
        const uint8_t *lut = mem + (uintptr_t)(KERN_BLEND_VA + ((alpha_u8 >> 3) << 10));
        uint32_t y = height;
        while (y > 0u) {
            y--;
            int64_t yi = (int64_t)(uint64_t)y;
            uint8_t *dst_row = mem + (uintptr_t)((int64_t)dst_base + yi * (int64_t)dst_pitch);
            const uint8_t *s0_row = mem + (uintptr_t)((int64_t)src0_base + yi * (int64_t)src0_pitch);
            const uint8_t *s1_row = mem + (uintptr_t)((int64_t)src1_base + yi * (int64_t)src1_pitch);
            uint32_t x = 0u;
            for (; x + 4u <= width; x += 4u) {
                uint64_t q0 = 0u, q1 = 0u;
                __builtin_memcpy(&q0, s0_row + (size_t)x * 2u, 8u);
                __builtin_memcpy(&q1, s1_row + (size_t)x * 2u, 8u);
                uint64_t qd = 0u;
                for (uint32_t k = 0u; k < 4u; k++) {
                    uint32_t p0 = (uint32_t)(q0 >> (k * 16u)) & 0xffffu;
                    uint32_t p1 = (uint32_t)(q1 >> (k * 16u)) & 0xffffu;
                    uint32_t r = (uint32_t)lut[(((p1 >> 11) & 31u) << 5) | ((p0 >> 11) & 31u)];
                    uint32_t g = (uint32_t)lut[(((p1 >> 6)  & 31u) << 5) | ((p0 >> 6)  & 31u)];
                    uint32_t b = (uint32_t)lut[((p1 & 31u) << 5)         | (p0 & 31u)];
                    uint64_t res = (uint64_t)((((r << 5) | g) << 6) | b);
                    qd |= (res << (k * 16u));
                }
                __builtin_memcpy(dst_row + (size_t)x * 2u, &qd, 8u);
            }
            for (; x < width; x++) {
                uint16_t p0 = 0u, p1 = 0u;
                __builtin_memcpy(&p0, s0_row + (size_t)x * 2u, 2u);
                __builtin_memcpy(&p1, s1_row + (size_t)x * 2u, 2u);
                uint32_t r = (uint32_t)lut[(((p1 >> 11) & 31u) << 5) | ((p0 >> 11) & 31u)];
                uint32_t g = (uint32_t)lut[(((p1 >> 6)  & 31u) << 5) | ((p0 >> 6)  & 31u)];
                uint32_t b = (uint32_t)lut[((p1 & 31u) << 5)         | (p0 & 31u)];
                uint16_t res = (uint16_t)((((r << 5) | g) << 6) | b);
                __builtin_memcpy(dst_row + (size_t)x * 2u, &res, 2u);
            }
        }
    }

    cpu->regs[14] = ret_addr;
    cpu->regs[4] = esp + 0x20u;
    return 1;
}

SIMS_HIDDEN int rt_hook_alpha_blit_004ba492(
    GuestCpu *SIMS_RESTRICT cpu, uint8_t *SIMS_RESTRICT mem
) {
    uint32_t ebp = cpu->regs[5];
    uint32_t alp_off = cpu->regs[1];
    int32_t width_i = (int32_t)cpu->regs[3];
    int32_t height_i = (int32_t)cpu->regs[7];
    if (ebp < 0x28u || !kern_within(cpu, ebp - 0x28u, 0x48u)
        || !kern_within(cpu, 0x006e486cu, 4u)
        || !kern_within(cpu, KERN_BLEND_VA, 32768u)) {
        return 0;
    }
    if (height_i <= 0 || width_i <= 0) {
        return 1;
    }

    uint32_t gfx_ptr = kern_r32(mem, 0x006e486cu);
    if (!kern_within(cpu, gfx_ptr, 0x38u)) {
        return 0;
    }
    uint32_t fmt = kern_r32(mem, gfx_ptr + 0x34u);

    uint32_t dst_base = kern_r32(mem, ebp + 0x0cu);
    uint32_t src_base = kern_r32(mem, ebp - 0x04u);
    uint32_t alp_base = kern_r32(mem, ebp + 0x18u) + alp_off;
    int32_t dst_pitch = (int32_t)(kern_r32(mem, ebp - 0x10u) << 1);
    int32_t src_pitch = (int32_t)(kern_r32(mem, ebp - 0x14u) << 1);
    int32_t alp_pitch = (int32_t)kern_r32(mem, ebp - 0x18u);
    int32_t alpha_bias = (int32_t)kern_r32(mem, ebp + 0x1cu);

    uint32_t width = (uint32_t)width_i;
    uint32_t height = (uint32_t)height_i;
    if (width > (0xffffffffu / 2u)) {
        return 0;
    }
    uint32_t row_bytes = width * 2u;

    uint32_t dst_min = 0u, dst_len = 0u;
    uint32_t src_min = 0u, src_len = 0u;
    uint32_t alp_min = 0u, alp_len = 0u;
    if (!kern_plane_bounds(dst_base, dst_pitch, row_bytes, height, cpu->mem_size, &dst_min, &dst_len)
        || !kern_plane_bounds(src_base, src_pitch, row_bytes, height, cpu->mem_size, &src_min, &src_len)
        || !kern_plane_bounds(alp_base, alp_pitch, width, height, cpu->mem_size, &alp_min, &alp_len)) {
        return 0;
    }
    if (!kern_disjoint(dst_min, dst_len, src_min, src_len)
        || !kern_disjoint(dst_min, dst_len, alp_min, alp_len)
        || !kern_disjoint(dst_min, dst_len, KERN_BLEND_VA, 32768u)) {
        return 0;
    }

    const uint8_t *blend_ptr = mem + (uintptr_t)KERN_BLEND_VA;
    int is_565 = (fmt == 2u);
    for (uint32_t y = 0u; y < height; y++) {
        int64_t yi = (int64_t)(uint64_t)y;
        uint8_t *dst_row = mem + (uintptr_t)((int64_t)dst_base + yi * (int64_t)dst_pitch);
        const uint8_t *src_row = mem + (uintptr_t)((int64_t)src_base + yi * (int64_t)src_pitch);
        const uint8_t *alp_row = mem + (uintptr_t)((int64_t)alp_base + yi * (int64_t)alp_pitch);
        uint32_t x = 0u;
#if defined(__aarch64__)
        if (alpha_bias >= -256 && alpha_bias <= 256) {
            for (; x + 16u <= width; x += 16u) {
                uint8x16_t av = vld1q_u8(alp_row + x);
                if ((int32_t)vmaxvq_u8(av) + alpha_bias < 8) {
                    continue;
                }
                if ((int32_t)vminvq_u8(av) + alpha_bias >= 0xf8) {
                    memcpy(dst_row + (size_t)x * 2u, src_row + (size_t)x * 2u, 32u);
                    continue;
                }
                for (uint32_t k = x; k < x + 16u; k++) {
                    int32_t a = (int32_t)alp_row[k] + alpha_bias;
                    if (a < 8) {
                        continue;
                    }
                    if (a >= 0xf8) {
                        __builtin_memcpy(dst_row + (size_t)k * 2u, src_row + (size_t)k * 2u, 2u);
                    } else {
                        uint16_t spx = 0u, dpx = 0u;
                        __builtin_memcpy(&spx, src_row + (size_t)k * 2u, 2u);
                        __builtin_memcpy(&dpx, dst_row + (size_t)k * 2u, 2u);
                        uint32_t a5 = (uint32_t)(a >> 3) & 0xffu;
                        uint16_t res;
                        if (is_565) {
                            uint32_t oa = 0u, ob = 0u, ot2 = 0u;
                            res = (uint16_t)kern_blend_channels(
                                blend_ptr, spx, dpx, a5 << 5, &oa, &ob, &ot2
                            );
                        } else {
                            res = kern_blend_555_px(blend_ptr, spx, dpx, a5);
                        }
                        __builtin_memcpy(dst_row + (size_t)k * 2u, &res, 2u);
                    }
                }
            }
        }
#endif
        for (; x < width; x++) {
            int32_t a = (int32_t)alp_row[x] + alpha_bias;
            if (a < 8) {
                continue;
            }
            if (a >= 0xf8) {
                __builtin_memcpy(dst_row + (size_t)x * 2u, src_row + (size_t)x * 2u, 2u);
            } else {
                uint16_t spx = 0u, dpx = 0u;
                __builtin_memcpy(&spx, src_row + (size_t)x * 2u, 2u);
                __builtin_memcpy(&dpx, dst_row + (size_t)x * 2u, 2u);
                uint32_t a5 = (uint32_t)(a >> 3) & 0xffu;
                uint16_t res;
                if (is_565) {
                    uint32_t oa = 0u, ob = 0u, ot2 = 0u;
                    res = (uint16_t)kern_blend_channels(
                        blend_ptr, spx, dpx, a5 << 5, &oa, &ob, &ot2
                    );
                } else {
                    res = kern_blend_555_px(blend_ptr, spx, dpx, a5);
                }
                __builtin_memcpy(dst_row + (size_t)x * 2u, &res, 2u);
            }
        }
    }
    return 1;
}

/* === Bucket 1C: Isometric Z-Mask NEON Spans === */
KERN_INLINE void span_zmask_pal_pixels(
    uint8_t *SIMS_RESTRICT mem, uint32_t mask_row, uint32_t src_row,
    uint32_t pal, uint32_t z_dst_start, uint32_t color_delta,
    uint32_t x_start, uint32_t from, uint32_t to, int32_t z_val
) {
    uint16_t z16 = (uint16_t)z_val;
    for (uint32_t x = from; x < to; x++) {
        uint32_t mp = mask_row + x;
        if (mem[(uintptr_t)mp] == 0xffu) {
            continue;
        }
        mem[(uintptr_t)mp] = 0xffu;
        uint32_t zp = z_dst_start + ((x - x_start) << 1);
        uint16_t z_cur = kern_r16(mem, zp);
        if (z_val <= (int32_t)z_cur) {
            uint32_t idx = mem[(uintptr_t)(src_row + x)];
            kern_w16(mem, zp + color_delta, kern_r16(mem, pal + (idx << 1)));
            kern_w16(mem, zp, z16);
        }
    }
}

SIMS_HIDDEN int rt_hook_iso_zmask_pal_0049f502(
    GuestCpu *SIMS_RESTRICT cpu, uint8_t *SIMS_RESTRICT mem
) {
    uint32_t ebp = cpu->regs[5];
    int32_t x0 = (int32_t)cpu->regs[1];
    int32_t x1 = (int32_t)cpu->regs[3];
    int32_t z_val = (int32_t)cpu->regs[0];
    uint32_t z_dst = cpu->regs[2];

    if (x0 < 0 || x1 <= x0 || ebp < 0x10u || !kern_within(cpu, ebp - 0x10u, 0x50u)) {
        return 0;
    }
    uint32_t mask_row = kern_r32(mem, ebp + 0x3cu);
    uint32_t src_row = kern_r32(mem, ebp - 0x04u);
    uint32_t pal = kern_r32(mem, ebp + 0x1cu);
    uint32_t color_delta = kern_r32(mem, ebp - 0x08u);

    uint32_t ux0 = (uint32_t)x0;
    uint32_t ux1 = (uint32_t)x1;
    uint32_t span = ux1 - ux0;
    uint64_t span2_64 = (uint64_t)span << 1;
    if (span > 4096u || span2_64 > 0xffffffffULL) {
        return 0;
    }
    uint32_t span2 = (uint32_t)span2_64;
    uint32_t c_dst = z_dst + color_delta;
    if (!kern_within(cpu, mask_row + ux0, span)
        || !kern_within(cpu, src_row + ux0, span)
        || !kern_within(cpu, z_dst, span2)
        || !kern_within(cpu, c_dst, span2)
        || !kern_within(cpu, pal, 512u)) {
        return 0;
    }
    if (!kern_disjoint(mask_row + ux0, span, z_dst, span2)
        || !kern_disjoint(mask_row + ux0, span, c_dst, span2)
        || !kern_disjoint(src_row + ux0, span, z_dst, span2)
        || !kern_disjoint(src_row + ux0, span, c_dst, span2)
        || !kern_disjoint(pal, 512u, z_dst, span2)
        || !kern_disjoint(pal, 512u, c_dst, span2)) {
        return 0;
    }

    uint32_t x = ux0;
#if defined(__aarch64__)
    while (x + 16u <= ux1) {
        uint8x16_t mv = vld1q_u8(mem + (uintptr_t)(mask_row + x));
        if (vminvq_u8(mv) == 0xffu) {
            x += 16u;
            continue;
        }
        span_zmask_pal_pixels(
            mem, mask_row, src_row, pal, z_dst, color_delta, ux0, x, x + 16u, z_val);
        x += 16u;
    }
#endif
    span_zmask_pal_pixels(
        mem, mask_row, src_row, pal, z_dst, color_delta, ux0, x, ux1, z_val);

    cpu->regs[1] = ux1;
    cpu->regs[2] = z_dst + span2;
    return 1;
}

KERN_INLINE void span_z_mask_pixels_lt(
    uint8_t *SIMS_RESTRICT mem, uint32_t mask_base, uint32_t dst_z_base,
    uint32_t src_z_base, uint32_t dst_c_base, uint32_t src_c_base,
    uint32_t from, uint32_t to, int32_t z_bias
) {
    for (uint32_t i = from; i < to; i++) {
        uint32_t mp = mask_base + i;
        if (kern_r8(mem, mp) == 0xffu) {
            continue;
        }
        kern_w8(mem, mp, 0xffu);
        uint32_t off2 = i << 1;
        int32_t z_new = (int32_t)((uint32_t)kern_r16(mem, src_z_base + off2)
                                 + (uint32_t)z_bias);
        int32_t z_cur = (int32_t)kern_r16(mem, dst_z_base + off2);
        if (z_new < z_cur) {
            kern_w16(mem, dst_z_base + off2, (uint16_t)z_new);
            kern_w16(mem, dst_c_base + off2, kern_r16(mem, src_c_base + off2));
        }
    }
}

SIMS_HIDDEN int rt_hook_iso_zmask_lt_004c4d2f(
    GuestCpu *SIMS_RESTRICT cpu, uint8_t *SIMS_RESTRICT mem
) {
    uint32_t ebp = cpu->regs[5];
    uint32_t edx = cpu->regs[2];
    uint32_t ebx = cpu->regs[3];
    uint32_t ecx = cpu->regs[1];

    if ((int32_t)edx >= (int32_t)ebx) {
        return 0;
    }
    uint32_t count = ebx - edx;
    if (count == 0u || count > 4096u || ebp < 0x10u || !kern_within(cpu, ebp - 0x10u, 0x48u)) {
        return 0;
    }

    uint32_t mask_row = kern_r32(mem, ebp + 0x30u);
    uint32_t src_z_delta = kern_r32(mem, ebp - 0x04u);
    uint32_t dst_c_delta = kern_r32(mem, ebp - 0x10u);
    uint32_t src_c_row = kern_r32(mem, ebp - 0x0cu);
    int32_t z_bias = (int32_t)kern_r32(mem, ebp - 0x08u);

    uint32_t mask_base = mask_row + edx;
    uint32_t dst_z_base = ecx;
    uint32_t src_z_base = ecx + src_z_delta;
    uint32_t dst_c_base = ecx + dst_c_delta;
    uint32_t src_c_base = src_c_row + (edx << 1);
    uint32_t bytes2 = count << 1;

    if (!kern_within(cpu, mask_base, count)
        || !kern_within(cpu, dst_z_base, bytes2)
        || !kern_within(cpu, src_z_base, bytes2)
        || !kern_within(cpu, dst_c_base, bytes2)
        || !kern_within(cpu, src_c_base, bytes2)
        || !kern_disjoint(mask_base, count, dst_z_base, bytes2)
        || !kern_disjoint(mask_base, count, src_z_base, bytes2)
        || !kern_disjoint(mask_base, count, dst_c_base, bytes2)
        || !kern_disjoint(mask_base, count, src_c_base, bytes2)
        || !kern_disjoint(dst_z_base, bytes2, src_z_base, bytes2)
        || !kern_disjoint(dst_z_base, bytes2, dst_c_base, bytes2)
        || !kern_disjoint(dst_z_base, bytes2, src_c_base, bytes2)
        || !kern_disjoint(dst_c_base, bytes2, src_z_base, bytes2)
        || !kern_disjoint(dst_c_base, bytes2, src_c_base, bytes2)) {
        return 0;
    }

    uint32_t i = 0u;
#if defined(__aarch64__)
    while (i + 16u <= count) {
        uint8x16_t mv = vld1q_u8(mem + (uintptr_t)(mask_base + i));
        if (vminvq_u8(mv) == 0xffu) {
            i += 16u;
            continue;
        }
        span_z_mask_pixels_lt(
            mem, mask_base, dst_z_base, src_z_base, dst_c_base, src_c_base,
            i, i + 16u, z_bias);
        i += 16u;
    }
#endif
    span_z_mask_pixels_lt(
        mem, mask_base, dst_z_base, src_z_base, dst_c_base, src_c_base,
        i, count, z_bias);

    cpu->regs[2] = ebx;
    cpu->regs[1] = ecx + bytes2;
    return 1;
}

KERN_INLINE void span_zmask_lit_pixels(
    uint8_t *SIMS_RESTRICT mem, uint32_t mask_base, uint32_t dst_z_base,
    uint32_t src_z_base, uint32_t dst_c_base, uint32_t src_pal_base,
    uint32_t src_lit_base, uint32_t pal32_base, uint32_t from, uint32_t to,
    int32_t z_off, uint32_t amb_u8, int strict_lt
) {
    for (uint32_t i = from; i < to; i++) {
        uint32_t mp = mask_base + i;
        if (mem[(uintptr_t)mp] == 0xffu) {
            continue;
        }
        mem[(uintptr_t)mp] = 0xffu;
        uint32_t off2 = i << 1;
        int32_t z_new = (int32_t)((uint32_t)kern_r16(mem, src_z_base + off2) + (uint32_t)z_off);
        int32_t z_cur = (int32_t)kern_r16(mem, dst_z_base + off2);
        int pass = strict_lt ? (z_new < z_cur) : (z_new <= z_cur + 1);
        if (pass) {
            kern_w16(mem, dst_z_base + off2, (uint16_t)z_new);
            uint32_t l = (uint32_t)mem[(uintptr_t)(src_lit_base + i)] + amb_u8;
            if (l > 0xffu) {
                l = 0xffu;
            }
            uint32_t idx = (uint32_t)mem[(uintptr_t)(src_pal_base + i)];
            uint32_t rgb24 = kern_r32(mem, pal32_base + (idx << 2));
            kern_w16(mem, dst_c_base + off2, kern_lit_rgb_00438f12(mem, rgb24, l));
        }
    }
}

KERN_INLINE int span_iso_zmask_lit_common(
    GuestCpu *SIMS_RESTRICT cpu, uint8_t *SIMS_RESTRICT mem, int strict_lt
) {
    uint32_t ebp = cpu->regs[5];
    int32_t x0 = (int32_t)cpu->regs[7]; /* edi */
    int32_t x1 = (int32_t)cpu->regs[3]; /* ebx == [ebp - 4] */
    if (x0 >= x1) {
        return 1; /* empty span: skip straight to edge-mask reset */
    }
    if (x0 < 0 || ebp < 0x1cu || !kern_within(cpu, ebp - 0x1cu, 0x60u)
        || !kern_within(cpu, KERN_LIT_SHIFT_VA, 1u)
        || !kern_within(cpu, KERN_LIT_TABLES_VA, KERN_LIT_TABLES_LEN)) {
        return 0;
    }
    if ((mem[(uintptr_t)KERN_LIT_SHIFT_VA] & 31u) < 2u) {
        return 0;
    }
    uint32_t count = (uint32_t)(x1 - x0);
    if (count > 4096u) {
        return 0;
    }
    uint32_t bytes2 = count << 1;
    uint32_t start_u = (uint32_t)x0;
    uint32_t off2 = start_u << 1;

    uint32_t mask_base = kern_r32(mem, ebp + 0x10u) + start_u;
    uint32_t dst_c_base = kern_r32(mem, ebp + 0x28u) + off2;
    uint32_t dst_z_base = kern_r32(mem, ebp + 0x30u) + off2;
    uint32_t src_z_base = kern_r32(mem, ebp + 0x3cu) + off2;
    uint32_t src_pal_base = kern_r32(mem, ebp - 0x14u) + start_u;
    uint32_t src_lit_base = kern_r32(mem, ebp - 0x10u) + start_u;
    uint32_t pal32_base = kern_r32(mem, ebp + 0x1cu) + 0x20u;
    int32_t z_off = (int32_t)kern_r32(mem, ebp - 0x0cu);
    uint32_t amb_u8 = (uint32_t)kern_r8(mem, ebp + 0x3bu);

    if (!kern_within(cpu, mask_base, count)
        || !kern_within(cpu, dst_c_base, bytes2)
        || !kern_within(cpu, dst_z_base, bytes2)
        || !kern_within(cpu, src_z_base, bytes2)
        || !kern_within(cpu, src_pal_base, count)
        || !kern_within(cpu, src_lit_base, count)
        || !kern_within(cpu, pal32_base, 1024u)
        || !kern_disjoint(mask_base, count, dst_z_base, bytes2)
        || !kern_disjoint(mask_base, count, dst_c_base, bytes2)
        || !kern_disjoint(mask_base, count, src_z_base, bytes2)
        || !kern_disjoint(mask_base, count, src_pal_base, count)
        || !kern_disjoint(mask_base, count, src_lit_base, count)
        || !kern_disjoint(dst_z_base, bytes2, dst_c_base, bytes2)
        || !kern_disjoint(dst_z_base, bytes2, src_z_base, bytes2)
        || !kern_disjoint(dst_z_base, bytes2, src_pal_base, count)
        || !kern_disjoint(dst_z_base, bytes2, src_lit_base, count)
        || !kern_disjoint(dst_c_base, bytes2, src_z_base, bytes2)
        || !kern_disjoint(dst_c_base, bytes2, src_pal_base, count)
        || !kern_disjoint(dst_c_base, bytes2, src_lit_base, count)
        || !kern_disjoint(dst_c_base, bytes2, KERN_LIT_TABLES_VA, KERN_LIT_TABLES_LEN)
        || !kern_disjoint(dst_z_base, bytes2, KERN_LIT_TABLES_VA, KERN_LIT_TABLES_LEN)) {
        return 0;
    }

    uint32_t i = 0u;
#if defined(__aarch64__)
    while (i + 16u <= count) {
        uint8x16_t mv = vld1q_u8(mem + (uintptr_t)(mask_base + i));
        if (vminvq_u8(mv) == 0xffu) {
            i += 16u;
            continue;
        }
        span_zmask_lit_pixels(
            mem, mask_base, dst_z_base, src_z_base, dst_c_base, src_pal_base,
            src_lit_base, pal32_base, i, i + 16u, z_off, amb_u8, strict_lt);
        i += 16u;
    }
#endif
    span_zmask_lit_pixels(
        mem, mask_base, dst_z_base, src_z_base, dst_c_base, src_pal_base,
        src_lit_base, pal32_base, i, count, z_off, amb_u8, strict_lt);

    cpu->regs[7] = (uint32_t)x1;
    return 1;
}

SIMS_HIDDEN int rt_hook_iso_zmask_lit_le1_004b78f7(
    GuestCpu *SIMS_RESTRICT cpu, uint8_t *SIMS_RESTRICT mem
) {
    return span_iso_zmask_lit_common(cpu, mem, 0);
}

SIMS_HIDDEN int rt_hook_iso_zmask_lit_lt_004b7ad4(
    GuestCpu *SIMS_RESTRICT cpu, uint8_t *SIMS_RESTRICT mem
) {
    return span_iso_zmask_lit_common(cpu, mem, 1);
}

KERN_INLINE void span_zmask_alpha_pixels(
    uint8_t *SIMS_RESTRICT mem, const uint8_t *SIMS_RESTRICT blend_ptr,
    uint32_t mask_base, uint32_t dst_z_base, uint32_t dst_c_base,
    uint32_t src_pal_base, uint32_t src_alpha_base, uint32_t pal16_base,
    uint32_t zlut_base, uint32_t from, uint32_t to, int32_t z_off
) {
    for (uint32_t i = from; i < to; i++) {
        uint32_t mp = mask_base + i;
        uint32_t m = (uint32_t)mem[(uintptr_t)mp];
        if (m == 0xffu) {
            continue;
        }
        mem[(uintptr_t)mp] = 0xffu;
        uint32_t off2 = i << 1;
        int32_t z_new = (int32_t)(int16_t)kern_r16(mem, zlut_base + (m << 1)) + z_off;
        int32_t z_cur = (int32_t)kern_r16(mem, dst_z_base + off2);
        if (z_new <= z_cur) {
            uint32_t a = (uint32_t)mem[(uintptr_t)(src_alpha_base + i)];
            uint32_t idx = (uint32_t)mem[(uintptr_t)(src_pal_base + i)];
            uint32_t sc = (uint32_t)kern_r16(mem, pal16_base + (idx << 1));
            uint32_t dc = (uint32_t)kern_r16(mem, dst_c_base + off2);
            uint32_t oa = 0u, ob = 0u, ot2 = 0u;
            uint16_t blended = (uint16_t)kern_blend_channels(
                blend_ptr, sc, dc, a << 5, &oa, &ob, &ot2);
            kern_w16(mem, dst_c_base + off2, blended);
            kern_w16(mem, dst_z_base + off2, (uint16_t)z_new);
        }
    }
}

SIMS_HIDDEN int rt_hook_iso_zmask_alpha_0049a658(
    GuestCpu *SIMS_RESTRICT cpu, uint8_t *SIMS_RESTRICT mem
) {
    uint32_t ebp = cpu->regs[5];
    uint32_t esi = cpu->regs[6];
    if (ebp < 0x18u || !kern_within(cpu, ebp - 0x18u, 0x54u)
        || !kern_within(cpu, esi, 4u)
        || !kern_within(cpu, SPAN_BLEND_VA, SPAN_BLEND_LEN)) {
        return 0;
    }
    int32_t x0 = (int32_t)kern_r32(mem, esi);
    int32_t x1 = (int32_t)kern_r32(mem, ebp + 0x10u);
    if (x0 >= x1) {
        return 1;
    }
    if (x0 < 0) {
        return 0;
    }
    uint32_t count = (uint32_t)(x1 - x0);
    if (count > 4096u) {
        return 0;
    }
    uint32_t bytes2 = count << 1;
    uint32_t start_u = (uint32_t)x0;
    uint32_t off2 = start_u << 1;

    uint32_t mask_base = kern_r32(mem, ebp + 0x14u) + start_u;
    uint32_t dst_c_base = kern_r32(mem, ebp + 0x28u) + off2;
    uint32_t dst_z_base = kern_r32(mem, ebp + 0x30u) + off2;
    uint32_t src_pal_base = kern_r32(mem, ebp - 0x14u) + start_u;
    uint32_t src_alpha_base = kern_r32(mem, ebp - 0x10u) + start_u;
    uint32_t pal16_base = kern_r32(mem, ebp + 0x1cu);
    uint32_t zlut_base = kern_r32(mem, ebp - 0x04u);
    int32_t z_off = (int32_t)kern_r32(mem, ebp - 0x08u);

    if (!kern_within(cpu, mask_base, count)
        || !kern_within(cpu, dst_c_base, bytes2)
        || !kern_within(cpu, dst_z_base, bytes2)
        || !kern_within(cpu, src_pal_base, count)
        || !kern_within(cpu, src_alpha_base, count)
        || !kern_within(cpu, pal16_base, 512u)
        || !kern_within(cpu, zlut_base, 512u)
        || !kern_disjoint(mask_base, count, dst_c_base, bytes2)
        || !kern_disjoint(mask_base, count, dst_z_base, bytes2)
        || !kern_disjoint(dst_c_base, bytes2, dst_z_base, bytes2)
        || !kern_disjoint(dst_c_base, bytes2, src_pal_base, count)
        || !kern_disjoint(dst_c_base, bytes2, src_alpha_base, count)
        || !kern_disjoint(dst_c_base, bytes2, pal16_base, 512u)
        || !kern_disjoint(dst_c_base, bytes2, zlut_base, 512u)
        || !kern_disjoint(dst_c_base, bytes2, SPAN_BLEND_VA, SPAN_BLEND_LEN)
        || !kern_disjoint(dst_z_base, bytes2, SPAN_BLEND_VA, SPAN_BLEND_LEN)) {
        return 0;
    }

    for (uint32_t k = 0u; k < count; k++) {
        if (mem[(uintptr_t)(mask_base + k)] != 0xffu
            && mem[(uintptr_t)(src_alpha_base + k)] >= 32u) {
            return 0;
        }
    }

    const uint8_t *blend_ptr = mem + (uintptr_t)SPAN_BLEND_VA;
    uint32_t i = 0u;
#if defined(__aarch64__)
    while (i + 16u <= count) {
        uint8x16_t mv = vld1q_u8(mem + (uintptr_t)(mask_base + i));
        if (vminvq_u8(mv) == 0xffu) {
            i += 16u;
            continue;
        }
        span_zmask_alpha_pixels(
            mem, blend_ptr, mask_base, dst_z_base, dst_c_base, src_pal_base,
            src_alpha_base, pal16_base, zlut_base, i, i + 16u, z_off);
        i += 16u;
    }
#endif
    span_zmask_alpha_pixels(
        mem, blend_ptr, mask_base, dst_z_base, dst_c_base, src_pal_base,
        src_alpha_base, pal16_base, zlut_base, i, count, z_off);
    return 1;
}

/* === Bucket 1C: 3D AABB8 NEON Geometry === */
SIMS_HIDDEN int rt_hook_aabb8_0059a2f5(
    GuestCpu *SIMS_RESTRICT cpu, uint8_t *SIMS_RESTRICT mem
) {
    uint32_t ebp = cpu->regs[5];
    if (ebp < 0x150u
        || !kern_within(cpu, ebp - 0x14cu, 0x14cu)
        || !kern_within(cpu, GEOM_PACODE_MODE_VA, 0x30u)
        || !kern_within(cpu, GEOM_PACODE_STATE_VA, 0x1cu)
        || !kern_within(cpu, GEOM_XFORM_VA, 0x58u)) {
        return 0;
    }

    /* Only accelerate the standard PACODE path (`0x665290 -> 0x665540`). */
    uint32_t cur_mode = kern_r32(mem, GEOM_PACODE_MODE_VA);
    if (kern_r8(mem, GEOM_PACODE_FLAG_VA) != 0u
        || kern_r8(mem, GEOM_PACODE_STATE_VA) != 0u
        || kern_r32(mem, GEOM_PACODE_MAT_FN_VA) != 0x665290u
        || (cur_mode == 6u
            && (kern_r32(mem, GEOM_XFORM_VA + 0x10u) != 0x665290u
                || kern_r32(mem, GEOM_XFORM_VA) != 0u
                || kern_r32(mem, GEOM_XFORM_VA + 0x34u) != 0u))) {
        return 0;
    }

    uint32_t box_ptr = kern_r32(mem, ebp - 0x24u);
    uint32_t mat_ptr = kern_r32(mem, ebp - 0x28u);
    uint32_t trans_ptr = kern_r32(mem, ebp - 0x30u);
    uint32_t start_idx = kern_r32(mem, ebp - 0x20u);
    uint32_t aabb_ptr = ebp - 0x68u;
    uint32_t src_buf = ebp - 0xecu;
    uint32_t dst_buf = ebp - 0x14cu;

    if (box_ptr == 0u
        || mat_ptr == 0u
        || trans_ptr == 0u
        || !kern_within(cpu, box_ptr, 24u)
        || !kern_within(cpu, mat_ptr, 36u)
        || !kern_within(cpu, trans_ptr, 12u)
        || !kern_disjoint(box_ptr, 24u, dst_buf, 0x14cu)
        || !kern_disjoint(mat_ptr, 36u, dst_buf, 0x14cu)
        || !kern_disjoint(trans_ptr, 12u, dst_buf, 0x14cu)) {
        return 0;
    }

    float b[6];
    for (uint32_t k = 0u; k < 6u; k++) {
        b[k] = kern_rf32(mem, box_ptr + k * 4u);
    }
    double m[9];
    for (uint32_t k = 0u; k < 9u; k++) {
        m[k] = (double)kern_rf32(mem, mat_ptr + k * 4u);
    }
    double t[3];
    for (uint32_t k = 0u; k < 3u; k++) {
        t[k] = (double)kern_rf32(mem, trans_ptr + k * 4u);
    }

    float cur_min_x = kern_rf32(mem, aabb_ptr);
    float cur_min_y = kern_rf32(mem, aabb_ptr + 4u);
    float cur_min_z = kern_rf32(mem, aabb_ptr + 8u);
    float cur_max_x = kern_rf32(mem, aabb_ptr + 12u);
    float cur_max_y = kern_rf32(mem, aabb_ptr + 16u);
    float cur_max_z = kern_rf32(mem, aabb_ptr + 20u);

    int all_valid = 1;
    for (uint32_t k = 0u; k < 6u; k++) {
        if (!isfinite(b[k])) {
            all_valid = 0;
        }
    }
    for (uint32_t k = 0u; k < 9u; k++) {
        if (!isfinite(m[k])) {
            all_valid = 0;
        }
    }
    for (uint32_t k = 0u; k < 3u; k++) {
        if (!isfinite(t[k])) {
            all_valid = 0;
        }
    }
    if (!isfinite(cur_min_x) || !isfinite(cur_min_y) || !isfinite(cur_min_z)
        || !isfinite(cur_max_x) || !isfinite(cur_max_y) || !isfinite(cur_max_z)) {
        all_valid = 0;
    }
    if (!all_valid) {
        return 0;
    }

    float in_pts[8][3] = {{0.0f}};
    float out_pts[8][3] = {{0.0f}};
    int nan_out = 0;
    for (uint32_t i = 0u; i < 8u; i++) {
        uint32_t k = start_idx + i;
        float cx = b[(k & 1u) * 3u];
        float cy = b[((k >> 1) & 1u) * 3u + 1u];
        float cz = b[((k >> 2) & 1u) * 3u + 2u];
        in_pts[i][0] = cx;
        in_pts[i][1] = cy;
        in_pts[i][2] = cz;

        double x = (double)cx;
        double y = (double)cy;
        double z = (double)cz;
        float ox = (float)(x * m[0] + y * m[3] + z * m[6] + t[0]);
        float oy = (float)(x * m[1] + y * m[4] + z * m[7] + t[1]);
        float oz = (float)(x * m[2] + y * m[5] + z * m[8] + t[2]);
        if (isnan(ox) || isnan(oy) || isnan(oz)) {
            nan_out = 1;
            break;
        }
        out_pts[i][0] = ox;
        out_pts[i][1] = oy;
        out_pts[i][2] = oz;
        if (ox < cur_min_x) {
            cur_min_x = ox;
        }
        if (oy < cur_min_y) {
            cur_min_y = oy;
        }
        if (oz < cur_min_z) {
            cur_min_z = oz;
        }
        if (ox > cur_max_x) {
            cur_max_x = ox;
        }
        if (oy > cur_max_y) {
            cur_max_y = oy;
        }
        if (oz > cur_max_z) {
            cur_max_z = oz;
        }
    }
    if (nan_out) {
        return 0;
    }

    /* Commit stack temporaries, AABB, and exact PACODE global state. */
    kern_w8(mem, ebp - 0x04u, 1u);
    kern_w32(mem, ebp - 0x20u, start_idx + 8u);
    kern_w32(mem, ebp - 0x10u, 0u);
    for (uint32_t i = 0u; i < 8u; i++) {
        uint32_t off = src_buf + i * 12u;
        kern_wf32(mem, off, in_pts[i][0]);
        kern_wf32(mem, off + 4u, in_pts[i][1]);
        kern_wf32(mem, off + 8u, in_pts[i][2]);
    }
    for (uint32_t i = 0u; i < 8u; i++) {
        uint32_t off = dst_buf + i * 12u;
        kern_wf32(mem, off, out_pts[i][0]);
        kern_wf32(mem, off + 4u, out_pts[i][1]);
        kern_wf32(mem, off + 8u, out_pts[i][2]);
    }
    kern_wf32(mem, aabb_ptr, cur_min_x);
    kern_wf32(mem, aabb_ptr + 4u, cur_min_y);
    kern_wf32(mem, aabb_ptr + 8u, cur_min_z);
    kern_wf32(mem, aabb_ptr + 12u, cur_max_x);
    kern_wf32(mem, aabb_ptr + 16u, cur_max_y);
    kern_wf32(mem, aabb_ptr + 20u, cur_max_z);

    /* Mirror PACODE globals updated by `0x5a6f40/60/ef0/ec0` + `0x5a8130(6, ...)`. */
    kern_w32(mem, GEOM_PACODE_SRC_STRIDE_VA, 12u);
    kern_w32(mem, GEOM_PACODE_DST_STRIDE_VA, 12u);
    kern_w32(mem, GEOM_XFORM_VA + 0x2cu, mat_ptr);
    kern_w32(mem, GEOM_XFORM_VA + 0x50u, 1u);
    kern_w32(mem, GEOM_XFORM_VA + 0x28u, trans_ptr);
    kern_w32(mem, GEOM_XFORM_VA + 0x4cu, 1u);
    kern_w32(mem, GEOM_XFORM_VA + 0x34u, 0u);
    kern_w32(mem, GEOM_PACODE_MODE_VA, 6u);
    kern_w32(mem, GEOM_XFORM_VA + 0x10u, 0x665290u);
    kern_w32(mem, GEOM_XFORM_VA, 0u);
    uint32_t p0 = kern_r32(mem, GEOM_XFORM_VA + 0x44u);
    uint32_t p4 = kern_r32(mem, GEOM_XFORM_VA + 0x48u);
    kern_w32(mem, GEOM_XFORM_VA + 0x14u, p0);
    kern_w32(mem, GEOM_XFORM_VA + 0x18u, p4);
    kern_w32(mem, GEOM_XFORM_VA + 0x1cu, src_buf);
    kern_w32(mem, GEOM_XFORM_VA + 0x0cu, dst_buf);
    return 1;
}

/* === Bucket 1A/1B: SmoothPan, Pan-LOD, VisMask, CTZ, Strlen, IsoSort, Aulldvrm === */
KERN_INLINE int32_t cnt_sign8(uint32_t v) {
    return (int32_t)(int8_t)(uint8_t)v;
}

KERN_INLINE uint8_t cnt_lower(uint8_t b) {
    return (b >= 0x41u && b <= 0x5au) ? (uint8_t)(b + 0x20u) : b;
}

KERN_INLINE int cnt_hash_str(
    const GuestCpu *cpu, const uint8_t *mem, uint32_t str_ptr, uint32_t *out_hash
) {
    uint64_t avail = (uint64_t)cpu->mem_size - (uint64_t)str_ptr;
    uint32_t max_scan = (avail > 4096u) ? 4096u : (uint32_t)avail;
    uint32_t hash = 0u;
    for (uint32_t i = 0u; i < max_scan; i++) {
        uint8_t b = kern_r8(mem, str_ptr + i);
        if (b == 0u) {
            *out_hash = hash;
            return 1;
        }
        uint32_t sx = (uint32_t)(int32_t)(int8_t)b;
        hash = (hash + sx) * 0x401u;
        hash ^= hash >> 6;
    }
    *out_hash = hash;
    return 0;
}

KERN_INLINE uint32_t cnt_hash_final(uint32_t hash) {
    uint32_t t1 = hash * 9u;
    return (t1 ^ (t1 >> 11)) * 0x8001u;
}

KERN_INLINE int cnt_should_evict(
    const GuestCpu *cpu, const uint8_t *mem, uint32_t obj,
    uint32_t gc_timeout, uint32_t deadline
) {
    if (obj == 0u) {
        return 0;
    }
    if (!kern_within(cpu, obj, 0x7du)) {
        return 1;
    }
    if (kern_r32(mem, obj) != 1u) {
        return 0;
    }
    if (kern_r8(mem, obj + 0x7cu) != 0u) {
        return 0;
    }
    uint32_t ts = kern_r32(mem, obj + 0x78u);
    if (ts == 0u) {
        return 0;
    }
    uint32_t diff = kern_r32(mem, obj + 0x70u) - kern_r32(mem, obj + 0x6cu);
    if ((diff & 0xfffffffcu) != 0u) {
        return 0;
    }
    return (uint32_t)(ts + gc_timeout) < deadline;
}

SIMS_HIDDEN int rt_hook_cache_gc_005a0457(
    GuestCpu *SIMS_RESTRICT cpu, uint8_t *SIMS_RESTRICT mem
) {
    uint32_t ebp = cpu->regs[5];
    uint32_t deadline = cpu->regs[6];
    if (ebp < 8u || !kern_within(cpu, ebp - 8u, 8u) || !kern_within(cpu, 0x6d1a4cu, 4u)) {
        return 0;
    }

    cpu->regs[12] = 2u; /* caller tag 2 = CacheGcSweep */
    if (rt_host_cpu_helper(cpu, mem, 102u) && cpu->regs[12] != 0u) {
        kern_w32(mem, ebp - 8u, 0u);
        return 1;
    }

    uint32_t gc_timeout = kern_r32(mem, 0x6d1a4cu);
    uint32_t node = kern_r32(mem, ebp - 8u);
    if (node == 0u) {
        return 1;
    }
    uint32_t table = kern_r32(mem, ebp - 4u);
    if (!kern_within(cpu, table, 12u)) {
        return 0;
    }
    uint32_t begin = kern_r32(mem, table + 4u);
    uint32_t end = kern_r32(mem, table + 8u);
    if (end < begin || ((end - begin) & 3u) != 0u) {
        return 0;
    }
    uint32_t count = (end - begin) >> 2;
    if (count == 0u || !kern_within(cpu, begin, end - begin)) {
        return 0;
    }

    int have_bucket = 0;
    uint32_t bucket_idx = 0u;
    uint32_t visited = 0u;
    const uint32_t max_visited = 1000000u;

    while (node != 0u) {
        if (visited >= max_visited || !kern_within(cpu, node, 0x38u)) {
            kern_w32(mem, ebp - 8u, node);
            return 0;
        }
        visited++;

        int needs_call = 0;
        if (kern_r32(mem, node + 0x2cu) != 0u && kern_r8(mem, node + 0x30u) != 0u) {
            uint32_t obj = kern_r32(mem, node + 0x34u);
            needs_call = cnt_should_evict(cpu, mem, obj, gc_timeout, deadline);
        }
        if (needs_call) {
            kern_w32(mem, ebp - 8u, node);
            return 0;
        }

        uint32_t next = kern_r32(mem, node);
        if (next != 0u) {
            node = next;
            continue;
        }

        uint32_t idx;
        if (have_bucket) {
            idx = bucket_idx + 1u;
        } else {
            uint32_t str_ptr = kern_r32(mem, node + 8u);
            if (!kern_within(cpu, str_ptr, 1u)) {
                kern_w32(mem, ebp - 8u, node);
                return 0;
            }
            uint32_t hash = 0u;
            if (!cnt_hash_str(cpu, mem, str_ptr, &hash)) {
                kern_w32(mem, ebp - 8u, node);
                return 0;
            }
            idx = (cnt_hash_final(hash) % count) + 1u;
        }

        uint32_t found = 0u;
        while (idx < count) {
            uint32_t b = kern_r32(mem, begin + idx * 4u);
            if (b != 0u) {
                found = b;
                bucket_idx = idx;
                have_bucket = 1;
                break;
            }
            idx++;
        }
        node = found;
    }

    kern_w32(mem, ebp - 8u, 0u);
    return 1;
}

SIMS_HIDDEN int rt_hook_pass0_skip_004ad3ba(
    GuestCpu *SIMS_RESTRICT cpu, uint8_t *SIMS_RESTRICT mem
) {
    uint32_t ebp = cpu->regs[5];
    if (ebp < 0x20u || !kern_within(cpu, ebp - 0x1cu, 0x2cu)
        || !kern_within(cpu, 0x6f0bccu, 8u)) {
        return 0;
    }
    /* Only the `opt_rect == NULL` variant of `HouseViewer::Draw` may skip Pass 0. */
    if (kern_r32(mem, ebp + 0x0cu) != 0u) {
        return 0;
    }
    uint32_t draw_ctx = kern_r32(mem, ebp + 0x08u);
    if (draw_ctx == 0u || !kern_within(cpu, draw_ctx, 0x68u)) {
        return 0;
    }
    /* flags[0]: color / Z / bit 2 all clear (Pass 0 bitmask = 0x8). */
    if ((kern_r32(mem, draw_ctx + 0x58u) & 7u) != 0u) {
        return 0;
    }
    /* flags[3]: not a custom-origin thumbnail render. */
    if (kern_r32(mem, draw_ctx + 0x64u) != 0u) {
        return 0;
    }
    /* Both locked framebuffer pointers must still be NULL. */
    if (kern_r32(mem, 0x6f0bccu) != 0u || kern_r32(mem, 0x6f0bd0u) != 0u) {
        return 0;
    }

    cpu->regs[6] = kern_r32(mem, ebp - 0x1cu);
    return 1;
}

SIMS_HIDDEN int rt_hook_smooth_pan_004a8d7c(
    GuestCpu *SIMS_RESTRICT cpu, uint8_t *SIMS_RESTRICT mem
) {
    cpu->regs[12] = 0u;
    if (!rt_host_cpu_helper(cpu, mem, 101u)) {
        return 0;
    }
    return (cpu->regs[12] != 0u) ? 1 : 0;
}

SIMS_HIDDEN int rt_hook_ctz_00435221(
    GuestCpu *SIMS_RESTRICT cpu, uint8_t *SIMS_RESTRICT mem, uint32_t entry_va
) {
    (void)entry_va;
    uint32_t esp = cpu->regs[4];
    if (!kern_within(cpu, esp, 12u)) {
        return 0;
    }
    uint32_t ret_addr = kern_r32(mem, esp);
    uint32_t mask = kern_r32(mem, esp + 4u);
    uint32_t mode = kern_r32(mem, esp + 8u);
    if (mask == 0u) {
        return 0;
    }
    uint32_t n = (uint32_t)__builtin_ctz(mask);
    if (mode == 1u || mode == 4u) {
        n += 1u;
    } else if (mode == 3u) {
        n += 2u;
    }
    cpu->regs[0] = n;
    cpu->regs[14] = ret_addr;
    cpu->regs[4] = esp + 4u;
    return 1;
}

SIMS_HIDDEN int rt_hook_strlen_006347d0(
    GuestCpu *SIMS_RESTRICT cpu, uint8_t *SIMS_RESTRICT mem, uint32_t entry_va
) {
    (void)entry_va;
    uint32_t esp = cpu->regs[4];
    if (!kern_within(cpu, esp, 8u)) {
        return 0;
    }
    uint32_t ret_addr = kern_r32(mem, esp);
    uint32_t s = kern_r32(mem, esp + 4u);
    if (!kern_within(cpu, s, 1u)) {
        return 0;
    }
    uint64_t avail = cpu->mem_size - (uint64_t)s;
    size_t max_scan = (avail > 65536ULL) ? 65536u : (size_t)avail;
    const uint8_t *base = mem + (uintptr_t)s;
    const void *nul = memchr(base, 0, max_scan);
    if (!nul) {
        return 0;
    }
    cpu->regs[0] = (uint32_t)((const uint8_t *)nul - base);
    cpu->regs[14] = ret_addr;
    cpu->regs[4] = esp + 4u;
    return 1;
}

SIMS_HIDDEN int rt_hook_vis_mask_004ac1c2(
    GuestCpu *SIMS_RESTRICT cpu, uint8_t *SIMS_RESTRICT mem
) {
    uint32_t eax = cpu->regs[0];
    uint32_t ebx = cpu->regs[3];
    uint32_t ebp = cpu->regs[5];

    if (ebp < 0x250u
        || !kern_within(cpu, ebp - 0x250u, 512u)
        || !kern_within(cpu, ebp - 0x3cu, 0x24u)
        || !kern_within(cpu, ebx + 0x208u, 512u)
        || !kern_within(cpu, ebx + 0x4eu, 1u)
        || !kern_within(cpu, 0x006e54dcu, 4u)) {
        return 0;
    }
    uint32_t obj_dc = kern_r32(mem, 0x006e54dcu);
    if (!kern_within(cpu, obj_dc, 0x14u)) {
        return 0;
    }
    int32_t size = (int32_t)kern_r32(mem, obj_dc + 0x10u);
    uint8_t dirty = kern_r8(mem, ebx + 0x4eu);

    int32_t y0 = 0;
    int32_t x0 = 0;
    uint32_t x_raw = 0u;
    if (dirty == 0u) {
        if (!kern_within(cpu, eax + 0x70u, 0x0cu)) {
            return 0;
        }
        uint32_t y_raw = kern_r32(mem, eax + 0x78u);
        x_raw = kern_r32(mem, eax + 0x70u);
        y0 = (int32_t)(int8_t)(y_raw & 0xffu);
        x0 = (int32_t)(int8_t)(x_raw & 0xffu);
        if (size > 0 && (size > 256 || y0 < 0 || y0 + size > 64)) {
            return 0;
        }
    }

    /* Step 1: XOR 64 x 64-bit rows: [ebp - 0x250] ^= [ebx + 0x208]. */
    uint8_t *dst_rows = mem + (uintptr_t)(ebp - 0x250u);
    const uint8_t *src_rows = mem + (uintptr_t)(ebx + 0x208u);
    for (uint32_t i = 0u; i < 64u; i++) {
        uint64_t a_v = 0ULL, b_v = 0ULL;
        __builtin_memcpy(&a_v, dst_rows + (size_t)i * 8u, 8u);
        __builtin_memcpy(&b_v, src_rows + (size_t)i * 8u, 8u);
        a_v ^= b_v;
        __builtin_memcpy(dst_rows + (size_t)i * 8u, &a_v, 8u);
    }

    kern_w32(mem, ebp - 0x3cu, (uint32_t)size);
    if (dirty == 0u) {
        kern_w32(mem, ebp - 0x1cu, 0u);
        kern_w32(mem, ebp - 0x34u, x_raw);
        if (size > 0) {
            uint64_t x_mask = 0ULL;
            for (int32_t dx = 0; dx < size; dx++) {
                uint32_t sh = (uint32_t)(uint8_t)(x0 + dx);
                if (sh < 64u) {
                    x_mask |= (1ULL << sh);
                }
            }
            if (x_mask != 0ULL) {
                for (int32_t dy = 0; dy < size; dy++) {
                    uint64_t rv = 0ULL;
                    __builtin_memcpy(&rv, dst_rows + (size_t)(y0 + dy) * 8u, 8u);
                    if ((rv & x_mask) != 0ULL) {
                        kern_w8(mem, ebx + 0x4eu, 1u);
                        break;
                    }
                }
            }
        }
    }
    return 1;
}

KERN_INLINE int cnt_iso_sort_less_004404c9(
    const GuestCpu *cpu, const uint8_t *mem,
    uint32_t rot, uint32_t a_obj, uint32_t b_obj, uint32_t *out_less
) {
    if (!kern_within(cpu, a_obj + 0xfcu, 3u) || !kern_within(cpu, b_obj + 0xfcu, 3u)) {
        return 0;
    }
    int32_t ax = (int32_t)(int8_t)mem[(uintptr_t)(a_obj + 0xfcu)];
    int32_t ay = (int32_t)(int8_t)mem[(uintptr_t)(a_obj + 0xfdu)];
    int32_t bx = (int32_t)(int8_t)mem[(uintptr_t)(b_obj + 0xfcu)];
    int32_t by = (int32_t)(int8_t)mem[(uintptr_t)(b_obj + 0xfdu)];
    if (rot != 0u) {
        uint32_t base_r = (rot << 6) - 0x40u;
        uint32_t idx_a = (((base_r + (uint32_t)ax) << 6) + (uint32_t)ay) << 1;
        uint32_t idx_b = (((base_r + (uint32_t)bx) << 6) + (uint32_t)by) << 1;
        if (!kern_within(cpu, CNT_ROT_TABLE_VA + idx_a, 2u)
            || !kern_within(cpu, CNT_ROT_TABLE_VA + idx_b, 2u)) {
            return 0;
        }
        ax = (int32_t)(int8_t)mem[(uintptr_t)(CNT_ROT_TABLE_VA + idx_a)];
        ay = (int32_t)(int8_t)mem[(uintptr_t)(CNT_ROT_TABLE_VA + idx_a + 1u)];
        bx = (int32_t)(int8_t)mem[(uintptr_t)(CNT_ROT_TABLE_VA + idx_b)];
        by = (int32_t)(int8_t)mem[(uintptr_t)(CNT_ROT_TABLE_VA + idx_b + 1u)];
    }
    int32_t asum = ax + ay;
    int32_t bsum = bx + by;
    *out_less = (asum != bsum) ? (uint32_t)(asum < bsum) : (uint32_t)((ax - ay) < (bx - by));
    return 1;
}

SIMS_HIDDEN int rt_hook_iso_sort_cmp_004404c9(
    GuestCpu *SIMS_RESTRICT cpu, uint8_t *SIMS_RESTRICT mem, uint32_t entry_va
) {
    (void)entry_va;
    uint32_t esp = cpu->regs[4];
    if (!kern_within(cpu, esp, 12u) || !kern_within(cpu, 0x006e54d8u, 4u)) {
        return 0;
    }
    uint32_t ret_addr = kern_r32(mem, esp);
    uint32_t a_obj = kern_r32(mem, esp + 4u);
    uint32_t b_obj = kern_r32(mem, esp + 8u);
    uint32_t g_ptr = kern_r32(mem, 0x006e54d8u);
    if (!kern_within(cpu, g_ptr + 0x84u, 4u)) {
        return 0;
    }
    uint32_t rot = kern_r32(mem, g_ptr + 0x84u);
    uint32_t less = 0u;
    if (!cnt_iso_sort_less_004404c9(cpu, mem, rot, a_obj, b_obj, &less)) {
        return 0;
    }
    cpu->regs[0] = less;
    cpu->regs[14] = ret_addr;
    cpu->regs[4] = esp + 4u;
    return 1;
}

SIMS_HIDDEN int rt_hook_iso_sort_part_0044a347(
    GuestCpu *SIMS_RESTRICT cpu, uint8_t *SIMS_RESTRICT mem, uint32_t entry_va
) {
    (void)entry_va;
    uint32_t esp = cpu->regs[4];
    if (!kern_within(cpu, esp, 20u) || !kern_within(cpu, 0x006e54d8u, 4u)) {
        return 0;
    }
    uint32_t cmp_fn = kern_r32(mem, esp + 16u);
    if (cmp_fn != 0x004404c9u) {
        return 0;
    }
    uint32_t ret_addr = kern_r32(mem, esp);
    uint32_t first = kern_r32(mem, esp + 4u);
    uint32_t last = kern_r32(mem, esp + 8u);
    uint32_t pivot = kern_r32(mem, esp + 12u);
    uint32_t g_ptr = kern_r32(mem, 0x006e54d8u);
    if (last <= first || ((last - first) & 3u) != 0u
        || !kern_within(cpu, first, last - first)
        || !kern_within(cpu, g_ptr + 0x84u, 4u)) {
        return 0;
    }
    uint32_t rot = kern_r32(mem, g_ptr + 0x84u);

    /* Validate all object pointers before mutating the array. */
    uint32_t n = (last - first) >> 2;
    if (n > 16384u) {
        return 0;
    }
    uint32_t dummy = 0u;
    if (!cnt_iso_sort_less_004404c9(cpu, mem, rot, pivot, pivot, &dummy)) {
        return 0;
    }
    for (uint32_t i = 0u; i < n; i++) {
        uint32_t obj = kern_r32(mem, first + (i << 2));
        if (!cnt_iso_sort_less_004404c9(cpu, mem, rot, obj, pivot, &dummy)) {
            return 0;
        }
    }

    uint32_t f = first;
    uint32_t l = last;
    for (;;) {
        for (;;) {
            if (f >= last) {
                return 0;
            }
            uint32_t less = 0u;
            (void)cnt_iso_sort_less_004404c9(cpu, mem, rot, kern_r32(mem, f), pivot, &less);
            if (!less) {
                break;
            }
            f += 4u;
        }
        l -= 4u;
        for (;;) {
            if (l < first) {
                return 0;
            }
            uint32_t less = 0u;
            (void)cnt_iso_sort_less_004404c9(cpu, mem, rot, pivot, kern_r32(mem, l), &less);
            if (!less) {
                break;
            }
            l -= 4u;
        }
        if (f >= l) {
            break;
        }
        uint32_t tmp = kern_r32(mem, f);
        kern_w32(mem, f, kern_r32(mem, l));
        kern_w32(mem, l, tmp);
        f += 4u;
    }

    cpu->regs[0] = f;
    cpu->regs[14] = ret_addr;
    cpu->regs[4] = esp + 4u;
    return 1;
}

SIMS_HIDDEN int rt_hook_iso_sort_ins_0044a7a2(
    GuestCpu *SIMS_RESTRICT cpu, uint8_t *SIMS_RESTRICT mem, uint32_t entry_va
) {
    (void)entry_va;
    uint32_t esp = cpu->regs[4];
    if (!kern_within(cpu, esp, 20u) || !kern_within(cpu, 0x006e54d8u, 4u)) {
        return 0;
    }
    uint32_t cmp_fn = kern_r32(mem, esp + 16u);
    if (cmp_fn != 0x004404c9u) {
        return 0;
    }
    uint32_t ret_addr = kern_r32(mem, esp);
    uint32_t first = kern_r32(mem, esp + 4u);
    uint32_t last = kern_r32(mem, esp + 8u);
    uint32_t g_ptr = kern_r32(mem, 0x006e54d8u);
    if (last < first || ((last - first) & 3u) != 0u
        || !kern_within(cpu, g_ptr + 0x84u, 4u)) {
        return 0;
    }
    if (first == last) {
        cpu->regs[14] = ret_addr;
        cpu->regs[4] = esp + 4u;
        return 1;
    }
    uint32_t n = (last - first) >> 2;
    if (n > 16384u || first < 0x10004u
        || !kern_within(cpu, first - 4u, (last - first) + 4u)) {
        return 0;
    }
    uint32_t rot = kern_r32(mem, g_ptr + 0x84u);

    /* Validate sentinel [first - 4] and all elements [first .. last) up front. */
    uint32_t sent = kern_r32(mem, first - 4u);
    uint32_t dummy = 0u;
    if (!cnt_iso_sort_less_004404c9(cpu, mem, rot, sent, sent, &dummy)) {
        return 0;
    }
    for (uint32_t i = 0u; i < n; i++) {
        uint32_t obj = kern_r32(mem, first + (i << 2));
        if (!cnt_iso_sort_less_004404c9(cpu, mem, rot, obj, sent, &dummy)) {
            return 0;
        }
        /* Unguarded insertion sort requires sentinel <= every element. */
        if (dummy != 0u) {
            return 0;
        }
    }

    for (uint32_t cur = first; cur != last; cur += 4u) {
        uint32_t val = kern_r32(mem, cur);
        uint32_t hole = cur;
        uint32_t prev = cur - 4u;
        for (;;) {
            uint32_t prev_val = kern_r32(mem, prev);
            uint32_t less = 0u;
            (void)cnt_iso_sort_less_004404c9(cpu, mem, rot, val, prev_val, &less);
            if (!less) {
                break;
            }
            kern_w32(mem, hole, prev_val);
            hole = prev;
            prev -= 4u;
        }
        kern_w32(mem, hole, val);
    }

    cpu->regs[14] = ret_addr;
    cpu->regs[4] = esp + 4u;
    return 1;
}

SIMS_HIDDEN int rt_hook_aulldvrm_0060c6e4(
    GuestCpu *SIMS_RESTRICT cpu, uint8_t *SIMS_RESTRICT mem, uint32_t entry_va
) {
    (void)entry_va;
    uint32_t esp = cpu->regs[4];
    if (!kern_within(cpu, esp, 0x18u)) {
        return 0;
    }
    uint32_t ret_addr = kern_r32(mem, esp);
    uint64_t num = (uint64_t)kern_r32(mem, esp + 0x04u)
                 | ((uint64_t)kern_r32(mem, esp + 0x08u) << 32);
    uint64_t den = (uint64_t)kern_r32(mem, esp + 0x0cu)
                 | ((uint64_t)kern_r32(mem, esp + 0x10u) << 32);
    uint32_t rem_ptr = kern_r32(mem, esp + 0x14u);
    if (den == 0ULL) {
        return 0;
    }
    if (rem_ptr != 0u && !kern_within(cpu, rem_ptr, 8u)) {
        return 0;
    }
    uint64_t q = num / den;
    uint64_t r = num % den;
    if (rem_ptr != 0u) {
        kern_w32(mem, rem_ptr, (uint32_t)r);
        kern_w32(mem, rem_ptr + 4u, (uint32_t)(r >> 32));
    }
    cpu->regs[0] = (uint32_t)q;
    cpu->regs[2] = (uint32_t)(q >> 32);
    cpu->regs[14] = ret_addr;
    cpu->regs[4] = esp + 0x18u;
    return 1;
}

/* === Bucket 1A/1C: symphonia MP3 Decode & NEON Audio === */
SIMS_HIDDEN int rt_hook_mp3_decode_0062f56b(
    GuestCpu *SIMS_RESTRICT cpu, uint8_t *SIMS_RESTRICT mem, uint32_t entry_va
) {
    (void)entry_va;
    cpu->regs[12] = 0u;
    if (!rt_host_cpu_helper(cpu, mem, 100u)) {
        return 0;
    }
    return (cpu->regs[12] != 0u) ? 1 : 0;
}

SIMS_HIDDEN int rt_hook_mp3_deint_005f7cc6(
    GuestCpu *SIMS_RESTRICT cpu, uint8_t *SIMS_RESTRICT mem
) {
    uint32_t esi = cpu->regs[6];
    int32_t channels = (int32_t)cpu->regs[0];
    int32_t count = (int32_t)cpu->regs[7];
    uint32_t ebp = cpu->regs[5];

    if ((channels != 1 && channels != 2) || count <= 0 || ebp < 0x10u) {
        return 0;
    }
    if (!kern_within(cpu, ebp - 0x10u, 0x1cu) || !kern_within(cpu, esi, 0x4a58u)) {
        return 0;
    }

    uint32_t out_ch_ptrs = kern_r32(mem, ebp + 0x08u);
    int32_t dst_off = (int32_t)kern_r32(mem, ebp - 0x08u);
    int32_t src_off = (int32_t)kern_r32(mem, esi + 0x4a54u);
    if (dst_off < 0 || src_off < 0 || !kern_within(cpu, out_ch_ptrs, (uint32_t)channels * 4u)) {
        return 0;
    }

    uint64_t ch_u = (uint64_t)(uint32_t)channels;
    uint64_t cnt_u = (uint64_t)(uint32_t)count;
    uint64_t src_off_bytes = (uint64_t)(uint32_t)src_off * ch_u * 2ull;
    uint64_t src_bytes_64 = cnt_u * ch_u * 2ull;
    uint64_t dst_off_bytes = (uint64_t)(uint32_t)dst_off * 2ull;
    uint64_t dst_bytes_64 = cnt_u * 2ull;
    uint64_t src_start_64 = (uint64_t)esi + 0x1244ull + src_off_bytes;

    if (src_bytes_64 > 0xffffffffull || dst_bytes_64 > 0xffffffffull
        || dst_off_bytes > 0xffffffffull || src_start_64 > 0xffffffffull) {
        return 0;
    }
    uint32_t src_start = (uint32_t)src_start_64;
    uint32_t src_bytes = (uint32_t)src_bytes_64;
    uint32_t dst_bytes = (uint32_t)dst_bytes_64;
    uint32_t dst_byte_off = (uint32_t)dst_off_bytes;
    if (!kern_within(cpu, src_start, src_bytes)) {
        return 0;
    }

    if (channels == 1) {
        uint32_t ch0 = kern_r32(mem, out_ch_ptrs);
        if (ch0 != 0u) {
            uint64_t dst0_64 = (uint64_t)ch0 + (uint64_t)dst_byte_off;
            if (dst0_64 > 0xffffffffull) {
                return 0;
            }
            uint32_t dst0 = (uint32_t)dst0_64;
            if (!kern_within(cpu, dst0, dst_bytes)
                || !kern_disjoint(src_start, src_bytes, dst0, dst_bytes)) {
                return 0;
            }
            __builtin_memcpy(mem + (uintptr_t)dst0, mem + (uintptr_t)src_start, (size_t)dst_bytes);
        }
    } else {
        uint32_t ch0 = kern_r32(mem, out_ch_ptrs);
        uint32_t ch1 = kern_r32(mem, out_ch_ptrs + 4u);
        uint32_t d0 = 0u;
        uint32_t d1 = 0u;
        if (ch0 != 0u) {
            uint64_t a0 = (uint64_t)ch0 + (uint64_t)dst_byte_off;
            if (a0 > 0xffffffffull) {
                return 0;
            }
            d0 = (uint32_t)a0;
            if (!kern_within(cpu, d0, dst_bytes)
                || !kern_disjoint(src_start, src_bytes, d0, dst_bytes)) {
                return 0;
            }
        }
        if (ch1 != 0u) {
            uint64_t a1 = (uint64_t)ch1 + (uint64_t)dst_byte_off;
            if (a1 > 0xffffffffull) {
                return 0;
            }
            d1 = (uint32_t)a1;
            if (!kern_within(cpu, d1, dst_bytes)
                || !kern_disjoint(src_start, src_bytes, d1, dst_bytes)) {
                return 0;
            }
        }
        if (ch0 != 0u && ch1 != 0u && !kern_disjoint(d0, dst_bytes, d1, dst_bytes)) {
            return 0;
        }

        const uint8_t *sp = mem + (uintptr_t)src_start;
        uint32_t n = (uint32_t)cnt_u;
        uint32_t i = 0u;
        if (ch0 != 0u && ch1 != 0u) {
            uint8_t *p0 = mem + (uintptr_t)d0;
            uint8_t *p1 = mem + (uintptr_t)d1;
#if defined(__aarch64__)
            for (; i + 8u <= n; i += 8u) {
                uint16_t tmp[16];
                __builtin_memcpy(tmp, sp + (size_t)i * 4u, 32);
                uint16x8x2_t pair = vld2q_u16(tmp);
                vst1q_u8(p0 + (size_t)i * 2u, vreinterpretq_u8_u16(pair.val[0]));
                vst1q_u8(p1 + (size_t)i * 2u, vreinterpretq_u8_u16(pair.val[1]));
            }
#endif
            for (; i < n; i++) {
                const uint8_t *s = sp + (size_t)i * 4u;
                p0[(size_t)i * 2u] = s[0];
                p0[(size_t)i * 2u + 1u] = s[1];
                p1[(size_t)i * 2u] = s[2];
                p1[(size_t)i * 2u + 1u] = s[3];
            }
        } else if (ch0 != 0u) {
            uint8_t *p0 = mem + (uintptr_t)d0;
            for (; i < n; i++) {
                const uint8_t *s = sp + (size_t)i * 4u;
                p0[(size_t)i * 2u] = s[0];
                p0[(size_t)i * 2u + 1u] = s[1];
            }
        } else if (ch1 != 0u) {
            uint8_t *p1 = mem + (uintptr_t)d1;
            for (; i < n; i++) {
                const uint8_t *s = sp + (size_t)i * 4u + 2u;
                p1[(size_t)i * 2u] = s[0];
                p1[(size_t)i * 2u + 1u] = s[1];
            }
        }
    }

    cpu->regs[3] = 0u; /* EBX = 0 */
    return 1;
}

SIMS_HIDDEN int rt_hook_mp3_reint_005f8ff7(
    GuestCpu *SIMS_RESTRICT cpu, uint8_t *SIMS_RESTRICT mem
) {
    uint32_t esi = cpu->regs[6];
    uint32_t ebp = cpu->regs[5];
    uint32_t ebx = cpu->regs[3];
    uint32_t ecx = cpu->regs[1];
    uint32_t eax = cpu->regs[0];

    if (!kern_within(cpu, esi, 0x1080u)
        || (uint64_t)ebp + 0x10ull > cpu->mem_size
        || !kern_within(cpu, ebp + 0x0cu, 4u)) {
        return 0;
    }

    uint32_t written = kern_r32(mem, esi + 0x1058u);
    uint32_t limit = kern_r32(mem, ebp + 0x0cu);
    uint16_t channels = kern_r16(mem, esi + 0x107cu);
    uint32_t right_ptr = kern_r32(mem, esi + 0x1064u);

    if (ecx >= eax || written >= limit) {
        return 1;
    }
    if (channels != 1u && channels != 2u) {
        return 0;
    }
    uint32_t left_bytes = eax - ecx;
    if ((left_bytes & 1u) != 0u) {
        return 0;
    }

    uint32_t avail_src = left_bytes >> 1;
    uint32_t avail_dst = limit - written;
    uint32_t n = (avail_src < avail_dst) ? avail_src : avail_dst;
    uint64_t src_bytes_64 = (uint64_t)n * 2ull;
    uint64_t dst_bytes_64 = (uint64_t)n * (uint64_t)channels * 2ull;
    if (src_bytes_64 > 0xffffffffull || dst_bytes_64 > 0xffffffffull) {
        return 0;
    }
    uint32_t src_bytes = (uint32_t)src_bytes_64;
    uint32_t dst_bytes = (uint32_t)dst_bytes_64;

    if (!kern_within(cpu, ecx, src_bytes)
        || !kern_within(cpu, ebx, dst_bytes)
        || (channels == 2u && !kern_within(cpu, right_ptr, src_bytes))
        || !kern_disjoint(ebx, dst_bytes, ecx, src_bytes)
        || (channels == 2u && !kern_disjoint(ebx, dst_bytes, right_ptr, src_bytes))) {
        return 0;
    }

    const uint8_t *lp = mem + (uintptr_t)ecx;
    uint8_t *dp = mem + (uintptr_t)ebx;
    if (channels == 2u) {
        const uint8_t *rp = mem + (uintptr_t)right_ptr;
        uint32_t i = 0u;
#if defined(__aarch64__)
        for (; i + 8u <= n; i += 8u) {
            uint16x8_t v_l = vreinterpretq_u16_u8(vld1q_u8(lp + (size_t)i * 2u));
            uint16x8_t v_r = vreinterpretq_u16_u8(vld1q_u8(rp + (size_t)i * 2u));
            uint16x8x2_t pair;
            pair.val[0] = v_l;
            pair.val[1] = v_r;
            uint16_t out[16];
            vst2q_u16(out, pair);
            __builtin_memcpy(dp + (size_t)i * 4u, out, 32);
        }
#endif
        for (; i < n; i++) {
            size_t si = (size_t)i * 2u;
            size_t di = (size_t)i * 4u;
            dp[di] = lp[si];
            dp[di + 1u] = lp[si + 1u];
            dp[di + 2u] = rp[si];
            dp[di + 3u] = rp[si + 1u];
        }
        kern_w32(mem, esi + 0x1064u, right_ptr + src_bytes);
    } else {
        __builtin_memcpy(dp, lp, (size_t)src_bytes);
    }

    uint32_t new_left = ecx + src_bytes;
    kern_w32(mem, esi + 0x1060u, new_left);
    kern_w32(mem, esi + 0x1058u, written + n);
    cpu->regs[1] = new_left;       /* ECX */
    cpu->regs[3] = ebx + dst_bytes; /* EBX */
    return 1;
}

/* === Bucket 1C: EA XA ADPCM (bit-exact FP_CONTRACT OFF) === */
#pragma STDC FP_CONTRACT OFF

KERN_INLINE int kern_eaxa_step_mono_inner(
    const GuestCpu *cpu,
    uint8_t *mem,
    uint32_t this_ptr,
    uint16_t *out_s0,
    uint16_t *out_s1
) {
    const uint32_t coef_table_base = 0x006d7c8cu;
    const uint32_t magic_addr = 0x00673d40u;

    if (!kern_within(cpu, this_ptr, 0xf70u)
        || !kern_within(cpu, coef_table_base, 0x420u)
        || !kern_within(cpu, magic_addr, 8u)) {
        return 0;
    }

    int32_t pos = (int32_t)kern_r32(mem, this_ptr + 0xf04u);
    uint32_t rem_pairs = kern_r32(mem, this_ptr + 0xf08u);
    if (pos < 0 || pos >= 0xf00) {
        return 0; /* Refill required via 0x5fc3af */
    }

    float c1, c2;
    uint32_t shift;
    if (rem_pairs == 0u) {
        if (pos + 1 >= 0xf00) {
            return 0; /* Misaligned header at buffer end */
        }
        uint8_t hdr = kern_r8(mem, this_ptr + 4u + (uint32_t)pos);
        uint32_t coef_idx = (uint32_t)(hdr >> 4);
        if (coef_idx >= 4u) {
            return 0;
        }
        c1 = kern_rf32(mem, coef_table_base + coef_idx * 4u);
        c2 = kern_rf32(mem, coef_table_base + 0x10u + coef_idx * 4u);
        uint32_t c1_bits, c2_bits;
        __builtin_memcpy(&c1_bits, &c1, 4);
        __builtin_memcpy(&c2_bits, &c2, 4);
        kern_w32(mem, this_ptr + 0xf10u, c1_bits);
        kern_w32(mem, this_ptr + 0xf14u, c2_bits);
        rem_pairs = 0x0eu;
        shift = (uint32_t)(hdr & 0x0fu);
        kern_w32(mem, this_ptr + 0xf40u, shift);
        pos += 1;
    } else {
        c1 = kern_rf32(mem, this_ptr + 0xf10u);
        c2 = kern_rf32(mem, this_ptr + 0xf14u);
        shift = kern_r32(mem, this_ptr + 0xf40u);
        if (shift >= 16u) {
            return 0;
        }
    }

    uint8_t byte = kern_r8(mem, this_ptr + 4u + (uint32_t)pos);
    uint32_t nib0 = (uint32_t)(byte >> 4);
    uint32_t nib1 = (uint32_t)(byte & 0x0fu);
    kern_w32(mem, this_ptr + 0xf30u, nib0);
    kern_w32(mem, this_ptr + 0xf34u, nib1);

    double prev0 = (double)(int32_t)kern_r32(mem, this_ptr + 0xf20u);
    double prev1 = (double)(int32_t)kern_r32(mem, this_ptr + 0xf24u);
    double magic = kern_rf64(mem, magic_addr);

    double delta0 = (double)kern_rf32(mem, coef_table_base + 0x20u + ((shift << 4) + nib0) * 4u);
    double delta1 = (double)kern_rf32(mem, coef_table_base + 0x20u + ((shift << 4) + nib1) * 4u);
    double c1d = (double)c1;
    double c2d = (double)c2;

    double s0_f = (prev1 * c2d + delta0) + (prev0 * c1d);
    double s0_round = s0_f + magic;
    uint64_t s0_bits;
    __builtin_memcpy(&s0_bits, &s0_round, 8);
    int32_t s0_i32 = (int32_t)((uint32_t)s0_bits + 0x80000000u);
    kern_w32(mem, this_ptr + 0xf24u, (uint32_t)s0_i32);

    double s1_f = ((double)s0_i32 * c1d + delta1) + (prev0 * c2d);
    double s1_round = s1_f + magic;
    uint64_t s1_bits;
    __builtin_memcpy(&s1_bits, &s1_round, 8);
    int32_t s1_i32 = (int32_t)((uint32_t)s1_bits + 0x80000000u);
    kern_w32(mem, this_ptr + 0xf20u, (uint32_t)s1_i32);

    kern_w32(mem, this_ptr + 0xf04u, (uint32_t)(pos + 1));
    kern_w32(mem, this_ptr + 0xf08u, rem_pairs - 1u);

    *out_s0 = (uint16_t)(uint32_t)s0_i32;
    *out_s1 = (uint16_t)(uint32_t)s1_i32;
    return 1;
}

SIMS_HIDDEN int rt_hook_eaxa_decode_005fbf78(
    GuestCpu *SIMS_RESTRICT cpu, uint8_t *SIMS_RESTRICT mem
) {
    uint32_t ebp = cpu->regs[5];
    uint32_t ebx = cpu->regs[3];
    uint32_t edi = cpu->regs[7];
    if (edi == 0u || edi > 65536u || ebp < 4u || !kern_within(cpu, ebp - 4u, 16u)) {
        return 0;
    }

    uint32_t this_ptr = kern_r32(mem, ebp - 4u);
    uint32_t out_ptr = kern_r32(mem, ebp + 8u);
    if (ebx != out_ptr + 2u) {
        return 0;
    }
    uint32_t out_bytes = edi * 4u;
    if (!kern_within(cpu, out_ptr, out_bytes)
        || !kern_within(cpu, this_ptr, 0xf70u)
        || !kern_disjoint(out_ptr, out_bytes, this_ptr, 0xf70u)) {
        return 0;
    }

    int done_any = 0;
    while (edi > 0u) {
        uint16_t s0 = 0u, s1 = 0u;
        if (!kern_eaxa_step_mono_inner(cpu, mem, this_ptr, &s0, &s1)) {
            if (done_any) {
                kern_w32(mem, ebp + 8u, out_ptr);
                cpu->regs[3] = ebx;
                cpu->regs[7] = edi;
            }
            return 0;
        }
        kern_w16(mem, out_ptr, s0);
        kern_w16(mem, out_ptr + 2u, s1);
        out_ptr += 4u;
        ebx += 4u;
        edi -= 1u;
        done_any = 1;
    }

    kern_w32(mem, ebp + 8u, out_ptr);
    cpu->regs[3] = ebx;
    cpu->regs[7] = 0u;
    return 1;
}

#pragma STDC FP_CONTRACT DEFAULT
