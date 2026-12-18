//! Installateur de Gaudio FIR DSP : un seul exe qui contient l'application, l'outil `firdsp` et la DLL.
//!
//! * Installation (administrateur) : copie dans `C:\Program Files\Gaudio FIR DSP`, déclare le pilote,
//!   met à jour l'effet du son Windows s'il était déjà installé, raccourci dans le menu Démarrer,
//!   entrée dans « Applications installées » de Windows. Reprend une ancienne installation « FIR DSP ».
//! * Désinstallation (`--uninstall`, lancée depuis les Paramètres de Windows) : rend l'entrée ASIO de la carte
//!   à son pilote, retire l'effet du son Windows, efface les fichiers. Les réglages de l'utilisateur restent.
//!
//! Rien n'est branché sur la carte pendant l'installation : c'est l'utilisateur qui le fait depuis l'appli.
//! Compilation : `packaging\construire.ps1` (les fichiers embarqués doivent être compilés avant).

#![windows_subsystem = "windows"]

use std::ffi::c_void;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use firdsp_asio::integration;
use firdsp_asio_sys::registry::{delete_tree, RegKey, HKEY_LOCAL_MACHINE};

const NAME: &str = "Gaudio FIR DSP";
const VERSION: &str = env!("CARGO_PKG_VERSION");
const APP_EXE: &str = "Gaudio FIR DSP.exe";
const UNINSTALLER: &str = "Désinstaller.exe";
const UNINSTALL_KEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\Gaudio FIR DSP";
/// Ancien dossier d'installation (avant la version 0.2), repris puis effacé.
const LEGACY_DIR: &str = r"C:\Program Files\FIR DSP";
const LEGACY_EXES: [&str; 2] = ["FIR DSP.exe", "firdsp-app.exe"];

const FILES: [(&str, &[u8]); 4] = [
    (APP_EXE, include_bytes!(concat!(env!("FIRDSP_PAYLOAD"), "/firdsp-app.exe"))),
    ("firdsp.exe", include_bytes!(concat!(env!("FIRDSP_PAYLOAD"), "/firdsp.exe"))),
    ("firdsp_asio.dll", include_bytes!(concat!(env!("FIRDSP_PAYLOAD"), "/firdsp_asio.dll"))),
    ("LICENSE.txt", include_bytes!("../../../LICENSE")),
];

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const MB_OK: u32 = 0x0;
const MB_YESNO: u32 = 0x4;
const MB_ICONINFORMATION: u32 = 0x40;
const MB_ICONWARNING: u32 = 0x30;
const MB_ICONQUESTION: u32 = 0x20;
const IDYES: i32 = 6;
const MOVEFILE_DELAY_UNTIL_REBOOT: u32 = 0x4;

#[link(name = "user32")]
extern "system" {
    fn MessageBoxW(hwnd: *mut c_void, text: *const u16, caption: *const u16, flags: u32) -> i32;
}
#[link(name = "shell32")]
extern "system" {
    fn IsUserAnAdmin() -> i32;
    fn ShellExecuteW(hwnd: *mut c_void, op: *const u16, file: *const u16, params: *const u16, dir: *const u16, show: i32) -> isize;
}
#[link(name = "kernel32")]
extern "system" {
    fn MoveFileExW(from: *const u16, to: *const u16, flags: u32) -> i32;
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn message(text: &str, flags: u32) -> i32 {
    unsafe { MessageBoxW(std::ptr::null_mut(), wide(text).as_ptr(), wide(NAME).as_ptr(), flags) }
}

fn ask(text: &str) -> bool {
    message(text, MB_YESNO | MB_ICONQUESTION) == IDYES
}

fn main() {
    let uninstall = std::env::args().any(|a| a == "--uninstall");
    if unsafe { IsUserAnAdmin() } == 0 {
        relaunch_as_admin(uninstall);
        return;
    }
    let result = if uninstall { uninstall_all() } else { install() };
    if let Err(e) = result {
        message(&format!("L'opération n'a pas abouti :\n\n{e}"), MB_OK | MB_ICONWARNING);
    }
}

/// Relance l'installateur en administrateur (fenêtre de contrôle de compte de Windows).
fn relaunch_as_admin(uninstall: bool) {
    let exe = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_default();
    let params = if uninstall { "--uninstall" } else { "" };
    let r = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            wide("runas").as_ptr(),
            wide(&exe).as_ptr(),
            wide(params).as_ptr(),
            std::ptr::null(),
            1,
        )
    };
    if r <= 32 {
        message(
            "L'installation a besoin des droits administrateur : le pilote audio se déclare pour tout l'ordinateur.\n\nRelance l'installateur et accepte la demande de Windows.",
            MB_OK | MB_ICONINFORMATION,
        );
    }
}

