//! Architecture-tuned SIMD kernels (`aarch64` NEON, `x86_64` AVX2+FMA / SSE2, and 4-way
//! unrolled portable fallback) for Ridge regression, RLS / Sherman–Morrison, and `int8` scoring.
//!
//! Rust does not auto-vectorize floating-point dot-product reductions by default because
//! IEEE-754 addition is non-associative. Explicit multi-accumulator SIMD FMA kernels
//! saturate all vector FP pipelines and remove loop-carried latency stalls.

/// Compute the inner product `sum_i a[i] * b[i]` using multi-accumulator SIMD FMA.
#[inline]
pub fn dot_f64(a: &[f64], b: &[f64]) -> f64 {
    let n = a.len().min(b.len());
    if n == 0 {
        return 0.0;
    }

    #[cfg(target_arch = "aarch64")]
    {
        // SAFETY: NEON is mandatory on all aarch64 targets; pointer bounds are checked by `n`.
        unsafe { dot_f64_neon(a.as_ptr(), b.as_ptr(), n) }
    }

    #[cfg(target_arch = "x86_64")]
    {
        if std::arch::is_x86_feature_detected!("avx2") && std::arch::is_x86_feature_detected!("fma")
        {
            // SAFETY: AVX2+FMA verified at runtime; pointer bounds checked by `n`.
            return unsafe { dot_f64_avx2_fma(a.as_ptr(), b.as_ptr(), n) };
        }
        // SAFETY: SSE2 is mandatory on all x86_64 targets; pointer bounds checked by `n`.
        unsafe { dot_f64_sse2(a.as_ptr(), b.as_ptr(), n) }
    }

    #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
    {
        dot_f64_scalar(a, b, n)
    }
}

/// Compute `dst[i] = alpha * src[i] + dst[i]` (fused multiply-add when available) using SIMD.
///
/// Using fused multiply-add guarantees IEEE-754 commutativity in `(alpha, src[i])`, which
/// preserves exact bit-for-bit symmetry during rank-1 updates `P <- P ± v v^T`.
#[inline]
pub fn axpy_f64(dst: &mut [f64], src: &[f64], alpha: f64) {
    let n = dst.len().min(src.len());
    if n == 0 || alpha == 0.0 {
        return;
    }

    #[cfg(target_arch = "aarch64")]
    {
        // SAFETY: NEON is mandatory on all aarch64 targets; slices cannot alias (`&mut` vs `&`).
        unsafe { axpy_f64_neon(dst.as_mut_ptr(), src.as_ptr(), alpha, n) }
    }

    #[cfg(target_arch = "x86_64")]
    {
        if std::arch::is_x86_feature_detected!("avx2") && std::arch::is_x86_feature_detected!("fma")
        {
            // SAFETY: AVX2+FMA verified at runtime; slices cannot alias.
            return unsafe { axpy_f64_avx2_fma(dst.as_mut_ptr(), src.as_ptr(), alpha, n) };
        }
        // SAFETY: SSE2 is mandatory on all x86_64 targets; slices cannot alias.
        unsafe { axpy_f64_sse2(dst.as_mut_ptr(), src.as_ptr(), alpha, n) }
    }

    #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
    {
        axpy_f64_scalar(dst, src, alpha, n);
    }
}

/// Compute `out[r] = dot(mat[r * dim .. (r + 1) * dim], x)` for every row in `mat`
/// using 4-row register-blocked SIMD FMA (reusing each loaded vector of `x` across 4 rows).
#[inline]
pub fn matvec_rows_f64(mat: &[f64], x: &[f64], dim: usize, out: &mut [f64]) {
    let n_rows = out.len();
    debug_assert_eq!(mat.len(), n_rows * dim);
    debug_assert_eq!(x.len(), dim);
    if n_rows == 0 || dim == 0 {
        out.fill(0.0);
        return;
    }

    #[cfg(target_arch = "aarch64")]
    {
        // SAFETY: NEON is mandatory on aarch64; bounds verified above.
        unsafe { matvec_rows_f64_neon(mat.as_ptr(), x.as_ptr(), dim, n_rows, out.as_mut_ptr()) };
        return;
    }

    #[cfg(target_arch = "x86_64")]
    {
        if std::arch::is_x86_feature_detected!("avx2") && std::arch::is_x86_feature_detected!("fma")
        {
            // SAFETY: AVX2+FMA verified at runtime; bounds verified above.
            unsafe {
                matvec_rows_f64_avx2_fma(mat.as_ptr(), x.as_ptr(), dim, n_rows, out.as_mut_ptr());
            }
            return;
        }
    }

    #[allow(unreachable_code)]
    for (r, slot) in out.iter_mut().enumerate() {
        *slot = dot_f64(&mat[r * dim..(r + 1) * dim], x);
    }
}

/// Apply `mat[r, j] = fma(scales[r], v[j], mat[r, j])` for every row in `mat`
/// using 4-row register-blocked SIMD FMA (reusing each loaded vector of `v` across 4 rows).
#[inline]
pub fn rank1_rows_f64(mat: &mut [f64], v: &[f64], scales: &[f64], dim: usize) {
    let n_rows = scales.len();
    debug_assert_eq!(mat.len(), n_rows * dim);
    debug_assert_eq!(v.len(), dim);
    if n_rows == 0 || dim == 0 {
        return;
    }

    #[cfg(target_arch = "aarch64")]
    {
        // SAFETY: NEON is mandatory on aarch64; slices cannot alias and bounds verified above.
        unsafe { rank1_rows_f64_neon(mat.as_mut_ptr(), v.as_ptr(), scales.as_ptr(), dim, n_rows) };
        return;
    }

    #[cfg(target_arch = "x86_64")]
    {
        if std::arch::is_x86_feature_detected!("avx2") && std::arch::is_x86_feature_detected!("fma")
        {
            // SAFETY: AVX2+FMA verified at runtime; bounds verified above.
            unsafe {
                rank1_rows_f64_avx2_fma(
                    mat.as_mut_ptr(),
                    v.as_ptr(),
                    scales.as_ptr(),
                    dim,
                    n_rows,
                );
            }
            return;
        }
    }

    #[allow(unreachable_code)]
    for (r, &scale) in scales.iter().enumerate() {
        axpy_f64(&mut mat[r * dim..(r + 1) * dim], v, scale);
    }
}

/// Compute the inner product `sum_i a[i] * b[i]` in `f32` using multi-accumulator SIMD FMA.
#[inline]
pub fn dot_f32(a: &[f32], b: &[f32]) -> f32 {
    let n = a.len().min(b.len());
    if n == 0 {
        return 0.0;
    }

    #[cfg(target_arch = "aarch64")]
    {
        // SAFETY: NEON is mandatory on all aarch64 targets.
        unsafe { dot_f32_neon(a.as_ptr(), b.as_ptr(), n) }
    }

    #[cfg(target_arch = "x86_64")]
    {
        if std::arch::is_x86_feature_detected!("avx2") && std::arch::is_x86_feature_detected!("fma")
        {
            // SAFETY: AVX2+FMA verified at runtime.
            return unsafe { dot_f32_avx2_fma(a.as_ptr(), b.as_ptr(), n) };
        }
        // SAFETY: SSE2 is mandatory on all x86_64 targets.
        unsafe { dot_f32_sse2(a.as_ptr(), b.as_ptr(), n) }
    }

    #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
    {
        dot_f32_scalar(a, b, n)
    }
}

