//! A baseline JPEG encoder, just enough for thumbnails (the workspace carries no image
//! codec): 8-bit RGB in, 4:4:4 YCbCr out, the standard luminance quantisation and Huffman
//! tables (ITU-T T.81 Annex K) used for all three components.

const ZIGZAG: [usize; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20, 13, 6, 7, 14, 21, 28, 35,
    42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59, 52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62,
    63,
];

const QUANT: [u8; 64] = [
    16, 11, 10, 16, 24, 40, 51, 61, 12, 12, 14, 19, 26, 58, 60, 55, 14, 13, 16, 24, 40, 57, 69, 56, 14, 17, 22, 29, 51, 87, 80,
    62, 18, 22, 37, 56, 68, 109, 103, 77, 24, 35, 55, 64, 81, 104, 113, 92, 49, 64, 78, 87, 103, 121, 120, 101, 72, 92, 95, 98,
    112, 100, 103, 99,
];

const DC_BITS: [u8; 16] = [0, 1, 5, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0];
const DC_VALS: [u8; 12] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];
const AC_BITS: [u8; 16] = [0, 2, 1, 3, 3, 2, 4, 3, 5, 5, 4, 4, 0, 0, 1, 0x7d];
const AC_VALS: [u8; 162] = [
    0x01, 0x02, 0x03, 0x00, 0x04, 0x11, 0x05, 0x12, 0x21, 0x31, 0x41, 0x06, 0x13, 0x51, 0x61, 0x07, 0x22, 0x71, 0x14, 0x32,
    0x81, 0x91, 0xa1, 0x08, 0x23, 0x42, 0xb1, 0xc1, 0x15, 0x52, 0xd1, 0xf0, 0x24, 0x33, 0x62, 0x72, 0x82, 0x09, 0x0a, 0x16,
    0x17, 0x18, 0x19, 0x1a, 0x25, 0x26, 0x27, 0x28, 0x29, 0x2a, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x43, 0x44, 0x45,
    0x46, 0x47, 0x48, 0x49, 0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69,
    0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89, 0x8a, 0x92, 0x93, 0x94,
    0x95, 0x96, 0x97, 0x98, 0x99, 0x9a, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7, 0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6,
    0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3, 0xc4, 0xc5, 0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8,
    0xd9, 0xda, 0xe1, 0xe2, 0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf1, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8,
    0xf9, 0xfa,
];

/// `(code, length)` per symbol.
fn codes(bits: &[u8; 16], vals: &[u8]) -> [(u16, u8); 256] {
    let mut t = [(0u16, 0u8); 256];
    let (mut code, mut k) = (0u16, 0usize);
    for (i, &n) in bits.iter().enumerate() {
        for _ in 0..n {
            t[vals[k] as usize] = (code, i as u8 + 1);
            code += 1;
            k += 1;
        }
        code <<= 1;
    }
    t
}

struct Bits {
    out: Vec<u8>,
    acc: u32,
    n: u32,
}

impl Bits {
    fn put(&mut self, code: u32, len: u32) {
        if len == 0 {
            return;
        }
        self.acc = (self.acc << len) | (code & ((1 << len) - 1));
        self.n += len;
        while self.n >= 8 {
            let b = (self.acc >> (self.n - 8)) as u8;
            self.out.push(b);
            if b == 0xff {
                self.out.push(0);
            }
            self.n -= 8;
        }
        self.acc &= (1 << self.n) - 1;
    }
    fn finish(mut self) -> Vec<u8> {
        if self.n > 0 {
            let pad = 8 - self.n;
            self.put((1 << pad) - 1, pad);
        }
        self.out
    }
}

/// Number of bits of |v| and the bits to write for v.
fn magnitude(v: i32) -> (u32, u32) {
    let a = v.unsigned_abs();
    let size = 32 - a.leading_zeros();
    let bits = if v < 0 { (v - 1) as u32 & ((1u32 << size) - 1) } else { v as u32 };
    (size, bits)
}

fn fdct(block: &mut [f32; 64], cos: &[[f32; 8]; 8]) {
    let mut tmp = [0f32; 64];
    for y in 0..8 {
        for u in 0..8 {
            let mut s = 0.0;
            for x in 0..8 {
                s += block[y * 8 + x] * cos[u][x];
            }
            tmp[y * 8 + u] = s;
        }
    }
    for u in 0..8 {
        for v in 0..8 {
            let mut s = 0.0;
            for y in 0..8 {
                s += tmp[y * 8 + u] * cos[v][y];
            }
            block[v * 8 + u] = s;
        }
    }
}

