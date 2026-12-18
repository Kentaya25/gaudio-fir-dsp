//! Intégration « sans rien rebrancher » :
//!
//! * **ASIO** : l'entrée ASIO de la carte (ex. « Orion Studio Synergy Core ») est redirigée vers FIR DSP.
//!   Les logiciels gardent la carte sélectionnée ; FIR DSP ouvre ensuite le vrai pilote grâce à
//!   l'identifiant d'origine, mémorisé dans `HKLM\SOFTWARE\FIR DSP\AsioHook`.
//! * **Windows** : le module de traitement (APO) est ajouté sur une sortie Windows de la carte
//!   (ex. « Playback 3/4 ») ; les valeurs d'origine de la sortie sont sauvegardées pour tout remettre en état.
//!
//! Toutes les écritures demandent les droits administrateur (lancées par l'application via l'UAC).

use std::path::PathBuf;

use firdsp_asio_sys::registry::{
    find_asio_driver, RegKey, HKEY_LOCAL_MACHINE, REG_TYPE_SZ,
};
use firdsp_asio_sys::{Guid, FIRDSP_ASIO_CLSID};

use crate::log::log;

const HOOK_KEY: &str = "SOFTWARE\\FIR DSP\\AsioHook";
const WIN_KEY: &str = "SOFTWARE\\FIR DSP\\Windows";
const RENDER: &str = "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\MMDevices\\Audio\\Render";

/// CLSID du module de traitement du son Windows (APO), servi par la même DLL que le pilote ASIO.
pub const FIRDSP_APO_CLSID: Guid = Guid::from_u128(0x3B8F5D21_7C4A_4E9B_8F2D_1A6C9E7B5D30);

fn err(what: &str) -> impl Fn(i32) -> String + '_ {
    move |e| format!("{what} : accès refusé (code {e}), droits administrateur nécessaires")
}

// ───────────────────────── ASIO ─────────────────────────

#[derive(Debug, Clone, PartialEq)]
pub enum AsioHook {
    /// Aucune redirection.
    Off,
    /// L'entrée `driver` passe par FIR DSP.
    On { driver: String, original: Guid },
    /// Redirection enregistrée mais l'entrée a été réécrite (souvent par une mise à jour du pilote de la carte).
    Lost { driver: String },
}

pub fn asio_hook() -> AsioHook {
    let Some(k) = RegKey::open(HKEY_LOCAL_MACHINE, HOOK_KEY) else { return AsioHook::Off };
    let (Some(driver), Some(original)) = (k.get_string(Some("Driver")), k.get_string(Some("OriginalClsid")).and_then(|s| Guid::parse(&s)))
    else {
        return AsioHook::Off;
    };
    match find_asio_driver(&driver).and_then(|e| e.clsid) {
        Some(c) if c == FIRDSP_ASIO_CLSID => AsioHook::On { driver, original },
        _ => AsioHook::Lost { driver },
    }
}

/// CLSID du vrai pilote nommé `name`, même si son entrée est redirigée vers FIR DSP.
pub fn real_asio_clsid(name: &str) -> Result<Guid, String> {
    let entry = find_asio_driver(name).ok_or_else(|| format!("pilote ASIO « {name} » introuvable"))?;
    let clsid = entry.clsid.ok_or_else(|| format!("pilote ASIO « {name} » mal enregistré"))?;
    if clsid != FIRDSP_ASIO_CLSID {
        return Ok(clsid);
    }
    match asio_hook() {
        AsioHook::On { driver, original } if driver.eq_ignore_ascii_case(name) => Ok(original),
        _ => Err(format!("« {name} » pointe vers FIR DSP mais l'identifiant d'origine est perdu : réinstalle le pilote de la carte")),
    }
}

/// Nom à annoncer aux logiciels : celui de la carte quand son entrée est redirigée.
pub fn hooked_driver_name() -> Option<String> {
    match asio_hook() {
        AsioHook::On { driver, .. } => Some(driver),
        _ => None,
    }
}

