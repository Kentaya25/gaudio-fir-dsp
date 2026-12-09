//! Import des filtres texte : export « Filter Settings » de REW et `config.txt` d'Equalizer APO.
//!
//! Lignes comprises :
//! - `Filter  1: ON  PK  Fc 63.0 Hz  Gain -5.0 dB  Q 4.000` (REW et APO ; `OFF` et `None` sont ignorés)
//! - `Preamp: -6.5 dB`
//! - `Channel: L R` / `Channel: 1 2` / `Channel: all` (sélection des canaux pour les lignes suivantes)
//! - `Convolution: chemin\vers\filtre.wav`
//!
//! Les en-têtes REW (« Room EQ V5… », « Notes: »…) sont ignorés. Les commandes APO non gérées
//! (Include, Delay, Copy, GraphicEQ…) produisent un avertissement.

use std::fmt;
use std::path::PathBuf;

use crate::biquad::Coeffs;

const Q_BUTTERWORTH: f64 = std::f64::consts::FRAC_1_SQRT_2;

#[derive(Debug, Clone, PartialEq)]
pub enum FilterKind {
    Peaking { fc: f64, gain: f64, q: f64 },
    LowShelf { fc: f64, gain: f64, q: f64 },
    HighShelf { fc: f64, gain: f64, q: f64 },
    LowShelf1 { fc: f64, gain: f64 },
    HighShelf1 { fc: f64, gain: f64 },
    LowPass { fc: f64, q: f64 },
    HighPass { fc: f64, q: f64 },
    LowPass1 { fc: f64 },
    HighPass1 { fc: f64 },
    BandPass { fc: f64, q: f64 },
    Notch { fc: f64, q: f64 },
    AllPass { fc: f64, q: f64 },
}

impl FilterKind {
    pub fn fc(&self) -> f64 {
        use FilterKind::*;
        match *self {
            Peaking { fc, .. } | LowShelf { fc, .. } | HighShelf { fc, .. } | LowShelf1 { fc, .. }
            | HighShelf1 { fc, .. } | LowPass { fc, .. } | HighPass { fc, .. } | LowPass1 { fc }
            | HighPass1 { fc } | BandPass { fc, .. } | Notch { fc, .. } | AllPass { fc, .. } => fc,
        }
    }

    /// `None` si la fréquence est hors de la plage utilisable à cette fréquence d'échantillonnage.
    pub fn coeffs(&self, fs: f64) -> Option<Coeffs> {
        use FilterKind::*;
        let fc = self.fc();
        if !(fc > 0.0 && fc < fs * 0.4999) {
            return None;
        }
        Some(match *self {
            Peaking { gain, q, .. } => Coeffs::peaking(fs, fc, gain, q),
            LowShelf { gain, q, .. } => Coeffs::low_shelf(fs, fc, gain, q),
            HighShelf { gain, q, .. } => Coeffs::high_shelf(fs, fc, gain, q),
            LowShelf1 { gain, .. } => Coeffs::low_shelf1(fs, fc, gain),
            HighShelf1 { gain, .. } => Coeffs::high_shelf1(fs, fc, gain),
            LowPass { q, .. } => Coeffs::low_pass(fs, fc, q),
            HighPass { q, .. } => Coeffs::high_pass(fs, fc, q),
            LowPass1 { .. } => Coeffs::low_pass1(fs, fc),
            HighPass1 { .. } => Coeffs::high_pass1(fs, fc),
            BandPass { q, .. } => Coeffs::band_pass(fs, fc, q),
            Notch { q, .. } => Coeffs::notch(fs, fc, q),
            AllPass { q, .. } => Coeffs::all_pass(fs, fc, q),
        })
    }
}

impl fmt::Display for FilterKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use FilterKind::*;
        match *self {
            Peaking { fc, gain, q } => write!(f, "PK    {fc:>8.1} Hz  {gain:+6.2} dB  Q {q:.3}"),
            LowShelf { fc, gain, q } => write!(f, "LS    {fc:>8.1} Hz  {gain:+6.2} dB  Q {q:.3}"),
            HighShelf { fc, gain, q } => write!(f, "HS    {fc:>8.1} Hz  {gain:+6.2} dB  Q {q:.3}"),
            LowShelf1 { fc, gain } => write!(f, "LS6   {fc:>8.1} Hz  {gain:+6.2} dB"),
            HighShelf1 { fc, gain } => write!(f, "HS6   {fc:>8.1} Hz  {gain:+6.2} dB"),
            LowPass { fc, q } => write!(f, "LP    {fc:>8.1} Hz            Q {q:.3}"),
            HighPass { fc, q } => write!(f, "HP    {fc:>8.1} Hz            Q {q:.3}"),
            LowPass1 { fc } => write!(f, "LP1   {fc:>8.1} Hz"),
            HighPass1 { fc } => write!(f, "HP1   {fc:>8.1} Hz"),
            BandPass { fc, q } => write!(f, "BP    {fc:>8.1} Hz            Q {q:.3}"),
            Notch { fc, q } => write!(f, "NO    {fc:>8.1} Hz            Q {q:.3}"),
            AllPass { fc, q } => write!(f, "AP    {fc:>8.1} Hz            Q {q:.3}"),
        }
    }
}

