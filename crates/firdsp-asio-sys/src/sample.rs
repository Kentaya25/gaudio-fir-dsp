//! Formats d'échantillons ASIO (variantes « LSB » = petit-boutiste, les seules utilisées sous Windows).

pub const INT16_LSB: i32 = 16;
pub const INT24_LSB: i32 = 17;
pub const INT32_LSB: i32 = 18;
pub const FLOAT32_LSB: i32 = 19;
pub const FLOAT64_LSB: i32 = 20;
pub const INT32_LSB16: i32 = 24;
pub const INT32_LSB18: i32 = 25;
pub const INT32_LSB20: i32 = 26;
pub const INT32_LSB24: i32 = 27;

pub fn bytes_per_sample(t: i32) -> Option<usize> {
    match t {
        INT16_LSB => Some(2),
        INT24_LSB => Some(3),
        INT32_LSB | FLOAT32_LSB | INT32_LSB16..=INT32_LSB24 => Some(4),
        FLOAT64_LSB => Some(8),
        _ => None,
    }
}

pub fn type_name(t: i32) -> String {
    match t {
        INT16_LSB => "Int16".into(),
        INT24_LSB => "Int24".into(),
        INT32_LSB => "Int32".into(),
        FLOAT32_LSB => "Float32".into(),
        FLOAT64_LSB => "Float64".into(),
        INT32_LSB16 => "Int32 (16 bits utiles)".into(),
        INT32_LSB18 => "Int32 (18 bits utiles)".into(),
        INT32_LSB20 => "Int32 (20 bits utiles)".into(),
        INT32_LSB24 => "Int32 (24 bits utiles)".into(),
        other => format!("format {other} (non pris en charge)"),
    }
}

/// Pleine échelle des formats « Int32 cadré à droite ».
fn right_aligned_scale(t: i32) -> f64 {
    let bits = match t {
        INT32_LSB16 => 16,
        INT32_LSB18 => 18,
        INT32_LSB20 => 20,
        _ => 24,
    };
    (1i64 << (bits - 1)) as f64
}

/// Décode `out.len()` échantillons depuis `src`. Renvoie `false` si le format n'est pas pris en charge.
///
/// # Safety
/// `src` doit pointer sur au moins `out.len() × bytes_per_sample(t)` octets lisibles.
pub unsafe fn read_f32(t: i32, src: *const u8, out: &mut [f32]) -> bool {
    match t {
        INT16_LSB => {
            for (i, o) in out.iter_mut().enumerate() {
                *o = (src.add(i * 2) as *const i16).read_unaligned() as f32 / 32_768.0;
            }
        }
        INT24_LSB => {
            for (i, o) in out.iter_mut().enumerate() {
                let p = src.add(i * 3);
                let v = i32::from_le_bytes([0, *p, *p.add(1), *p.add(2)]) >> 8;
                *o = v as f32 / 8_388_608.0;
            }
        }
        INT32_LSB => {
            for (i, o) in out.iter_mut().enumerate() {
                *o = ((src.add(i * 4) as *const i32).read_unaligned() as f64 / 2_147_483_648.0) as f32;
            }
        }
        FLOAT32_LSB => {
            for (i, o) in out.iter_mut().enumerate() {
                *o = (src.add(i * 4) as *const f32).read_unaligned();
            }
        }
        FLOAT64_LSB => {
            for (i, o) in out.iter_mut().enumerate() {
                *o = (src.add(i * 8) as *const f64).read_unaligned() as f32;
            }
        }
        INT32_LSB16..=INT32_LSB24 => {
            let s = right_aligned_scale(t);
            for (i, o) in out.iter_mut().enumerate() {
                *o = ((src.add(i * 4) as *const i32).read_unaligned() as f64 / s) as f32;
            }
        }
        _ => return false,
    }
    true
}

