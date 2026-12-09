//! Chargement d'un pilote ASIO et accès typé à ses méthodes.

use std::ffi::{c_char, c_void};
use std::path::Path;

use crate::registry::find_asio_driver;
use crate::*;

/// Référence COM vers un pilote ASIO (libérée au `Drop`).
pub struct AsioDriver {
    ptr: *mut IAsio,
}

// Le pilote est appelé depuis le thread qui l'a créé ; le déplacer entre threads reste sûr tant
// qu'il n'est pas appelé en parallèle (garanti par `&mut self` / l'usage de l'hôte).
unsafe impl Send for AsioDriver {}

#[derive(Debug)]
pub enum LoadError {
    NotFound(String),
    NoClsid(String),
    Com(i32),
    Dll(String),
}

impl std::fmt::Display for LoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LoadError::NotFound(n) => write!(f, "pilote ASIO « {n} » introuvable dans le registre"),
            LoadError::NoClsid(n) => write!(f, "pilote ASIO « {n} » : CLSID absent ou illisible"),
            LoadError::Com(hr) => write!(f, "création de l'objet COM impossible (HRESULT 0x{:08X})", *hr as u32),
            LoadError::Dll(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for LoadError {}

#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryW(name: *const u16) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
}

#[repr(C)]
struct IClassFactory {
    vtbl: *const IClassFactoryVtbl,
}

#[repr(C)]
struct IClassFactoryVtbl {
    query_interface: unsafe extern "system" fn(*mut IClassFactory, *const Guid, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut IClassFactory) -> u32,
    release: unsafe extern "system" fn(*mut IClassFactory) -> u32,
    create_instance: unsafe extern "system" fn(*mut IClassFactory, *mut c_void, *const Guid, *mut *mut c_void) -> i32,
    lock_server: unsafe extern "system" fn(*mut IClassFactory, i32) -> i32,
}

impl AsioDriver {
    /// Charge un pilote par son nom dans `HKLM\SOFTWARE\ASIO`. COM doit être initialisé sur ce thread.
    pub fn load_by_name(name: &str) -> Result<Self, LoadError> {
        let entry = find_asio_driver(name).ok_or_else(|| LoadError::NotFound(name.to_owned()))?;
        let clsid = entry.clsid.ok_or_else(|| LoadError::NoClsid(name.to_owned()))?;
        Self::load_clsid(&clsid)
    }

    pub fn load_clsid(clsid: &Guid) -> Result<Self, LoadError> {
        let mut ptr: *mut c_void = std::ptr::null_mut();
        // Convention ASIO : l'IID demandé est le CLSID lui-même.
        let hr = unsafe { CoCreateInstance(clsid, std::ptr::null_mut(), CLSCTX_INPROC_SERVER, clsid, &mut ptr) };
        if hr < 0 || ptr.is_null() {
            return Err(LoadError::Com(hr));
        }
        Ok(AsioDriver { ptr: ptr as *mut IAsio })
    }

    /// Charge un pilote directement depuis sa DLL, sans passer par le registre (pour les tests).
    pub fn load_from_dll(path: &Path, clsid: &Guid) -> Result<Self, LoadError> {
        let w = crate::registry::wide(&path.to_string_lossy());
        unsafe {
            let module = LoadLibraryW(w.as_ptr());
            if module.is_null() {
                return Err(LoadError::Dll(format!("impossible de charger {}", path.display())));
            }
            let proc = GetProcAddress(module, b"DllGetClassObject\0".as_ptr());
            if proc.is_null() {
                return Err(LoadError::Dll("DllGetClassObject absent".into()));
            }
            type GetClassObject = unsafe extern "system" fn(*const Guid, *const Guid, *mut *mut c_void) -> i32;
            let get: GetClassObject = std::mem::transmute(proc);
            let mut factory: *mut c_void = std::ptr::null_mut();
            let hr = get(clsid, &IID_ICLASSFACTORY, &mut factory);
            if hr < 0 || factory.is_null() {
                return Err(LoadError::Com(hr));
            }
            let factory = factory as *mut IClassFactory;
            let mut obj: *mut c_void = std::ptr::null_mut();
            let hr = ((*(*factory).vtbl).create_instance)(factory, std::ptr::null_mut(), clsid, &mut obj);
            ((*(*factory).vtbl).release)(factory);
            if hr < 0 || obj.is_null() {
                return Err(LoadError::Com(hr));
            }
            Ok(AsioDriver { ptr: obj as *mut IAsio })
        }
    }