/// Canaux visés : `None` = tous.
pub type ChannelSel = Option<Vec<String>>;

#[derive(Debug, Clone, PartialEq)]
pub enum EqOp {
    Preamp(f64),
    Filter(FilterKind),
    Convolution(PathBuf),
}

#[derive(Debug, Clone, PartialEq)]
pub struct EqItem {
    pub channels: ChannelSel,
    pub op: EqOp,
}

#[derive(Debug, Clone, Default)]
pub struct EqConfig {
    pub items: Vec<EqItem>,
    pub warnings: Vec<String>,
}

/// Noms possibles du canal `idx` (0 = gauche), selon les conventions d'Equalizer APO.
pub fn channel_names(idx: usize) -> Vec<String> {
    const APO: [&[&str]; 8] = [&["L"], &["R"], &["C"], &["SUB", "LFE"], &["RL"], &["RR"], &["SL"], &["SR"]];
    let mut v = vec![(idx + 1).to_string()];
    if let Some(names) = APO.get(idx) {
        v.extend(names.iter().map(|s| s.to_string()));
    }
    v
}

pub fn selects(sel: &ChannelSel, idx: usize) -> bool {
    match sel {
        None => true,
        Some(list) => {
            let names = channel_names(idx);
            list.iter().any(|n| names.iter().any(|c| c.eq_ignore_ascii_case(n)))
        }
    }
}

impl EqConfig {
    /// Préampli total (dB) d'un canal.
    pub fn preamp_db(&self, idx: usize) -> f64 {
        self.items
            .iter()
            .filter(|it| selects(&it.channels, idx))
            .filter_map(|it| match it.op {
                EqOp::Preamp(db) => Some(db),
                _ => None,
            })
            .sum::<f64>()
            + 0.0 // une somme vide vaut -0.0 en Rust : on affiche +0.00 dB
    }

    pub fn filters(&self, idx: usize) -> Vec<&FilterKind> {
        self.items
            .iter()
            .filter(|it| selects(&it.channels, idx))
            .filter_map(|it| match &it.op {
                EqOp::Filter(f) => Some(f),
                _ => None,
            })
            .collect()
    }

    pub fn convolutions(&self, idx: usize) -> Vec<&PathBuf> {
        self.items
            .iter()
            .filter(|it| selects(&it.channels, idx))
            .filter_map(|it| match &it.op {
                EqOp::Convolution(p) => Some(p),
                _ => None,
            })
            .collect()
    }
}

/// Vrai si le texte ressemble à un fichier de filtres plutôt qu'à une réponse impulsionnelle.
pub fn looks_like_eq_text(text: &str) -> bool {
    text.lines().any(|l| {
        let l = l.trim_start().to_ascii_lowercase();
        l.starts_with("filter") || l.starts_with("preamp:") || l.starts_with("convolution:") || l.starts_with("channel:")
    })
}

fn num(tok: &str) -> Option<f64> {
    tok.replace(',', ".").parse().ok()
}

/// Conversion largeur de bande (octaves) → Q.
fn bw_to_q(n: f64) -> f64 {
    let p = 2f64.powf(n);
    p.sqrt() / (p - 1.0)
}

const UNSUPPORTED_APO: [&str; 10] =
    ["include", "device", "delay", "copy", "graphiceq", "stage", "if", "elseif", "eval", "loudnesscorrection"];

