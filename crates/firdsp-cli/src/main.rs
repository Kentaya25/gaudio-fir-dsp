//! `firdsp` : outil de test hors ligne du cœur DSP.
//!
//! - `firdsp info <fichier>` décrit un filtre (WAV/TXT rePhase/REW ou texte de filtres REW/Equalizer APO).
//! - `firdsp apply <entrée.wav> <sortie.wav> --fir … --eq …` applique la correction exactement comme le
//!   fera le moteur temps réel (mêmes blocs, même code), pour vérification dans REW ou à l'écoute.

mod asio;

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use firdsp_core::analysis::{peak_gain, peak_index, phase_kind, PhaseKind};
use firdsp_core::biquad::Coeffs;
use firdsp_core::chain::ChannelChain;
use firdsp_core::eqtext::{channel_names, looks_like_eq_text, parse_eq_text, EqConfig};
use firdsp_core::impulse::{load_impulse, Impulse};
use firdsp_core::wav::{read_wav, write_wav_f32};

#[derive(Parser)]
#[command(name = "firdsp", version, about = "FIR DSP : correction FIR + EQ (outil de test hors ligne)")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Décrit un fichier de correction : réponse impulsionnelle (WAV/TXT) ou filtres texte (REW / Equalizer APO).
    Info {
        path: PathBuf,
        /// Fréquence d'échantillonnage d'une réponse impulsionnelle au format texte.
        #[arg(long)]
        ir_rate: Option<u32>,
        /// Fréquence utilisée pour analyser des filtres texte.
        #[arg(long, default_value_t = 48_000)]
        rate: u32,
    },
    /// Applique la correction à un fichier WAV (sortie en float 32 bits).
    Apply {
        input: PathBuf,
        output: PathBuf,
        /// Réponse impulsionnelle de correction (WAV ou TXT ; mono = tous les canaux, sinon un canal par canal).
        #[arg(long)]
        fir: Option<PathBuf>,
        /// Filtres texte REW ou config.txt Equalizer APO.
        #[arg(long)]
        eq: Option<PathBuf>,
        /// Fréquence d'échantillonnage d'une réponse impulsionnelle au format texte.
        #[arg(long)]
        ir_rate: Option<u32>,
        /// Préampli supplémentaire en dB.
        #[arg(long, default_value_t = 0.0, allow_hyphen_values = true)]
        preamp: f64,
        /// Ajuste le préampli pour que le gain maximal de la correction soit de 0 dB (aucun écrêtage possible).
        #[arg(long)]
        auto_preamp: bool,
        /// Taille de bloc de la convolution (comme le tampon ASIO).
        #[arg(long, default_value_t = 256)]
        block: usize,
    },
    /// Pilotes ASIO : liste, test, configuration de FIR DSP ASIO.
    Asio {
        #[command(subcommand)]
        cmd: AsioCmd,
    },
    /// Son Windows : module de correction sur une sortie de la carte.
    Windows {
        #[command(subcommand)]
        cmd: WindowsCmd,
    },
}

/// Résultat d'une opération d'intégration, lu par l'application (qui l'a lancée en administrateur).
fn report(r: std::result::Result<(), String>) -> Result<()> {
    let path = firdsp_asio::config::config_dir().join("integration_result.txt");
    let _ = std::fs::create_dir_all(path.parent().unwrap());
    let _ = std::fs::write(&path, match &r {
        Ok(()) => "OK".to_owned(),
        Err(e) => e.clone(),
    });
    match r {
        Ok(()) => {
            println!("OK");
            Ok(())
        }
        Err(e) => bail!(e),
    }
}