pub fn hook_asio(name: &str) -> Result<(), String> {
    let entry = find_asio_driver(name).ok_or_else(|| format!("pilote ASIO « {name} » introuvable"))?;
    let clsid = entry.clsid.ok_or_else(|| format!("pilote ASIO « {name} » mal enregistré"))?;
    if clsid == FIRDSP_ASIO_CLSID {
        return Ok(()); // déjà fait
    }
    // Une seule carte à la fois : on libère l'éventuelle précédente.
    if let AsioHook::On { driver, .. } = asio_hook() {
        if !driver.eq_ignore_ascii_case(name) {
            unhook_asio()?;
        }
    }
    let k = RegKey::create(HKEY_LOCAL_MACHINE, HOOK_KEY).map_err(err("sauvegarde"))?;
    k.set_string(Some("Driver"), &entry.name).map_err(err("sauvegarde"))?;
    k.set_string(Some("OriginalClsid"), &clsid.to_string()).map_err(err("sauvegarde"))?;
    let e = RegKey::create(HKEY_LOCAL_MACHINE, &format!("SOFTWARE\\ASIO\\{}", entry.name)).map_err(err("entrée ASIO"))?;
    e.set_string(Some("CLSID"), &FIRDSP_ASIO_CLSID.to_string()).map_err(err("entrée ASIO"))?;
    log(&format!("ASIO : « {} » passe désormais par FIR DSP (d'origine {clsid})", entry.name));
    Ok(())
}

pub fn unhook_asio() -> Result<(), String> {
    let Some(k) = RegKey::open(HKEY_LOCAL_MACHINE, HOOK_KEY) else { return Ok(()) };
    let driver = k.get_string(Some("Driver"));
    let original = k.get_string(Some("OriginalClsid"));
    drop(k);
    if let (Some(driver), Some(original)) = (driver, original) {
        if find_asio_driver(&driver).and_then(|e| e.clsid) == Some(FIRDSP_ASIO_CLSID) {
            let e = RegKey::create(HKEY_LOCAL_MACHINE, &format!("SOFTWARE\\ASIO\\{driver}")).map_err(err("entrée ASIO"))?;
            e.set_string(Some("CLSID"), &original).map_err(err("entrée ASIO"))?;
        }
        log(&format!("ASIO : « {driver} » rendu à son pilote d'origine"));
    }
    firdsp_asio_sys::registry::delete_tree(HKEY_LOCAL_MACHINE, HOOK_KEY);
    Ok(())
}

// ───────────────────────── Son Windows ─────────────────────────

/// Sortie audio Windows active.
#[derive(Debug, Clone)]
pub struct Endpoint {
    pub id: String,
    /// Ex. « Orion Studio Synergy Core USB Audio Driver Playback 3/4 ».
    pub name: String,
    /// Première sortie de la carte couverte (3 pour « Playback 3/4 »), si le nom l'indique.
    pub first_channel: Option<u32>,
}

const PKEY_DEVICE_DESC: &str = "{a45c254e-df1c-4efd-8020-67d146a850e0},2";
const FX_EFX: &str = "{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},7";
const FX_EFX_MODES: &str = "{d3993a3f-99c2-4402-b5ec-a92a0367664b},7";
const FX_DISABLE_SYSFX: &str = "{1da5d803-d492-4edd-8c23-e0c0ffee7f0e},5";
const MODE_DEFAULT: &str = "{C18E2F7E-933D-4965-B7D1-1EEF228D2AF3}";
/// Valeurs de la sortie modifiées à l'installation (sauvegardées puis restaurées).
const TOUCHED: [&str; 3] = [FX_EFX, FX_EFX_MODES, FX_DISABLE_SYSFX];

/// « … Playback 3/4 » → 3.
pub fn first_channel_of(name: &str) -> Option<u32> {
    channel_range(name).map(|r| r.0)
}

