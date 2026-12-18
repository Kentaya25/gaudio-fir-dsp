//! DLL COM du pilote « Gaudio FIR DSP ».
//!
//! Installation (administrateur) : l'installateur, ou `regsvr32 firdsp_asio.dll` ; désinstallation : `regsvr32 /u`.
//! Aucune signature Microsoft n'est nécessaire : un pilote ASIO est une DLL ordinaire chargée par le logiciel audio.

#![cfg(all(windows, target_arch = "x86_64"))]

pub mod apo;
pub mod config;
pub mod integration;
pub mod log;
pub mod plan;
mod proxy;

use std::ffi::c_void;
use std::sync::atomic::Ordering;

use firdsp_asio_sys::registry::{delete_tree, RegKey, HKEY_LOCAL_MACHINE};
use firdsp_asio_sys::{Guid, FIRDSP_ASIO_CLSID, FIRDSP_ASIO_LEGACY_NAME, FIRDSP_ASIO_NAME, IID_ICLASSFACTORY, IID_IUNKNOWN};

const S_OK: i32 = 0;
const S_FALSE: i32 = 1;
const E_NOINTERFACE: i32 = 0x8000_4002u32 as i32;
const E_POINTER: i32 = 0x8000_4003u32 as i32;
const E_OUTOFMEMORY: i32 = 0x8007_000Eu32 as i32;
const CLASS_E_NOAGGREGATION: i32 = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: i32 = 0x8004_0111u32 as i32;
const SELFREG_E_CLASS: i32 = 0x8004_0201u32 as i32;

// ───────────────────────── Fabrique de classe COM ─────────────────────────

#[repr(C)]
struct ClassFactory {
    vtbl: *const ClassFactoryVtbl,
}

#[repr(C)]
struct ClassFactoryVtbl {
    query_interface: unsafe extern "system" fn(*mut ClassFactory, *const Guid, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut ClassFactory) -> u32,
    release: unsafe extern "system" fn(*mut ClassFactory) -> u32,
    create_instance: unsafe extern "system" fn(*mut ClassFactory, *mut c_void, *const Guid, *mut *mut c_void) -> i32,
    lock_server: unsafe extern "system" fn(*mut ClassFactory, i32) -> i32,
}

struct SyncFactory(ClassFactory);
unsafe impl Sync for SyncFactory {}

static FACTORY_VTBL: ClassFactoryVtbl =
    ClassFactoryVtbl { query_interface: cf_query_interface, add_ref: cf_add_ref, release: cf_release, create_instance, lock_server };
static FACTORY: SyncFactory = SyncFactory(ClassFactory { vtbl: &FACTORY_VTBL });

static APO_FACTORY_VTBL: ClassFactoryVtbl = ClassFactoryVtbl {
    query_interface: cf_query_interface,
    add_ref: cf_add_ref,
    release: cf_release,
    create_instance: create_apo_instance,
    lock_server,
};
static APO_FACTORY: SyncFactory = SyncFactory(ClassFactory { vtbl: &APO_FACTORY_VTBL });

unsafe extern "system" fn create_apo_instance(_: *mut ClassFactory, outer: *mut c_void, iid: *const Guid, ppv: *mut *mut c_void) -> i32 {
    if ppv.is_null() {
        return E_POINTER;
    }
    // Le moteur audio agrège ses modules : l'objet extérieur est accepté.
    apo::create_instance(outer, iid, ppv)
}

unsafe extern "system" fn cf_query_interface(this: *mut ClassFactory, iid: *const Guid, ppv: *mut *mut c_void) -> i32 {
    if ppv.is_null() {
        return E_POINTER;
    }
    if !iid.is_null() && (*iid == IID_IUNKNOWN || *iid == IID_ICLASSFACTORY) {
        *ppv = this as *mut c_void;
        S_OK
    } else {
        *ppv = std::ptr::null_mut();
        E_NOINTERFACE
    }
}

// La fabrique est statique : le comptage de références est inutile.
unsafe extern "system" fn cf_add_ref(_: *mut ClassFactory) -> u32 {
    2
}

unsafe extern "system" fn cf_release(_: *mut ClassFactory) -> u32 {
    1
}

unsafe extern "system" fn create_instance(_: *mut ClassFactory, outer: *mut c_void, iid: *const Guid, ppv: *mut *mut c_void) -> i32 {
    if ppv.is_null() {
        return E_POINTER;
    }
    *ppv = std::ptr::null_mut();
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    // Convention ASIO : l'hôte demande l'IID = CLSID du pilote.
    if iid.is_null() || !(*iid == FIRDSP_ASIO_CLSID || *iid == IID_IUNKNOWN) {
        return E_NOINTERFACE;
    }
    match std::panic::catch_unwind(proxy::create) {
        Ok(obj) => {
            *ppv = obj as *mut c_void;
            S_OK
        }
        Err(_) => E_OUTOFMEMORY,
    }
}

unsafe extern "system" fn lock_server(_: *mut ClassFactory, _: i32) -> i32 {
    S_OK
}

// ───────────────────────── Exports de la DLL ─────────────────────────