/// Compute `(sum_i (q[i] as f32) * w[i], sum_i (q[i] as i32)^2)` where the norm-squared
/// sum is only computed when `compute_sq` is `true` (MRL prefix renormalization).
#[inline]
pub fn dot_i8_f32_raw(q: &[i8], w: &[f32], compute_sq: bool) -> (f32, i32) {
    let n = q.len().min(w.len());
    if n == 0 {
        return (0.0, 0);
    }

    #[cfg(target_arch = "aarch64")]
    {
        // SAFETY: NEON is mandatory on all aarch64 targets.
        unsafe { dot_i8_f32_neon(q.as_ptr(), w.as_ptr(), n, compute_sq) }
    }

    #[cfg(target_arch = "x86_64")]
    {
        if std::arch::is_x86_feature_detected!("avx2") && std::arch::is_x86_feature_detected!("fma")
        {
            // SAFETY: AVX2+FMA verified at runtime.
            return unsafe { dot_i8_f32_avx2_fma(q.as_ptr(), w.as_ptr(), n, compute_sq) };
        }
        dot_i8_f32_scalar(q, w, n, compute_sq)
    }

    #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
    {
        dot_i8_f32_scalar(q, w, n, compute_sq)
    }
}

/// Compute `(sum_i (a[i] as i32) * (b[i] as i32), sum_i (b[i] as i32)^2)` using SIMD widening
/// multiply-accumulate (`b` norm-squared computed only when `compute_b_sq` is `true`).
#[inline]
pub fn dot_i8_i8_raw(a: &[i8], b: &[i8], compute_b_sq: bool) -> (i32, i32) {
    let n = a.len().min(b.len());
    if n == 0 {
        return (0, 0);
    }

    #[cfg(target_arch = "aarch64")]
    {
        // SAFETY: NEON is mandatory on all aarch64 targets.
        unsafe { dot_i8_i8_neon(a.as_ptr(), b.as_ptr(), n, compute_b_sq) }
    }

    #[cfg(target_arch = "x86_64")]
    {
        if std::arch::is_x86_feature_detected!("avx2") {
            // SAFETY: AVX2 verified at runtime.
            return unsafe { dot_i8_i8_avx2(a.as_ptr(), b.as_ptr(), n, compute_b_sq) };
        }
        dot_i8_i8_scalar(a, b, n, compute_b_sq)
    }

    #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
    {
        dot_i8_i8_scalar(a, b, n, compute_b_sq)
    }
}

// ---------------------------------------------------------------------------
// aarch64 NEON kernels
// ---------------------------------------------------------------------------

#[cfg(target_arch = "aarch64")]
#[inline]
unsafe fn dot_f64_neon(a: *const f64, b: *const f64, n: usize) -> f64 {
    use std::arch::aarch64::*;

    let mut acc0 = vdupq_n_f64(0.0);
    let mut acc1 = vdupq_n_f64(0.0);
    let mut acc2 = vdupq_n_f64(0.0);
    let mut acc3 = vdupq_n_f64(0.0);

    let mut i = 0usize;
    while i + 8 <= n {
        let a0 = vld1q_f64(a.add(i));
        let b0 = vld1q_f64(b.add(i));
        let a1 = vld1q_f64(a.add(i + 2));
        let b1 = vld1q_f64(b.add(i + 2));
        let a2 = vld1q_f64(a.add(i + 4));
        let b2 = vld1q_f64(b.add(i + 4));
        let a3 = vld1q_f64(a.add(i + 6));
        let b3 = vld1q_f64(b.add(i + 6));

        acc0 = vfmaq_f64(acc0, a0, b0);
        acc1 = vfmaq_f64(acc1, a1, b1);
        acc2 = vfmaq_f64(acc2, a2, b2);
        acc3 = vfmaq_f64(acc3, a3, b3);
        i += 8;
    }

    let mut acc = vaddq_f64(vaddq_f64(acc0, acc1), vaddq_f64(acc2, acc3));
    while i + 2 <= n {
        let av = vld1q_f64(a.add(i));
        let bv = vld1q_f64(b.add(i));
        acc = vfmaq_f64(acc, av, bv);
        i += 2;
    }

    let mut sum = vaddvq_f64(acc);
    if i < n {
        sum = (*a.add(i)).mul_add(*b.add(i), sum);
    }
    sum
}

#[cfg(target_arch = "aarch64")]
#[inline]
unsafe fn axpy_f64_neon(dst: *mut f64, src: *const f64, alpha: f64, n: usize) {
    use std::arch::aarch64::*;

    let va = vdupq_n_f64(alpha);
    let mut i = 0usize;
    while i + 8 <= n {
        let d0 = vld1q_f64(dst.add(i));
        let s0 = vld1q_f64(src.add(i));
        let d1 = vld1q_f64(dst.add(i + 2));
        let s1 = vld1q_f64(src.add(i + 2));
        let d2 = vld1q_f64(dst.add(i + 4));
        let s2 = vld1q_f64(src.add(i + 4));
        let d3 = vld1q_f64(dst.add(i + 6));
        let s3 = vld1q_f64(src.add(i + 6));

        vst1q_f64(dst.add(i), vfmaq_f64(d0, va, s0));
        vst1q_f64(dst.add(i + 2), vfmaq_f64(d1, va, s1));
        vst1q_f64(dst.add(i + 4), vfmaq_f64(d2, va, s2));
        vst1q_f64(dst.add(i + 6), vfmaq_f64(d3, va, s3));
        i += 8;
    }
    while i + 2 <= n {
        let dv = vld1q_f64(dst.add(i));
        let sv = vld1q_f64(src.add(i));
        vst1q_f64(dst.add(i), vfmaq_f64(dv, va, sv));
        i += 2;
    }
    if i < n {
        let dp = dst.add(i);
        *dp = alpha.mul_add(*src.add(i), *dp);
    }
}

