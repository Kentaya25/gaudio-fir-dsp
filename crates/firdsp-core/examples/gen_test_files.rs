//! Génère des fichiers de test dans le dossier donné :
//! - `bruit.wav`         : 5 s de bruit blanc stéréo à 48 kHz, -12 dBFS
//! - `fir_lineaire.wav`  : passe-bas à phase linéaire 65 536 taps, 64 bits float (comme rePhase)
//! - `rew_filtres.txt`   : export « Filter Settings » REW
//!
//! `cargo run -p firdsp-core --example gen_test_files -- <dossier>`

use std::f64::consts::PI;
use std::path::PathBuf;

fn main() {
    let dir = PathBuf::from(std::env::args().nth(1).expect("dossier de sortie"));
    std::fs::create_dir_all(&dir).unwrap();
    let sr = 48_000u32;

    let mut seed = 1u64;
    let mut rnd = || {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        ((seed >> 40) as f32 / (1u64 << 24) as f32 * 2.0 - 1.0) * 0.25
    };
    let noise: Vec<Vec<f32>> = (0..2).map(|_| (0..sr as usize * 5).map(|_| rnd()).collect()).collect();
    firdsp_core::wav::write_wav_f32(&dir.join("bruit.wav"), sr, &noise).unwrap();

    // Sinc fenêtré (Blackman), coupure 18 kHz, centré : phase linéaire.
    let n = 65_536usize;
    let fc = 18_000.0 / sr as f64;
    let mid = (n - 1) as f64 / 2.0;
    let mut bytes = Vec::new();
    let data: Vec<f64> = (0..n)
        .map(|i| {
            let t = i as f64 - mid;
            let sinc = if t == 0.0 { 2.0 * fc } else { (2.0 * PI * fc * t).sin() / (PI * t) };
            let w = 0.42 - 0.5 * (2.0 * PI * i as f64 / (n - 1) as f64).cos() + 0.08 * (4.0 * PI * i as f64 / (n - 1) as f64).cos();
            sinc * w
        })
        .collect();
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&((36 + n * 8) as u32).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&3u16.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&sr.to_le_bytes());
    bytes.extend_from_slice(&(sr * 8).to_le_bytes());
    bytes.extend_from_slice(&8u16.to_le_bytes());
    bytes.extend_from_slice(&64u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&((n * 8) as u32).to_le_bytes());
    for v in data {
        bytes.extend_from_slice(&v.to_le_bytes());
    }
    std::fs::write(dir.join("fir_lineaire.wav"), bytes).unwrap();

    std::fs::write(
        dir.join("rew_filtres.txt"),
        "Filter Settings file\r\n\r\nRoom EQ V5.31\r\n\r\nEqualiser: Generic\r\n\
         Filter  1: ON  PK       Fc   45.00 Hz  Gain   4.50 dB  Q  2.000\r\n\
         Filter  2: ON  PK       Fc   63.00 Hz  Gain  -8.00 dB  Q  6.000\r\n\
         Filter  3: ON  LS       Fc   120.0 Hz  Gain   2.00 dB\r\n\
         Filter  4: ON  None\r\n",
    )
    .unwrap();
    println!("Fichiers écrits dans {}", dir.display());
}