/// « … Playback 3/4 » → (3, 4) : sorties de la carte couvertes par la sortie Windows.
pub fn channel_range(name: &str) -> Option<(u32, u32)> {
    let after = name.rsplit_once("Playback ")?.1;
    let (a, b) = after.split_once('/')?;
    let a: u32 = a.trim().parse().ok()?;
    let b: u32 = b.trim().split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()?;
    (b > a).then_some((a, b))
}

pub fn render_endpoints() -> Vec<Endpoint> {
    let Some(root) = RegKey::open(HKEY_LOCAL_MACHINE, RENDER) else { return Vec::new() };
    root.subkeys()
        .into_iter()
        .filter_map(|id| {
            let k = RegKey::open(HKEY_LOCAL_MACHINE, &format!("{RENDER}\\{id}"))?;
            // 1 = DEVICE_STATE_ACTIVE
            if k.get_dword("DeviceState") != Some(1) {
                return None;
            }
            let props = RegKey::open(HKEY_LOCAL_MACHINE, &format!("{RENDER}\\{id}\\Properties"))?;
            let name = props.get_string(Some(PKEY_DEVICE_DESC))?;
            Some(Endpoint { first_channel: first_channel_of(&name), id, name })
        })
        .collect()
}

/// Sortie Windows sur laquelle le module est installé, avec sa première sortie de carte.
#[derive(Debug, Clone)]
pub struct WindowsInstall {
    pub endpoint_id: String,
    pub name: String,
    pub first_channel: u32,
    /// Le module est toujours déclaré sur la sortie (une mise à jour du pilote peut l'avoir effacé).
    pub intact: bool,
}

pub fn windows_install() -> Option<WindowsInstall> {
    let k = RegKey::open(HKEY_LOCAL_MACHINE, WIN_KEY)?;
    let endpoint_id = k.get_string(Some("Endpoint"))?;
    let name = k.get_string(Some("Name")).unwrap_or_default();
    let first_channel = k.get_dword("FirstChannel").unwrap_or(1);
    let fx = RegKey::open(HKEY_LOCAL_MACHINE, &format!("{RENDER}\\{endpoint_id}\\FxProperties"));
    let ours = FIRDSP_APO_CLSID.to_string();
    let intact = fx.is_some_and(|f| {
        f.get_string(Some(FX_EFX)).is_some_and(|s| s.eq_ignore_ascii_case(&ours)) && f.get_dword(FX_DISABLE_SYSFX) != Some(1)
    });
    Some(WindowsInstall { endpoint_id, name, first_channel, intact })
}

/// Déclare le module (classe COM + registre du moteur audio). `dll` = chemin de firdsp_asio.dll.
fn register_apo_class(dll: &str) -> Result<(), String> {
    let clsid = FIRDSP_APO_CLSID.to_string();
    let base = format!("SOFTWARE\\Classes\\CLSID\\{clsid}");
    let k = RegKey::create(HKEY_LOCAL_MACHINE, &base).map_err(err("classe COM"))?;
    k.set_string(None, "Gaudio FIR DSP (son Windows)").map_err(err("classe COM"))?;
    let k = RegKey::create(HKEY_LOCAL_MACHINE, &format!("{base}\\InprocServer32")).map_err(err("classe COM"))?;
    k.set_string(None, dll).map_err(err("classe COM"))?;
    k.set_string(Some("ThreadingModel"), "Both").map_err(err("classe COM"))?;

    let a = RegKey::create(HKEY_LOCAL_MACHINE, &format!("SOFTWARE\\Classes\\AudioEngine\\AudioProcessingObjects\\{clsid}"))
        .map_err(err("moteur audio"))?;
    let e = err("moteur audio");
    a.set_string(Some("FriendlyName"), "Gaudio FIR DSP").map_err(&e)?;
    a.set_string(Some("Copyright"), "Gaudio FIR DSP, GPL-3.0").map_err(&e)?;
    a.set_dword("MajorVersion", 1).map_err(&e)?;
    a.set_dword("MinorVersion", 0).map_err(&e)?;
    a.set_dword("Flags", crate::apo::APO_FLAGS).map_err(&e)?;
    a.set_dword("MinInputConnections", 1).map_err(&e)?;
    a.set_dword("MaxInputConnections", 1).map_err(&e)?;
    a.set_dword("MinOutputConnections", 1).map_err(&e)?;
    a.set_dword("MaxOutputConnections", 1).map_err(&e)?;
    a.set_dword("MaxInstances", 0xFFFF_FFFF).map_err(&e)?;
    a.set_dword("NumAPOInterfaces", 1).map_err(&e)?;
    a.set_string(Some("APOInterface0"), &crate::apo::IID_IAUDIOPROCESSINGOBJECT.to_string()).map_err(&e)?;
    Ok(())
}