#[cfg(target_arch = "aarch64")]
#[inline]
unsafe fn matvec_rows_f64_neon(
    mat: *const f64,
    x: *const f64,
    dim: usize,
    n_rows: usize,
    out: *mut f64,
) {
    use std::arch::aarch64::*;

    let mut r = 0usize;
    while r + 4 <= n_rows {
        let r0 = mat.add(r * dim);
        let r1 = mat.add((r + 1) * dim);
        let r2 = mat.add((r + 2) * dim);
        let r3 = mat.add((r + 3) * dim);

        let mut a0_0 = vdupq_n_f64(0.0);
        let mut a0_1 = vdupq_n_f64(0.0);
        let mut a1_0 = vdupq_n_f64(0.0);
        let mut a1_1 = vdupq_n_f64(0.0);
        let mut a2_0 = vdupq_n_f64(0.0);
        let mut a2_1 = vdupq_n_f64(0.0);
        let mut a3_0 = vdupq_n_f64(0.0);
        let mut a3_1 = vdupq_n_f64(0.0);

        let mut j = 0usize;
        while j + 4 <= dim {
            let x0 = vld1q_f64(x.add(j));
            let x1 = vld1q_f64(x.add(j + 2));

            a0_0 = vfmaq_f64(a0_0, vld1q_f64(r0.add(j)), x0);
            a0_1 = vfmaq_f64(a0_1, vld1q_f64(r0.add(j + 2)), x1);
            a1_0 = vfmaq_f64(a1_0, vld1q_f64(r1.add(j)), x0);
            a1_1 = vfmaq_f64(a1_1, vld1q_f64(r1.add(j + 2)), x1);
            a2_0 = vfmaq_f64(a2_0, vld1q_f64(r2.add(j)), x0);
            a2_1 = vfmaq_f64(a2_1, vld1q_f64(r2.add(j + 2)), x1);
            a3_0 = vfmaq_f64(a3_0, vld1q_f64(r3.add(j)), x0);
            a3_1 = vfmaq_f64(a3_1, vld1q_f64(r3.add(j + 2)), x1);

            j += 4;
        }

        let mut acc0 = vaddq_f64(a0_0, a0_1);
        let mut acc1 = vaddq_f64(a1_0, a1_1);
        let mut acc2 = vaddq_f64(a2_0, a2_1);
        let mut acc3 = vaddq_f64(a3_0, a3_1);

        if j + 2 <= dim {
            let x0 = vld1q_f64(x.add(j));
            acc0 = vfmaq_f64(acc0, vld1q_f64(r0.add(j)), x0);
            acc1 = vfmaq_f64(acc1, vld1q_f64(r1.add(j)), x0);
            acc2 = vfmaq_f64(acc2, vld1q_f64(r2.add(j)), x0);
            acc3 = vfmaq_f64(acc3, vld1q_f64(r3.add(j)), x0);
            j += 2;
        }

        let mut s0 = vaddvq_f64(acc0);
        let mut s1 = vaddvq_f64(acc1);
        let mut s2 = vaddvq_f64(acc2);
        let mut s3 = vaddvq_f64(acc3);

        if j < dim {
            let xj = *x.add(j);
            s0 = (*r0.add(j)).mul_add(xj, s0);
            s1 = (*r1.add(j)).mul_add(xj, s1);
            s2 = (*r2.add(j)).mul_add(xj, s2);
            s3 = (*r3.add(j)).mul_add(xj, s3);
        }

        *out.add(r) = s0;
        *out.add(r + 1) = s1;
        *out.add(r + 2) = s2;
        *out.add(r + 3) = s3;
        r += 4;
    }

    while r < n_rows {
        *out.add(r) = dot_f64_neon(mat.add(r * dim), x, dim);
        r += 1;
    }
}

#[cfg(target_arch = "aarch64")]
#[inline]
unsafe fn rank1_rows_f64_neon(
    mat: *mut f64,
    v: *const f64,
    scales: *const f64,
    dim: usize,
    n_rows: usize,
) {
    use std::arch::aarch64::*;

    let mut r = 0usize;
    while r + 4 <= n_rows {
        let r0 = mat.add(r * dim);
        let r1 = mat.add((r + 1) * dim);
        let r2 = mat.add((r + 2) * dim);
        let r3 = mat.add((r + 3) * dim);

        let s0 = *scales.add(r);
        let s1 = *scales.add(r + 1);
        let s2 = *scales.add(r + 2);
        let s3 = *scales.add(r + 3);

        let vs0 = vdupq_n_f64(s0);
        let vs1 = vdupq_n_f64(s1);
        let vs2 = vdupq_n_f64(s2);
        let vs3 = vdupq_n_f64(s3);

        let mut j = 0usize;
        while j + 4 <= dim {
            let v0 = vld1q_f64(v.add(j));
            let v1 = vld1q_f64(v.add(j + 2));

            vst1q_f64(r0.add(j), vfmaq_f64(vld1q_f64(r0.add(j)), vs0, v0));
            vst1q_f64(r0.add(j + 2), vfmaq_f64(vld1q_f64(r0.add(j + 2)), vs0, v1));
            vst1q_f64(r1.add(j), vfmaq_f64(vld1q_f64(r1.add(j)), vs1, v0));
            vst1q_f64(r1.add(j + 2), vfmaq_f64(vld1q_f64(r1.add(j + 2)), vs1, v1));
            vst1q_f64(r2.add(j), vfmaq_f64(vld1q_f64(r2.add(j)), vs2, v0));
            vst1q_f64(r2.add(j + 2), vfmaq_f64(vld1q_f64(r2.add(j + 2)), vs2, v1));
            vst1q_f64(r3.add(j), vfmaq_f64(vld1q_f64(r3.add(j)), vs3, v0));
            vst1q_f64(r3.add(j + 2), vfmaq_f64(vld1q_f64(r3.add(j + 2)), vs3, v1));

            j += 4;
        }
        if j + 2 <= dim {
            let v0 = vld1q_f64(v.add(j));
            vst1q_f64(r0.add(j), vfmaq_f64(vld1q_f64(r0.add(j)), vs0, v0));
            vst1q_f64(r1.add(j), vfmaq_f64(vld1q_f64(r1.add(j)), vs1, v0));
            vst1q_f64(r2.add(j), vfmaq_f64(vld1q_f64(r2.add(j)), vs2, v0));
            vst1q_f64(r3.add(j), vfmaq_f64(vld1q_f64(r3.add(j)), vs3, v0));
            j += 2;
        }
        if j < dim {
            let vj = *v.add(j);
            let p0 = r0.add(j);
            let p1 = r1.add(j);
            let p2 = r2.add(j);
            let p3 = r3.add(j);
            *p0 = s0.mul_add(vj, *p0);
            *p1 = s1.mul_add(vj, *p1);
            *p2 = s2.mul_add(vj, *p2);
            *p3 = s3.mul_add(vj, *p3);
        }
        r += 4;
    }

    while r < n_rows {
        axpy_f64_neon(mat.add(r * dim), v, *scales.add(r), dim);
        r += 1;
    }
}

#[cfg(target_arch = "aarch64")]
#[inline]
unsafe fn dot_f32_neon(a: *const f32, b: *const f32, n: usize) -> f32 {
    use std::arch::aarch64::*;

    let mut acc0 = vdupq_n_f32(0.0);
    let mut acc1 = vdupq_n_f32(0.0);
    let mut acc2 = vdupq_n_f32(0.0);
    let mut acc3 = vdupq_n_f32(0.0);

    let mut i = 0usize;
    while i + 16 <= n {
        acc0 = vfmaq_f32(acc0, vld1q_f32(a.add(i)), vld1q_f32(b.add(i)));
        acc1 = vfmaq_f32(acc1, vld1q_f32(a.add(i + 4)), vld1q_f32(b.add(i + 4)));
        acc2 = vfmaq_f32(acc2, vld1q_f32(a.add(i + 8)), vld1q_f32(b.add(i + 8)));
        acc3 = vfmaq_f32(acc3, vld1q_f32(a.add(i + 12)), vld1q_f32(b.add(i + 12)));
        i += 16;
    }

    let mut acc = vaddq_f32(vaddq_f32(acc0, acc1), vaddq_f32(acc2, acc3));
    while i + 4 <= n {
        acc = vfmaq_f32(acc, vld1q_f32(a.add(i)), vld1q_f32(b.add(i)));
        i += 4;
    }

    let mut sum = vaddvq_f32(acc);
    while i < n {
        sum = (*a.add(i)).mul_add(*b.add(i), sum);
        i += 1;
    }
    sum
}

