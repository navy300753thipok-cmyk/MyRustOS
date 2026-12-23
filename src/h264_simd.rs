// h264_simd.rs — ส่วนที่ทำซ้ำทุกจุดของตัวถอด H.264 เขียนด้วย AVX2: คำสั่งเดียวคำนวณ 16 จุดพร้อมกัน
//
// แนวคิด: ตัวกรองของ H.264 ใช้สูตรเดียวกันทุกจุด จึงโหลดจุดข้าง ๆ เป็นแถวละ 16 ค่า แล้วบวกลบคูณทีเดียวทั้งแถว
// "ถ้า ... ให้ทำ" ต่อจุดเขียนเป็นหน้ากาก (0 หรือ FFFF) แล้วเลือกค่าด้วย blend เพราะแยกทางเดินทีละจุดไม่ได้
// ทุกฟังก์ชันต้องได้ผลตรงกับตัวธรรมดาใน h264.rs ทุกบิต (`mediatest kernels` สุ่มเทียบ)
//
// เรียกได้เมื่อ ON เป็นจริงเท่านั้น (เคอร์เนลเช็กใน avx.rs ว่า CPU มีและ OS เก็บรีจิสเตอร์ให้)

use core::arch::x86_64::*;
use core::sync::atomic::AtomicBool;

pub static ON: AtomicBool = AtomicBool::new(false);

#[inline(always)]
unsafe fn load(p: *const u8, n: usize) -> __m128i {
    match n {
        8 => _mm_loadl_epi64(p.cast()),
        4 => _mm_cvtsi32_si128(p.cast::<i32>().read_unaligned()),
        2 => _mm_cvtsi32_si128(p.cast::<u16>().read_unaligned() as i32),
        _ => _mm_loadu_si128(p.cast()),
    }
}
#[inline(always)]
unsafe fn store(p: *mut u8, n: usize, v: __m128i) {
    match n {
        8 => _mm_storel_epi64(p.cast(), v),
        4 => p.cast::<i32>().write_unaligned(_mm_cvtsi128_si32(v)),
        2 => p.cast::<u16>().write_unaligned(_mm_cvtsi128_si32(v) as u16),
        _ => _mm_storeu_si128(p.cast(), v),
    }
}
#[inline(always)]
unsafe fn wide(v: __m128i) -> __m256i {
    _mm256_cvtepu8_epi16(v)
}
#[inline(always)]
unsafe fn narrow(v: __m256i) -> __m128i {
    _mm_packus_epi16(_mm256_castsi256_si128(v), _mm256_extracti128_si256(v, 1))
}
// a - 5b + 20c + 20d - 5e + f
#[inline(always)]
unsafe fn six(a: __m256i, b: __m256i, c: __m256i, d: __m256i, e: __m256i, f: __m256i) -> __m256i {
    let (outer, near, middle) = (_mm256_add_epi16(a, f), _mm256_add_epi16(b, e), _mm256_add_epi16(c, d));
    let x = _mm256_sub_epi16(_mm256_slli_epi16(middle, 2), near); // 4m - n
    _mm256_add_epi16(outer, _mm256_add_epi16(x, _mm256_slli_epi16(x, 2)))
}

// ต้องอ่านได้ rows แถว แถวละ wide ไบต์ / เขียนได้เช่นกัน
#[inline(always)]
fn room(len: usize, stride: usize, rows: usize, wide: usize) {
    assert!((rows - 1) * stride + wide <= len);
}

// p ชี้ที่จุดเริ่มของหน้าต่าง (n+5) x (n+5): จุดจริงอยู่ถัดเข้าไป 2 แถว 2 ช่อง
#[target_feature(enable = "avx2")]
pub unsafe fn across(p: &[u8], s: usize, dy: usize, n: usize, out: &mut [u8], os: usize) {
    room(p.len(), s, n + 2 + dy, n + 5);
    room(out.len(), os, n, n);
    let round = _mm256_set1_epi16(16);
    for j in 0..n {
        let r = p.as_ptr().add((j + 2 + dy) * s);
        let v = six(wide(load(r, n)), wide(load(r.add(1), n)), wide(load(r.add(2), n)), wide(load(r.add(3), n)), wide(load(r.add(4), n)), wide(load(r.add(5), n)));
        store(out.as_mut_ptr().add(j * os), n, narrow(_mm256_srai_epi16(_mm256_add_epi16(v, round), 5)));
    }
}

