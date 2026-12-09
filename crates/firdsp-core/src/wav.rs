//! Lecteur WAV minimal et tolérant.
//!
//! Écrit à la main parce que rePhase exporte aussi du WAV 64 bits float, que les crates courantes refusent.
//! Formats pris en charge : PCM 8/16/24/32 bits, float 32/64 bits, y compris `WAVE_FORMAT_EXTENSIBLE`.

use std::path::Path;

#[derive(Debug, thiserror::Error)]
pub enum WavError {
    #[error("lecture impossible : {0}")]
    Io(#[from] std::io::Error),
    #[error("ce n'est pas un fichier WAV (en-tête RIFF/WAVE absent)")]
    NotWav,
    #[error("fichier WAV incomplet : bloc « {0} » absent")]
    MissingChunk(&'static str),
    #[error("format WAV non pris en charge : code {tag}, {bits} bits")]
    Unsupported { tag: u16, bits: u16 },
    #[error("fichier WAV corrompu : {0}")]
    Corrupt(&'static str),
}

/// Audio décodé, un `Vec` par canal, valeurs nominales dans [-1, 1].
#[derive(Debug, Clone)]
pub struct WavData {
    pub sample_rate: u32,
    pub channels: Vec<Vec<f32>>,
}

const TAG_PCM: u16 = 1;
const TAG_FLOAT: u16 = 3;
const TAG_EXTENSIBLE: u16 = 0xFFFE;

pub fn read_wav(path: &Path) -> Result<WavData, WavError> {
    parse_wav(&std::fs::read(path)?)
}

pub fn parse_wav(bytes: &[u8]) -> Result<WavData, WavError> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(WavError::NotWav);
    }
    let u16_at = |b: &[u8], i: usize| u16::from_le_bytes([b[i], b[i + 1]]);
    let u32_at = |b: &[u8], i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);

    let mut fmt: Option<(u16, u16, u32, u16)> = None; // tag, canaux, fréquence, bits
    let mut data: Option<&[u8]> = None;
    let mut pos = 12;
    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let size = u32_at(bytes, pos + 4) as usize;
        let start = pos + 8;
        // Certains logiciels écrivent une taille de bloc « data » fausse : on tronque à la fin du fichier.
        let end = start.saturating_add(size).min(bytes.len());
        let body = &bytes[start..end];
        match id {
            b"fmt " => {
                if body.len() < 16 {
                    return Err(WavError::Corrupt("bloc fmt trop court"));
                }
                let mut tag = u16_at(body, 0);
                let channels = u16_at(body, 2);
                let rate = u32_at(body, 4);
                let bits = u16_at(body, 14);
                if tag == TAG_EXTENSIBLE {
                    if body.len() < 26 {
                        return Err(WavError::Corrupt("bloc fmt extensible trop court"));
                    }
                    tag = u16_at(body, 24); // deux premiers octets du GUID de sous-format
                }
                fmt = Some((tag, channels, rate, bits));
            }
            b"data" => data = Some(body),
            _ => {}
        }
        pos = start.saturating_add(size).saturating_add(size & 1);
    }

    let (tag, nch, rate, bits) = fmt.ok_or(WavError::MissingChunk("fmt"))?;
    let data = data.ok_or(WavError::MissingChunk("data"))?;
    if nch == 0 {
        return Err(WavError::Corrupt("zéro canal"));
    }
    let nch = nch as usize;
    let bps = (bits as usize).div_ceil(8);
    let frame = bps * nch;
    let frames = data.len() / frame;

    let decode: fn(&[u8]) -> f32 = match (tag, bits) {
        (TAG_PCM, 8) => |b| (b[0] as f32 - 128.0) / 128.0,
        (TAG_PCM, 16) => |b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32_768.0,
        (TAG_PCM, 24) => |b| (i32::from_le_bytes([0, b[0], b[1], b[2]]) >> 8) as f32 / 8_388_608.0,
        (TAG_PCM, 32) => |b| (i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f64 / 2_147_483_648.0) as f32,
        (TAG_FLOAT, 32) => |b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
        (TAG_FLOAT, 64) => |b| f64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]) as f32,
        _ => return Err(WavError::Unsupported { tag, bits }),
    };

    let mut channels = vec![Vec::with_capacity(frames); nch];
    for f in 0..frames {
        let base = f * frame;
        for (c, ch) in channels.iter_mut().enumerate() {
            let o = base + c * bps;
            ch.push(decode(&data[o..o + bps]));
        }
    }
    Ok(WavData { sample_rate: rate, channels })
}