pub fn parse_eq_text(text: &str) -> EqConfig {
    let mut cfg = EqConfig::default();
    let mut channels: ChannelSel = None;

    for (i, raw) in text.lines().enumerate() {
        let n = i + 1;
        let line = raw.split('#').next().unwrap_or("").trim();
        let Some((head, rest)) = line.split_once(':') else { continue };
        let head_l = head.trim().to_ascii_lowercase();
        let rest = rest.trim();

        if head_l == "preamp" {
            match rest.split_whitespace().next().and_then(num) {
                Some(db) => cfg.items.push(EqItem { channels: channels.clone(), op: EqOp::Preamp(db) }),
                None => cfg.warnings.push(format!("ligne {n} : préampli illisible « {rest} »")),
            }
        } else if head_l == "channel" {
            let toks: Vec<String> = rest.split_whitespace().map(str::to_owned).collect();
            channels = if toks.is_empty() || toks.iter().any(|t| t.eq_ignore_ascii_case("all")) { None } else { Some(toks) };
        } else if head_l == "convolution" {
            if rest.is_empty() {
                cfg.warnings.push(format!("ligne {n} : chemin de convolution vide"));
            } else {
                cfg.items.push(EqItem { channels: channels.clone(), op: EqOp::Convolution(PathBuf::from(rest)) });
            }
        } else if head_l == "filter" || (head_l.starts_with("filter") && head_l[6..].trim().parse::<u32>().is_ok()) {
            match parse_filter(rest) {
                Ok(Some(f)) => cfg.items.push(EqItem { channels: channels.clone(), op: EqOp::Filter(f) }),
                Ok(None) => {}
                Err(e) => cfg.warnings.push(format!("ligne {n} : {e} — filtre ignoré")),
            }
        } else if UNSUPPORTED_APO.contains(&head_l.as_str()) {
            cfg.warnings.push(format!("ligne {n} : commande « {} » pas encore prise en charge — ignorée", head.trim()));
        }
    }
    cfg
}

/// `Ok(None)` pour un filtre désactivé (`OFF`) ou vide (`None`).
fn parse_filter(rest: &str) -> Result<Option<FilterKind>, String> {
    let toks: Vec<&str> = rest.split_whitespace().collect();
    let mut i = 0;
    match toks.first().map(|t| t.to_ascii_uppercase()) {
        Some(t) if t == "ON" => i = 1,
        Some(t) if t == "OFF" => return Ok(None),
        _ => {}
    }
    let ty = toks.get(i).ok_or("type de filtre manquant")?.to_ascii_uppercase();
    i += 1;
    if ty == "NONE" {
        return Ok(None);
    }

    // Pente optionnelle collée au type : « LS 6dB », « HS 12dB », « LSC 6 dB ».
    let mut slope: Option<f64> = None;
    if let Some(t) = toks.get(i) {
        let tu = t.to_ascii_uppercase();
        if let Some(v) = tu.strip_suffix("DB").and_then(num) {
            slope = Some(v);
            i += 1;
        } else if let (Some(v), Some(u)) = (num(t), toks.get(i + 1)) {
            if u.eq_ignore_ascii_case("db") {
                slope = Some(v);
                i += 2;
            }
        }
    }

    let (mut fc, mut gain, mut q, mut bw) = (None, None, None, None);
    while i < toks.len() {
        match toks[i].to_ascii_uppercase().as_str() {
            "FC" => {
                fc = toks.get(i + 1).and_then(|t| num(t));
                i += 2;
            }
            "GAIN" => {
                gain = toks.get(i + 1).and_then(|t| num(t));
                i += 2;
            }
            "Q" => {
                q = toks.get(i + 1).and_then(|t| num(t));
                i += 2;
            }
            "BW" => {
                if toks.get(i + 1).is_some_and(|t| t.eq_ignore_ascii_case("oct")) {
                    bw = toks.get(i + 2).and_then(|t| num(t));
                    i += 3;
                } else {
                    bw = toks.get(i + 1).and_then(|t| num(t));
                    i += 2;
                }
            }
            _ => i += 1,
        }
    }
    let q = q.or(bw.map(bw_to_q));
    let fc = fc.ok_or("fréquence (Fc) manquante")?;
    let need_gain = || gain.ok_or_else(|| format!("gain manquant pour {ty}"));
    let need_q = || q.ok_or_else(|| format!("Q manquant pour {ty}"));
    if let Some(q) = q {
        if q <= 0.0 {
            return Err(format!("Q invalide ({q})"));
        }
    }
    let first_order = slope.is_some_and(|s| (s - 6.0).abs() < 0.5);

    use FilterKind::*;
    let f = match ty.as_str() {
        "PK" | "PEQ" | "MODAL" => Peaking { fc, gain: need_gain()?, q: need_q()? },
        // Sans Q, les étagères sont prises à 12 dB/oct (Q = 0,707).
        "LS" | "LSC" | "LSQ" if first_order => LowShelf1 { fc, gain: need_gain()? },
        "HS" | "HSC" | "HSQ" if first_order => HighShelf1 { fc, gain: need_gain()? },
        "LS" | "LSC" | "LSQ" => LowShelf { fc, gain: need_gain()?, q: q.unwrap_or(Q_BUTTERWORTH) },
        "HS" | "HSC" | "HSQ" => HighShelf { fc, gain: need_gain()?, q: q.unwrap_or(Q_BUTTERWORTH) },
        "LP" | "LPQ" if first_order => LowPass1 { fc },
        "HP" | "HPQ" if first_order => HighPass1 { fc },
        "LP" | "LPQ" => LowPass { fc, q: q.unwrap_or(Q_BUTTERWORTH) },
        "HP" | "HPQ" => HighPass { fc, q: q.unwrap_or(Q_BUTTERWORTH) },
        "LP1" => LowPass1 { fc },
        "HP1" => HighPass1 { fc },
        "BP" => BandPass { fc, q: need_q()? },
        "NO" => Notch { fc, q: need_q()? },
        "AP" => AllPass { fc, q: need_q()? },
        other => return Err(format!("type de filtre « {other} » inconnu")),
    };
    Ok(Some(f))
}