#[target_feature(enable = "avx2")]
pub unsafe fn down(p: &[u8], s: usize, dx: usize, n: usize, out: &mut [u8], os: usize) {
    room(p.len(), s, n + 5, 2 + dx + n);
    room(out.len(), os, n, n);
    let round = _mm256_set1_epi16(16);
    let at = |j: usize| wide(load(p.as_ptr().add(j * s + 2 + dx), n));
    let (mut a, mut b, mut c, mut d, mut e) = (at(0), at(1), at(2), at(3), at(4));
    for j in 0..n {
        let f = at(j + 5);
        let v = _mm256_srai_epi16(_mm256_add_epi16(six(a, b, c, d, e, f), round), 5);
        store(out.as_mut_ptr().add(j * os), n, narrow(v));
        (a, b, c, d, e) = (b, c, d, e, f);
    }
}

// กรองทั้งสองทาง: แนวนอนเก็บเป็นเลข 16 บิตไม่ปัด แล้วแนวตั้งใช้ 32 บิต
#[target_feature(enable = "avx2")]
pub unsafe fn middle(p: &[u8], s: usize, n: usize, out: &mut [u8], os: usize) {
    room(p.len(), s, n + 5, n + 5);
    room(out.len(), os, n, n);
    let mut t = [_mm256_setzero_si256(); 21];
    for (j, t) in t[..n + 5].iter_mut().enumerate() {
        let r = p.as_ptr().add(j * s);
        *t = six(wide(load(r, n)), wide(load(r.add(1), n)), wide(load(r.add(2), n)), wide(load(r.add(3), n)), wide(load(r.add(4), n)), wide(load(r.add(5), n)));
    }
    let (first, second, third) = (_mm256_set1_epi32(-5 << 16 | 1), _mm256_set1_epi32(20 << 16 | 20), _mm256_set1_epi32(1 << 16 | (-5 & 0xFFFF)));
    let round = _mm256_set1_epi32(512);
    for j in 0..n {
        let half = |a: __m256i, b: __m256i, c: __m256i| _mm256_srai_epi32(_mm256_add_epi32(_mm256_add_epi32(_mm256_madd_epi16(a, first), _mm256_madd_epi16(b, second)), _mm256_add_epi32(_mm256_madd_epi16(c, third), round)), 10);
        let low = half(_mm256_unpacklo_epi16(t[j], t[j + 1]), _mm256_unpacklo_epi16(t[j + 2], t[j + 3]), _mm256_unpacklo_epi16(t[j + 4], t[j + 5]));
        let high = half(_mm256_unpackhi_epi16(t[j], t[j + 1]), _mm256_unpackhi_epi16(t[j + 2], t[j + 3]), _mm256_unpackhi_epi16(t[j + 4], t[j + 5]));
        store(out.as_mut_ptr().add(j * os), n, narrow(_mm256_packs_epi32(low, high)));
    }
}

// a = เฉลี่ยของ a กับ b ปัดขึ้น
#[target_feature(enable = "avx2")]
pub unsafe fn average(a: &mut [u8], sa: usize, b: &[u8], sb: usize, n: usize) {
    room(a.len(), sa, n, n);
    room(b.len(), sb, n, n);
    for j in 0..n {
        let to = a.as_mut_ptr().add(j * sa);
        store(to, n, _mm_avg_epu8(load(to, n), load(b.as_ptr().add(j * sb), n)));
    }
}

// สี: เฉลี่ยถ่วงน้ำหนักสี่จุด (1/8 จุด)
#[target_feature(enable = "avx2")]
pub unsafe fn chroma(p: &[u8], s: usize, fx: i32, fy: i32, n: usize, out: &mut [u8], os: usize) {
    room(p.len(), s, n + 1, n + 1);
    room(out.len(), os, n, n);
    let top = _mm_set1_epi16((((8 - fx) * (8 - fy)) | (fx * (8 - fy)) << 8) as i16);
    let bottom = _mm_set1_epi16((((8 - fx) * fy) | (fx * fy) << 8) as i16);
    let round = _mm_set1_epi16(32);
    let pairs = |j: usize| {
        let r = p.as_ptr().add(j * s);
        _mm_unpacklo_epi8(load(r, n), load(r.add(1), n))
    };
    let mut above = pairs(0);
    for j in 0..n {
        let below = pairs(j + 1);
        let v = _mm_add_epi16(_mm_maddubs_epi16(above, top), _mm_maddubs_epi16(below, bottom));
        let v = _mm_srli_epi16(_mm_add_epi16(v, round), 6);
        store(out.as_mut_ptr().add(j * os), n, _mm_packus_epi16(v, v));
        above = below;
    }
}

