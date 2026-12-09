//! Préparation des chaînes de traitement à partir des réglages : commun au pilote ASIO et au son Windows.

use std::path::Path;

use firdsp_core::analysis::{chain_peak, peak_index};
use firdsp_core::biquad::Coeffs;
use firdsp_core::chain::ChannelChain;
use firdsp_core::eqtext::parse_eq_text;
use firdsp_core::impulse::load_impulse;

use crate::config::{self, Config, OutputConfig};
use crate::log::log;

pub struct Prepared {
    pub preamp_db: f64,
    pub coeffs: Vec<Coeffs>,
    pub fir: Option<Vec<f32>>,
    /// Retard propre du filtre (pic de la réponse impulsionnelle), en échantillons.
    pub delay: usize,
    pub summary: String,
}

impl Prepared {
    fn is_neutral(&self) -> bool {
        self.fir.is_none() && self.coeffs.is_empty() && self.preamp_db == 0.0
    }
}

/// Chaînes prêtes à l'emploi pour un ensemble de sorties.
pub struct Plan {
    pub items: Vec<(u32, Prepared)>,
    pub auto_db: f64,
    pub max_delay: usize,
}

impl Plan {
    /// Chaîne pour des tampons de taille fixe (ASIO) : aucune latence ajoutée.
    pub fn chain_for(&self, channel: u32, size: usize) -> Option<ChannelChain> {
        self.prepared(channel)
            .map(|p| ChannelChain::new_fixed_block(p.preamp_db + self.auto_db, &p.coeffs, p.fir.as_deref(), size))
    }

    /// Chaîne pour des tampons de taille variable (son Windows) : latence = `block`.
    pub fn stream_chain_for(&self, channel: u32, block: usize) -> Option<ChannelChain> {
        self.prepared(channel).map(|p| ChannelChain::new(p.preamp_db + self.auto_db, &p.coeffs, p.fir.as_deref(), block))
    }

    fn prepared(&self, channel: u32) -> Option<&Prepared> {
        self.items.iter().find(|(c, _)| *c == channel).map(|(_, p)| p)
    }
}

fn prepare(o: &OutputConfig, cfg: &Config, rate: u32, base: &Path) -> Result<Prepared, String> {
    let sr = rate as f64;
    let eq_idx = (o.eq_channel.unwrap_or(o.channel) - 1) as usize;
    let mut preamp = cfg.preamp_db + o.preamp_db;
    let mut coeffs = Vec::new();
    let mut fir: Option<Vec<f32>> = None;
    let mut summary = Vec::new();

    let load_fir = |path: &Path, ch: usize| -> Result<Vec<f32>, String> {
        let imp = load_impulse(path).map_err(|e| format!("{} : {e}", path.display()))?;
        // Les exports bruts (.dbl, .bin, .txt) ne portent pas leur fréquence : ils sont pris
        // tels quels, à la fréquence de la carte (l'application le rappelle à l'utilisateur).
        if let Some(r) = imp.sample_rate {
            if r != rate {
                return Err(format!("{} est calculé pour {r} Hz mais la carte tourne à {rate} Hz", path.display()));
            }
        }
        imp.channels.into_iter().nth(ch).ok_or_else(|| format!("{} n'a pas de canal {}", path.display(), ch + 1))
    };

    if let Some(eq) = &o.eq {
        let path = config::resolve(eq, rate, base);
        let text = std::fs::read_to_string(&path).map_err(|e| format!("{} : {e}", path.display()))?;
        let eqc = parse_eq_text(&text);
        for w in &eqc.warnings {
            log(&format!("  {} : {w}", path.display()));
        }
        preamp += eqc.preamp_db(eq_idx);
        for f in eqc.filters(eq_idx) {
            match f.coeffs(sr) {
                Some(c) => coeffs.push(c),
                None => log(&format!("  filtre hors plage à {rate} Hz ignoré : {f}")),
            }
        }
        let eq_dir = path.parent().unwrap_or(base).to_path_buf();
        for conv in eqc.convolutions(eq_idx) {
            if fir.is_some() {
                return Err("plusieurs FIR pour une même sortie".into());
            }
            let p = config::resolve(&conv.to_string_lossy(), rate, &eq_dir);
            fir = Some(load_fir(&p, 0)?);
            summary.push(format!("FIR {}", p.display()));
        }
        summary.push(format!("{} filtre(s) EQ de {}", coeffs.len(), path.display()));
    }
    if let Some(f) = &o.fir {
        if fir.is_some() {
            return Err("plusieurs FIR pour une même sortie (fir + Convolution du fichier EQ)".into());
        }
        let p = config::resolve(f, rate, base);
        let h = load_fir(&p, (o.fir_channel - 1) as usize)?;
        summary.push(format!("FIR {} canal {} ({} taps)", p.display(), o.fir_channel, h.len()));
        fir = Some(h);
    }
    let delay = fir.as_deref().map_or(0, peak_index);
    Ok(Prepared { preamp_db: preamp, coeffs, fir, delay, summary: summary.join(", ") })
}

/// Prépare les sorties `wanted` ; renvoie aussi la dernière erreur rencontrée.
/// Les chemins relatifs partent de `base`.
pub fn plan(cfg: &Config, sample_rate: f64, wanted: &dyn Fn(u32) -> bool, base: &Path) -> (Plan, String) {
    let rate = sample_rate.round() as u32;
    let mut items = Vec::new();
    let mut error = String::new();
    for o in cfg.outputs.iter().filter(|o| wanted(o.channel)) {
        match prepare(o, cfg, rate, base) {
            Ok(p) if p.is_neutral() => {}
            Ok(p) => items.push((o.channel, p)),
            Err(e) => {
                log(&format!("sortie {} : {e} → transmise sans correction", o.channel));
                error = format!("Sortie {} : {e}", o.channel);
            }
        }
    }
    let mut auto_db = 0.0;
    if cfg.auto_preamp {
        let worst = items
            .iter()
            .map(|(_, p)| chain_peak(p.preamp_db, &p.coeffs, p.fir.as_deref(), sample_rate).gain_db)
            .fold(f64::NEG_INFINITY, f64::max);
        // Un filtre de phase pur plafonne à +0,00x dB : en dessous de 0,05 dB, rien à compenser.
        if worst >= 0.05 {
            auto_db = -worst;
        }
    }
    let max_delay = items.iter().map(|(_, p)| p.delay).max().unwrap_or(0);
    for (c, p) in &items {
        log(&format!("sortie {c} : préampli {:+.2} dB, retard {} éch. — {}", p.preamp_db + auto_db, p.delay, p.summary));
    }
    (Plan { items, auto_db, max_delay }, error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_dbl_is_accepted_at_card_rate() {
        let dir = std::env::temp_dir().join("firdsp_plan_test");
        std::fs::create_dir_all(&dir).unwrap();
        let ir: Vec<u8> = [0.0f64, 1.0, 0.0, 0.0].iter().flat_map(|v| v.to_le_bytes()).collect();
        std::fs::write(dir.join("phase.dbl"), ir).unwrap();
        let mut cfg = Config { target: "x".into(), ..Config::default() };
        cfg.outputs[0].fir = Some("phase.dbl".into());
        let (p, err) = plan(&cfg, 48_000.0, &|_| true, &dir);
        assert!(err.is_empty(), "{err}");
        assert_eq!(p.items.len(), 1);
        assert_eq!(p.max_delay, 1);
        assert_eq!(p.auto_db, 0.0);
    }
}