#[cfg(target_arch = "aarch64")]
#[inline]
unsafe fn dot_i8_f32_neon(q: *const i8, w: *const f32, n: usize, compute_sq: bool) -> (f32, i32) {
    use std::arch::aarch64::*;

    let mut acc0 = vdupq_n_f32(0.0);
    let mut acc1 = vdupq_n_f32(0.0);
    let mut acc2 = vdupq_n_f32(0.0);
    let mut acc3 = vdupq_n_f32(0.0);
    let mut sq0 = vdupq_n_s32(0);
    let mut sq1 = vdupq_n_s32(0);

    let mut i = 0usize;
    while i + 16 <= n {
        let q16 = vld1q_s8(q.add(i));
        let lo16 = vmovl_s8(vget_low_s8(q16));
        let hi16 = vmovl_s8(vget_high_s8(q16));

        let q0 = vmovl_s16(vget_low_s16(lo16));
        let q1 = vmovl_s16(vget_high_s16(lo16));
        let q2 = vmovl_s16(vget_low_s16(hi16));
        let q3 = vmovl_s16(vget_high_s16(hi16));

        acc0 = vfmaq_f32(acc0, vcvtq_f32_s32(q0), vld1q_f32(w.add(i)));
        acc1 = vfmaq_f32(acc1, vcvtq_f32_s32(q1), vld1q_f32(w.add(i + 4)));
        acc2 = vfmaq_f32(acc2, vcvtq_f32_s32(q2), vld1q_f32(w.add(i + 8)));
        acc3 = vfmaq_f32(acc3, vcvtq_f32_s32(q3), vld1q_f32(w.add(i + 12)));

        if compute_sq {
            sq0 = vmlal_s16(sq0, vget_low_s16(lo16), vget_low_s16(lo16));
            sq1 = vmlal_s16(sq1, vget_high_s16(lo16), vget_high_s16(lo16));
            sq0 = vmlal_s16(sq0, vget_low_s16(hi16), vget_low_s16(hi16));
            sq1 = vmlal_s16(sq1, vget_high_s16(hi16), vget_high_s16(hi16));
        }

        i += 16;
    }

    let mut sum = vaddvq_f32(vaddq_f32(vaddq_f32(acc0, acc1), vaddq_f32(acc2, acc3)));
    let mut sq_sum = if compute_sq {
        vaddvq_s32(vaddq_s32(sq0, sq1))
    } else {
        0
    };

    while i < n {
        let qi = *q.add(i) as i32;
        sum = (qi as f32).mul_add(*w.add(i), sum);
        if compute_sq {
            sq_sum += qi * qi;
        }
        i += 1;
    }
    (sum, sq_sum)
}

#[cfg(target_arch = "aarch64")]
#[inline]
unsafe fn dot_i8_i8_neon(a: *const i8, b: *const i8, n: usize, compute_b_sq: bool) -> (i32, i32) {
    use std::arch::aarch64::*;

    let mut acc0 = vdupq_n_s32(0);
    let mut acc1 = vdupq_n_s32(0);
    let mut sq0 = vdupq_n_s32(0);
    let mut sq1 = vdupq_n_s32(0);

    let mut i = 0usize;
    while i + 16 <= n {
        let av = vld1q_s8(a.add(i));
        let bv = vld1q_s8(b.add(i));

        let prod_lo = vmull_s8(vget_low_s8(av), vget_low_s8(bv));
        let prod_hi = vmull_s8(vget_high_s8(av), vget_high_s8(bv));
        acc0 = vpadalq_s16(acc0, prod_lo);
        acc1 = vpadalq_s16(acc1, prod_hi);

        if compute_b_sq {
            let b_lo = vget_low_s8(bv);
            let b_hi = vget_high_s8(bv);
            sq0 = vpadalq_s16(sq0, vmull_s8(b_lo, b_lo));
            sq1 = vpadalq_s16(sq1, vmull_s8(b_hi, b_hi));
        }

        i += 16;
    }

    let mut dot = vaddvq_s32(vaddq_s32(acc0, acc1));
    let mut b_sq = if compute_b_sq {
        vaddvq_s32(vaddq_s32(sq0, sq1))
    } else {
        0
    };

    while i < n {
        let ai = *a.add(i) as i32;
        let bi = *b.add(i) as i32;
        dot += ai * bi;
        if compute_b_sq {
            b_sq += bi * bi;
        }
        i += 1;
    }
    (dot, b_sq)
}

// ---------------------------------------------------------------------------
// x86_64 AVX2+FMA and SSE2 kernels
// ---------------------------------------------------------------------------

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
unsafe fn dot_f64_avx2_fma(a: *const f64, b: *const f64, n: usize) -> f64 {
    use std::arch::x86_64::*;

    let mut acc0 = _mm256_setzero_pd();
    let mut acc1 = _mm256_setzero_pd();
    let mut acc2 = _mm256_setzero_pd();
    let mut acc3 = _mm256_setzero_pd();

    let mut i = 0usize;
    while i + 16 <= n {
        acc0 = _mm256_fmadd_pd(_mm256_loadu_pd(a.add(i)), _mm256_loadu_pd(b.add(i)), acc0);
        acc1 = _mm256_fmadd_pd(
            _mm256_loadu_pd(a.add(i + 4)),
            _mm256_loadu_pd(b.add(i + 4)),
            acc1,
        );
        acc2 = _mm256_fmadd_pd(
            _mm256_loadu_pd(a.add(i + 8)),
            _mm256_loadu_pd(b.add(i + 8)),
            acc2,
        );
        acc3 = _mm256_fmadd_pd(
            _mm256_loadu_pd(a.add(i + 12)),
            _mm256_loadu_pd(b.add(i + 12)),
            acc3,
        );
        i += 16;
    }

    let mut acc = _mm256_add_pd(_mm256_add_pd(acc0, acc1), _mm256_add_pd(acc2, acc3));
    while i + 4 <= n {
        acc = _mm256_fmadd_pd(_mm256_loadu_pd(a.add(i)), _mm256_loadu_pd(b.add(i)), acc);
        i += 4;
    }

    let lo = _mm256_castpd256_pd128(acc);
    let hi = _mm256_extractf128_pd(acc, 1);
    let sum2 = _mm_add_pd(lo, hi);
    let hi64 = _mm_unpackhi_pd(sum2, sum2);
    let mut sum = _mm_cvtsd_f64(_mm_add_sd(sum2, hi64));

    while i < n {
        sum = (*a.add(i)).mul_add(*b.add(i), sum);
        i += 1;
    }
    sum
}