/// Écrit un WAV float 32 bits (format sûr pour des signaux qui dépassent 0 dBFS).
pub fn write_wav_f32(path: &Path, sample_rate: u32, channels: &[Vec<f32>]) -> Result<(), WavError> {
    let nch = channels.len();
    let frames = channels.iter().map(Vec::len).max().unwrap_or(0);
    let data_len = frames * nch * 4;
    let mut out = Vec::with_capacity(44 + data_len);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&((36 + data_len) as u32).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&TAG_FLOAT.to_le_bytes());
    out.extend_from_slice(&(nch as u16).to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * nch as u32 * 4).to_le_bytes());
    out.extend_from_slice(&((nch * 4) as u16).to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data_len as u32).to_le_bytes());
    for f in 0..frames {
        for ch in channels {
            out.extend_from_slice(&ch.get(f).copied().unwrap_or(0.0).to_le_bytes());
        }
    }
    std::fs::write(path, out)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build(tag: u16, nch: u16, bits: u16, payload: &[u8]) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(b"RIFF");
        v.extend_from_slice(&((36 + payload.len()) as u32).to_le_bytes());
        v.extend_from_slice(b"WAVEfmt ");
        v.extend_from_slice(&16u32.to_le_bytes());
        v.extend_from_slice(&tag.to_le_bytes());
        v.extend_from_slice(&nch.to_le_bytes());
        v.extend_from_slice(&48_000u32.to_le_bytes());
        v.extend_from_slice(&0u32.to_le_bytes());
        v.extend_from_slice(&0u16.to_le_bytes());
        v.extend_from_slice(&bits.to_le_bytes());
        v.extend_from_slice(b"data");
        v.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        v.extend_from_slice(payload);
        v
    }

    #[test]
    fn float64_stereo() {
        let mut p = Vec::new();
        for x in [0.5f64, -0.25, 1.0, 0.0] {
            p.extend_from_slice(&x.to_le_bytes());
        }
        let w = parse_wav(&build(TAG_FLOAT, 2, 64, &p)).unwrap();
        assert_eq!(w.sample_rate, 48_000);
        assert_eq!(w.channels, vec![vec![0.5, 1.0], vec![-0.25, 0.0]]);
    }

    #[test]
    fn pcm24_mono() {
        // 0x400000 = +0.5, 0xC00000 = -0.5
        let p = [0x00, 0x00, 0x40, 0x00, 0x00, 0xC0];
        let w = parse_wav(&build(TAG_PCM, 1, 24, &p)).unwrap();
        assert_eq!(w.channels, vec![vec![0.5, -0.5]]);
    }

    #[test]
    fn roundtrip_f32() {
        let dir = std::env::temp_dir().join("firdsp_wav_test.wav");
        let ch = vec![vec![0.1f32, -0.2, 0.3], vec![1.5, 0.0, -1.5]];
        write_wav_f32(&dir, 44_100, &ch).unwrap();
        let w = read_wav(&dir).unwrap();
        std::fs::remove_file(&dir).ok();
        assert_eq!(w.sample_rate, 44_100);
        assert_eq!(w.channels, ch);
    }

    #[test]
    fn rejects_non_wav() {
        assert!(matches!(parse_wav(b"hello world!!"), Err(WavError::NotWav)));
    }
}
