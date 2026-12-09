//! Analyse d'une sortie pour l'affichage : texte descriptif et courbe de réponse.

use firdsp_asio::config::{self, Config, OutputConfig};
use firdsp_core::analysis::{chain_peak, excess_phase, magnitude, peak_index, phase_kind, PhaseKind};
use firdsp_core::biquad::Coeffs;
use firdsp_core::eqtext::parse_eq_text;
use firdsp_core::impulse::load_impulse;

#[derive(Clone, Default)]
pub struct OutputView {
    pub lines: Vec<String>,
    pub problems: Vec<String>,
    /// Points (log10 f, dB).
    pub curve: Vec<[f64; 2]>,
    /// Phase de correction, retard pur retiré : segments de points (log10 f, degrés entre −180 et 180).
    /// Coupée en segments aux passages ±180° pour ne pas tracer de traits verticaux.
    pub phase: Vec<Vec<[f64; 2]>>,
    pub has_filters: bool,
}

pub fn group(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(' ');
        }
        out.push(c);
    }
    out
}

pub fn analyze(o: &OutputConfig, cfg: &Config, rate: u32) -> OutputView {
    let mut v = OutputView::default();
    let base = config::shared_dir();
    let sr = rate as f64;
    let mut preamp = cfg.preamp_db + o.preamp_db;
    let mut coeffs: Vec<Coeffs> = Vec::new();
    let mut fir: Option<Vec<f32>> = None;

    if let Some(path) = &o.fir {
        let p = config::resolve(path, rate, &base);
        match load_impulse(&p) {
            Ok(imp) => {
                let ch = (o.fir_channel - 1) as usize;
                match imp.channels.get(ch) {
                    None => v.problems.push(format!("Le fichier FIR n'a que {} canal(aux)", imp.channels.len())),
                    Some(h) => {
                        let ms = |n: usize| n as f64 * 1000.0 / imp.sample_rate.unwrap_or(rate) as f64;
                        let phase = match phase_kind(h) {
                            PhaseKind::Minimum => "phase minimale",
                            PhaseKind::Linear => "phase linéaire",
                            PhaseKind::Mixed => "phase mixte",
                        };
                        v.lines.push(format!(
                            "FIR : {} taps · {:.0} ms · retard {:.1} ms · {phase}",
                            group(h.len()),
                            ms(h.len()),
                            ms(peak_index(h))
                        ));
                        match imp.sample_rate {
                            Some(r) if r != rate => v.problems.push(format!(
                                "Ce filtre est calculé pour {} Hz, la carte tourne à {} Hz",
                                group(r as usize),
                                group(rate as usize)
                            )),
                            // .dbl / .bin / texte : le fichier ne porte pas sa fréquence, c'est normal.
                            None => v.lines.push(format!(
                                "Fréquence : celle de la carte ({} Hz) · gardez la même dans rePhase",
                                group(rate as usize)
                            )),
                            _ => {}
                        }
                        fir = Some(h.clone());
                    }
                }
            }
            Err(e) => v.problems.push(format!("FIR illisible : {e}")),
        }
    }

    if let Some(path) = &o.eq {
        let p = config::resolve(path, rate, &base);
        match std::fs::read_to_string(&p) {
            Ok(text) => {
                let eq = parse_eq_text(&text);
                let idx = (o.eq_channel.unwrap_or(o.channel) - 1) as usize;
                let filters = eq.filters(idx);
                let pre = eq.preamp_db(idx);
                preamp += pre;
                coeffs = filters.iter().filter_map(|f| f.coeffs(sr)).collect();
                let mut line = format!("EQ : {} filtre(s)", filters.len());
                if pre != 0.0 {
                    line += &format!(" · préampli {pre:+.1} dB");
                }
                v.lines.push(line);
                if !eq.convolutions(idx).is_empty() {
                    v.lines.push("EQ : contient aussi une convolution".into());
                }
                v.problems.extend(eq.warnings.iter().take(3).cloned());
            }
            Err(e) => v.problems.push(format!("EQ illisible : {e}")),
        }
    }

    v.has_filters = fir.is_some() || !coeffs.is_empty() || preamp != 0.0;
    if !v.has_filters {
        return v;
    }
    let peak = chain_peak(preamp, &coeffs, fir.as_deref(), sr);
    // Un filtre de phase pur plafonne à +0,0x dB : arrondi, ce n'est pas un gain à compenser.
    let boost = peak.gain_db >= 0.05;
    let mut line = format!("Gain maximal : {:+.1} dB à {:.0} Hz", peak.gain_db + 0.0, peak.freq_hz);
    if !boost {
        line += " · aucun risque d'écrêtage";
    } else if cfg.auto_preamp {
        line += " (compensé par le préampli automatique)";
    } else {
        line += " — risque d'écrêtage : activez le préampli automatique";
    }
    v.lines.push(line);

    // Courbes : module et phase du FIR × biquads, sur 500 points log de 10 Hz à Nyquist.
    let dirac = [1.0f32];
    let h = fir.as_deref().unwrap_or(&dirac);
    let (mag, n) = magnitude(h);
    let (fir_phase, _) = excess_phase(h, peak_index(h));
    let fmax = (sr / 2.0).min(24_000.0);
    let points = 500;
    let mut seg: Vec<[f64; 2]> = Vec::new();
    for i in 0..points {
        let lf = 1.0 + (fmax.log10() - 1.0) * i as f64 / (points - 1) as f64;
        let f = 10f64.powf(lf);
        let k = ((f * n as f64 / sr).round() as usize).min(mag.len() - 1);
        let mut db = preamp + 20.0 * mag[k].max(1e-9).log10();
        db += coeffs.iter().map(|c| c.magnitude_db(sr, f)).sum::<f64>();
        // Bornée pour l'affichage : une coupure à −100 dB écraserait le reste de la courbe.
        v.curve.push([lf, db.clamp(-24.0, 18.0)]);

        let rad = fir_phase[k] + coeffs.iter().map(|c| c.phase_rad(sr, f)).sum::<f64>();
        let deg = (rad.to_degrees() + 180.0).rem_euclid(360.0) - 180.0;
        if let Some(last) = seg.last() {
            if (deg - last[1]).abs() > 180.0 {
                v.phase.push(std::mem::take(&mut seg));
            }
        }
        seg.push([lf, deg]);
    }
    v.phase.push(seg);
    v
}
