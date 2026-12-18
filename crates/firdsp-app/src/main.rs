//! Application Gaudio FIR DSP : on choisit la carte, on glisse ses filtres sur les sorties, c'est appliqué en direct.

#![windows_subsystem = "windows"]

mod analysis;
mod theme;
mod windows_sync;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use firdsp_asio::integration::{self as integ, AsioHook, Endpoint, WindowsInstall};

use eframe::egui::{self, Color32, RichText};
use egui_plot::{AxisHints, HPlacement, Legend, Line, LineStyle, Plot, PlotPoints};
use firdsp_asio::config::{self, Config, OutputConfig, Status};
use firdsp_asio_sys::{FIRDSP_ASIO_LEGACY_NAME, FIRDSP_ASIO_NAME};
use firdsp_core::eqtext::looks_like_eq_text;

use analysis::{analyze, OutputView};
use theme::*;

const GREEN: Color32 = SIGNAL;
const RED: Color32 = ALERTE;
const AMBER: Color32 = ATTENTION;


fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Gaudio FIR DSP")
            .with_inner_size([960.0, 760.0])
            .with_min_inner_size([640.0, 480.0])
            .with_drag_and_drop(true)
            .with_icon(egui::IconData { rgba: include_bytes!("../assets/gaudio-64.rgba").to_vec(), width: 64, height: 64 }),
        ..Default::default()
    };
    eframe::run_native("Gaudio FIR DSP", options, Box::new(|cc| Ok(Box::new(App::new(cc)))))
}

struct App {
    cfg: Config,
    saved: Config,
    changed_at: Option<Instant>,
    save_note: (String, Color32),
    drivers: Vec<String>,
    status: Option<Status>,
    polled: Instant,
    log_tail: Vec<String>,
    views: HashMap<String, OutputView>,
    card_rects: Vec<egui::Rect>,
    integ: Integration,
}

/// État des intégrations « sans rien rebrancher » (relu régulièrement dans le registre).
struct Integration {
    hook: AsioHook,
    windows: Option<WindowsInstall>,
    endpoints: Vec<Endpoint>,
    chosen: Option<String>,
    status: Option<Status>,
    checked: Instant,
    synced: Instant,
    /// Opération administrateur en cours : (description, résultat une fois terminée).
    busy: Option<(String, Arc<Mutex<Option<String>>>)>,
    note: (String, Color32),
}

impl Integration {
    fn new() -> Self {
        let mut i = Integration {
            hook: AsioHook::Off,
            windows: None,
            endpoints: Vec::new(),
            chosen: None,
            status: None,
            checked: Instant::now() - Duration::from_secs(60),
            synced: Instant::now() - Duration::from_secs(60),
            busy: None,
            note: (String::new(), GREEN),
        };
        i.refresh();
        i
    }

    fn refresh(&mut self) {
        self.checked = Instant::now();
        self.hook = integ::asio_hook();
        self.windows = integ::windows_install();
        self.endpoints = integ::render_endpoints().into_iter().filter(|e| e.first_channel.is_some()).collect();
        self.status = config::read_windows_status();
    }

    /// Sorties de la carte couvertes par la sortie Windows corrigée.
    fn windows_range(&self) -> Option<(u32, u32)> {
        let w = self.windows.as_ref()?;
        Some(integ::channel_range(&w.name).unwrap_or((w.first_channel, w.first_channel + 1)))
    }

    fn windows_live(&self) -> Option<&Status> {
        self.status.as_ref().filter(|s| s.running && config::now_unix().saturating_sub(s.updated) <= 4)
    }

    /// Lance `firdsp.exe args…` en administrateur (fenêtre UAC), sans bloquer l'interface.
    fn run_elevated(&mut self, what: &str, args: Vec<String>) {
        let slot = Arc::new(Mutex::new(None));
        self.busy = Some((what.to_owned(), slot.clone()));
        std::thread::spawn(move || {
            let r = elevated(&args);
            *slot.lock().unwrap() = Some(r);
        });
    }
}