fn unregister_apo_class() {
    let clsid = FIRDSP_APO_CLSID.to_string();
    firdsp_asio_sys::registry::delete_tree(HKEY_LOCAL_MACHINE, &format!("SOFTWARE\\Classes\\CLSID\\{clsid}"));
    firdsp_asio_sys::registry::delete_tree(
        HKEY_LOCAL_MACHINE,
        &format!("SOFTWARE\\Classes\\AudioEngine\\AudioProcessingObjects\\{clsid}"),
    );
}

/// Dossier commun lisible par le service audio de Windows : `%ProgramData%\FIR DSP`,
/// avec les droits pour l'utilisateur (écriture des réglages) et le service audio (lecture, état).
fn prepare_shared_dir() -> Result<PathBuf, String> {
    let dir = crate::config::windows_dir();
    std::fs::create_dir_all(dir.join("filtres")).map_err(|e| format!("{} : {e}", dir.display()))?;
    // *S-1-5-32-545 = Utilisateurs, *S-1-5-19 = SERVICE LOCAL (compte du moteur audio, audiodg.exe).
    let out = std::process::Command::new("icacls")
        .arg(&dir)
        .args(["/grant", "*S-1-5-32-545:(OI)(CI)M", "/grant", "*S-1-5-19:(OI)(CI)M", "/T", "/Q"])
        .output()
        .map_err(|e| format!("icacls : {e}"))?;
    if !out.status.success() {
        return Err(format!("droits du dossier {} : {}", dir.display(), String::from_utf8_lossy(&out.stderr)));
    }
    Ok(dir)
}

pub fn install_windows(endpoint_id: &str, dll: &str) -> Result<(), String> {
    let ep = render_endpoints()
        .into_iter()
        .find(|e| e.id.eq_ignore_ascii_case(endpoint_id))
        .ok_or_else(|| format!("sortie Windows {endpoint_id} introuvable ou inactive"))?;
    // Une seule sortie à la fois.
    if let Some(prev) = windows_install() {
        if !prev.endpoint_id.eq_ignore_ascii_case(&ep.id) {
            uninstall_windows()?;
        }
    }
    prepare_shared_dir()?;
    register_apo_class(dll)?;

    let fx_path = format!("{RENDER}\\{}\\FxProperties", ep.id);
    let fx = RegKey::open_values_rw(HKEY_LOCAL_MACHINE, &fx_path).map_err(err("réglages de la sortie"))?;
    let w = RegKey::create(HKEY_LOCAL_MACHINE, WIN_KEY).map_err(err("sauvegarde"))?;
    let backup = RegKey::create(HKEY_LOCAL_MACHINE, &format!("{WIN_KEY}\\Backup")).map_err(err("sauvegarde"))?;
    let already = windows_install().is_some_and(|i| i.endpoint_id.eq_ignore_ascii_case(&ep.id));
    if !already {
        // Sauvegarde des valeurs d'origine (absente = « - »), une seule fois.
        for name in TOUCHED {
            match fx.get_raw(name) {
                Some((ty, data)) => backup.set_raw(name, ty, &data).map_err(err("sauvegarde"))?,
                None => backup.set_string(Some(name), "-").map_err(err("sauvegarde"))?,
            }
        }
    }
    w.set_string(Some("Endpoint"), &ep.id).map_err(err("sauvegarde"))?;
    w.set_string(Some("Name"), &ep.name).map_err(err("sauvegarde"))?;
    w.set_dword("FirstChannel", ep.first_channel.unwrap_or(1)).map_err(err("sauvegarde"))?;

    // Effet de sortie (EFX) : un seul traitement après le mélange de tous les sons Windows.
    let e = err("réglages de la sortie");
    fx.set_string(Some(FX_EFX), &FIRDSP_APO_CLSID.to_string()).map_err(&e)?;
    fx.set_multi_sz(FX_EFX_MODES, &[MODE_DEFAULT]).map_err(&e)?;
    // Les « améliorations audio » de la sortie doivent être actives pour que Windows charge le module.
    fx.set_dword(FX_DISABLE_SYSFX, 0).map_err(&e)?;
    log(&format!("son Windows : module installé sur « {} »", ep.name));
    restart_audio_service()
}