/// `rgb` is `w * h * 3` bytes. `quality` 1..=100.
pub fn encode_rgb(rgb: &[u8], w: u32, h: u32, quality: u8) -> Vec<u8> {
    assert!(w > 0 && h > 0 && rgb.len() == (w * h * 3) as usize, "bad image");
    let q = i32::from(quality.clamp(1, 100));
    let scale = if q < 50 { 5000 / q } else { 200 - 2 * q };
    let mut quant = [1f32; 64]; // natural order
    let mut quant_zz = [0u8; 64];
    for (i, &z) in ZIGZAG.iter().enumerate() {
        let v = ((i32::from(QUANT[z]) * scale + 50) / 100).clamp(1, 255);
        quant[z] = v as f32;
        quant_zz[i] = v as u8;
    }
    let mut cos = [[0f32; 8]; 8];
    for (u, row) in cos.iter_mut().enumerate() {
        let c = if u == 0 { (0.125f32).sqrt() } else { 0.5 };
        for (x, v) in row.iter_mut().enumerate() {
            *v = c * (((2 * x + 1) as f32) * u as f32 * std::f32::consts::PI / 16.0).cos();
        }
    }
    let (dc_t, ac_t) = (codes(&DC_BITS, &DC_VALS), codes(&AC_BITS, &AC_VALS));

    let mut out = vec![0xff, 0xd8];
    out.extend_from_slice(&[0xff, 0xe0, 0, 16, b'J', b'F', b'I', b'F', 0, 1, 1, 0, 0, 1, 0, 1, 0, 0]);
    out.extend_from_slice(&[0xff, 0xdb, 0, 67, 0]);
    out.extend_from_slice(&quant_zz);
    out.extend_from_slice(&[0xff, 0xc0, 0, 17, 8, (h >> 8) as u8, h as u8, (w >> 8) as u8, w as u8, 3, 1, 0x11, 0, 2, 0x11, 0, 3, 0x11, 0]);
    out.extend_from_slice(&[0xff, 0xc4, 0, (2 + 1 + 16 + DC_VALS.len()) as u8, 0x00]);
    out.extend_from_slice(&DC_BITS);
    out.extend_from_slice(&DC_VALS);
    out.extend_from_slice(&[0xff, 0xc4, 0, (2 + 1 + 16 + AC_VALS.len()) as u8, 0x10]);
    out.extend_from_slice(&AC_BITS);
    out.extend_from_slice(&AC_VALS);
    out.extend_from_slice(&[0xff, 0xda, 0, 12, 3, 1, 0, 2, 0, 3, 0, 0, 63, 0]);

    let mut bits = Bits { out: Vec::new(), acc: 0, n: 0 };
    let mut prev_dc = [0i32; 3];
    let (bw, bh) = (w.div_ceil(8), h.div_ceil(8));
    for by in 0..bh {
        for bx in 0..bw {
            let mut planes = [[0f32; 64]; 3];
            for y in 0..8 {
                for x in 0..8 {
                    let px = (bx * 8 + x).min(w - 1);
                    let py = (by * 8 + y).min(h - 1);
                    let i = ((py * w + px) * 3) as usize;
                    let (r, g, b) = (f32::from(rgb[i]), f32::from(rgb[i + 1]), f32::from(rgb[i + 2]));
                    let k = (y * 8 + x) as usize;
                    planes[0][k] = 0.299 * r + 0.587 * g + 0.114 * b - 128.0;
                    planes[1][k] = -0.168_736 * r - 0.331_264 * g + 0.5 * b;
                    planes[2][k] = 0.5 * r - 0.418_688 * g - 0.081_312 * b;
                }
            }
            for (c, plane) in planes.iter_mut().enumerate() {
                fdct(plane, &cos);
                let mut zz = [0i32; 64];
                for (i, &z) in ZIGZAG.iter().enumerate() {
                    zz[i] = (plane[z] / quant[z]).round() as i32;
                }
                let diff = zz[0] - prev_dc[c];
                prev_dc[c] = zz[0];
                let (size, v) = magnitude(diff);
                let (code, len) = dc_t[size as usize];
                bits.put(u32::from(code), u32::from(len));
                bits.put(v, size);
                let mut run = 0u32;
                for &coef in &zz[1..] {
                    if coef == 0 {
                        run += 1;
                        continue;
                    }
                    while run > 15 {
                        let (code, len) = ac_t[0xf0];
                        bits.put(u32::from(code), u32::from(len));
                        run -= 16;
                    }
                    let (size, v) = magnitude(coef);
                    let (code, len) = ac_t[((run << 4) | size) as usize];
                    bits.put(u32::from(code), u32::from(len));
                    bits.put(v, size);
                    run = 0;
                }
                if run > 0 {
                    let (code, len) = ac_t[0];
                    bits.put(u32::from(code), u32::from(len));
                }
            }
        }
    }
    out.extend(bits.finish());
    out.extend_from_slice(&[0xff, 0xd9]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standard_tables_are_complete() {
        assert_eq!(AC_VALS.len(), AC_BITS.iter().map(|&n| n as usize).sum::<usize>());
        assert_eq!(DC_VALS.len(), DC_BITS.iter().map(|&n| n as usize).sum::<usize>());
        let mut seen = std::collections::HashSet::new();
        assert!(AC_VALS.iter().all(|v| seen.insert(*v)), "duplicate symbol");
    }

    #[test]
    fn writes_a_framed_file() {
        let rgb: Vec<u8> = (0..13 * 9 * 3).map(|i| (i * 7 % 251) as u8).collect();
        let j = encode_rgb(&rgb, 13, 9, 80);
        assert_eq!(&j[..2], &[0xff, 0xd8]);
        assert_eq!(&j[j.len() - 2..], &[0xff, 0xd9]);
        // stuffed: no bare 0xFF inside the scan data
        let sos = j.windows(2).position(|w| w == [0xff, 0xda]).unwrap() + 14;
        let data = &j[sos..j.len() - 2];
        assert!(data.windows(2).all(|w| w[0] != 0xff || w[1] == 0));
    }
}