fn program_files() -> PathBuf {
    std::env::var_os("ProgramW6432")
        .or_else(|| std::env::var_os("ProgramFiles"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Program Files"))
}

fn install_dir() -> PathBuf {
    program_files().join(NAME)
}

fn start_menu_link() -> PathBuf {
    let base = std::env::var_os("ProgramData").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
    base.join(r"Microsoft\Windows\Start Menu\Programs").join(format!("{NAME}.lnk"))
}

/// Ferme l'application si elle est ouverte (ses réglages sont déjà enregistrés).
fn close_app() {
    for exe in [APP_EXE].iter().chain(LEGACY_EXES.iter()) {
        let _ = Command::new("taskkill").args(["/F", "/IM", exe]).creation_flags(CREATE_NO_WINDOW).output();
    }
    std::thread::sleep(std::time::Duration::from_millis(500));
}

/// Écrit un fichier ; s'il est utilisé (DLL chargée par un logiciel audio), l'ancien est mis de côté
/// et effacé au prochain redémarrage. Renvoie `true` si un redémarrage finira le ménage.
fn put(path: &Path, data: &[u8]) -> Result<bool, String> {
    if std::fs::write(path, data).is_ok() {
        return Ok(false);
    }
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let aside = path.with_extension(format!("ancien-{stamp}"));
    std::fs::rename(path, &aside).map_err(|e| format!("{} est utilisé et ne peut pas être remplacé : {e}", path.display()))?;
    delete_at_reboot(&aside);
    std::fs::write(path, data).map_err(|e| format!("{} : {e}", path.display()))?;
    Ok(true)
}

fn delete_at_reboot(path: &Path) {
    unsafe {
        MoveFileExW(wide(&path.display().to_string()).as_ptr(), std::ptr::null(), MOVEFILE_DELAY_UNTIL_REBOOT);
    }
}

/// Efface un dossier ; ce qui est encore utilisé part au prochain redémarrage.
fn remove_dir(dir: &Path) -> bool {
    let mut later = false;
    if let Ok(entries) = std::fs::read_dir(dir) {
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                later |= remove_dir(&p);
            } else if std::fs::remove_file(&p).is_err() {
                delete_at_reboot(&p);
                later = true;
            }
        }
    }
    if std::fs::remove_dir(dir).is_err() {
        delete_at_reboot(dir);
        later = true;
    }
    later
}

fn shortcut(link: &Path, target: &Path) -> Result<(), String> {
    let ps = |s: &Path| s.display().to_string().replace('\'', "''");
    let script = format!(
        "$s=(New-Object -ComObject WScript.Shell).CreateShortcut('{}'); $s.TargetPath='{}'; $s.WorkingDirectory='{}'; $s.Description='Correction FIR et EQ de la carte son'; $s.Save()",
        ps(link),
        ps(target),
        ps(target.parent().unwrap_or(target)),
    );
    let out = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("raccourci : {e}"))?;
    out.status.success().then_some(()).ok_or_else(|| format!("raccourci : {}", String::from_utf8_lossy(&out.stderr).trim()))
}

