// yuv.rs — แปลงภาพของวิดีโอ (ความสว่าง + สีครึ่งความละเอียด) เป็น RGB พร้อมย่อขยายแบบเฉลี่ยจุดข้าง ๆ ไม่พึ่งเคอร์เนล
//
// แนวคิด: แถวหนึ่งของจอ = ผสมสองแถวของภาพ (แนวตั้ง) → ผสมสองจุดข้างกัน (แนวนอน) → สูตรสี
// ค่าทั้งหมดเป็นเลขจำนวนเต็ม 16 บิต AVX2 จึงทำได้ทีละ 16 จุด ตัวธรรมดาอยู่คู่กันและต้องได้ผลตรงกันทุกจุด (`mediatest paint`)

use crate::h264::Picture;
use crate::h264_simd::ON;
use alloc::vec;
use alloc::vec::Vec;
use core::arch::x86_64::*;
use core::sync::atomic::Ordering;

// สัมประสิทธิ์สี x 64: ภาพคมชัดสูงใช้ BT.709 ภาพเล็กใช้ BT.601
struct Colors {
    y: i32,
    rv: i32,
    gu: i32,
    gv: i32,
    bu: i32,
}

// ตำแหน่งต้นทางของแต่ละจุด: (ช่อง, เศษ 0..128)
fn steps(n: usize, from: usize, first: usize) -> (Vec<u32>, Vec<u8>) {
    (0..n)
        .map(|i| {
            let at = ((2 * i as i64 + 1) * from as i64 * 64 / n as i64 - 64).clamp(0, (from as i64 - 1) * 128);
            let whole = (at >> 7).min(from as i64 - 2).max(0);
            (first as u32 + whole as u32, (at - whole * 128) as u8)
        })
        .unzip()
}

pub fn paint(p: &Picture, w: usize, h: usize, out: &mut Vec<u32>) {
    let (sw, sh) = p.size();
    out.clear();
    out.resize(w * h, 0);
    if sw < 4 || sh < 4 || w == 0 {
        return;
    }
    let fast = ON.load(Ordering::Relaxed);
    let (xs, ys) = (steps(w, sw, p.crop[0]), steps(h, sh, p.crop[2]));
    let (cxs, cys) = (steps(w, sw / 2, p.crop[0] / 2), steps(h, sh / 2, p.crop[2] / 2));
    let k = if sh >= 720 { Colors { y: 75, rv: 115, gu: 14, gv: 34, bu: 135 } } else { Colors { y: 75, rv: 102, gu: 25, gv: 52, bu: 129 } };
    let half = p.w / 2;
    // เผื่อท้าย: AVX2 เขียนทีละ 32
    let line = |n: usize| vec![0u8; n + 32];
    let (mut row, mut cu, mut cv) = (line(p.w), line(half), line(half));
    let (mut ly, mut lu, mut lv) = (line(w), line(w), line(w));
    let (quick, cquick) = if fast { (picks(&xs, w == sw), picks(&cxs, false)) } else { (Vec::new(), Vec::new()) };
    let mut colors = None;
    for (y, out) in out.chunks_exact_mut(w).enumerate() {
        let blend = |plane: &[u8], stride: usize, at: usize, f: u8, out: &mut [u8]| {
            let (a, b) = (&plane[at * stride..][..stride], &plane[(at + 1) * stride..][..stride]);
            if f == 0 {
                out[..stride].copy_from_slice(a);
            } else if f == 128 {
                out[..stride].copy_from_slice(b); // แถวสุดท้าย
            } else if fast {
                unsafe { blend_fast(a, b, f, out) }; // SAFETY: ON เป็นจริงเมื่อ CPU มี AVX2
            } else {
                blend_plain(a, b, f, out);
            }
        };
        let spread = |from: &[u8], at: &(Vec<u32>, Vec<u8>), quick: &[Pick], out: &mut [u8]| {
            let done = if fast { unsafe { spread_fast(from, quick, out) } } else { 0 };
            for ((o, &x), &f) in out[done..].iter_mut().zip(&at.0[done..]).zip(&at.1[done..]) {
                let (a, b) = (from[x as usize] as u32, from[x as usize + 1] as u32);
                *o = ((a * (128 - f as u32) + b * f as u32 + 64) >> 7) as u8;
            }
        };
        blend(&p.y, p.w, ys.0[y] as usize, ys.1[y], &mut row);
        if w == sw {
            ly[..w].copy_from_slice(&row[p.crop[0]..p.crop[0] + w]);
        } else {
            spread(&row, &xs, &quick, &mut ly);
        }
        let from = (cys.0[y], cys.1[y]);
        if colors != Some(from) {
            colors = Some(from);
            blend(&p.u, half, from.0 as usize, from.1, &mut cu);
            blend(&p.v, half, from.0 as usize, from.1, &mut cv);
            spread(&cu, &cxs, &cquick, &mut lu);
            spread(&cv, &cxs, &cquick, &mut lv);
        }
        let done = if fast { unsafe { color_fast(&ly, &lu, &lv, &k, out) } } else { 0 };
        color_plain(&ly[done..], &lu[done..], &lv[done..], &k, &mut out[done..]);
    }
}

