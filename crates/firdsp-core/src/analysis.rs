//! Analyse des filtres : réponse en fréquence, gain maximal, type de phase probable.

use realfft::RealFftPlanner;

/// Pic de la réponse en fréquence d'une réponse impulsionnelle.
#[derive(Debug, Clone, Copy)]
pub struct Peak {
    pub gain_db: f64,
    pub freq_hz: f64,
}

/// Module (linéaire) de la réponse en fréquence, `n_fft / 2 + 1` points.
/// `n_fft` = au moins 65 536 et au moins 2× la longueur du filtre, pour une résolution fine en grave.
pub fn magnitude(ir: &[f32]) -> (Vec<f64>, usize) {
    let (spec, n) = spectrum(ir);
    (spec.iter().map(|c| c.norm()).collect(), n)
}

/// Réponse en fréquence complexe, même grille que [`magnitude`].
pub fn spectrum(ir: &[f32]) -> (Vec<realfft::num_complex::Complex<f64>>, usize) {
    let n = (ir.len().next_power_of_two() * 2).max(1 << 16);
    let fft = RealFftPlanner::<f64>::new().plan_fft_forward(n);
    let mut input = vec![0.0f64; n];
    for (d, &s) in input.iter_mut().zip(ir) {
        *d = s as f64;
    }
    let mut out = fft.make_output_vec();
    fft.process(&mut input, &mut out).expect("tailles FFT cohérentes");
    (out, n)
}

/// Phase « de correction » du FIR en radians, déroulée, une valeur par case FFT :
/// le retard pur `delay` (en échantillons, ex. le pic d'un filtre à phase linéaire) est retiré,
/// pour ne garder que la rotation de phase réellement appliquée au signal.
pub fn excess_phase(ir: &[f32], delay: usize) -> (Vec<f64>, usize) {
    let (spec, n) = spectrum(ir);
    let mut out = Vec::with_capacity(spec.len());
    let mut prev = 0.0f64;
    let mut offset = 0.0f64;
    for (k, c) in spec.iter().enumerate() {
        let w = 2.0 * std::f64::consts::PI * k as f64 / n as f64;
        // On multiplie par e^{+jωd} avant de prendre l'argument : la rampe du retard disparaît
        // sans erreur d'enroulement, même pour des milliers d'échantillons de retard.
        let rot = realfft::num_complex::Complex::from_polar(1.0, w * delay as f64);
        let p = (c * rot).arg();
        if k > 0 {
            let d = p - prev;
            if d > std::f64::consts::PI {
                offset -= 2.0 * std::f64::consts::PI;
            } else if d < -std::f64::consts::PI {
                offset += 2.0 * std::f64::consts::PI;
            }
        }
        prev = p;
        out.push(p + offset);
    }
    (out, n)
}

pub fn peak_gain(ir: &[f32], sample_rate: f64) -> Peak {
    let (mag, n) = magnitude(ir);
    let (k, m) = mag
        .iter()
        .copied()
        .enumerate()
        .fold((0, 0.0), |best, cur| if cur.1 > best.1 { cur } else { best });
    Peak { gain_db: 20.0 * m.max(1e-12).log10(), freq_hz: k as f64 * sample_rate / n as f64 }
}

/// Gain maximal d'une chaîne complète (préampli + biquads + FIR), calculé dans le domaine fréquentiel :
/// beaucoup plus rapide que de faire passer une impulsion dans la chaîne.
pub fn chain_peak(preamp_db: f64, coeffs: &[crate::biquad::Coeffs], fir: Option<&[f32]>, sample_rate: f64) -> Peak {
    let dirac = [1.0f32];
    let (mag, n) = magnitude(fir.unwrap_or(&dirac));
    let mut best = Peak { gain_db: f64::NEG_INFINITY, freq_hz: 0.0 };
    for (k, &m) in mag.iter().enumerate() {
        let f = k as f64 * sample_rate / n as f64;
        let mut db = preamp_db + 20.0 * m.max(1e-12).log10();
        if !coeffs.is_empty() {
            // Le continu (f = 0) est évalué à une fréquence infime pour éviter les cas dégénérés.
            let fe = f.max(sample_rate / n as f64 * 0.01);
            db += coeffs.iter().map(|c| c.magnitude_db(sample_rate, fe)).sum::<f64>();
        }
        if db > best.gain_db {
            best = Peak { gain_db: db, freq_hz: f };
        }
    }
    best
}