#[cfg(target_arch = "x86_64")]
#[inline]
unsafe fn dot_f64_sse2(a: *const f64, b: *const f64, n: usize) -> f64 {
    use std::arch::x86_64::*;

    let mut acc0 = _mm_setzero_pd();
    let mut acc1 = _mm_setzero_pd();
    let mut acc2 = _mm_setzero_pd();
    let mut acc3 = _mm_setzero_pd();

    let mut i = 0usize;
    while i + 8 <= n {
        acc0 = _mm_add_pd(acc0, _mm_mul_pd(_mm_loadu_pd(a.add(i)), _mm_loadu_pd(b.add(i))));
        acc1 = _mm_add_pd(
            acc1,
            _mm_mul_pd(_mm_loadu_pd(a.add(i + 2)), _mm_loadu_pd(b.add(i + 2))),
        );
        acc2 = _mm_add_pd(
            acc2,
            _mm_mul_pd(_mm_loadu_pd(a.add(i + 4)), _mm_loadu_pd(b.add(i + 4))),
        );
        acc3 = _mm_add_pd(
            acc3,
            _mm_mul_pd(_mm_loadu_pd(a.add(i + 6)), _mm_loadu_pd(b.add(i + 6))),
        );
        i += 8;
    }
    let mut acc = _mm_add_pd(_mm_add_pd(acc0, acc1), _mm_add_pd(acc2, acc3));
    while i + 2 <= n {
        acc = _mm_add_pd(acc, _mm_mul_pd(_mm_loadu_pd(a.add(i)), _mm_loadu_pd(b.add(i))));
        i += 2;
    }
    let hi64 = _mm_unpackhi_pd(acc, acc);
    let mut sum = _mm_cvtsd_f64(_mm_add_sd(acc, hi64));
    if i < n {
        sum += *a.add(i) * *b.add(i);
    }
    sum
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
unsafe fn axpy_f64_avx2_fma(dst: *mut f64, src: *const f64, alpha: f64, n: usize) {
    use std::arch::x86_64::*;

    let va = _mm256_set1_pd(alpha);
    let mut i = 0usize;
    while i + 16 <= n {
        let d0 = _mm256_loadu_pd(dst.add(i));
        let d1 = _mm256_loadu_pd(dst.add(i + 4));
        let d2 = _mm256_loadu_pd(dst.add(i + 8));
        let d3 = _mm256_loadu_pd(dst.add(i + 12));
        _mm256_storeu_pd(dst.add(i), _mm256_fmadd_pd(va, _mm256_loadu_pd(src.add(i)), d0));
        _mm256_storeu_pd(
            dst.add(i + 4),
            _mm256_fmadd_pd(va, _mm256_loadu_pd(src.add(i + 4)), d1),
        );
        _mm256_storeu_pd(
            dst.add(i + 8),
            _mm256_fmadd_pd(va, _mm256_loadu_pd(src.add(i + 8)), d2),
        );
        _mm256_storeu_pd(
            dst.add(i + 12),
            _mm256_fmadd_pd(va, _mm256_loadu_pd(src.add(i + 12)), d3),
        );
        i += 16;
    }
    while i + 4 <= n {
        let dv = _mm256_loadu_pd(dst.add(i));
        _mm256_storeu_pd(dst.add(i), _mm256_fmadd_pd(va, _mm256_loadu_pd(src.add(i)), dv));
        i += 4;
    }
    while i < n {
        let dp = dst.add(i);
        *dp = alpha.mul_add(*src.add(i), *dp);
        i += 1;
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
unsafe fn matvec_rows_f64_avx2_fma(
    mat: *const f64,
    x: *const f64,
    dim: usize,
    n_rows: usize,
    out: *mut f64,
) {
    use std::arch::x86_64::*;

    #[inline(always)]
    unsafe fn hsum256_pd(v: __m256d) -> f64 {
        let lo = _mm256_castpd256_pd128(v);
        let hi = _mm256_extractf128_pd(v, 1);
        let sum2 = _mm_add_pd(lo, hi);
        let hi64 = _mm_unpackhi_pd(sum2, sum2);
        _mm_cvtsd_f64(_mm_add_sd(sum2, hi64))
    }

    let mut r = 0usize;
    while r + 4 <= n_rows {
        let r0 = mat.add(r * dim);
        let r1 = mat.add((r + 1) * dim);
        let r2 = mat.add((r + 2) * dim);
        let r3 = mat.add((r + 3) * dim);

        let mut a0_0 = _mm256_setzero_pd();
        let mut a0_1 = _mm256_setzero_pd();
        let mut a1_0 = _mm256_setzero_pd();
        let mut a1_1 = _mm256_setzero_pd();
        let mut a2_0 = _mm256_setzero_pd();
        let mut a2_1 = _mm256_setzero_pd();
        let mut a3_0 = _mm256_setzero_pd();
        let mut a3_1 = _mm256_setzero_pd();

        let mut j = 0usize;
        while j + 8 <= dim {
            let x0 = _mm256_loadu_pd(x.add(j));
            let x1 = _mm256_loadu_pd(x.add(j + 4));

            a0_0 = _mm256_fmadd_pd(_mm256_loadu_pd(r0.add(j)), x0, a0_0);
            a0_1 = _mm256_fmadd_pd(_mm256_loadu_pd(r0.add(j + 4)), x1, a0_1);
            a1_0 = _mm256_fmadd_pd(_mm256_loadu_pd(r1.add(j)), x0, a1_0);
            a1_1 = _mm256_fmadd_pd(_mm256_loadu_pd(r1.add(j + 4)), x1, a1_1);
            a2_0 = _mm256_fmadd_pd(_mm256_loadu_pd(r2.add(j)), x0, a2_0);
            a2_1 = _mm256_fmadd_pd(_mm256_loadu_pd(r2.add(j + 4)), x1, a2_1);
            a3_0 = _mm256_fmadd_pd(_mm256_loadu_pd(r3.add(j)), x0, a3_0);
            a3_1 = _mm256_fmadd_pd(_mm256_loadu_pd(r3.add(j + 4)), x1, a3_1);

            j += 8;
        }

        let mut acc0 = _mm256_add_pd(a0_0, a0_1);
        let mut acc1 = _mm256_add_pd(a1_0, a1_1);
        let mut acc2 = _mm256_add_pd(a2_0, a2_1);
        let mut acc3 = _mm256_add_pd(a3_0, a3_1);

        if j + 4 <= dim {
            let x0 = _mm256_loadu_pd(x.add(j));
            acc0 = _mm256_fmadd_pd(_mm256_loadu_pd(r0.add(j)), x0, acc0);
            acc1 = _mm256_fmadd_pd(_mm256_loadu_pd(r1.add(j)), x0, acc1);
            acc2 = _mm256_fmadd_pd(_mm256_loadu_pd(r2.add(j)), x0, acc2);
            acc3 = _mm256_fmadd_pd(_mm256_loadu_pd(r3.add(j)), x0, acc3);
            j += 4;
        }

        let mut s0 = hsum256_pd(acc0);
        let mut s1 = hsum256_pd(acc1);
        let mut s2 = hsum256_pd(acc2);
        let mut s3 = hsum256_pd(acc3);

        while j < dim {
            let xj = *x.add(j);
            s0 = (*r0.add(j)).mul_add(xj, s0);
            s1 = (*r1.add(j)).mul_add(xj, s1);
            s2 = (*r2.add(j)).mul_add(xj, s2);
            s3 = (*r3.add(j)).mul_add(xj, s3);
            j += 1;
        }

        *out.add(r) = s0;
        *out.add(r + 1) = s1;
        *out.add(r + 2) = s2;
        *out.add(r + 3) = s3;
        r += 4;
    }

    while r < n_rows {
        *out.add(r) = dot_f64_avx2_fma(mat.add(r * dim), x, dim);
        r += 1;
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
unsafe fn rank1_rows_f64_avx2_fma(
    mat: *mut f64,
    v: *const f64,
    scales: *const f64,
    dim: usize,
    n_rows: usize,
) {
    use std::arch::x86_64::*;

    let mut r = 0usize;
    while r + 4 <= n_rows {
        let r0 = mat.add(r * dim);
        let r1 = mat.add((r + 1) * dim);
        let r2 = mat.add((r + 2) * dim);
        let r3 = mat.add((r + 3) * dim);

        let s0 = *scales.add(r);
        let s1 = *scales.add(r + 1);
        let s2 = *scales.add(r + 2);
        let s3 = *scales.add(r + 3);

        let vs0 = _mm256_set1_pd(s0);
        let vs1 = _mm256_set1_pd(s1);
        let vs2 = _mm256_set1_pd(s2);
        let vs3 = _mm256_set1_pd(s3);

        let mut j = 0usize;
        while j + 8 <= dim {
            let v0 = _mm256_loadu_pd(v.add(j));
            let v1 = _mm256_loadu_pd(v.add(j + 4));

            _mm256_storeu_pd(r0.add(j), _mm256_fmadd_pd(vs0, v0, _mm256_loadu_pd(r0.add(j))));
            _mm256_storeu_pd(
                r0.add(j + 4),
                _mm256_fmadd_pd(vs0, v1, _mm256_loadu_pd(r0.add(j + 4))),
            );
            _mm256_storeu_pd(r1.add(j), _mm256_fmadd_pd(vs1, v0, _mm256_loadu_pd(r1.add(j))));
            _mm256_storeu_pd(
                r1.add(j + 4),
                _mm256_fmadd_pd(vs1, v1, _mm256_loadu_pd(r1.add(j + 4))),
            );
            _mm256_storeu_pd(r2.add(j), _mm256_fmadd_pd(vs2, v0, _mm256_loadu_pd(r2.add(j))));
            _mm256_storeu_pd(
                r2.add(j + 4),
                _mm256_fmadd_pd(vs2, v1, _mm256_loadu_pd(r2.add(j + 4))),
            );
            _mm256_storeu_pd(r3.add(j), _mm256_fmadd_pd(vs3, v0, _mm256_loadu_pd(r3.add(j))));
            _mm256_storeu_pd(
                r3.add(j + 4),
                _mm256_fmadd_pd(vs3, v1, _mm256_loadu_pd(r3.add(j + 4))),
            );

            j += 8;
        }
        if j + 4 <= dim {
            let v0 = _mm256_loadu_pd(v.add(j));
            _mm256_storeu_pd(r0.add(j), _mm256_fmadd_pd(vs0, v0, _mm256_loadu_pd(r0.add(j))));
            _mm256_storeu_pd(r1.add(j), _mm256_fmadd_pd(vs1, v0, _mm256_loadu_pd(r1.add(j))));
            _mm256_storeu_pd(r2.add(j), _mm256_fmadd_pd(vs2, v0, _mm256_loadu_pd(r2.add(j))));
            _mm256_storeu_pd(r3.add(j), _mm256_fmadd_pd(vs3, v0, _mm256_loadu_pd(r3.add(j))));
            j += 4;
        }
        while j < dim {
            let vj = *v.add(j);
            let p0 = r0.add(j);
            let p1 = r1.add(j);
            let p2 = r2.add(j);
            let p3 = r3.add(j);
            *p0 = s0.mul_add(vj, *p0);
            *p1 = s1.mul_add(vj, *p1);
            *p2 = s2.mul_add(vj, *p2);
            *p3 = s3.mul_add(vj, *p3);
            j += 1;
        }
        r += 4;
    }

    while r < n_rows {
        axpy_f64_avx2_fma(mat.add(r * dim), v, *scales.add(r), dim);
        r += 1;
    }
}

#[cfg(target_arch = "x86_64")]
#[inline]
unsafe fn axpy_f64_sse2(dst: *mut f64, src: *const f64, alpha: f64, n: usize) {
    use std::arch::x86_64::*;

    let va = _mm_set1_pd(alpha);
    let mut i = 0usize;
    while i + 8 <= n {
        let d0 = _mm_loadu_pd(dst.add(i));
        let d1 = _mm_loadu_pd(dst.add(i + 2));
        let d2 = _mm_loadu_pd(dst.add(i + 4));
        let d3 = _mm_loadu_pd(dst.add(i + 6));
        _mm_storeu_pd(dst.add(i), _mm_add_pd(d0, _mm_mul_pd(va, _mm_loadu_pd(src.add(i)))));
        _mm_storeu_pd(
            dst.add(i + 2),
            _mm_add_pd(d1, _mm_mul_pd(va, _mm_loadu_pd(src.add(i + 2)))),
        );
        _mm_storeu_pd(
            dst.add(i + 4),
            _mm_add_pd(d2, _mm_mul_pd(va, _mm_loadu_pd(src.add(i + 4)))),
        );
        _mm_storeu_pd(
            dst.add(i + 6),
            _mm_add_pd(d3, _mm_mul_pd(va, _mm_loadu_pd(src.add(i + 6)))),
        );
        i += 8;
    }
    while i + 2 <= n {
        let dv = _mm_loadu_pd(dst.add(i));
        _mm_storeu_pd(dst.add(i), _mm_add_pd(dv, _mm_mul_pd(va, _mm_loadu_pd(src.add(i)))));
        i += 2;
    }
    if i < n {
        *dst.add(i) += alpha * *src.add(i);
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
unsafe fn dot_f32_avx2_fma(a: *const f32, b: *const f32, n: usize) -> f32 {
    use std::arch::x86_64::*;

    let mut acc0 = _mm256_setzero_ps();
    let mut acc1 = _mm256_setzero_ps();
    let mut acc2 = _mm256_setzero_ps();
    let mut acc3 = _mm256_setzero_ps();

    let mut i = 0usize;
    while i + 32 <= n {
        acc0 = _mm256_fmadd_ps(_mm256_loadu_ps(a.add(i)), _mm256_loadu_ps(b.add(i)), acc0);
        acc1 = _mm256_fmadd_ps(
            _mm256_loadu_ps(a.add(i + 8)),
            _mm256_loadu_ps(b.add(i + 8)),
            acc1,
        );
        acc2 = _mm256_fmadd_ps(
            _mm256_loadu_ps(a.add(i + 16)),
            _mm256_loadu_ps(b.add(i + 16)),
            acc2,
        );
        acc3 = _mm256_fmadd_ps(
            _mm256_loadu_ps(a.add(i + 24)),
            _mm256_loadu_ps(b.add(i + 24)),
            acc3,
        );
        i += 32;
    }
    let mut acc = _mm256_add_ps(_mm256_add_ps(acc0, acc1), _mm256_add_ps(acc2, acc3));
    while i + 8 <= n {
        acc = _mm256_fmadd_ps(_mm256_loadu_ps(a.add(i)), _mm256_loadu_ps(b.add(i)), acc);
        i += 8;
    }

    let lo = _mm256_castps256_ps128(acc);
    let hi = _mm256_extractf128_ps(acc, 1);
    let sum4 = _mm_add_ps(lo, hi);
    let shuf = _mm_movehl_ps(sum4, sum4);
    let sum2 = _mm_add_ps(sum4, shuf);
    let sum1 = _mm_add_ss(sum2, _mm_shuffle_ps(sum2, sum2, 1));
    let mut sum = _mm_cvtss_f32(sum1);

    while i < n {
        sum = (*a.add(i)).mul_add(*b.add(i), sum);
        i += 1;
    }
    sum
}

#[cfg(target_arch = "x86_64")]
#[inline]
unsafe fn dot_f32_sse2(a: *const f32, b: *const f32, n: usize) -> f32 {
    use std::arch::x86_64::*;

    let mut acc0 = _mm_setzero_ps();
    let mut acc1 = _mm_setzero_ps();
    let mut acc2 = _mm_setzero_ps();
    let mut acc3 = _mm_setzero_ps();

    let mut i = 0usize;
    while i + 16 <= n {
        acc0 = _mm_add_ps(acc0, _mm_mul_ps(_mm_loadu_ps(a.add(i)), _mm_loadu_ps(b.add(i))));
        acc1 = _mm_add_ps(
            acc1,
            _mm_mul_ps(_mm_loadu_ps(a.add(i + 4)), _mm_loadu_ps(b.add(i + 4))),
        );
        acc2 = _mm_add_ps(
            acc2,
            _mm_mul_ps(_mm_loadu_ps(a.add(i + 8)), _mm_loadu_ps(b.add(i + 8))),
        );
        acc3 = _mm_add_ps(
            acc3,
            _mm_mul_ps(_mm_loadu_ps(a.add(i + 12)), _mm_loadu_ps(b.add(i + 12))),
        );
        i += 16;
    }
    let mut acc = _mm_add_ps(_mm_add_ps(acc0, acc1), _mm_add_ps(acc2, acc3));
    while i + 4 <= n {
        acc = _mm_add_ps(acc, _mm_mul_ps(_mm_loadu_ps(a.add(i)), _mm_loadu_ps(b.add(i))));
        i += 4;
    }
    let shuf = _mm_movehl_ps(acc, acc);
    let sum2 = _mm_add_ps(acc, shuf);
    let sum1 = _mm_add_ss(sum2, _mm_shuffle_ps(sum2, sum2, 1));
    let mut sum = _mm_cvtss_f32(sum1);
    while i < n {
        sum += *a.add(i) * *b.add(i);
        i += 1;
    }
    sum
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
unsafe fn dot_i8_f32_avx2_fma(
    q: *const i8,
    w: *const f32,
    n: usize,
    compute_sq: bool,
) -> (f32, i32) {
    use std::arch::x86_64::*;

    let mut acc0 = _mm256_setzero_ps();
    let mut acc1 = _mm256_setzero_ps();
    let mut sq0 = _mm256_setzero_si256();
    let mut sq1 = _mm256_setzero_si256();

    let mut i = 0usize;
    while i + 16 <= n {
        let q_lo = _mm_loadl_epi64(q.add(i) as *const __m128i);
        let q_hi = _mm_loadl_epi64(q.add(i + 8) as *const __m128i);
        let q32_0 = _mm256_cvtepi8_epi32(q_lo);
        let q32_1 = _mm256_cvtepi8_epi32(q_hi);

        acc0 = _mm256_fmadd_ps(_mm256_cvtepi32_ps(q32_0), _mm256_loadu_ps(w.add(i)), acc0);
        acc1 = _mm256_fmadd_ps(
            _mm256_cvtepi32_ps(q32_1),
            _mm256_loadu_ps(w.add(i + 8)),
            acc1,
        );

        if compute_sq {
            sq0 = _mm256_add_epi32(sq0, _mm256_mullo_epi32(q32_0, q32_0));
            sq1 = _mm256_add_epi32(sq1, _mm256_mullo_epi32(q32_1, q32_1));
        }

        i += 16;
    }

    let acc = _mm256_add_ps(acc0, acc1);
    let lo = _mm256_castps256_ps128(acc);
    let hi = _mm256_extractf128_ps(acc, 1);
    let sum4 = _mm_add_ps(lo, hi);
    let shuf = _mm_movehl_ps(sum4, sum4);
    let sum2 = _mm_add_ps(sum4, shuf);
    let mut sum = _mm_cvtss_f32(_mm_add_ss(sum2, _mm_shuffle_ps(sum2, sum2, 1)));

    let mut sq_sum = if compute_sq {
        let sq = _mm256_add_epi32(sq0, sq1);
        let mut buf = [0i32; 8];
        _mm256_storeu_si256(buf.as_mut_ptr() as *mut __m256i, sq);
        buf.iter().sum()
    } else {
        0
    };

    while i < n {
        let qi = *q.add(i) as i32;
        sum = (qi as f32).mul_add(*w.add(i), sum);
        if compute_sq {
            sq_sum += qi * qi;
        }
        i += 1;
    }
    (sum, sq_sum)
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn dot_i8_i8_avx2(a: *const i8, b: *const i8, n: usize, compute_b_sq: bool) -> (i32, i32) {
    use std::arch::x86_64::*;

    let mut acc0 = _mm256_setzero_si256();
    let mut sq0 = _mm256_setzero_si256();

    let mut i = 0usize;
    while i + 16 <= n {
        let a16 = _mm256_cvtepi8_epi16(_mm_loadu_si128(a.add(i) as *const __m128i));
        let b16 = _mm256_cvtepi8_epi16(_mm_loadu_si128(b.add(i) as *const __m128i));
        acc0 = _mm256_add_epi32(acc0, _mm256_madd_epi16(a16, b16));
        if compute_b_sq {
            sq0 = _mm256_add_epi32(sq0, _mm256_madd_epi16(b16, b16));
        }
        i += 16;
    }

    let mut buf = [0i32; 8];
    _mm256_storeu_si256(buf.as_mut_ptr() as *mut __m256i, acc0);
    let mut dot: i32 = buf.iter().sum();

    let mut b_sq = if compute_b_sq {
        _mm256_storeu_si256(buf.as_mut_ptr() as *mut __m256i, sq0);
        buf.iter().sum()
    } else {
        0
    };

    while i < n {
        let ai = *a.add(i) as i32;
        let bi = *b.add(i) as i32;
        dot += ai * bi;
        if compute_b_sq {
            b_sq += bi * bi;
        }
        i += 1;
    }
    (dot, b_sq)
}

// ---------------------------------------------------------------------------
// Portable 4-way unrolled scalar fallbacks
// ---------------------------------------------------------------------------

#[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
#[inline]
fn dot_f64_scalar(a: &[f64], b: &[f64], n: usize) -> f64 {
    let (mut s0, mut s1, mut s2, mut s3) = (0.0, 0.0, 0.0, 0.0);
    let mut i = 0;
    while i + 4 <= n {
        s0 = a[i].mul_add(b[i], s0);
        s1 = a[i + 1].mul_add(b[i + 1], s1);
        s2 = a[i + 2].mul_add(b[i + 2], s2);
        s3 = a[i + 3].mul_add(b[i + 3], s3);
        i += 4;
    }
    let mut sum = (s0 + s1) + (s2 + s3);
    while i < n {
        sum = a[i].mul_add(b[i], sum);
        i += 1;
    }
    sum
}

#[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
#[inline]
fn axpy_f64_scalar(dst: &mut [f64], src: &[f64], alpha: f64, n: usize) {
    let mut i = 0;
    while i + 4 <= n {
        dst[i] = alpha.mul_add(src[i], dst[i]);
        dst[i + 1] = alpha.mul_add(src[i + 1], dst[i + 1]);
        dst[i + 2] = alpha.mul_add(src[i + 2], dst[i + 2]);
        dst[i + 3] = alpha.mul_add(src[i + 3], dst[i + 3]);
        i += 4;
    }
    while i < n {
        dst[i] = alpha.mul_add(src[i], dst[i]);
        i += 1;
    }
}

#[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
#[inline]
fn dot_f32_scalar(a: &[f32], b: &[f32], n: usize) -> f32 {
    let (mut s0, mut s1, mut s2, mut s3) = (0.0f32, 0.0, 0.0, 0.0);
    let mut i = 0;
    while i + 4 <= n {
        s0 = a[i].mul_add(b[i], s0);
        s1 = a[i + 1].mul_add(b[i + 1], s1);
        s2 = a[i + 2].mul_add(b[i + 2], s2);
        s3 = a[i + 3].mul_add(b[i + 3], s3);
        i += 4;
    }
    let mut sum = (s0 + s1) + (s2 + s3);
    while i < n {
        sum = a[i].mul_add(b[i], sum);
        i += 1;
    }
    sum
}

#[cfg(not(target_arch = "aarch64"))]
#[inline]
fn dot_i8_f32_scalar(q: &[i8], w: &[f32], n: usize, compute_sq: bool) -> (f32, i32) {
    let mut sum = 0.0f32;
    let mut sq = 0i32;
    for i in 0..n {
        let qi = q[i] as i32;
        sum = (qi as f32).mul_add(w[i], sum);
        if compute_sq {
            sq += qi * qi;
        }
    }
    (sum, sq)
}

#[cfg(not(target_arch = "aarch64"))]
#[inline]
fn dot_i8_i8_scalar(a: &[i8], b: &[i8], n: usize, compute_b_sq: bool) -> (i32, i32) {
    let mut dot = 0i32;
    let mut b_sq = 0i32;
    for i in 0..n {
        let ai = a[i] as i32;
        let bi = b[i] as i32;
        dot += ai * bi;
        if compute_b_sq {
            b_sq += bi * bi;
        }
    }
    (dot, b_sq)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simd_kernels_match_scalar_reference_across_all_tail_lengths() {
        let lengths = [
            0, 1, 2, 3, 4, 5, 7, 8, 9, 15, 16, 17, 31, 32, 33, 63, 64, 65, 127, 128, 129, 1024,
            1028, 1029,
        ];
        for &n in &lengths {
            let a64: Vec<f64> = (0..n).map(|i| ((i as f64) * 0.137).sin()).collect();
            let b64: Vec<f64> = (0..n).map(|i| ((i as f64) * 0.293).cos()).collect();
            let ref_dot64: f64 = a64.iter().zip(&b64).map(|(x, y)| x * y).sum();
            let got_dot64 = dot_f64(&a64, &b64);
            assert!(
                (got_dot64 - ref_dot64).abs() < 1e-11,
                "dot_f64 mismatch at n={n}: got={got_dot64} ref={ref_dot64}"
            );

            let mut dst64 = a64.clone();
            let alpha = -0.37123;
            axpy_f64(&mut dst64, &b64, alpha);
            for i in 0..n {
                let expected = alpha.mul_add(b64[i], a64[i]);
                assert!(
                    (dst64[i] - expected).abs() < 1e-14,
                    "axpy_f64 mismatch at n={n} i={i}"
                );
            }

            let a32: Vec<f32> = a64.iter().map(|&v| v as f32).collect();
            let b32: Vec<f32> = b64.iter().map(|&v| v as f32).collect();
            let ref_dot32: f32 = a32.iter().zip(&b32).map(|(x, y)| x * y).sum();
            let got_dot32 = dot_f32(&a32, &b32);
            assert!(
                (got_dot32 - ref_dot32).abs() < 1e-4,
                "dot_f32 mismatch at n={n}: got={got_dot32} ref={ref_dot32}"
            );

            let qa: Vec<i8> = (0..n).map(|i| (((i * 37) % 255) as i32 - 127) as i8).collect();
            let qb: Vec<i8> = (0..n).map(|i| (((i * 53) % 255) as i32 - 127) as i8).collect();
            let (ref_i8f, ref_sq): (f32, i32) = qa.iter().zip(&b32).fold((0.0, 0), |(s, sq), (&q, &w)| {
                let qi = q as i32;
                (s + (qi as f32) * w, sq + qi * qi)
            });
            let (got_i8f, got_sq) = dot_i8_f32_raw(&qa, &b32, true);
            assert!(
                (got_i8f - ref_i8f).abs() < 1e-2,
                "dot_i8_f32 mismatch at n={n}: got={got_i8f} ref={ref_i8f}"
            );
            assert_eq!(got_sq, ref_sq, "dot_i8_f32 sq mismatch at n={n}");

            let (got_i8f_nosq, got_sq0) = dot_i8_f32_raw(&qa, &b32, false);
            assert!((got_i8f_nosq - ref_i8f).abs() < 1e-2);
            assert_eq!(got_sq0, 0);

            let (ref_ii, ref_bsq) = qa.iter().zip(&qb).fold((0i32, 0i32), |(d, s), (&x, &y)| {
                let xi = x as i32;
                let yi = y as i32;
                (d + xi * yi, s + yi * yi)
            });
            let (got_ii, got_bsq) = dot_i8_i8_raw(&qa, &qb, true);
            assert_eq!(got_ii, ref_ii, "dot_i8_i8 mismatch at n={n}");
            assert_eq!(got_bsq, ref_bsq, "dot_i8_i8 b_sq mismatch at n={n}");
        }

        // Verify 4-row register-blocked matvec_rows_f64 and rank1_rows_f64 across edge dimensions.
        for &(n_rows, dim) in &[(1, 1), (3, 7), (4, 16), (7, 17), (13, 33), (29, 129)] {
            let mat: Vec<f64> = (0..n_rows * dim)
                .map(|i| ((i as f64) * 0.071).sin())
                .collect();
            let x: Vec<f64> = (0..dim).map(|i| ((i as f64) * 0.193).cos()).collect();
            let scales: Vec<f64> = (0..n_rows).map(|i| ((i as f64) * 0.311).sin()).collect();

            let mut out = vec![0.0f64; n_rows];
            matvec_rows_f64(&mat, &x, dim, &mut out);
            for r in 0..n_rows {
                let expected: f64 = mat[r * dim..(r + 1) * dim]
                    .iter()
                    .zip(&x)
                    .map(|(a, b)| a * b)
                    .sum();
                assert!(
                    (out[r] - expected).abs() < 1e-11,
                    "matvec_rows_f64 mismatch at ({n_rows}, {dim}) row {r}"
                );
            }

            let mut updated = mat.clone();
            rank1_rows_f64(&mut updated, &x, &scales, dim);
            for r in 0..n_rows {
                for c in 0..dim {
                    let expected = scales[r].mul_add(x[c], mat[r * dim + c]);
                    assert!(
                        (updated[r * dim + c] - expected).abs() < 1e-14,
                        "rank1_rows_f64 mismatch at ({n_rows}, {dim}) ({r}, {c})"
                    );
                }
            }
        }
    }
}
