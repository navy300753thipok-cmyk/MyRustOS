// sbc.rs — เข้ารหัสเสียงแบบ SBC (A2DP Specification ภาคผนวก B) ที่หูฟัง Bluetooth ทุกตัวต้องฟังออก ไม่พึ่งเคอร์เนล
//
// แนวคิด: เสียง 48 kHz สเตอริโอ = 1.5 ล้านบิตต่อวินาที อากาศรับไม่ไหว ย่อเหลือ ~350,000 โดย
//   1) แยกเสียงเป็น 8 ย่านความถี่ (filterbank)
//   2) ต่อหนึ่งเฟรม (128 จุด) ดูว่าย่านไหนดังแค่ไหน (scale factor)
//   3) แบ่งบิตที่มีจำกัด (bitpool) ให้ย่านที่ดังกว่าก่อน ย่านเงียบได้น้อยหรือไม่ได้เลย
//   4) ซ้ายกับขวาคล้ายกัน: เก็บ "กลาง/ผลต่าง" แทนเมื่อประหยัดกว่า (joint stereo)
// เราใช้แบบเดียว: 48 kHz, joint stereo, 16 ช่วง, 8 ย่าน, แบ่งบิตตามหู (loudness) หูฟังทุกตัวรองรับ

use alloc::vec::Vec;

pub const SAMPLES: usize = 128; // จุดต่อข้างต่อหนึ่งเฟรม
const BANDS: usize = 8;
const BLOCKS: usize = 16;

// ตัวกรองต้นแบบครึ่งแรก (อีกครึ่งสมมาตร)
const SHAPE: [f32; 41] = [
    0.0, 1.565_754e-4, 3.432_564_3e-4, 5.546_202e-4, 8.239_195e-4, 1.139_925_1e-3, 1.476_401_7e-3, 1.783_717_3e-3, 2.011_825_4e-3, 2.103_719_9e-3, 1.994_545_5e-3,
    1.616_562_8e-3, 9.021_545e-4, -1.788_053_6e-4, -1.649_731e-3, -3.497_174_5e-3, 5.659_494_7e-3, 8.029_412e-3, 1.045_844_4e-2, 1.274_723_4e-2, 1.465_252_6e-2, 1.590_456e-2,
    1.622_084_7e-2, 1.531_841e-2, 1.293_718_1e-2, 8.857_575e-3, 2.924_084_4e-3, -4.915_780_2e-3, -1.464_040_8e-2, -2.610_987_5e-2, -3.907_513_8e-2, -5.318_730_3e-2,
    6.799_894_3e-2, 8.298_476e-2, 9.757_539e-2, 0.111_196_69, 0.123_264_55, 0.133_264_42, 0.140_753_5, 0.145_389_85, 0.146_955_07,
];

pub struct Encoder {
    past: [[f32; 80]; 2],
    wave: [[f32; 16]; BANDS],
    shape: [f32; 80],
    pub bitpool: usize,
}

// cos(n * π / 16) จากค่าในหนึ่งส่วนสี่รอบ
fn cos16(n: i32) -> f32 {
    const Q: [f32; 9] = [1.0, 0.980_785_3, 0.923_879_5, 0.831_469_6, 0.707_106_77, 0.555_570_24, 0.382_683_43, 0.195_090_32, 0.0];
    let n = n.rem_euclid(32);
    let n = if n > 16 { 32 - n } else { n };
    if n <= 8 { Q[n as usize] } else { -Q[16 - n as usize] }
}

impl Encoder {
    pub fn new(bitpool: usize) -> Encoder {
        let shape = core::array::from_fn(|i| match i {
            0..=40 => SHAPE[i],
            48 | 64 => -SHAPE[80 - i],
            _ => SHAPE[80 - i],
        });
        let wave = core::array::from_fn(|band| core::array::from_fn(|k| cos16((2 * band as i32 + 1) * (k as i32 - 4))));
        Encoder { past: [[0.0; 80]; 2], wave, shape, bitpool: bitpool.clamp(2, 250) }
    }

    // หนึ่งเฟรมยาวกี่ไบต์
    pub fn size(bitpool: usize) -> usize {
        4 + BANDS + (BANDS + BLOCKS * bitpool).div_ceil(8)
    }