#[derive(Subcommand)]
enum AsioCmd {
    /// Liste les pilotes ASIO installés.
    List,
    /// Ouvre un pilote ASIO et le fait tourner quelques secondes en n'envoyant QUE du silence.
    Probe {
        /// Nom du pilote (voir « firdsp asio list »).
        name: Option<String>,
        /// Teste FIR DSP ASIO directement depuis sa DLL, sans l'installer.
        #[arg(long)]
        proxy: bool,
        /// Chemin de la DLL de FIR DSP ASIO (par défaut : à côté de firdsp.exe).
        #[arg(long)]
        dll: Option<PathBuf>,
        /// Fichier de configuration à utiliser à la place de %APPDATA%\FIR DSP\config.toml.
        #[arg(long)]
        config: Option<PathBuf>,
        #[arg(long, default_value_t = 3.0)]
        seconds: f64,
        /// Sorties à ouvrir (numérotées à partir de 1).
        #[arg(long, value_delimiter = ',', default_value = "1,2")]
        channels: Vec<u32>,
    },
    /// Affiche (et crée si besoin) la configuration de FIR DSP ASIO, puis l'ouvre dans le Bloc-notes.
    Config {
        /// Ne pas ouvrir le Bloc-notes.
        #[arg(long)]
        no_open: bool,
    },
    /// Fait passer l'entrée ASIO d'une carte par FIR DSP (administrateur). Les logiciels gardent la carte choisie.
    Hook { name: String },
    /// Rend l'entrée ASIO de la carte à son pilote d'origine (administrateur).
    Unhook,
}

#[derive(Subcommand)]
enum WindowsCmd {
    /// Liste les sorties audio Windows actives et l'état du module FIR DSP.
    List,
    /// Installe le module FIR DSP sur une sortie Windows (administrateur ; redémarre le service audio).
    Install { endpoint: String },
    /// Retire le module et remet la sortie dans son état d'origine (administrateur).
    Uninstall,
}

fn main() -> Result<()> {
    match Cli::parse().cmd {
        Cmd::Info { path, ir_rate, rate } => info(&path, ir_rate, rate),
        Cmd::Apply { input, output, fir, eq, ir_rate, preamp, auto_preamp, block } => {
            apply(&input, &output, fir.as_deref(), eq.as_deref(), ir_rate, preamp, auto_preamp, block)
        }
        Cmd::Asio { cmd } => match cmd {
            AsioCmd::List => asio::list(),
            AsioCmd::Probe { name, proxy, dll, config, seconds, channels } => {
                let dll = dll.or_else(|| proxy.then(asio::default_dll));
                asio::probe(name.as_deref(), dll.as_deref(), config.as_deref(), seconds, &channels)
            }
            AsioCmd::Config { no_open } => {
                let path = firdsp_asio::config::config_path();
                println!("{}", path.display());
                match firdsp_asio::config::load(&path) {
                    Ok(c) => println!("Valide : pilote cible « {} », {} sortie(s) déclarée(s).", c.target, c.outputs.len()),
                    Err(e) => println!("⚠ {e}"),
                }
                if !no_open {
                    std::process::Command::new("notepad.exe").arg(&path).spawn()?;
                }
                Ok(())
            }
            AsioCmd::Hook { name } => report(firdsp_asio::integration::hook_asio(&name)),
            AsioCmd::Unhook => report(firdsp_asio::integration::unhook_asio()),
        },
        Cmd::Windows { cmd } => {
            use firdsp_asio::integration as i;
            match cmd {
                WindowsCmd::List => {
                    let inst = i::windows_install();
                    for e in i::render_endpoints() {
                        let mark = inst.as_ref().filter(|w| w.endpoint_id.eq_ignore_ascii_case(&e.id)).map_or("", |w| {
                            if w.intact {
                                "  ← FIR DSP"
                            } else {
                                "  ← FIR DSP (désactivé par Windows ou le pilote)"
                            }
                        });
                        println!("{}  {}{mark}", e.id, e.name);
                    }
                    println!("ASIO : {:?}", i::asio_hook());
                    Ok(())
                }
                WindowsCmd::Install { endpoint } => {
                    let dll = asio::default_dll();
                    if !dll.exists() {
                        bail!("{} introuvable", dll.display());
                    }
                    report(i::install_windows(&endpoint, &dll.to_string_lossy()))
                }
                WindowsCmd::Uninstall => report(i::uninstall_windows()),
            }
        }
    }
}

fn is_eq_file(path: &Path) -> Result<bool> {
    if firdsp_core::impulse::is_binary_impulse(path) {
        return Ok(false);
    }
    let text = std::fs::read_to_string(path).with_context(|| format!("lecture de {}", path.display()))?;
    Ok(looks_like_eq_text(&text))
}

