//! Réglages du pilote, gérés par l'application FIR DSP (l'utilisateur n'a pas à les éditer).
//! Stockés dans `%APPDATA%\FIR DSP\config.toml` (ou le chemin de `FIRDSP_CONFIG`).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Nom du vrai pilote ASIO.
    pub target: String,
    /// `false` = transmission bit-perfect sans aucun traitement.
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Préampli global (dB).
    #[serde(default)]
    pub preamp_db: f64,
    /// Baisse automatiquement le volume pour que la correction ne puisse jamais écrêter.
    #[serde(default = "yes")]
    pub auto_preamp: bool,
    /// Ajoute le retard du filtre à la latence annoncée aux logiciels (recalage des enregistrements).
    #[serde(default = "yes")]
    pub report_latency: bool,
    #[serde(default, rename = "output")]
    pub outputs: Vec<OutputConfig>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutputConfig {
    /// Numéro de sortie (1 = première sortie de la carte).
    pub channel: u32,
    /// Réponse impulsionnelle (WAV/TXT). `{rate}` est remplacé par la fréquence d'échantillonnage.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fir: Option<String>,
    /// Canal à utiliser dans le fichier FIR s'il en contient plusieurs (1 = premier).
    #[serde(default = "one")]
    pub fir_channel: u32,
    /// Filtres texte REW ou config.txt Equalizer APO.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub eq: Option<String>,
    /// Canal du fichier EQ à appliquer (1 = L, 2 = R…). Par défaut : le numéro de sortie.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub eq_channel: Option<u32>,
    #[serde(default)]
    pub preamp_db: f64,
}

impl OutputConfig {
    pub fn new(channel: u32) -> Self {
        OutputConfig { channel, fir: None, fir_channel: 1, eq: None, eq_channel: None, preamp_db: 0.0 }
    }
}

impl Default for Config {
    fn default() -> Self {
        Config {
            target: String::new(),
            enabled: true,
            preamp_db: 0.0,
            auto_preamp: true,
            report_latency: true,
            outputs: vec![OutputConfig::new(1), OutputConfig::new(2)],
        }
    }
}

fn yes() -> bool {
    true
}

fn one() -> u32 {
    1
}

pub fn config_dir() -> PathBuf {
    std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir).join("FIR DSP")
}

pub fn config_path() -> PathBuf {
    std::env::var_os("FIRDSP_CONFIG").map(PathBuf::from).unwrap_or_else(|| config_dir().join("config.toml"))
}

/// Dossier des fichiers partagés entre le pilote et l'application (config, état).
pub fn shared_dir() -> PathBuf {
    config_path().parent().map(Path::to_path_buf).unwrap_or_else(config_dir)
}

pub fn status_path() -> PathBuf {
    shared_dir().join("status.toml")
}

/// Dossier du son Windows : `%ProgramData%\FIR DSP`, lisible par le service audio de Windows
/// (qui n'a pas accès au profil de l'utilisateur). L'application y publie une copie des réglages
/// et des filtres concernant la sortie Windows corrigée.
pub fn windows_dir() -> PathBuf {
    std::env::var_os("ProgramData").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("C:\\ProgramData")).join("FIR DSP")
}

/// Réglages du son Windows. Numéros de sortie relatifs à la sortie Windows (1 = première voie de « Playback 3/4 »).
pub fn windows_config_path() -> PathBuf {
    windows_dir().join("windows.toml")
}

pub fn windows_status_path() -> PathBuf {
    windows_dir().join("windows_status.toml")
}

pub fn read_windows_status() -> Option<Status> {
    toml::from_str(&std::fs::read_to_string(windows_status_path()).ok()?).ok()
}

pub fn write_windows_status(s: &Status) {
    if let Ok(text) = toml::to_string(s) {
        let _ = write_atomic(&windows_status_path(), text.as_bytes());
    }
}

pub fn load(path: &Path) -> Result<Config, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("lecture de {} : {e}", path.display()))?;
    parse(&text).map_err(|e| format!("{} : {e}", path.display()))
}