fn elevated(args: &[String]) -> String {
    use std::os::windows::process::CommandExt;
    let exe = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("firdsp.exe")));
    let Some(exe) = exe.filter(|p| p.exists()) else { return "firdsp.exe introuvable à côté de l'application".into() };
    let result = config::config_dir().join("integration_result.txt");
    let _ = std::fs::remove_file(&result);
    // Start-Process ne met pas de guillemets autour des arguments : on les ajoute (noms avec espaces).
    let list = args.iter().map(|a| format!("'\"{}\"'", a.replace('\'', "''"))).collect::<Vec<_>>().join(",");
    let script = format!(
        "$p = Start-Process -FilePath '{}' -ArgumentList {list} -Verb RunAs -WindowStyle Hidden -Wait -PassThru; exit $p.ExitCode",
        exe.display().to_string().replace('\'', "''")
    );
    let run = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .output();
    match std::fs::read_to_string(&result) {
        Ok(t) => t.trim().to_owned(),
        Err(_) => match run {
            Ok(o) if !o.status.success() => "Autorisation administrateur refusée ou annulée".into(),
            Ok(_) => "Terminé sans compte rendu".into(),
            Err(e) => format!("Lancement impossible : {e}"),
        },
    }
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        theme::install(&cc.egui_ctx);


        let path = config::config_path();
        let (cfg, note) = match config::load(&path) {
            Ok(c) => (c, (String::new(), GREEN)),
            Err(_) if !path.exists() => (Config::default(), (String::new(), GREEN)),
            Err(e) => (Config::default(), (format!("Anciens réglages illisibles, repartis de zéro : {e}"), AMBER)),
        };
        let drivers = firdsp_asio_sys::registry::list_asio_drivers()
            .into_iter()
            .map(|d| d.name)
            .filter(|n| !n.eq_ignore_ascii_case(FIRDSP_ASIO_NAME) && !n.eq_ignore_ascii_case(FIRDSP_ASIO_LEGACY_NAME))
            .collect();
        let mut app = App {
            saved: cfg.clone(),
            cfg,
            changed_at: None,
            save_note: note,
            drivers,
            status: None,
            polled: Instant::now() - Duration::from_secs(10),
            log_tail: Vec::new(),
            views: HashMap::new(),
            card_rects: Vec::new(),
            integ: Integration::new(),
        };
        app.poll();
        app
    }

    /// Le pilote est-il en cours d'utilisation par un logiciel ?
    fn live(&self) -> Option<&Status> {
        self.status.as_ref().filter(|s| s.running && config::now_unix().saturating_sub(s.updated) <= 3)
    }

    fn rate(&self) -> u32 {
        self.live().map(|s| s.sample_rate.round() as u32).filter(|&r| r > 0).unwrap_or(48_000)
    }

    fn poll(&mut self) {
        if self.polled.elapsed() < Duration::from_millis(500) {
            return;
        }
        self.polled = Instant::now();
        self.status = config::read_status();
        self.integ.status = config::read_windows_status();
        // Fin d'une opération administrateur.
        let finished = self.integ.busy.as_ref().and_then(|(what, slot)| slot.lock().unwrap().take().map(|r| (what.clone(), r)));
        if let Some((what, r)) = finished {
            self.integ.busy = None;
            self.integ.note = if r == "OK" { (format!("{what} : fait"), GREEN) } else { (format!("{what} : {r}"), RED) };
            self.integ.refresh();
            self.integ.synced = Instant::now() - Duration::from_secs(60);
        }
        if self.integ.checked.elapsed() >= Duration::from_secs(3) {
            self.integ.refresh();
        }
        self.sync_windows(false);
        let log = config::config_dir().join("driver.log");
        if let Ok(text) = std::fs::read_to_string(log) {
            let lines: Vec<&str> = text.lines().collect();
            self.log_tail = lines[lines.len().saturating_sub(14)..]
                .iter()
                .map(|l| l.splitn(3, "] ").last().unwrap_or(l).to_string())
                .collect();
        }
    }

    fn view(&mut self, o: &OutputConfig) -> OutputView {
        let rate = self.rate();
        let key = format!("{o:?}|{}|{}|{rate}", self.cfg.preamp_db, self.cfg.auto_preamp);
        if let Some(v) = self.views.get(&key) {
            return v.clone();
        }
        let v = analyze(o, &self.cfg, rate);
        if self.views.len() > 64 {
            self.views.clear();
        }
        self.views.insert(key, v.clone());
        v
    }

    fn touch(&mut self) {
        self.changed_at = Some(Instant::now());
    }

    fn integration_ui(&mut self, ui: &mut egui::Ui) {
        let busy = self.integ.busy.as_ref().map(|b| b.0.clone());
        egui::Frame::none().fill(SURFACE).rounding(2.0).inner_margin(egui::Margin::same(10.0)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.add_enabled_ui(busy.is_none(), |ui| {
                // ASIO
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Logiciels ASIO").strong());
                    match self.integ.hook.clone() {
                        AsioHook::On { driver, .. } => {
                            ui.label(RichText::new(format!("✔ réglés sur « {driver} », ils passent par FIR DSP")).color(GREEN));
                            if ui.small_button("Désactiver").on_hover_text("Rend l'entrée ASIO à son pilote d'origine").clicked() {
                                self.integ.run_elevated("Logiciels ASIO", vec!["asio".into(), "unhook".into()]);
                            }
                        }
                        AsioHook::Lost { driver } => {
                            ui.label(RichText::new(format!("une mise à jour du pilote a désactivé FIR DSP sur « {driver} »")).color(AMBER));
                            if ui.button("Réactiver").clicked() {
                                self.integ.run_elevated("Logiciels ASIO", vec!["asio".into(), "hook".into(), driver]);
                            }
                        }
                        AsioHook::Off => {
                            let target = self.saved.target.clone();
                            if target.is_empty() {
                                ui.label(RichText::new("choisis d'abord la carte son").color(EFFACE));
                            } else {
                                ui.label(RichText::new("à choisir sur « Gaudio FIR DSP » dans chaque logiciel").color(EFFACE));
                                if ui
                                    .button(format!("Faire passer « {target} » par FIR DSP"))
                                    .on_hover_text("Les logiciels réglés sur cette carte passeront par FIR DSP, sans rien changer chez eux")
                                    .clicked()
                                {
                                    self.integ.run_elevated("Logiciels ASIO", vec!["asio".into(), "hook".into(), target]);
                                }
                            }
                        }
                    }
                });
                // Son Windows
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Son Windows").strong());
                    match self.integ.windows.clone() {
                        Some(w) if w.intact => {
                            let short = w.name.rsplit_once("Driver ").map_or(w.name.as_str(), |x| x.1).to_owned();
                            ui.label(RichText::new(format!("✔ corrigé sur la sortie Windows « {short} » (Spotify, navigateur…)")).color(GREEN));
                            if ui.small_button("Retirer").on_hover_text("Remet la sortie Windows dans son état d'origine").clicked() {
                                self.integ.run_elevated("Son Windows", vec!["windows".into(), "uninstall".into()]);
                            }
                        }
                        other => {
                            if other.is_some() {
                                ui.label(RichText::new("désactivé par Windows ou le pilote :").color(AMBER));
                            }
                            // Par défaut : la sortie Windows qui couvre la première sortie corrigée.
                            let wanted = self.saved.outputs.iter().find(|o| o.fir.is_some() || o.eq.is_some()).map(|o| o.channel);
                            if self.integ.chosen.is_none() {
                                self.integ.chosen = other.as_ref().map(|w| w.endpoint_id.clone()).or_else(|| {
                                    self.integ
                                        .endpoints
                                        .iter()
                                        .find(|e| {
                                            wanted.is_some_and(|c| integ::channel_range(&e.name).is_some_and(|(a, b)| (a..=b).contains(&c)))
                                        })
                                        .map(|e| e.id.clone())
                                });
                            }
                            let short = |e: &Endpoint| e.name.rsplit_once("Driver ").map_or(e.name.clone(), |x| x.1.to_owned());
                            let label = self
                                .integ
                                .endpoints
                                .iter()
                                .find(|e| Some(&e.id) == self.integ.chosen.as_ref())
                                .map(short)
                                .unwrap_or_else(|| "Choisis la sortie…".into());
                            egui::ComboBox::from_id_salt("endpoint").width(220.0).selected_text(label).show_ui(ui, |ui| {
                                for e in &self.integ.endpoints {
                                    ui.selectable_value(&mut self.integ.chosen, Some(e.id.clone()), short(e));
                                }
                            });
                            if let Some(id) = self.integ.chosen.clone() {
                                if ui
                                    .button(if other.is_some() { "Réinstaller" } else { "Corriger le son Windows sur cette sortie" })
                                    .on_hover_text("Demande l'autorisation administrateur ; le son Windows se coupe une seconde")
                                    .clicked()
                                {
                                    self.integ.run_elevated("Son Windows", vec!["windows".into(), "install".into(), id]);
                                }
                            }
                        }
                    }
                });
            });
            if let Some(what) = busy {
                ui.label(RichText::new(format!("{what} : accepte la demande d'autorisation de Windows…")).color(AMBER));
            } else if !self.integ.note.0.is_empty() {
                ui.label(RichText::new(&self.integ.note.0).color(self.integ.note.1));
            }
        });
    }

    /// Publie les réglages enregistrés pour le son Windows (toutes les 2 s, ou tout de suite si `now`).
    fn sync_windows(&mut self, now: bool) {
        if !now && self.integ.synced.elapsed() < Duration::from_secs(2) {
            return;
        }
        self.integ.synced = Instant::now();
        let Some((first, last)) = self.integ.windows_range() else { return };
        match windows_sync::publish(&self.saved, first, last) {
            Ok(_) => {
                if self.integ.note.1 == RED && self.integ.note.0.starts_with("Son Windows") {
                    self.integ.note = (String::new(), GREEN);
                }
            }
            Err(e) => self.integ.note = (format!("Son Windows : {e}"), RED),
        }
    }

    /// Enregistrement automatique, 300 ms après la dernière modification : le pilote l'applique en direct.
    fn autosave(&mut self) {
        let Some(t) = self.changed_at else { return };
        if t.elapsed() < Duration::from_millis(300) || self.cfg == self.saved {
            if self.cfg == self.saved {
                self.changed_at = None;
            }
            return;
        }
        self.changed_at = None;
        match config::save(&self.cfg, &config::config_path()) {
            Ok(()) => {
                self.saved = self.cfg.clone();
                self.sync_windows(true);
                let windows = self.integ.windows_live().is_some();
                self.save_note = match (self.live(), windows) {
                    (Some(s), true) => (format!("Appliqué en direct dans {} et dans le son Windows", s.host), GREEN),
                    (Some(s), false) => (format!("Appliqué en direct dans {}", s.host), GREEN),
                    (None, true) => ("Appliqué en direct dans le son Windows".into(), GREEN),
                    (None, false) => ("Enregistré".into(), GREEN),
                };
            }
            Err(e) => self.save_note = (format!("Non enregistré : {e}"), RED),
        }
    }

    fn handle_drops(&mut self, ctx: &egui::Context) {
        let (dropped, pos) = ctx.input(|i| (i.raw.dropped_files.clone(), i.pointer.latest_pos()));
        for f in dropped {
            let Some(path) = f.path else { continue };
            let target = pos
                .and_then(|p| self.card_rects.iter().position(|r| r.contains(p)))
                .or_else(|| self.cfg.outputs.iter().position(|o| o.fir.is_none() && o.eq.is_none()))
                .unwrap_or(0);
            if self.cfg.outputs.is_empty() {
                self.cfg.outputs.push(OutputConfig::new(1));
            }
            let idx = target.min(self.cfg.outputs.len() - 1);
            let o = &mut self.cfg.outputs[idx];
            if is_eq_file(&path) {
                o.eq = Some(path.to_string_lossy().into_owned());
            } else {
                o.fir = Some(path.to_string_lossy().into_owned());
            }
            self.touch();
        }
    }
}