fn install() -> Result<(), String> {
    let dir = install_dir();
    let upgrade = dir.join(APP_EXE).exists() || Path::new(LEGACY_DIR).exists();
    let question = format!(
        "{} Gaudio FIR DSP {VERSION} dans {} ?\n\n\
         L'installation ne touche pas à ta carte son. Tu brancheras la correction depuis l'application, \
         quand tu le décides, et le bouton ON/OFF la coupe à tout moment.",
        if upgrade { "Mettre à jour" } else { "Installer" },
        dir.display()
    );
    if !ask(&question) {
        return Ok(());
    }
    close_app();
    std::fs::create_dir_all(&dir).map_err(|e| format!("{} : {e}", dir.display()))?;
    let mut reboot = false;
    for (name, data) in FILES {
        reboot |= put(&dir.join(name), data)?;
    }
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let me_bytes = std::fs::read(&me).map_err(|e| e.to_string())?;
    reboot |= put(&dir.join(UNINSTALLER), &me_bytes)?;

    // Pilote ASIO et, s'il était installé, effet du son Windows : vers la nouvelle DLL.
    let dll = dir.join("firdsp_asio.dll").display().to_string();
    firdsp_asio::register_driver(&dll)?;
    integration::refresh_windows_dll(&dll)?;

    // Ancienne installation « FIR DSP » : tout a été repris, on efface.
    let legacy = Path::new(LEGACY_DIR);
    if legacy.exists() && legacy != dir {
        reboot |= remove_dir(legacy);
        if let Some(appdata) = std::env::var_os("APPDATA") {
            let _ = std::fs::remove_file(PathBuf::from(appdata).join(r"Microsoft\Windows\Start Menu\Programs\FIR DSP.lnk"));
        }
    }

    let app = dir.join(APP_EXE);
    shortcut(&start_menu_link(), &app)?;
    register_uninstall(&dir, &app)?;

    let mut done = format!("Gaudio FIR DSP {VERSION} est installé.");
    if reboot {
        done += "\n\nUn ancien fichier était encore utilisé par un logiciel audio : il sera effacé au prochain redémarrage.";
    }
    if ask(&format!("{done}\n\nOuvrir l'application maintenant ?")) {
        // Par l'Explorateur : l'application s'ouvre sans les droits administrateur (le glisser-déposer marche).
        let _ = Command::new("explorer.exe").arg(&app).spawn();
    }
    Ok(())
}

fn register_uninstall(dir: &Path, app: &Path) -> Result<(), String> {
    let e = |c: i32| format!("entrée « Applications installées » : code {c}");
    let k = RegKey::create(HKEY_LOCAL_MACHINE, UNINSTALL_KEY).map_err(e)?;
    let size_kb: u64 = FILES.iter().map(|f| f.1.len() as u64).sum::<u64>() / 1024 * 2;
    let uninstall = format!("\"{}\" --uninstall", dir.join(UNINSTALLER).display());
    for (name, value) in [
        ("DisplayName", NAME.to_owned()),
        ("DisplayVersion", VERSION.to_owned()),
        ("Publisher", "Gaudio".to_owned()),
        ("DisplayIcon", app.display().to_string()),
        ("InstallLocation", dir.display().to_string()),
        ("UninstallString", uninstall),
        ("URLInfoAbout", "https://gaudio.pro/outils.html".to_owned()),
        ("HelpLink", "https://github.com/Kentaya25/gaudio-fir-dsp".to_owned()),
    ] {
        k.set_string(Some(name), &value).map_err(e)?;
    }
    k.set_dword("NoModify", 1).map_err(e)?;
    k.set_dword("NoRepair", 1).map_err(e)?;
    k.set_dword("EstimatedSize", size_kb as u32).map_err(e)?;
    Ok(())
}

fn uninstall_all() -> Result<(), String> {
    if !ask(
        "Désinstaller Gaudio FIR DSP ?\n\n\
         L'entrée ASIO de ta carte retrouve son pilote d'origine et l'effet du son Windows est retiré \
         (le son coupe une seconde). Tes réglages sont gardés, pour une prochaine installation.",
    ) {
        return Ok(());
    }
    close_app();
    let mut problems = Vec::new();
    if let Err(e) = integration::unhook_asio() {
        problems.push(format!("Logiciels ASIO : {e}"));
    }
    if let Err(e) = integration::uninstall_windows() {
        problems.push(format!("Son Windows : {e}"));
    }
    firdsp_asio::unregister_driver();
    let _ = std::fs::remove_file(start_menu_link());
    delete_tree(HKEY_LOCAL_MACHINE, UNINSTALL_KEY);
    // Copie des filtres pour le service audio : régénérée par l'application, inutile une fois désinstallé.
    remove_dir(&firdsp_asio::config::windows_dir());

    // L'exe en cours ne peut pas s'effacer lui-même : un cmd détaché finit le travail.
    let dir = install_dir();
    for (name, _) in FILES {
        let p = dir.join(name);
        if p.exists() && std::fs::remove_file(&p).is_err() {
            delete_at_reboot(&p);
        }
    }
    let _ = Command::new("cmd")
        .raw_arg(format!("/c ping -n 3 127.0.0.1 >nul & rmdir /s /q \"{}\"", dir.display()))
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();

    if problems.is_empty() {
        message("Gaudio FIR DSP est désinstallé.", MB_OK | MB_ICONINFORMATION);
    } else {
        message(
            &format!("Gaudio FIR DSP est désinstallé, avec ces réserves :\n\n{}", problems.join("\n")),
            MB_OK | MB_ICONWARNING,
        );
    }
    Ok(())
}