fn info(path: &Path, ir_rate: Option<u32>, rate: u32) -> Result<()> {
    if is_eq_file(path)? {
        let cfg = parse_eq_text(&std::fs::read_to_string(path)?);
        info_eq(&cfg, rate);
    } else {
        let imp = load_impulse(path).with_context(|| format!("lecture de {}", path.display()))?;
        info_impulse(&imp, ir_rate);
    }
    Ok(())
}

fn info_impulse(imp: &Impulse, ir_rate: Option<u32>) {
    let sr = imp.sample_rate.or(ir_rate);
    println!("Réponse impulsionnelle");
    match sr {
        Some(sr) => println!("  Fréquence      : {sr} Hz"),
        None => println!("  Fréquence      : inconnue (fichier texte) — précisez --ir-rate"),
    }
    println!("  Canaux         : {}", imp.channels.len());
    for (c, h) in imp.channels.iter().enumerate() {
        let pk = peak_index(h);
        let phase = match phase_kind(h) {
            PhaseKind::Minimum => "phase minimale probable",
            PhaseKind::Linear => "phase linéaire probable",
            PhaseKind::Mixed => "phase mixte",
        };
        println!("  Canal {} :", c + 1);
        match sr {
            Some(sr) => {
                let ms = |n: usize| n as f64 * 1000.0 / sr as f64;
                let p = peak_gain(h, sr as f64);
                println!("    Longueur     : {} taps ({:.1} ms)", h.len(), ms(h.len()));
                println!("    Pic temporel : échantillon {pk} → retard ≈ {:.1} ms ({phase})", ms(pk));
                println!("    Gain maximal : {:+.2} dB à {:.0} Hz", p.gain_db, p.freq_hz);
            }
            None => {
                println!("    Longueur     : {} taps", h.len());
                println!("    Pic temporel : échantillon {pk} ({phase})");
            }
        }
    }
}