// ---------- ลบรอยต่อ ----------

#[inline(always)]
unsafe fn abs_diff(a: __m256i, b: __m256i) -> __m256i {
    _mm256_abs_epi16(_mm256_sub_epi16(a, b))
}
#[inline(always)]
unsafe fn below(a: __m256i, b: __m256i) -> __m256i {
    _mm256_cmpgt_epi16(b, a)
}
#[inline(always)]
unsafe fn clamp(v: __m256i, t: __m256i) -> __m256i {
    _mm256_max_epi16(_mm256_min_epi16(v, t), _mm256_sub_epi16(_mm256_setzero_si256(), t))
}

// r = [p3 p2 p1 p0 q0 q1 q2 q3] แถวละ 16 จุด คืน false = ไม่มีอะไรเปลี่ยน
#[inline(always)]
unsafe fn luma_edge(r: &mut [__m128i; 8], alpha: i32, beta: i32, tc0: &[i8; 4], strength: &[u8; 4]) -> bool {
    let (p3, p2, p1, p0) = (wide(r[0]), wide(r[1]), wide(r[2]), wide(r[3]));
    let (q0, q1, q2, q3) = (wide(r[4]), wide(r[5]), wide(r[6]), wide(r[7]));
    let (a, b) = (_mm256_set1_epi16(alpha as i16), _mm256_set1_epi16(beta as i16));
    let mut on = _mm256_and_si256(below(abs_diff(p0, q0), a), _mm256_and_si256(below(abs_diff(p1, p0), b), below(abs_diff(q1, q0), b)));
    let each = |v: [i16; 4]| {
        let four = |v: i16| v as u16 as u64 * 0x0001_0001_0001_0001;
        _mm256_set_epi64x(four(v[3]) as i64, four(v[2]) as i64, four(v[1]) as i64, four(v[0]) as i64)
    };
    let strong = strength[0] == 4; // แรงสุดเป็นทั้งขอบเสมอ
    if !strong {
        on = _mm256_and_si256(on, each(strength.map(|s| if s > 0 { -1 } else { 0 })));
    }
    if _mm256_testz_si256(on, on) != 0 {
        return false;
    }
    let (near_p, near_q) = (below(abs_diff(p2, p0), b), below(abs_diff(q2, q0), b));
    let add = |a, b| _mm256_add_epi16(a, b);
    let two = |a| _mm256_slli_epi16(a, 1);
    let pick = |old, new, mask| _mm256_blendv_epi8(old, new, mask);
    if strong {
        let small = below(abs_diff(p0, q0), _mm256_set1_epi16(((alpha >> 2) + 2) as i16));
        let (c2, c4) = (_mm256_set1_epi16(2), _mm256_set1_epi16(4));
        let middle = add(p0, q0);
        // ฝั่งหนึ่ง: (x0, x1, x2, x3, y1) → ค่าใหม่ของ x0 x1 x2
        let side = |x0, x1, x2, x3, y1, near| {
            let flat = _mm256_and_si256(near, small);
            let sum = add(x1, middle);
            let weak = _mm256_srli_epi16(add(add(two(x1), x0), add(y1, c2)), 2);
            let n0 = _mm256_srli_epi16(add(add(x2, two(sum)), add(y1, c4)), 3);
            let n1 = _mm256_srli_epi16(add(add(x2, sum), c2), 2);
            let n2 = _mm256_srli_epi16(add(add(two(x3), add(two(x2), x2)), add(sum, c4)), 3);
            let wide_on = _mm256_and_si256(on, flat);
            (pick(x0, pick(weak, n0, flat), on), pick(x1, n1, wide_on), pick(x2, n2, wide_on))
        };
        let (a0, a1, a2) = side(p0, p1, p2, p3, q1, near_p);
        let (b0, b1, b2) = side(q0, q1, q2, q3, p1, near_q);
        (r[1], r[2], r[3], r[4], r[5], r[6]) = (narrow(a2), narrow(a1), narrow(a0), narrow(b0), narrow(b1), narrow(b2));
        return true;
    }
    let t = each(strength.map(|s| tc0[s as usize & 3] as i16));
    // near เป็น -1 เมื่อจริง: ลบออก = บวกหนึ่ง
    let tc = _mm256_sub_epi16(_mm256_sub_epi16(t, near_p), near_q);
    let sub = |a, b| _mm256_sub_epi16(a, b);
    let delta = clamp(_mm256_srai_epi16(add(add(_mm256_slli_epi16(sub(q0, p0), 2), sub(p1, q1)), _mm256_set1_epi16(4)), 3), tc);
    let delta = _mm256_and_si256(delta, on);
    let half = _mm256_avg_epu16(p0, q0);
    let outer = |x1, x2, near| {
        let d = clamp(_mm256_srai_epi16(sub(add(x2, half), two(x1)), 1), t);
        add(x1, _mm256_and_si256(d, _mm256_and_si256(on, near)))
    };
    (r[2], r[5]) = (narrow(outer(p1, p2, near_p)), narrow(outer(q1, q2, near_q)));
    (r[3], r[4]) = (narrow(add(p0, delta)), narrow(sub(q0, delta)));
    true
}