/// # Safety
/// Appelé par COM avec des pointeurs valides.
#[no_mangle]
pub unsafe extern "system" fn DllGetClassObject(clsid: *const Guid, iid: *const Guid, ppv: *mut *mut c_void) -> i32 {
    if ppv.is_null() {
        return E_POINTER;
    }
    *ppv = std::ptr::null_mut();
    if clsid.is_null() {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    let factory = if *clsid == FIRDSP_ASIO_CLSID {
        &FACTORY.0
    } else if *clsid == integration::FIRDSP_APO_CLSID {
        log::set_target(config::windows_dir(), "windows.log");
        &APO_FACTORY.0
    } else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    cf_query_interface(factory as *const ClassFactory as *mut ClassFactory, iid, ppv)
}

#[no_mangle]
pub extern "system" fn DllCanUnloadNow() -> i32 {
    if proxy::OBJECTS.load(Ordering::SeqCst) == 0 && apo::APO_OBJECTS.load(Ordering::SeqCst) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

#[link(name = "kernel32")]
extern "system" {
    fn GetModuleHandleExW(flags: u32, addr: *const u16, module: *mut *mut c_void) -> i32;
    fn GetModuleFileNameW(module: *mut c_void, buf: *mut u16, size: u32) -> u32;
}

pub fn own_dll_path() -> Option<String> {
    const FROM_ADDRESS: u32 = 0x4;
    const UNCHANGED_REFCOUNT: u32 = 0x2;
    unsafe {
        let mut module = std::ptr::null_mut();
        if GetModuleHandleExW(FROM_ADDRESS | UNCHANGED_REFCOUNT, DllCanUnloadNow as *const u16, &mut module) == 0 {
            return None;
        }
        let mut buf = vec![0u16; 32_768];
        let n = GetModuleFileNameW(module, buf.as_mut_ptr(), buf.len() as u32) as usize;
        (n > 0).then(|| String::from_utf16_lossy(&buf[..n]))
    }
}

/// Application FIR DSP installée à côté du pilote.
pub fn app_path() -> Option<std::path::PathBuf> {
    let dll = std::path::PathBuf::from(own_dll_path()?);
    let dir = dll.parent()?;
    ["Gaudio FIR DSP.exe", "FIR DSP.exe", "firdsp-app.exe"].iter().map(|n| dir.join(n)).find(|p| p.exists())
}

fn clsid_key() -> String {
    format!("SOFTWARE\\Classes\\CLSID\\{FIRDSP_ASIO_CLSID}")
}

fn asio_key() -> String {
    format!("SOFTWARE\\ASIO\\{FIRDSP_ASIO_NAME}")
}

fn register() -> Result<(), String> {
    let path = own_dll_path().ok_or("chemin de la DLL introuvable")?;
    register_driver(&path)
}

/// Déclare le pilote ASIO servi par la DLL `path` (administrateur). Retire l'ancien nom s'il existe.
pub fn register_driver(path: &str) -> Result<(), String> {
    delete_tree(HKEY_LOCAL_MACHINE, &format!("SOFTWARE\\ASIO\\{FIRDSP_ASIO_LEGACY_NAME}"));
    let err = |e: i32| format!("écriture du registre refusée (code {e}) : lance en administrateur");
    let k = RegKey::create(HKEY_LOCAL_MACHINE, &clsid_key()).map_err(err)?;
    k.set_string(None, FIRDSP_ASIO_NAME).map_err(err)?;
    let k = RegKey::create(HKEY_LOCAL_MACHINE, &format!("{}\\InprocServer32", clsid_key())).map_err(err)?;
    k.set_string(None, &path).map_err(err)?;
    k.set_string(Some("ThreadingModel"), "Apartment").map_err(err)?;
    let k = RegKey::create(HKEY_LOCAL_MACHINE, &asio_key()).map_err(err)?;
    k.set_string(Some("CLSID"), &FIRDSP_ASIO_CLSID.to_string()).map_err(err)?;
    k.set_string(Some("Description"), FIRDSP_ASIO_NAME).map_err(err)?;
    log::log(&format!("pilote enregistré : {path}"));
    Ok(())
}

#[no_mangle]
pub extern "system" fn DllRegisterServer() -> i32 {
    match register() {
        Ok(()) => S_OK,
        Err(e) => {
            log::log(&format!("échec de l'enregistrement : {e}"));
            SELFREG_E_CLASS
        }
    }
}

#[no_mangle]
pub extern "system" fn DllUnregisterServer() -> i32 {
    delete_tree(HKEY_LOCAL_MACHINE, &asio_key());
    delete_tree(HKEY_LOCAL_MACHINE, &clsid_key());
    unregister_driver();
    S_OK
}

/// Retire la déclaration du pilote ASIO (administrateur).
pub fn unregister_driver() {
    delete_tree(HKEY_LOCAL_MACHINE, &format!("SOFTWARE\\ASIO\\{FIRDSP_ASIO_LEGACY_NAME}"));
    delete_tree(HKEY_LOCAL_MACHINE, &asio_key());
    delete_tree(HKEY_LOCAL_MACHINE, &clsid_key());
    log::log("pilote désenregistré");
}