fn is_eq_file(path: &Path) -> bool {
    if firdsp_core::impulse::is_binary_impulse(path) {
        return false;
    }
    std::fs::read_to_string(path).map(|t| looks_like_eq_text(&t)).unwrap_or(false)
}

fn short(path: &str) -> String {
    let p = Path::new(path);
    let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.into());
    match p.parent().and_then(|d| d.file_name()) {
        Some(d) => format!("{}\\{name}", d.to_string_lossy()),
        None => name,
    }
}

fn pick(title: &str, current: Option<&String>) -> Option<String> {
    let mut d = rfd::FileDialog::new()
        .set_title(title)
        .add_filter("Filtres (WAV, DBL, BIN, TXT)", &["wav", "dbl", "bin", "txt", "csv"])
        .add_filter("Tous les fichiers", &["*"]);
    if let Some(dir) = current.and_then(|c| Path::new(c).parent().map(PathBuf::from)) {
        d = d.set_directory(dir);
    }
    d.pick_file().map(|p| p.to_string_lossy().into_owned())
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll();
        self.handle_drops(ctx);
        ctx.request_repaint_after(Duration::from_millis(250));

        // ── En-tête : ON/OFF et état ──
        egui::TopBottomPanel::top("top")
            .frame(egui::Frame::none().fill(CREUX).inner_margin(egui::Margin::symmetric(16.0, 0.0)))
            .show_separator_line(false)
            .show(ctx, |ui| {
            let full = ui.max_rect();
            ui.painter().line_segment([full.left_bottom(), full.right_bottom()], egui::Stroke::new(1.0_f32, TRAIT));
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                theme::brand(ui, "FIR DSP");
                ui.add_space(18.0);
                let on = self.cfg.enabled;
                let txt = if on { "Correction  ON" } else { "Correction  OFF" };
                let b = egui::Button::new(RichText::new(txt).font(egui::FontId::new(15.0, strong())).color(if on { FOND } else { RED }))
                    .fill(if on { GREEN } else { SURFACE })
                    .stroke(egui::Stroke::new(1.5_f32, if on { GREEN } else { RED }))
                    .min_size(egui::vec2(180.0, 34.0));
                if ui.add(b).on_hover_text("Active ou coupe la correction, en direct et sans clic").clicked() {
                    self.cfg.enabled = !self.cfg.enabled;
                    self.changed_at = Some(Instant::now() - Duration::from_secs(1)); // immédiat
                }
            });
            ui.add_space(4.0);
            match self.live().cloned() {
                Some(s) => {
                    let lat = (s.extra_latency as f64) * 1000.0 / s.sample_rate.max(1.0);
                    ui.label(
                        RichText::new(format!(
                            "En marche dans {} · {} Hz · tampon {} · charge {:.0} % · retard du filtre {:.0} ms{}",
                            s.host,
                            analysis::group(s.sample_rate.round() as usize),
                            s.buffer_size,
                            s.load_percent,
                            lat,
                            if s.bypassed { " · hors circuit" } else { "" }
                        ))
                        .color(GREEN),
                    );
                    if !s.message.is_empty() {
                        ui.label(RichText::new(&s.message).color(AMBER));
                    }
                }
                None => {
                    let txt = match &self.integ.hook {
                        AsioHook::On { driver, .. } => format!("ASIO : en attente d'un logiciel audio réglé sur « {driver} »"),
                        _ => "ASIO : en attente (logiciel réglé sur « Gaudio FIR DSP »)".into(),
                    };
                    ui.label(RichText::new(txt).color(EFFACE));
                }
            }
            if let Some(w) = self.integ.windows.clone() {
                match self.integ.windows_live().cloned() {
                    Some(s) => {
                        let first = w.first_channel;
                        let voies: Vec<String> = s.corrected.iter().map(|c| (c + first - 1).to_string()).collect();
                        let lat = (s.extra_latency as f64) * 1000.0 / s.sample_rate.max(1.0);
                        let what = if voies.is_empty() { "aucune sortie corrigée".to_string() } else { format!("sorties {} corrigées", voies.join(", ")) };
                        ui.label(
                            RichText::new(format!(
                                "Son Windows en marche · {} Hz · {what} · charge {:.0} % · retard {:.0} ms{}",
                                analysis::group(s.sample_rate.round() as usize),
                                s.load_percent,
                                lat,
                                if s.bypassed { " · hors circuit" } else { "" }
                            ))
                            .color(GREEN),
                        );
                        if !s.message.is_empty() {
                            ui.label(RichText::new(&s.message).color(AMBER));
                        }
                    }
                    None if w.intact => {
                        ui.label(RichText::new("Son Windows : en attente (aucun son joué sur cette sortie pour l'instant)").color(EFFACE));
                    }
                    None => {
                        ui.label(RichText::new("Son Windows : désactivé par Windows ou par le pilote de la carte, réinstalle-le ci-dessous").color(AMBER));
                    }
                }
            }
            ui.add_space(10.0);
        });

        egui::TopBottomPanel::bottom("bottom")
            .frame(egui::Frame::none().fill(CREUX).inner_margin(egui::Margin::symmetric(16.0, 4.0)))
            .show_separator_line(false)
            .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(&self.save_note.0).color(self.save_note.1));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("Ouvrir le journal").clicked() {
                        let _ = std::process::Command::new("notepad.exe").arg(config::config_dir().join("driver.log")).spawn();
                    }
                });
            });
        });

        egui::CentralPanel::default().frame(egui::Frame::none().fill(FOND).inner_margin(egui::Margin::symmetric(16.0, 4.0))).show(ctx, |ui| {
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                // ── Carte son ──
                theme::section(ui, "Carte son", "");
                ui.horizontal(|ui| {
                    let label = if self.cfg.target.is_empty() { "Choisis ta carte…".to_string() } else { self.cfg.target.clone() };
                    let mut changed = false;
                    egui::ComboBox::from_id_salt("target").width(320.0).selected_text(label).show_ui(ui, |ui| {
                        for d in &self.drivers {
                            changed |= ui.selectable_value(&mut self.cfg.target, d.clone(), d).changed();
                        }
                    });
                    if changed {
                        self.touch();
                    }
                    if self.live().is_some() && self.cfg.target != self.saved.target {
                        ui.label(RichText::new("relance l'audio du logiciel pour changer de carte").color(AMBER));
                    }
                });
                ui.horizontal(|ui| {
                    if ui.checkbox(&mut self.cfg.auto_preamp, "Préampli automatique (jamais d'écrêtage)").changed() {
                        self.touch();
                    }
                    ui.add_space(12.0);
                    ui.label("Préampli global");
                    if ui.add(egui::DragValue::new(&mut self.cfg.preamp_db).range(-60.0..=12.0).speed(0.1).suffix(" dB")).changed() {
                        self.touch();
                    }
                });
                if ui
                    .checkbox(&mut self.cfg.report_latency, "Annoncer le retard du filtre aux logiciels (recalage des enregistrements)")
                    .changed()
                {
                    self.touch();
                }

                // ── Intégration ──
                theme::section(ui, "Sans rien rebrancher", "tes logiciels gardent la carte choisie ; le bouton ON/OFF suffit");
                self.integration_ui(ui);

                // ── Sorties ──
                theme::section(ui, "Sorties à corriger", "glisse tes fichiers rePhase / REW sur une sortie");
                let hovering = ctx.input(|i| !i.raw.hovered_files.is_empty());
                let pointer = ctx.input(|i| i.pointer.latest_pos());
                let live = self.live().cloned();
                let mut rects = Vec::new();
                let mut remove = None;
                let mut changed = false;
                for i in 0..self.cfg.outputs.len() {
                    let o = self.cfg.outputs[i].clone();
                    let view = self.view(&o);
                    let color = PALETTE[i % PALETTE.len()];
                    let highlight = hovering && pointer.is_some_and(|p| self.card_rects.get(i).is_some_and(|r| r.contains(p)));
                    let mut frame = egui::Frame::none().fill(SURFACE).rounding(2.0).inner_margin(egui::Margin::same(10.0)).outer_margin(egui::Margin::symmetric(0.0, 3.0));
                    if highlight {
                        frame = frame.stroke(egui::Stroke::new(2.0_f32, color)).fill(ui.visuals().faint_bg_color);
                    }
                    let resp = frame.show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        let out = &mut self.cfg.outputs[i];
                        ui.horizontal(|ui| {
                            let (sq, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
                            ui.painter().rect_filled(sq, 1.0, color);
                            ui.label(RichText::new("Sortie").strong());
                            changed |= ui.add(egui::DragValue::new(&mut out.channel).range(1..=64)).changed();
                            ui.add_space(12.0);
                            ui.label("Préampli");
                            changed |= ui.add(egui::DragValue::new(&mut out.preamp_db).range(-60.0..=12.0).speed(0.1).suffix(" dB")).changed();
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.small_button("Retirer").clicked() {
                                    remove = Some(i);
                                }
                            });
                        });
                        for (kind, is_fir) in [("FIR", true), ("EQ ", false)] {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(kind).monospace());
                                let slot = if is_fir { &mut out.fir } else { &mut out.eq };
                                match slot.as_ref() {
                                    Some(p) => {
                                        ui.label(RichText::new(short(p)).strong()).on_hover_text(p.as_str());
                                    }
                                    None => {
                                        ui.label(RichText::new(if is_fir { "aucun filtre FIR" } else { "aucun EQ" }).color(EFFACE));
                                    }
                                }
                                let title = if is_fir { "Filtre FIR (rePhase, REW…)" } else { "Filtres REW ou config Equalizer APO" };
                                if ui.button("Choisir…").clicked() {
                                    if let Some(p) = pick(title, slot.as_ref()) {
                                        *slot = Some(p);
                                        changed = true;
                                    }
                                }
                                if slot.is_some() && ui.small_button("×").on_hover_text("Retirer ce fichier").clicked() {
                                    *slot = None;
                                    changed = true;
                                }
                                if slot.is_some() {
                                    ui.add_space(8.0);
                                    ui.label("canal du fichier");
                                    if is_fir {
                                        changed |= ui.add(egui::DragValue::new(&mut out.fir_channel).range(1..=32)).changed();
                                    } else {
                                        let mut c = out.eq_channel.unwrap_or(out.channel);
                                        if ui.add(egui::DragValue::new(&mut c).range(1..=32)).changed() {
                                            out.eq_channel = Some(c);
                                            changed = true;
                                        }
                                    }
                                }
                            });
                        }
                        for l in &view.lines {
                            ui.label(RichText::new(l).small().color(DISCRET));
                        }
                        for p in &view.problems {
                            ui.label(RichText::new(format!("⚠ {p}")).small().color(AMBER));
                        }
                        if let Some(s) = &live {
                            if view.has_filters && !s.corrected.contains(&out.channel) {
                                ui.label(
                                    RichText::new(format!("Relance la lecture dans {} pour activer cette sortie", s.host))
                                        .small()
                                        .color(AMBER),
                                );
                            }
                        }
                    });
                    rects.push(resp.response.rect);
                }
                self.card_rects = rects;
                if let Some(i) = remove {
                    self.cfg.outputs.remove(i);
                    changed = true;
                }
                if ui.button("+ Ajouter une sortie").clicked() {
                    let next = self.cfg.outputs.iter().map(|o| o.channel).max().unwrap_or(0) + 1;
                    self.cfg.outputs.push(OutputConfig::new(next));
                    changed = true;
                }
                if changed {
                    self.touch();
                }
                if let Err(e) = config::validate(&self.cfg) {
                    ui.label(RichText::new(format!("⚠ {e}")).color(RED));
                }

                // ── Courbe ──
                theme::section(ui, &format!("Courbe de correction ({} Hz)", analysis::group(self.rate() as usize)), "");
                type Curve = (String, Color32, Vec<[f64; 2]>, Vec<Vec<[f64; 2]>>);
                let curves: Vec<Curve> = (0..self.cfg.outputs.len())
                    .filter_map(|i| {
                        let o = self.cfg.outputs[i].clone();
                        let v = self.view(&o);
                        (!v.curve.is_empty())
                            .then(|| (format!("Sortie {}", o.channel), PALETTE[i % PALETTE.len()], v.curve, v.phase))
                    })
                    .collect();
                ui.label(
                    RichText::new("trait plein : niveau (dB, à gauche) · pointillés : phase corrigée, retard du filtre retiré (degrés, à droite)")
                        .small()
                        .weak(),
                );
                // La phase partage l'axe vertical : 10° par unité, donc ±180° ↔ ±18.
                Plot::new("curve")
                    .height(300.0)
                    .legend(Legend::default())
                    .allow_drag(false)
                    .allow_zoom(false)
                    .allow_scroll(false)
                    .allow_boxed_zoom(false)
                    .include_x(1.0)
                    .include_x(24_000f64.log10())
                    .include_y(-18.0)
                    .include_y(18.0)
                    .x_axis_formatter(|mark, _range| {
                        let f = 10f64.powf(mark.value);
                        if f >= 10_000.0 {
                            format!("{:.0}k", f / 1000.0)
                        } else if f >= 1000.0 {
                            format!("{:.1}k", f / 1000.0)
                        } else {
                            format!("{f:.0}")
                        }
                    })
                    .custom_y_axes(vec![
                        AxisHints::new_y().formatter(|mark, _range| format!("{:+.0} dB", mark.value)),
                        AxisHints::new_y()
                            .placement(HPlacement::Right)
                            .formatter(|mark, _range| format!("{:+.0}°", mark.value * 10.0)),
                    ])
                    .label_formatter(|name, v| {
                        if name.ends_with("phase") {
                            format!("{name}\n{:.0} Hz  {:+.0}°", 10f64.powf(v.x), v.y * 10.0)
                        } else {
                            format!("{name}\n{:.0} Hz  {:+.1} dB", 10f64.powf(v.x), v.y)
                        }
                    })
                    .show(ui, |plot| {
                        for (name, color, pts, phase) in curves {
                            plot.line(Line::new(PlotPoints::from(pts)).name(&name).color(color).width(2.0_f32));
                            for seg in phase {
                                let pts: Vec<[f64; 2]> = seg.iter().map(|p| [p[0], p[1] / 10.0]).collect();
                                plot.line(
                                    Line::new(PlotPoints::from(pts))
                                        .name(format!("{name} phase"))
                                        .color(color)
                                        .width(1.5_f32)
                                        .style(LineStyle::dotted_dense()),
                                );
                            }
                        }
                    });

                // ── Journal ──
                ui.add_space(8.0);
                egui::CollapsingHeader::new("Journal du pilote").default_open(false).show(ui, |ui| {
                    for l in &self.log_tail {
                        ui.label(RichText::new(l).small().monospace());
                    }
                });
            });
        });

        if ctx.input(|i| !i.raw.hovered_files.is_empty()) {
            egui::Area::new(egui::Id::new("drop_hint")).anchor(egui::Align2::CENTER_BOTTOM, [0.0, -40.0]).show(ctx, |ui| {
                ui.label(RichText::new("Dépose le fichier sur la sortie voulue").font(egui::FontId::new(17.0, strong())).color(FOND).background_color(ENCRE));
            });
        }

        self.autosave();
    }
}