// ขอบแนวนอน: at = จุดแรกใต้ขอบ
#[target_feature(enable = "avx2")]
pub unsafe fn luma_level(d: &mut [u8], at: usize, s: usize, alpha: i32, beta: i32, tc0: &[i8; 4], strength: &[u8; 4]) {
    assert!(at >= 4 * s && at + 3 * s + 16 <= d.len());
    let p = d.as_mut_ptr().add(at - 4 * s);
    let mut r = [_mm_setzero_si128(); 8];
    for (k, r) in r.iter_mut().enumerate() {
        *r = _mm_loadu_si128(p.add(k * s).cast());
    }
    if luma_edge(&mut r, alpha, beta, tc0, strength) {
        for (k, r) in r.iter().enumerate().take(7).skip(1) {
            _mm_storeu_si128(p.add(k * s).cast(), *r);
        }
    }
}

// ขอบแนวตั้ง: พลิกแถวเป็นหลักก่อน แล้วพลิกกลับ
#[target_feature(enable = "avx2")]
pub unsafe fn luma_upright(d: &mut [u8], at: usize, s: usize, alpha: i32, beta: i32, tc0: &[i8; 4], strength: &[u8; 4]) {
    assert!(at >= 4 && at + 15 * s + 4 <= d.len());
    let p = d.as_mut_ptr().add(at - 4);
    let row = |k: usize| _mm_loadl_epi64(p.add(k * s).cast());
    // 16 แถว x 8 หลัก → 8 แถว x 16
    let half = |k: usize| {
        let a = [_mm_unpacklo_epi8(row(k), row(k + 1)), _mm_unpacklo_epi8(row(k + 2), row(k + 3)), _mm_unpacklo_epi8(row(k + 4), row(k + 5)), _mm_unpacklo_epi8(row(k + 6), row(k + 7))];
        let b = [_mm_unpacklo_epi16(a[0], a[1]), _mm_unpackhi_epi16(a[0], a[1]), _mm_unpacklo_epi16(a[2], a[3]), _mm_unpackhi_epi16(a[2], a[3])];
        [_mm_unpacklo_epi32(b[0], b[2]), _mm_unpackhi_epi32(b[0], b[2]), _mm_unpacklo_epi32(b[1], b[3]), _mm_unpackhi_epi32(b[1], b[3])]
    };
    let (x, y) = (half(0), half(8));
    let mut r = [_mm_setzero_si128(); 8];
    for k in 0..4 {
        r[k * 2] = _mm_unpacklo_epi64(x[k], y[k]);
        r[k * 2 + 1] = _mm_unpackhi_epi64(x[k], y[k]);
    }
    if !luma_edge(&mut r, alpha, beta, tc0, strength) {
        return;
    }
    let pair = |i: usize| (_mm_unpacklo_epi8(r[i], r[i + 1]), _mm_unpackhi_epi8(r[i], r[i + 1]));
    let (a, b, c, e) = (pair(0), pair(2), pair(4), pair(6));
    for (k, (a, b, c, e)) in [(a.0, b.0, c.0, e.0), (a.1, b.1, c.1, e.1)].into_iter().enumerate() {
        let (f, g) = ((_mm_unpacklo_epi16(a, b), _mm_unpackhi_epi16(a, b)), (_mm_unpacklo_epi16(c, e), _mm_unpackhi_epi16(c, e)));
        let four = [_mm_unpacklo_epi32(f.0, g.0), _mm_unpackhi_epi32(f.0, g.0), _mm_unpacklo_epi32(f.1, g.1), _mm_unpackhi_epi32(f.1, g.1)];
        for (j, v) in four.into_iter().enumerate() {
            let to = p.add((k * 8 + j * 2) * s);
            _mm_storel_epi64(to.cast(), v);
            _mm_storeh_pd(to.add(s).cast(), _mm_castsi128_pd(v));
        }
    }
}