#[cfg(test)]
mod tests {
    use super::*;

    const REW: &str = "Filter Settings file\n\
Room EQ V5.31\n\
Dated: 8 déc. 2026 10:12:00\n\
\n\
Notes:\n\
\n\
Equaliser: Generic\n\
Filter  1: ON  PK       Fc   63.00 Hz  Gain  -5.00 dB  Q  4.000\n\
Filter  2: ON  PK       Fc   120,5 Hz  Gain   2,50 dB  Q  1,200\n\
Filter  3: ON  None\n\
Filter  4: OFF PK       Fc   500.0 Hz  Gain  -3.00 dB  Q  2.000\n\
Filter  5: ON  LS 6dB   Fc   80.00 Hz  Gain   4.00 dB\n\
Filter  6: ON  HS       Fc   8000 Hz   Gain  -2.00 dB\n";

    #[test]
    fn parses_rew_export() {
        let cfg = parse_eq_text(REW);
        assert!(cfg.warnings.is_empty(), "{:?}", cfg.warnings);
        let f = cfg.filters(0);
        assert_eq!(f.len(), 4);
        assert_eq!(*f[0], FilterKind::Peaking { fc: 63.0, gain: -5.0, q: 4.0 });
        assert_eq!(*f[1], FilterKind::Peaking { fc: 120.5, gain: 2.5, q: 1.2 });
        assert_eq!(*f[2], FilterKind::LowShelf1 { fc: 80.0, gain: 4.0 });
        assert_eq!(*f[3], FilterKind::HighShelf { fc: 8000.0, gain: -2.0, q: Q_BUTTERWORTH });
    }

    #[test]
    fn parses_apo_config_with_channels() {
        let cfg = parse_eq_text(
            "Preamp: -6 dB\n\
             Channel: L\n\
             Filter: ON PK Fc 100 Hz Gain -3 dB Q 1.41\n\
             Convolution: filtres\\gauche.wav\n\
             Channel: R\n\
             Preamp: -1.5 dB\n\
             Filter 1: ON LSC Fc 60 Hz Gain 2 dB Q 0.9\n\
             Filter 2: ON PK Fc 1000 Hz Gain -1 dB BW Oct 1\n\
             Channel: all\n\
             Filter: ON HP Fc 20 Hz\n\
             Include: autre.txt   # pas géré\n\
             Filter: ON XX Fc 20 Hz\n",
        );
        assert_eq!(cfg.preamp_db(0), -6.0);
        assert_eq!(cfg.preamp_db(1), -7.5);
        assert_eq!(cfg.filters(0).len(), 2);
        assert_eq!(cfg.filters(1).len(), 3);
        assert_eq!(cfg.convolutions(0), vec![&PathBuf::from("filtres\\gauche.wav")]);
        assert!(cfg.convolutions(1).is_empty());
        match cfg.filters(1)[1] {
            FilterKind::Peaking { q, .. } => assert!((q - std::f64::consts::SQRT_2).abs() < 1e-9),
            other => panic!("{other:?}"),
        }
        assert_eq!(cfg.warnings.len(), 2, "{:?}", cfg.warnings);
    }

    #[test]
    fn numeric_channels_and_sniffing() {
        let cfg = parse_eq_text("Channel: 2\nFilter: ON PK Fc 50 Hz Gain -4 dB Q 5\n");
        assert!(cfg.filters(0).is_empty());
        assert_eq!(cfg.filters(1).len(), 1);
        assert!(looks_like_eq_text(REW));
        assert!(!looks_like_eq_text("0.0\n0.5\n1.0\n"));
    }

    #[test]
    fn out_of_range_frequency_has_no_coeffs() {
        let f = FilterKind::Peaking { fc: 30_000.0, gain: 1.0, q: 1.0 };
        assert!(f.coeffs(48_000.0).is_none());
        assert!(f.coeffs(96_000.0).is_some());
    }
}