// จุดของจอ 16 จุดติดกันมาจากไบต์ไหนบ้าง: สองกลุ่ม กลุ่มละ 8 จุด อ่านกลุ่มละ 16 ไบต์จาก at
#[repr(C, align(32))]
struct Pick {
    left: [u8; 32],
    right: [u8; 32],
    part: [i16; 16],
    at: [usize; 2],
}

// ว่าง = ย่อเกินสองเท่า จุดห่างกันเกิน 16 ไบต์ ต้องทำทีละจุด
fn picks((xs, fs): &(Vec<u32>, Vec<u8>), unused: bool) -> Vec<Pick> {
    if unused {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(xs.len() / 16);
    for (xs, fs) in xs.chunks_exact(16).zip(fs.chunks_exact(16)) {
        // ไบต์บนของแต่ละช่อง 16 บิต = 0x80 ให้ pshufb ใส่ศูนย์
        let mut p = Pick { left: [0x80; 32], right: [0x80; 32], part: [0; 16], at: [xs[0] as usize, xs[8] as usize] };
        for i in 0..16 {
            let far = xs[i] as usize - p.at[i / 8];
            if far > 14 {
                return Vec::new();
            }
            (p.left[i * 2], p.right[i * 2], p.part[i]) = (far as u8, far as u8 + 1, fs[i] as i16);
        }
        out.push(p);
    }
    out
}

#[target_feature(enable = "avx2")]
unsafe fn spread_fast(from: &[u8], picks: &[Pick], out: &mut [u8]) -> usize {
    assert!(out.len() >= picks.len() * 16);
    let round = _mm256_set1_epi16(64);
    for (i, p) in picks.iter().enumerate() {
        assert!(p.at[0].max(p.at[1]) + 16 <= from.len());
        let half = |k: usize| _mm_loadu_si128(from.as_ptr().add(p.at[k]).cast());
        let v = _mm256_inserti128_si256(_mm256_castsi128_si256(half(0)), half(1), 1);
        let (a, b) = (_mm256_shuffle_epi8(v, _mm256_load_si256(p.left.as_ptr().cast())), _mm256_shuffle_epi8(v, _mm256_load_si256(p.right.as_ptr().cast())));
        // a x 128 + (b - a) x เศษ: ไม่เกิน 32704 พอดีกับ 16 บิต
        let move_ = _mm256_mullo_epi16(_mm256_sub_epi16(b, a), _mm256_load_si256(p.part.as_ptr().cast()));
        let v = _mm256_srli_epi16(_mm256_add_epi16(_mm256_add_epi16(_mm256_slli_epi16(a, 7), move_), round), 7);
        let v = _mm_packus_epi16(_mm256_castsi256_si128(v), _mm256_extracti128_si256(v, 1));
        _mm_storeu_si128(out.as_mut_ptr().add(i * 16).cast(), v);
    }
    picks.len() * 16
}

fn blend_plain(a: &[u8], b: &[u8], f: u8, out: &mut [u8]) {
    let f = f as u32;
    for ((o, a), b) in out.iter_mut().zip(a).zip(b) {
        *o = ((*a as u32 * (128 - f) + *b as u32 * f + 64) >> 7) as u8;
    }
}

#[target_feature(enable = "avx2")]
unsafe fn blend_fast(a: &[u8], b: &[u8], f: u8, out: &mut [u8]) {
    let n = a.len() / 32 * 32;
    assert!(b.len() == a.len() && out.len() >= a.len() && f < 128);
    let weights = _mm256_set1_epi16(((128 - f as i32) | (f as i32) << 8) as i16);
    let round = _mm256_set1_epi16(64);
    for i in (0..n).step_by(32) {
        let (x, y) = (_mm256_loadu_si256(a.as_ptr().add(i).cast()), _mm256_loadu_si256(b.as_ptr().add(i).cast()));
        // น้ำหนัก 128 ไม่มีในเลขมีเครื่องหมาย 8 บิต แต่ f == 0 และ 128 ถูกแยกไปก๊อปตรง ๆ แล้ว น้ำหนักจึงไม่เกิน 127
        let half = |v| _mm256_srli_epi16(_mm256_add_epi16(_mm256_maddubs_epi16(v, weights), round), 7);
        let v = _mm256_packus_epi16(half(_mm256_unpacklo_epi8(x, y)), half(_mm256_unpackhi_epi8(x, y)));
        _mm256_storeu_si256(out.as_mut_ptr().add(i).cast(), v);
    }
    blend_plain(&a[n..], &b[n..], f, &mut out[n..]);
}

fn color_plain(y: &[u8], u: &[u8], v: &[u8], k: &Colors, out: &mut [u32]) {
    for (((o, y), u), v) in out.iter_mut().zip(y).zip(u).zip(v) {
        let (y, u, v) = ((*y as i32 - 16) * k.y + 32, *u as i32 - 128, *v as i32 - 128);
        let c = |v: i32| (v.clamp(-32768, 32767) >> 6).clamp(0, 255) as u32;
        *o = c(y + k.rv * v) << 16 | c(y - (k.gu * u + k.gv * v)) << 8 | c(y + k.bu * u);
    }
}

// คืนจำนวนจุดที่ทำแล้ว (ทีละ 16)
#[target_feature(enable = "avx2")]
unsafe fn color_fast(y: &[u8], u: &[u8], v: &[u8], k: &Colors, out: &mut [u32]) -> usize {
    let n = out.len() / 16 * 16;
    assert!(y.len() >= n && u.len() >= n && v.len() >= n);
    let all = |x: i32| _mm256_set1_epi16(x as i16);
    let (ky, krv, kgu, kgv, kbu) = (all(k.y), all(k.rv), all(k.gu), all(k.gv), all(k.bu));
    let (dark, middle, round) = (all(16), all(128), all(32));
    for i in (0..n).step_by(16) {
        let load = |p: &[u8]| _mm256_cvtepu8_epi16(_mm_loadu_si128(p.as_ptr().add(i).cast()));
        let y = _mm256_add_epi16(_mm256_mullo_epi16(_mm256_sub_epi16(load(y), dark), ky), round);
        let (u, v) = (_mm256_sub_epi16(load(u), middle), _mm256_sub_epi16(load(v), middle));
        let r = _mm256_adds_epi16(y, _mm256_mullo_epi16(v, krv));
        let g = _mm256_subs_epi16(y, _mm256_add_epi16(_mm256_mullo_epi16(u, kgu), _mm256_mullo_epi16(v, kgv)));
        let b = _mm256_adds_epi16(y, _mm256_mullo_epi16(u, kbu));
        let c = |v| _mm256_srai_epi16(v, 6);
        // ในแต่ละครึ่ง: B G R 0 สลับกัน
        let (bg, ra) = (_mm256_packus_epi16(c(b), c(g)), _mm256_packus_epi16(c(r), _mm256_setzero_si256()));
        let (bb, gg) = (bg, _mm256_srli_si256(bg, 8));
        let low = _mm256_unpacklo_epi8(bb, gg); // B G x8 ต่อครึ่ง
        let high = _mm256_unpacklo_epi8(ra, _mm256_setzero_si256()); // R 0 x8
        let (x, z) = (_mm256_unpacklo_epi16(low, high), _mm256_unpackhi_epi16(low, high));
        let to = out.as_mut_ptr().add(i);
        _mm256_storeu_si256(to.cast(), _mm256_permute2x128_si256(x, z, 0x20));
        _mm256_storeu_si256(to.add(8).cast(), _mm256_permute2x128_si256(x, z, 0x31));
    }
    n
}
