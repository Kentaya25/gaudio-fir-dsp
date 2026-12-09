//! Chargement d'une réponse impulsionnelle de correction (rePhase, REW, Acourate, DRC-FIR…).

use std::path::Path;

use crate::wav::{read_wav, WavError};

#[derive(Debug, thiserror::Error)]
pub enum ImpulseError {
    #[error(transparent)]
    Wav(#[from] WavError),
    #[error("lecture impossible : {0}")]
    Io(#[from] std::io::Error),
    #[error("ligne {line} : valeur illisible « {token} »")]
    BadNumber { line: usize, token: String },
    #[error("ligne {line} : {found} colonnes au lieu de {expected}")]
    ColumnCount { line: usize, expected: usize, found: usize },
    #[error("le fichier ne contient aucun échantillon")]
    Empty,
    #[error("taille de {len} octets : pas un multiple de {size}, ce n'est pas un export rePhase brut")]
    RawSize { len: usize, size: usize },
    #[error("valeurs aberrantes : ce n'est pas un export rePhase brut (.dbl = 64 bits, .bin = 32 bits)")]
    RawGarbage,
}

#[derive(Debug, Clone)]
pub struct Impulse {
    /// `None` pour un fichier texte : la fréquence doit alors être fournie par l'utilisateur.
    pub sample_rate: Option<u32>,
    /// Un filtre par canal.
    pub channels: Vec<Vec<f32>>,
}

impl Impulse {
    pub fn taps(&self) -> usize {
        self.channels.iter().map(Vec::len).max().unwrap_or(0)
    }
}

/// Format brut sans en-tête, tel qu'exporté par rePhase.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RawFormat {
    /// `.dbl` : flottants 64 bits little-endian, mono.
    F64,
    /// `.bin` : flottants 32 bits little-endian, mono.
    F32,
}

impl RawFormat {
    pub fn from_path(path: &Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?;
        if ext.eq_ignore_ascii_case("dbl") {
            Some(Self::F64)
        } else if ext.eq_ignore_ascii_case("bin") {
            Some(Self::F32)
        } else {
            None
        }
    }
}

/// Vrai pour les extensions lues en binaire (`.wav`, `.dbl`, `.bin`).
pub fn is_binary_impulse(path: &Path) -> bool {
    RawFormat::from_path(path).is_some()
        || path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("wav"))
}

/// Décode un fichier brut mono (`.dbl` / `.bin`).
pub fn parse_raw_impulse(bytes: &[u8], fmt: RawFormat) -> Result<Impulse, ImpulseError> {
    let size = match fmt {
        RawFormat::F64 => 8,
        RawFormat::F32 => 4,
    };
    if bytes.len() % size != 0 {
        return Err(ImpulseError::RawSize { len: bytes.len(), size });
    }
    let samples: Vec<f32> = bytes
        .chunks_exact(size)
        .map(|c| match fmt {
            RawFormat::F64 => f64::from_le_bytes(c.try_into().unwrap()) as f32,
            RawFormat::F32 => f32::from_le_bytes(c.try_into().unwrap()),
        })
        .collect();
    if samples.iter().any(|v| !v.is_finite() || v.abs() > 1e6) {
        return Err(ImpulseError::RawGarbage);
    }
    Ok(Impulse { sample_rate: None, channels: vec![samples] })
}

/// Charge un `.wav`, un `.dbl`/`.bin` brut rePhase, ou un fichier texte
/// (un échantillon par ligne, une colonne par canal).
pub fn load_impulse(path: &Path) -> Result<Impulse, ImpulseError> {
    let is_wav = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("wav"));
    let imp = if is_wav {
        let w = read_wav(path)?;
        Impulse { sample_rate: Some(w.sample_rate), channels: w.channels }
    } else if let Some(fmt) = RawFormat::from_path(path) {
        parse_raw_impulse(&std::fs::read(path)?, fmt)?
    } else {
        parse_text_impulse(&std::fs::read_to_string(path)?)?
    };
    if imp.taps() == 0 {
        return Err(ImpulseError::Empty);
    }
    Ok(imp)
}