    // ต่อท้าย out หนึ่งเฟรมจาก 128 จุด
    pub fn frame(&mut self, pcm: &[[i16; 2]], out: &mut Vec<u8>) {
        // 1) แยกย่าน
        let mut s = [[[0f32; BANDS]; 2]; BLOCKS];
        for (block, input) in s.iter_mut().zip(pcm.chunks_exact(BANDS)) {
            for (c, bands) in block.iter_mut().enumerate() {
                let past = &mut self.past[c];
                past.copy_within(0..72, 8);
                for (i, v) in input.iter().enumerate() {
                    past[7 - i] = v[c] as f32;
                }
                let y: [f32; 16] = core::array::from_fn(|i| (0..5).map(|k| past[i + 16 * k] * self.shape[i + 16 * k]).sum());
                for (band, wave) in bands.iter_mut().zip(&self.wave) {
                    *band = wave.iter().zip(&y).map(|(a, b)| a * b).sum();
                }
            }
        }
        // 2) ความดังของแต่ละย่าน: เลขน้อยสุดที่ 2^(n+1) ยังครอบค่าทุกตัว
        let loud = |peak: f32| (0..15).find(|n| peak < (2u32 << n) as f32).unwrap_or(15);
        let peak = |s: &[[[f32; BANDS]; 2]; BLOCKS], f: &dyn Fn(&[[f32; BANDS]; 2]) -> f32| s.iter().map(f).fold(0f32, |m, v| m.max(if v < 0.0 { -v } else { v }));
        let mut factor: [[i32; BANDS]; 2] = core::array::from_fn(|c| core::array::from_fn(|b| loud(peak(&s, &|x| x[c][b]))));
        // ย่านไหนเก็บเป็น กลาง/ผลต่าง แล้วประหยัดกว่า (ย่านบนสุดห้าม)
        let mut join = 0u8;
        for b in 0..BANDS - 1 {
            let (middle, side) = (loud(peak(&s, &|x| (x[0][b] + x[1][b]) / 2.0)), loud(peak(&s, &|x| (x[0][b] - x[1][b]) / 2.0)));
            if middle + side < factor[0][b] + factor[1][b] {
                (factor[0][b], factor[1][b]) = (middle, side);
                join |= 0x80 >> b;
                for x in s.iter_mut() {
                    (x[0][b], x[1][b]) = ((x[0][b] + x[1][b]) / 2.0, (x[0][b] - x[1][b]) / 2.0);
                }
            }
        }
        // 3) แบ่งบิต
        let bits = share(&factor, self.bitpool as i32);
        // 4) เขียน
        let start = out.len();
        out.extend_from_slice(&[0x9C, 0b1111_1101, self.bitpool as u8, 0, join]); // 48 kHz, 16 ช่วง, joint, loudness, 8 ย่าน
        for f in factor.iter().flatten().collect::<Vec<_>>().chunks_exact(2) {
            out.push((*f[0] as u8) << 4 | *f[1] as u8);
        }
        out[start + 3] = check(&[&out[start + 1..start + 3], &out[start + 4..]]);
        let (mut hold, mut count) = (0u32, 0);
        for x in &s {
            for c in 0..2 {
                for b in 0..BANDS {
                    let n = bits[c][b];
                    if n == 0 {
                        continue;
                    }
                    let levels = ((1u32 << n) - 1) as f32;
                    let v = ((x[c][b] / (2u32 << factor[c][b]) as f32 + 1.0) * levels / 2.0).clamp(0.0, levels - 0.001) as u32;
                    hold = hold << n | v;
                    count += n;
                    while count >= 8 {
                        count -= 8;
                        out.push((hold >> count) as u8);
                    }
                    hold &= (1 << count) - 1;
                }
            }
        }
        if count > 0 {
            out.push((hold << (8 - count)) as u8);
        }
        out.resize(start + Encoder::size(self.bitpool), 0);
    }
}

// ใครได้กี่บิต: ลด "ระดับน้ำ" ลงทีละขั้นจนบิตหมด ย่านที่สูงพ้นน้ำได้บิตตามความสูง (ตัวถอดคำนวณแบบเดียวกันเป๊ะ จึงไม่ต้องส่งไปด้วย)
fn share(factor: &[[i32; BANDS]; 2], pool: i32) -> [[i32; BANDS]; 2] {
    const HEARING: [i32; BANDS] = [-4, 0, 0, 0, 0, 0, 1, 2]; // หูไวต่อย่านล่างกว่าย่านบน
    let need: [[i32; BANDS]; 2] = core::array::from_fn(|c| core::array::from_fn(|b| match factor[c][b] {
        0 => -5,
        f => {
            let n = f - HEARING[b];
            if n > 0 { n / 2 } else { n }
        }
    }));
    let mut level = need.iter().flatten().max().copied().unwrap_or(0) + 1;
    let (mut used, mut slice) = (0, 0);
    loop {
        level -= 1;
        used += slice;
        slice = need.iter().flatten().map(|&n| if n > level + 1 && n < level + 16 { 1 } else if n == level + 1 { 2 } else { 0 }).sum();
        if used + slice >= pool {
            break;
        }
    }
    if used + slice == pool {
        used += slice;
        level -= 1;
    }
    let mut bits = need.map(|c| c.map(|n| if n < level + 2 { 0 } else { (n - level).min(16) }));
    for b in 0..BANDS {
        for c in 0..2 {
            if used < pool {
                if (2..16).contains(&bits[c][b]) {
                    bits[c][b] += 1;
                    used += 1;
                } else if need[c][b] == level + 1 && pool > used + 1 {
                    bits[c][b] = 2;
                    used += 2;
                }
            }
        }
    }
    for b in 0..BANDS {
        for c in 0..2 {
            if used < pool && bits[c][b] < 16 {
                bits[c][b] += 1;
                used += 1;
            }
        }
    }
    bits
}

// CRC-8 (x^8 + x^4 + x^3 + x^2 + 1) เริ่มที่ 0x0F
fn check(parts: &[&[u8]]) -> u8 {
    let mut crc = 0x0Fu8;
    for &byte in parts.iter().copied().flatten() {
        crc ^= byte;
        for _ in 0..8 {
            crc = crc << 1 ^ if crc & 0x80 != 0 { 0x1D } else { 0 };
        }
    }
    crc
}
