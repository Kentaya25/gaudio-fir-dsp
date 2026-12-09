//! Publication des réglages pour le son Windows.
//!
//! Le moteur audio de Windows tourne sous un compte de service qui ne peut pas lire le profil de
//! l'utilisateur (Bureau, Documents…). L'application recopie donc, dans `%ProgramData%\FIR DSP`,
//! les filtres des sorties couvertes par la sortie Windows corrigée, et un `windows.toml` dont les
//! numéros de sortie sont relatifs à cette sortie (sortie 3 de la carte = voie 1 de « Playback 3/4 »).
//! Les copies sont rafraîchies dès que l'original change (nouvel export rePhase au même nom).

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

use firdsp_asio::config::{self, Config};

const RATES: [u32; 6] = [44_100, 48_000, 88_200, 96_000, 176_400, 192_000];

/// Recopie `src` si absent ou modifié ; renvoie le chemin relatif à `windows_dir`.
fn mirror(src: &str) -> Result<String, String> {
    let dir = config::windows_dir().join("filtres");
    let p = Path::new(src);
    let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "filtre".into());
    let mut h = DefaultHasher::new();
    src.to_lowercase().hash(&mut h);
    let dest_name = format!("{:08x}_{name}", h.finish() as u32);
    // Chemin avec {rate} : chaque variante existante est recopiée, le motif est conservé.
    let variants: Vec<(PathBuf, PathBuf)> = if src.contains("{rate}") {
        RATES
            .iter()
            .map(|r| {
                let r = r.to_string();
                (PathBuf::from(src.replace("{rate}", &r)), dir.join(dest_name.replace("{rate}", &r)))
            })
            .filter(|(s, _)| s.exists())
            .collect()
    } else {
        vec![(PathBuf::from(src), dir.join(&dest_name))]
    };
    for (s, d) in variants {
        let sm = std::fs::metadata(&s).map_err(|e| format!("{} : {e}", s.display()))?;
        let fresh = std::fs::metadata(&d)
            .is_ok_and(|dm| dm.len() == sm.len() && dm.modified().ok() >= sm.modified().ok());
        if !fresh {
            std::fs::create_dir_all(&dir).map_err(|e| format!("{} : {e}", dir.display()))?;
            let tmp = d.with_extension("copie");
            std::fs::copy(&s, &tmp).map_err(|e| format!("copie de {} : {e}", s.display()))?;
            std::fs::rename(&tmp, &d).map_err(|e| format!("copie de {} : {e}", s.display()))?;
        }
    }
    Ok(format!("filtres/{dest_name}"))
}

/// Réglages du son Windows pour les sorties `first..=last` de la carte.
fn windows_config(cfg: &Config, first: u32, last: u32) -> Result<Config, String> {
    let mut outputs = Vec::new();
    for o in cfg.outputs.iter().filter(|o| (first..=last).contains(&o.channel)) {
        let mut w = o.clone();
        w.channel = o.channel - first + 1;
        // Le canal du fichier EQ suit la numérotation de la carte (sortie 3 = canal 3 du fichier par défaut).
        w.eq_channel = o.eq.as_ref().map(|_| o.eq_channel.unwrap_or(o.channel));
        w.fir = o.fir.as_deref().map(mirror).transpose()?;
        w.eq = o.eq.as_deref().map(mirror).transpose()?;
        outputs.push(w);
    }
    Ok(Config { target: "Windows".into(), report_latency: false, outputs, ..cfg.clone() })
}

/// Met à jour `windows.toml` (et les copies de filtres) si nécessaire. `Ok(true)` = quelque chose a changé.
pub fn publish(cfg: &Config, first: u32, last: u32) -> Result<bool, String> {
    let w = windows_config(cfg, first, last)?;
    let path = config::windows_config_path();
    if config::load(&path).ok().as_ref() == Some(&w) {
        return Ok(false);
    }
    config::save(&w, &path)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use firdsp_asio::config::OutputConfig;

    #[test]
    fn outputs_are_renumbered_for_the_windows_output() {
        let mut cfg = Config { target: "Orion".into(), ..Config::default() };
        cfg.outputs = vec![OutputConfig::new(1), OutputConfig::new(3), OutputConfig::new(4)];
        cfg.outputs[1].preamp_db = -1.0;
        let w = windows_config(&cfg, 3, 4).unwrap();
        assert_eq!(w.outputs.iter().map(|o| o.channel).collect::<Vec<_>>(), vec![1, 2]);
        assert_eq!(w.outputs[0].preamp_db, -1.0);
        assert!(!w.report_latency);
    }
}