/// Format texte : un instant par ligne. Séparateurs acceptés : espaces, tabulations, `;` et `,`.
/// Une ligne avec une seule valeur du type `0,125` est lue comme une virgule décimale.
/// Les lignes vides et celles commençant par `#` ou `*` sont ignorées.
pub fn parse_text_impulse(text: &str) -> Result<Impulse, ImpulseError> {
    let mut channels: Vec<Vec<f32>> = Vec::new();
    for (i, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with('*') {
            continue;
        }
        let parts: Vec<&str> = line.split([' ', '\t', ';']).filter(|s| !s.is_empty()).collect();
        let tokens: Vec<String> = if parts.len() == 1 && parts[0].matches(',').count() == 1 && !parts[0].contains('.') {
            vec![parts[0].replace(',', ".")]
        } else {
            parts.iter().flat_map(|p| p.split(',')).filter(|s| !s.is_empty()).map(str::to_owned).collect()
        };
        let values = tokens
            .iter()
            .map(|t| t.parse::<f64>().map(|v| v as f32))
            .collect::<Result<Vec<f32>, _>>()
            .map_err(|_| ImpulseError::BadNumber { line: i + 1, token: line.to_owned() })?;
        if channels.is_empty() {
            // Une ligne d'en-tête non numérique en tête de fichier aurait déjà échoué ci-dessus.
            channels = vec![Vec::new(); values.len()];
        } else if values.len() != channels.len() {
            return Err(ImpulseError::ColumnCount { line: i + 1, expected: channels.len(), found: values.len() });
        }
        for (c, v) in channels.iter_mut().zip(values) {
            c.push(v);
        }
    }
    if channels.is_empty() {
        return Err(ImpulseError::Empty);
    }
    Ok(Impulse { sample_rate: None, channels })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_mono_with_decimal_comma() {
        let imp = parse_text_impulse("# rePhase\n0,5\n-0,25\n\n1\n").unwrap();
        assert_eq!(imp.channels, vec![vec![0.5, -0.25, 1.0]]);
        assert_eq!(imp.sample_rate, None);
    }

    #[test]
    fn text_two_columns() {
        let imp = parse_text_impulse("0.1\t0.2\n0.3 0.4\n0.5;0.6\n").unwrap();
        assert_eq!(imp.channels, vec![vec![0.1, 0.3, 0.5], vec![0.2, 0.4, 0.6]]);
    }

    #[test]
    fn text_scientific_and_errors() {
        let imp = parse_text_impulse("1e-3\n-2.5E-2\n").unwrap();
        assert_eq!(imp.channels[0], vec![1e-3, -2.5e-2]);
        assert!(matches!(parse_text_impulse("0.1\nabc\n"), Err(ImpulseError::BadNumber { line: 2, .. })));
        assert!(matches!(parse_text_impulse("0.1 0.2\n0.3\n"), Err(ImpulseError::ColumnCount { .. })));
    }

    #[test]
    fn raw_dbl_and_bin() {
        let vals = [0.5f64, -0.25, 1.0];
        let dbl: Vec<u8> = vals.iter().flat_map(|v| v.to_le_bytes()).collect();
        let imp = parse_raw_impulse(&dbl, RawFormat::F64).unwrap();
        assert_eq!(imp.channels, vec![vec![0.5, -0.25, 1.0]]);
        let bin: Vec<u8> = vals.iter().flat_map(|v| (*v as f32).to_le_bytes()).collect();
        assert_eq!(parse_raw_impulse(&bin, RawFormat::F32).unwrap().channels, imp.channels);
        assert!(matches!(parse_raw_impulse(&dbl[..7], RawFormat::F64), Err(ImpulseError::RawSize { .. })));
        // Des 64 bits relus comme 32 bits donnent des valeurs absurdes ou nulles, jamais un faux succès silencieux sur un vrai filtre.
        assert!(matches!(parse_raw_impulse(&f64::NAN.to_le_bytes(), RawFormat::F64), Err(ImpulseError::RawGarbage)));
        assert_eq!(RawFormat::from_path(Path::new("x/Phase_v2.DBL")), Some(RawFormat::F64));
        assert!(is_binary_impulse(Path::new("a.bin")) && !is_binary_impulse(Path::new("a.txt")));
    }
}