// สี 8 จุด: r = [p1 p0 q0 q1]
#[inline(always)]
unsafe fn chroma_edge(r: [__m128i; 4], alpha: i32, beta: i32, tc0: &[i8; 4], strength: &[u8; 4]) -> Option<(__m128i, __m128i)> {
    let [p1, p0, q0, q1] = r.map(|v| _mm_cvtepu8_epi16(v));
    let diff = |a, b| _mm_abs_epi16(_mm_sub_epi16(a, b));
    let under = |a, v: i32| _mm_cmpgt_epi16(_mm_set1_epi16(v as i16), a);
    let mut on = _mm_and_si128(under(diff(p0, q0), alpha), _mm_and_si128(under(diff(p1, p0), beta), under(diff(q1, q0), beta)));
    let each = |v: [i16; 4]| _mm_set_epi16(v[3], v[3], v[2], v[2], v[1], v[1], v[0], v[0]);
    let strong = strength[0] == 4;
    if !strong {
        on = _mm_and_si128(on, each(strength.map(|s| if s > 0 { -1 } else { 0 })));
    }
    if _mm_testz_si128(on, on) != 0 {
        return None;
    }
    let add = |a, b| _mm_add_epi16(a, b);
    let (a, b) = if strong {
        let two = _mm_set1_epi16(2);
        let weak = |x0, x1, y1| _mm_srli_epi16(add(add(_mm_slli_epi16(x1, 1), x0), add(y1, two)), 2);
        (_mm_blendv_epi8(p0, weak(p0, p1, q1), on), _mm_blendv_epi8(q0, weak(q0, q1, p1), on))
    } else {
        let tc = each(strength.map(|s| tc0[s as usize & 3] as i16 + 1));
        let d = _mm_srai_epi16(add(add(_mm_slli_epi16(_mm_sub_epi16(q0, p0), 2), _mm_sub_epi16(p1, q1)), _mm_set1_epi16(4)), 3);
        let d = _mm_and_si128(_mm_max_epi16(_mm_min_epi16(d, tc), _mm_sub_epi16(_mm_setzero_si128(), tc)), on);
        (add(p0, d), _mm_sub_epi16(q0, d))
    };
    Some((_mm_packus_epi16(a, a), _mm_packus_epi16(b, b)))
}

#[target_feature(enable = "avx2")]
pub unsafe fn chroma_level(d: &mut [u8], at: usize, s: usize, alpha: i32, beta: i32, tc0: &[i8; 4], strength: &[u8; 4]) {
    assert!(at >= 2 * s && at + s + 8 <= d.len());
    let p = d.as_mut_ptr().add(at - 2 * s);
    let row = |k: usize| _mm_loadl_epi64(p.add(k * s).cast());
    if let Some((a, b)) = chroma_edge([row(0), row(1), row(2), row(3)], alpha, beta, tc0, strength) {
        _mm_storel_epi64(p.add(s).cast(), a);
        _mm_storel_epi64(p.add(2 * s).cast(), b);
    }
}

#[target_feature(enable = "avx2")]
pub unsafe fn chroma_upright(d: &mut [u8], at: usize, s: usize, alpha: i32, beta: i32, tc0: &[i8; 4], strength: &[u8; 4]) {
    assert!(at >= 2 && at + 7 * s + 2 <= d.len());
    let p = d.as_mut_ptr().add(at - 2);
    let row = |k: usize| load(p.add(k * s), 4);
    let two = |k: usize| _mm_unpacklo_epi16(_mm_unpacklo_epi8(row(k), row(k + 1)), _mm_unpacklo_epi8(row(k + 2), row(k + 3)));
    let (x, y) = (two(0), two(4)); // p1x4 p0x4 q0x4 q1x4
    let (a, b) = (_mm_unpacklo_epi32(x, y), _mm_unpackhi_epi32(x, y));
    if let Some((p0, q0)) = chroma_edge([a, _mm_srli_si128(a, 8), b, _mm_srli_si128(b, 8)], alpha, beta, tc0, strength) {
        let mut both = [0u16; 8];
        _mm_storeu_si128(both.as_mut_ptr().cast(), _mm_unpacklo_epi8(p0, q0));
        for (k, v) in both.into_iter().enumerate() {
            p.add(k * s + 1).cast::<u16>().write_unaligned(v);
        }
    }
}