/// Après une mise à jour : fait pointer le module du son Windows vers la nouvelle DLL, s'il est installé.
pub fn refresh_windows_dll(dll: &str) -> Result<(), String> {
    if windows_install().is_none() {
        return Ok(());
    }
    register_apo_class(dll)?;
    restart_audio_service()
}

pub fn uninstall_windows() -> Result<(), String> {
    let Some(inst) = windows_install() else {
        unregister_apo_class();
        return Ok(());
    };
    let fx_path = format!("{RENDER}\\{}\\FxProperties", inst.endpoint_id);
    if let Ok(fx) = RegKey::open_values_rw(HKEY_LOCAL_MACHINE, &fx_path) {
        let backup = RegKey::open(HKEY_LOCAL_MACHINE, &format!("{WIN_KEY}\\Backup"));
        for name in TOUCHED {
            match backup.as_ref().and_then(|b| b.get_raw(name)) {
                Some((REG_TYPE_SZ, d)) if d.len() <= 4 && String::from_utf16_lossy(&utf16(&d)).trim_end_matches('\0') == "-" => {
                    fx.delete_value(name).map_err(err("réglages de la sortie"))?
                }
                Some((ty, d)) => fx.set_raw(name, ty, &d).map_err(err("réglages de la sortie"))?,
                // Pas de sauvegarde : on retire au moins notre module.
                None if name == FX_EFX || name == FX_EFX_MODES => fx.delete_value(name).map_err(err("réglages de la sortie"))?,
                None => {}
            }
        }
    }
    firdsp_asio_sys::registry::delete_tree(HKEY_LOCAL_MACHINE, WIN_KEY);
    unregister_apo_class();
    log(&format!("son Windows : module retiré de « {} »", inst.name));
    restart_audio_service()
}

fn utf16(b: &[u8]) -> Vec<u16> {
    b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect()
}

/// Redémarre le service audio de Windows pour qu'il recharge les effets de la sortie (coupure d'une seconde).
fn restart_audio_service() -> Result<(), String> {
    let out = std::process::Command::new("powershell")
        .args(["-NoProfile", "-Command", "Restart-Service -Name Audiosrv -Force"])
        .output()
        .map_err(|e| format!("redémarrage du service audio : {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!("redémarrage du service audio : {}", String::from_utf8_lossy(&out.stderr).trim()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_from_endpoint_name() {
        assert_eq!(first_channel_of("Orion Studio Synergy Core USB Audio Driver Playback 3/4"), Some(3));
        assert_eq!(first_channel_of("Orion Studio Synergy Core USB Audio Driver Playback 1/2"), Some(1));
        assert_eq!(first_channel_of("Haut-parleurs (Realtek)"), None);
    }
}