    pub fn raw(&self) -> *mut IAsio {
        self.ptr
    }

    pub fn vt(&self) -> &IAsioVtbl {
        unsafe { &*(*self.ptr).vtbl }
    }

    pub fn init(&mut self, sys_handle: *mut c_void) -> bool {
        unsafe { (self.vt().init)(self.ptr, sys_handle) != ASIO_FALSE }
    }

    pub fn driver_name(&self) -> String {
        let mut buf = [0 as c_char; 128];
        unsafe { (self.vt().get_driver_name)(self.ptr, buf.as_mut_ptr()) };
        c_buf_to_string(&buf)
    }

    pub fn driver_version(&self) -> i32 {
        unsafe { (self.vt().get_driver_version)(self.ptr) }
    }

    pub fn error_message(&self) -> String {
        let mut buf = [0 as c_char; 256];
        unsafe { (self.vt().get_error_message)(self.ptr, buf.as_mut_ptr()) };
        c_buf_to_string(&buf)
    }

    pub fn channels(&self) -> Result<(i32, i32), AsioError> {
        let (mut i, mut o) = (0, 0);
        check(unsafe { (self.vt().get_channels)(self.ptr, &mut i, &mut o) })?;
        Ok((i, o))
    }

    pub fn latencies(&self) -> Result<(i32, i32), AsioError> {
        let (mut i, mut o) = (0, 0);
        check(unsafe { (self.vt().get_latencies)(self.ptr, &mut i, &mut o) })?;
        Ok((i, o))
    }

    /// (minimum, maximum, préférée, granularité)
    pub fn buffer_size(&self) -> Result<(i32, i32, i32, i32), AsioError> {
        let (mut a, mut b, mut c, mut d) = (0, 0, 0, 0);
        check(unsafe { (self.vt().get_buffer_size)(self.ptr, &mut a, &mut b, &mut c, &mut d) })?;
        Ok((a, b, c, d))
    }

    pub fn can_sample_rate(&self, rate: f64) -> bool {
        unsafe { (self.vt().can_sample_rate)(self.ptr, rate) == ASE_OK }
    }

    pub fn sample_rate(&self) -> Result<f64, AsioError> {
        let mut r = 0.0;
        check(unsafe { (self.vt().get_sample_rate)(self.ptr, &mut r) })?;
        Ok(r)
    }

    pub fn set_sample_rate(&mut self, rate: f64) -> Result<(), AsioError> {
        check(unsafe { (self.vt().set_sample_rate)(self.ptr, rate) })
    }

    pub fn channel_info(&self, channel: i32, is_input: bool) -> Result<AsioChannelInfo, AsioError> {
        let mut info = AsioChannelInfo::new(channel, is_input);
        check(unsafe { (self.vt().get_channel_info)(self.ptr, &mut info) })?;
        Ok(info)
    }

    /// # Safety
    /// `callbacks` doit rester valide jusqu'à `dispose_buffers`.
    pub unsafe fn create_buffers(
        &mut self,
        infos: &mut [AsioBufferInfo],
        buffer_size: i32,
        callbacks: *mut AsioCallbacks,
    ) -> Result<(), AsioError> {
        check((self.vt().create_buffers)(self.ptr, infos.as_mut_ptr(), infos.len() as i32, buffer_size, callbacks))
    }

    pub fn dispose_buffers(&mut self) -> Result<(), AsioError> {
        check(unsafe { (self.vt().dispose_buffers)(self.ptr) })
    }

    pub fn start(&mut self) -> Result<(), AsioError> {
        check(unsafe { (self.vt().start)(self.ptr) })
    }

    pub fn stop(&mut self) -> Result<(), AsioError> {
        check(unsafe { (self.vt().stop)(self.ptr) })
    }

    pub fn output_ready(&mut self) -> AsioError {
        unsafe { (self.vt().output_ready)(self.ptr) }
    }
}

impl Drop for AsioDriver {
    fn drop(&mut self) {
        unsafe { (self.vt().release)(self.ptr) };
    }
}

fn check(e: AsioError) -> Result<(), AsioError> {
    if e == ASE_OK || e == ASE_SUCCESS {
        Ok(())
    } else {
        Err(e)
    }
}