pub fn parse(text: &str) -> Result<Config, String> {
    let cfg: Config = toml::from_str(text).map_err(|e| e.to_string())?;
    validate(&cfg)?;
    Ok(cfg)
}

pub fn validate(cfg: &Config) -> Result<(), String> {
    for o in &cfg.outputs {
        if o.channel == 0 || o.fir_channel == 0 || o.eq_channel == Some(0) {
            return Err("les numéros de canaux commencent à 1".into());
        }
    }
    let mut seen = std::collections::HashSet::new();
    for o in &cfg.outputs {
        if !seen.insert(o.channel) {
            return Err(format!("la sortie {} est déclarée deux fois", o.channel));
        }
    }
    Ok(())
}

/// Enregistre de façon atomique (fichier temporaire puis renommage) : le pilote ne lit jamais un fichier à moitié écrit.
pub fn save(cfg: &Config, path: &Path) -> Result<(), String> {
    validate(cfg)?;
    let body = toml::to_string_pretty(cfg).map_err(|e| e.to_string())?;
    let text = format!(
        "# Réglages de FIR DSP — gérés par l'application FIR DSP, inutile de modifier ce fichier.\n\n{body}"
    );
    write_atomic(path, text.as_bytes()).map_err(|e| format!("écriture de {} : {e}", path.display()))
}

pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)
}

/// Remplace `{rate}` par la fréquence ; les chemins relatifs partent de `base`.
pub fn resolve(path: &str, rate: u32, base: &Path) -> PathBuf {
    let p = PathBuf::from(path.replace("{rate}", &rate.to_string()));
    if p.is_absolute() {
        p
    } else {
        base.join(p)
    }
}

/// État publié par le pilote pendant qu'un logiciel l'utilise (lu par l'application).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Status {
    /// Programme qui utilise le pilote (ex. foobar2000.exe).
    pub host: String,
    pub running: bool,
    pub sample_rate: f64,
    pub buffer_size: u32,
    /// Sorties effectivement corrigées.
    pub corrected: Vec<u32>,
    pub bypassed: bool,
    /// Retard ajouté annoncé au logiciel (échantillons).
    pub extra_latency: i32,
    /// Pire charge de traitement sur la dernière seconde (% du temps disponible).
    pub load_percent: f64,
    /// Secondes Unix de la dernière mise à jour.
    pub updated: u64,
    pub message: String,
}

pub fn now_unix() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

pub fn read_status() -> Option<Status> {
    toml::from_str(&std::fs::read_to_string(status_path()).ok()?).ok()
}

pub fn write_status(s: &Status) {
    if let Ok(text) = toml::to_string(s) {
        let _ = write_atomic(&status_path(), text.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_and_reload() {
        let path = std::env::temp_dir().join("firdsp_cfg_test.toml");
        let mut cfg = Config { target: "Orion Studio Synergy Core".into(), ..Config::default() };
        cfg.outputs[0].fir = Some("C:/f/g_{rate}.wav".into());
        cfg.outputs[1].eq = Some("C:/f/rew.txt".into());
        cfg.outputs[1].eq_channel = Some(2);
        save(&cfg, &path).unwrap();
        let back = load(&path).unwrap();
        std::fs::remove_file(&path).ok();
        assert_eq!(back, cfg);
    }

    #[test]
    fn rejects_mistakes() {
        assert!(parse("target = \"x\"\n[[output]]\nchannel = 0\n").is_err());
        assert!(parse("target = \"x\"\n[[output]]\nchannel = 1\n[[output]]\nchannel = 1\n").is_err());
        assert!(parse("target = \"x\"\nfoo = 1\n").is_err());
    }

    #[test]
    fn rate_placeholder() {
        let p = resolve("filtres/g_{rate}.wav", 96_000, Path::new("C:/base"));
        assert_eq!(p, PathBuf::from("C:/base/filtres/g_96000.wav"));
    }

    #[test]
    fn status_roundtrip() {
        let s = Status { host: "foobar2000.exe".into(), running: true, corrected: vec![1, 2], ..Status::default() };
        let back: Status = toml::from_str(&toml::to_string(&s).unwrap()).unwrap();
        assert_eq!(back.corrected, vec![1, 2]);
    }
}