/// Indice de l'échantillon de plus grande amplitude (retard principal du filtre).
pub fn peak_index(ir: &[f32]) -> usize {
    ir.iter()
        .enumerate()
        .fold((0, 0.0f32), |best, (i, &v)| if v.abs() > best.1 { (i, v.abs()) } else { best })
        .0
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PhaseKind {
    /// Pic proche du début : phase minimale (ou presque), faible latence.
    Minimum,
    /// Pic proche du milieu : phase linéaire, retard ≈ moitié du filtre.
    Linear,
    /// Entre les deux (filtre mixte, ou pic décalé volontairement).
    Mixed,
}

pub fn phase_kind(ir: &[f32]) -> PhaseKind {
    if ir.len() < 8 {
        return PhaseKind::Minimum;
    }
    let r = peak_index(ir) as f64 / ir.len() as f64;
    if r < 0.05 {
        PhaseKind::Minimum
    } else if (0.4..=0.6).contains(&r) {
        PhaseKind::Linear
    } else {
        PhaseKind::Mixed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dirac_is_flat_and_minimum_phase() {
        let mut ir = vec![0.0f32; 1000];
        ir[0] = 0.5;
        let p = peak_gain(&ir, 48_000.0);
        assert!((p.gain_db - (-6.0206)).abs() < 1e-3);
        assert_eq!(phase_kind(&ir), PhaseKind::Minimum);
    }

    #[test]
    fn excess_phase_removes_pure_delay() {
        let mut ir = vec![0.0f32; 4096];
        ir[2048] = 1.0;
        let (ph, _) = excess_phase(&ir, 2048);
        assert!(ph.iter().all(|p| p.abs() < 1e-9));
        // Une inversion de polarité retardée donne ±180°.
        ir[2048] = -1.0;
        let (ph, _) = excess_phase(&ir, 2048);
        assert!((ph[100].abs() - std::f64::consts::PI).abs() < 1e-9);
    }

    #[test]
    fn centered_dirac_is_linear_phase() {
        let mut ir = vec![0.0f32; 1000];
        ir[500] = 1.0;
        assert_eq!(peak_index(&ir), 500);
        assert_eq!(phase_kind(&ir), PhaseKind::Linear);
    }

    #[test]
    fn boost_is_found_at_the_right_frequency() {
        use crate::biquad::Coeffs;
        use crate::chain::ChannelChain;
        let mut ch = ChannelChain::new(0.0, &[Coeffs::peaking(48_000.0, 1000.0, 6.0, 4.0)], None, 64);
        let p = peak_gain(&ch.impulse_response(48_000), 48_000.0);
        assert!((p.gain_db - 6.0).abs() < 0.05, "{p:?}");
        assert!((p.freq_hz - 1000.0).abs() < 5.0, "{p:?}");
    }

    #[test]
    fn analytic_peak_matches_measured_peak() {
        use crate::biquad::Coeffs;
        use crate::chain::ChannelChain;
        let fs = 48_000.0;
        let coeffs = [Coeffs::peaking(fs, 50.0, 5.0, 3.0), Coeffs::low_shelf(fs, 100.0, 3.0, 0.707)];
        let fir: Vec<f32> = (0..512).map(|i| if i == 0 { 0.8 } else { 0.3 / (i as f32 * i as f32) }).collect();
        let a = chain_peak(-2.0, &coeffs, Some(&fir), fs);
        let mut ch = ChannelChain::new(-2.0, &coeffs, Some(&fir), 64);
        let m = peak_gain(&ch.impulse_response(96_000), fs);
        assert!((a.gain_db - m.gain_db).abs() < 0.05, "{a:?} {m:?}");
    }
}