/// Encode `input` dans `dst`, en limitant à ±1 (pleine échelle). Renvoie `false` si le format n'est pas pris en charge.
///
/// # Safety
/// `dst` doit pointer sur au moins `input.len() × bytes_per_sample(t)` octets inscriptibles.
pub unsafe fn write_f32(t: i32, input: &[f32], dst: *mut u8) -> bool {
    let clamp = |x: f32| -> f64 { (x as f64).clamp(-1.0, 1.0) };
    match t {
        INT16_LSB => {
            for (i, &x) in input.iter().enumerate() {
                let v = (clamp(x) * 32_768.0).round().clamp(-32_768.0, 32_767.0) as i16;
                (dst.add(i * 2) as *mut i16).write_unaligned(v);
            }
        }
        INT24_LSB => {
            for (i, &x) in input.iter().enumerate() {
                let v = (clamp(x) * 8_388_608.0).round().clamp(-8_388_608.0, 8_388_607.0) as i32;
                let b = v.to_le_bytes();
                let p = dst.add(i * 3);
                *p = b[0];
                *p.add(1) = b[1];
                *p.add(2) = b[2];
            }
        }
        INT32_LSB => {
            for (i, &x) in input.iter().enumerate() {
                let v = (clamp(x) * 2_147_483_648.0).round().clamp(-2_147_483_648.0, 2_147_483_647.0) as i32;
                (dst.add(i * 4) as *mut i32).write_unaligned(v);
            }
        }
        FLOAT32_LSB => {
            for (i, &x) in input.iter().enumerate() {
                (dst.add(i * 4) as *mut f32).write_unaligned(clamp(x) as f32);
            }
        }
        FLOAT64_LSB => {
            for (i, &x) in input.iter().enumerate() {
                (dst.add(i * 8) as *mut f64).write_unaligned(clamp(x));
            }
        }
        INT32_LSB16..=INT32_LSB24 => {
            let s = right_aligned_scale(t);
            for (i, &x) in input.iter().enumerate() {
                let v = (clamp(x) * s).round().clamp(-s, s - 1.0) as i32;
                (dst.add(i * 4) as *mut i32).write_unaligned(v);
            }
        }
        _ => return false,
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_all_formats() {
        let input = [0.0f32, 0.5, -0.5, 0.999, -1.0, 0.123_456];
        for t in [INT16_LSB, INT24_LSB, INT32_LSB, FLOAT32_LSB, FLOAT64_LSB, INT32_LSB16, INT32_LSB18, INT32_LSB20, INT32_LSB24] {
            let bps = bytes_per_sample(t).unwrap();
            let mut raw = vec![0u8; input.len() * bps];
            let mut back = [0f32; 6];
            unsafe {
                assert!(write_f32(t, &input, raw.as_mut_ptr()));
                assert!(read_f32(t, raw.as_ptr(), &mut back));
            }
            // Un demi-pas de quantification du format, au moins 1e-6 (précision du f32).
            let bits = match t {
                INT16_LSB | INT32_LSB16 => 16,
                INT32_LSB18 => 18,
                INT32_LSB20 => 20,
                _ => 24,
            };
            let tol = (1.0 / (1u32 << bits) as f32).max(1e-6);
            for (a, b) in input.iter().zip(back) {
                assert!((a - b).abs() < tol, "type {t}: {a} → {b}");
            }
        }
    }

    #[test]
    fn clips_instead_of_wrapping() {
        let mut raw = [0u8; 8];
        let mut back = [0f32; 2];
        unsafe {
            write_f32(INT32_LSB, &[2.0, -3.0], raw.as_mut_ptr());
            read_f32(INT32_LSB, raw.as_ptr(), &mut back);
        }
        assert!(back[0] > 0.999 && back[1] == -1.0, "{back:?}");
    }

    #[test]
    fn int24_layout() {
        let mut raw = [0u8; 3];
        unsafe { write_f32(INT24_LSB, &[0.5], raw.as_mut_ptr()) };
        assert_eq!(raw, [0x00, 0x00, 0x40]);
    }
}