fn info_eq(cfg: &EqConfig, rate: u32) {
    println!("Filtres texte (analysés à {rate} Hz)");
    for w in &cfg.warnings {
        println!("  ⚠ {w}");
    }
    for c in 0..2 {
        let name = &channel_names(c)[1];
        let filters = cfg.filters(c);
        println!("  Canal {name} : préampli {:+.2} dB, {} filtre(s)", cfg.preamp_db(c), filters.len());
        for f in &filters {
            let note = if f.coeffs(rate as f64).is_none() { "   (hors plage, ignoré)" } else { "" };
            println!("    {f}{note}");
        }
        for p in cfg.convolutions(c) {
            println!("    Convolution : {}", p.display());
        }
        let coeffs: Vec<Coeffs> = filters.iter().filter_map(|f| f.coeffs(rate as f64)).collect();
        if !coeffs.is_empty() {
            let mut ch = ChannelChain::new(cfg.preamp_db(c), &coeffs, None, 256);
            let p = peak_gain(&ch.impulse_response(rate as usize * 2), rate as f64);
            println!("    Gain maximal (préampli compris) : {:+.2} dB à {:.0} Hz", p.gain_db, p.freq_hz);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn apply(
    input: &Path,
    output: &Path,
    fir: Option<&Path>,
    eq: Option<&Path>,
    ir_rate: Option<u32>,
    extra_preamp: f64,
    auto_preamp: bool,
    block: usize,
) -> Result<()> {
    if block == 0 {
        bail!("--block doit être supérieur à 0");
    }
    let audio = read_wav(input).with_context(|| format!("lecture de {}", input.display()))?;
    let sr = audio.sample_rate;
    let nch = audio.channels.len();

    let cfg = match eq {
        Some(p) => {
            let cfg = parse_eq_text(&std::fs::read_to_string(p).with_context(|| format!("lecture de {}", p.display()))?);
            for w in &cfg.warnings {
                eprintln!("⚠ {w}");
            }
            cfg
        }
        None => EqConfig::default(),
    };

    // Un FIR au plus par canal, venant de --fir ou des lignes « Convolution: » du fichier EQ.
    let mut firs: Vec<Option<Vec<f32>>> = vec![None; nch];
    let mut assign = |c: usize, h: Vec<f32>, src: &Path| -> Result<()> {
        if firs[c].is_some() {
            bail!("plusieurs FIR pour le canal {} (dernier : {}) — non pris en charge pour l'instant", c + 1, src.display());
        }
        firs[c] = Some(h);
        Ok(())
    };
    let load_checked = |p: &Path| -> Result<Impulse> {
        let imp = load_impulse(p).with_context(|| format!("lecture de {}", p.display()))?;
        let ir_sr = imp.sample_rate.or(ir_rate).with_context(|| {
            format!("fréquence de {} inconnue : précisez --ir-rate", p.display())
        })?;
        if ir_sr != sr {
            bail!(
                "{} est calculé pour {ir_sr} Hz mais l'audio est à {sr} Hz : il faut un filtre à {sr} Hz \
                 (le rééchantillonnage automatique arrive plus tard)",
                p.display()
            );
        }
        Ok(imp)
    };

    if let Some(p) = fir {
        let imp = load_checked(p)?;
        match imp.channels.len() {
            1 => (0..nch).try_for_each(|c| assign(c, imp.channels[0].clone(), p))?,
            n if n == nch => imp.channels.into_iter().enumerate().try_for_each(|(c, h)| assign(c, h, p))?,
            n => bail!("{} a {n} canaux, l'audio en a {nch} : il faut 1 ou {nch} canaux", p.display()),
        }
    }
    let base = eq.and_then(Path::parent).unwrap_or(Path::new("."));
    for c in 0..nch {
        for rel in cfg.convolutions(c) {
            let p = base.join(rel);
            let imp = load_checked(&p)?;
            let h = imp.channels.get(c).or(imp.channels.first()).cloned().unwrap_or_default();
            assign(c, h, &p)?;
        }
    }

    // Biquads par canal.
    let mut coeffs: Vec<Vec<Coeffs>> = Vec::with_capacity(nch);
    for c in 0..nch {
        let mut v = Vec::new();
        for f in cfg.filters(c) {
            match f.coeffs(sr as f64) {
                Some(k) => v.push(k),
                None => eprintln!("⚠ canal {} : filtre hors plage à {sr} Hz, ignoré : {f}", c + 1),
            }
        }
        coeffs.push(v);
    }
    let preamps: Vec<f64> = (0..nch).map(|c| cfg.preamp_db(c) + extra_preamp).collect();
    let build = |c: usize, extra: f64| ChannelChain::new(preamps[c] + extra, &coeffs[c], firs[c].as_deref(), block);

    // Préampli automatique : même correction sur tous les canaux pour garder l'équilibre.
    let mut auto_db = 0.0;
    if auto_preamp {
        let mut worst = f64::NEG_INFINITY;
        for c in 0..nch {
            let len = firs[c].as_ref().map_or(0, Vec::len) + sr as usize * 2;
            let p = peak_gain(&build(c, 0.0).impulse_response(len), sr as f64);
            println!("Canal {} : gain maximal {:+.2} dB à {:.0} Hz", c + 1, p.gain_db, p.freq_hz);
            worst = worst.max(p.gain_db);
        }
        if worst > 0.0 {
            auto_db = -worst;
        }
        println!("Préampli automatique : {auto_db:+.2} dB");
    }

    let mut out = Vec::with_capacity(nch);
    let mut latency = 0;
    for (c, x) in audio.channels.into_iter().enumerate() {
        let mut chain = build(c, auto_db);
        latency = chain.latency();
        let tail = firs[c].as_ref().map_or(0, Vec::len);
        let mut buf = x;
        buf.resize(buf.len() + tail + latency, 0.0);
        for chunk in buf.chunks_mut(block) {
            chain.process(chunk);
        }
        buf.drain(..latency);
        out.push(buf);
    }

    let peak = out.iter().flatten().fold(0f32, |m, &v| m.max(v.abs()));
    write_wav_f32(output, sr, &out).with_context(|| format!("écriture de {}", output.display()))?;
    println!("Écrit : {} ({nch} canaux, {sr} Hz, float 32 bits)", output.display());
    println!("Latence de traitement par blocs : {latency} échantillons (compensée dans le fichier)");
    let peak_db = 20.0 * (peak as f64).max(1e-12).log10();
    println!("Crête de sortie : {peak_db:+.2} dBFS");
    if peak > 1.0 {
        println!("⚠ La sortie dépasse 0 dBFS : en temps réel ça écrêterait. Utilisez --auto-preamp ou --preamp.");
    }
    Ok(())
}
