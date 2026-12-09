//! Accès minimal au registre Windows (liste des pilotes ASIO, enregistrement COM).

use std::ffi::c_void;

pub type Hkey = isize;

pub const HKEY_CLASSES_ROOT: Hkey = 0x8000_0000u32 as i32 as isize;
pub const HKEY_LOCAL_MACHINE: Hkey = 0x8000_0002u32 as i32 as isize;
const KEY_READ: u32 = 0x20019;
const KEY_ALL_ACCESS: u32 = 0xF003F;
const KEY_WOW64_64KEY: u32 = 0x0100;
const REG_SZ: u32 = 1;
const REG_EXPAND_SZ: u32 = 2;
const ERROR_SUCCESS: i32 = 0;

#[link(name = "advapi32")]
extern "system" {
    fn RegOpenKeyExW(hkey: Hkey, sub: *const u16, opts: u32, sam: u32, out: *mut Hkey) -> i32;
    fn RegEnumKeyExW(
        hkey: Hkey,
        index: u32,
        name: *mut u16,
        cch_name: *mut u32,
        reserved: *mut u32,
        class: *mut u16,
        cch_class: *mut u32,
        last_write: *mut u64,
    ) -> i32;
    fn RegQueryValueExW(hkey: Hkey, name: *const u16, reserved: *mut u32, ty: *mut u32, data: *mut u8, cb: *mut u32) -> i32;
    fn RegCreateKeyExW(
        hkey: Hkey,
        sub: *const u16,
        reserved: u32,
        class: *const u16,
        opts: u32,
        sam: u32,
        security: *const c_void,
        out: *mut Hkey,
        disposition: *mut u32,
    ) -> i32;
    fn RegSetValueExW(hkey: Hkey, name: *const u16, reserved: u32, ty: u32, data: *const u8, cb: u32) -> i32;
    fn RegDeleteTreeW(hkey: Hkey, sub: *const u16) -> i32;
    fn RegDeleteValueW(hkey: Hkey, name: *const u16) -> i32;
    fn RegCloseKey(hkey: Hkey) -> i32;
}

pub const REG_TYPE_SZ: u32 = REG_SZ;
pub const REG_TYPE_DWORD: u32 = 4;
pub const REG_TYPE_MULTI_SZ: u32 = 7;
const KEY_SET_VALUE: u32 = 0x0002;

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn opt_wide(s: Option<&str>) -> Option<Vec<u16>> {
    s.map(wide)
}

pub struct RegKey(Hkey);

impl Drop for RegKey {
    fn drop(&mut self) {
        unsafe { RegCloseKey(self.0) };
    }
}

impl RegKey {
    pub fn open(root: Hkey, path: &str) -> Option<RegKey> {
        let mut h: Hkey = 0;
        let p = wide(path);
        let r = unsafe { RegOpenKeyExW(root, p.as_ptr(), 0, KEY_READ | KEY_WOW64_64KEY, &mut h) };
        (r == ERROR_SUCCESS).then_some(RegKey(h))
    }

    /// Crée (ou ouvre) une clé en écriture. Nécessite les droits administrateur sous HKLM.
    pub fn create(root: Hkey, path: &str) -> Result<RegKey, i32> {
        let mut h: Hkey = 0;
        let p = wide(path);
        let r = unsafe {
            RegCreateKeyExW(
                root,
                p.as_ptr(),
                0,
                std::ptr::null(),
                0,
                KEY_ALL_ACCESS | KEY_WOW64_64KEY,
                std::ptr::null(),
                &mut h,
                std::ptr::null_mut(),
            )
        };
        if r == ERROR_SUCCESS {
            Ok(RegKey(h))
        } else {
            Err(r)
        }
    }

    pub fn subkeys(&self) -> Vec<String> {
        let mut out = Vec::new();
        for i in 0.. {
            let mut buf = [0u16; 256];
            let mut len = buf.len() as u32;
            let r = unsafe {
                RegEnumKeyExW(
                    self.0,
                    i,
                    buf.as_mut_ptr(),
                    &mut len,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            };
            if r != ERROR_SUCCESS {
                break;
            }
            out.push(String::from_utf16_lossy(&buf[..len as usize]));
        }
        out
    }

    /// Lit une valeur texte (`None` = valeur par défaut de la clé).
    pub fn get_string(&self, name: Option<&str>) -> Option<String> {
        let n = opt_wide(name);
        let np = n.as_ref().map_or(std::ptr::null(), |v| v.as_ptr());
        let mut ty = 0u32;
        let mut cb = 0u32;
        let r = unsafe { RegQueryValueExW(self.0, np, std::ptr::null_mut(), &mut ty, std::ptr::null_mut(), &mut cb) };
        if r != ERROR_SUCCESS || !(ty == REG_SZ || ty == REG_EXPAND_SZ) {
            return None;
        }
        let mut buf = vec![0u16; (cb as usize).div_ceil(2) + 1];
        let r = unsafe {
            RegQueryValueExW(self.0, np, std::ptr::null_mut(), &mut ty, buf.as_mut_ptr() as *mut u8, &mut cb)
        };
        if r != ERROR_SUCCESS {
            return None;
        }
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..len]))
    }

    /// Ouvre une clé existante en lecture + modification des valeurs seulement : suffit pour les clés
    /// système où l'administrateur n'a que ce droit (ex. `FxProperties` d'une sortie audio).
    pub fn open_values_rw(root: Hkey, path: &str) -> Result<RegKey, i32> {
        let mut h: Hkey = 0;
        let p = wide(path);
        let r = unsafe { RegOpenKeyExW(root, p.as_ptr(), 0, KEY_READ | KEY_SET_VALUE | KEY_WOW64_64KEY, &mut h) };
        if r == ERROR_SUCCESS {
            Ok(RegKey(h))
        } else {
            Err(r)
        }
    }

    /// Valeur brute : (type, octets).
    pub fn get_raw(&self, name: &str) -> Option<(u32, Vec<u8>)> {
        let n = wide(name);
        let mut ty = 0u32;
        let mut cb = 0u32;
        let r = unsafe { RegQueryValueExW(self.0, n.as_ptr(), std::ptr::null_mut(), &mut ty, std::ptr::null_mut(), &mut cb) };
        if r != ERROR_SUCCESS {
            return None;
        }
        let mut buf = vec![0u8; cb as usize];
        let r = unsafe { RegQueryValueExW(self.0, n.as_ptr(), std::ptr::null_mut(), &mut ty, buf.as_mut_ptr(), &mut cb) };
        (r == ERROR_SUCCESS).then(|| {
            buf.truncate(cb as usize);
            (ty, buf)
        })
    }

    pub fn set_raw(&self, name: &str, ty: u32, data: &[u8]) -> Result<(), i32> {
        let n = wide(name);
        let r = unsafe { RegSetValueExW(self.0, n.as_ptr(), 0, ty, data.as_ptr(), data.len() as u32) };
        if r == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(r)
        }
    }

    pub fn get_dword(&self, name: &str) -> Option<u32> {
        match self.get_raw(name)? {
            (REG_TYPE_DWORD, b) if b.len() >= 4 => Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]])),
            _ => None,
        }
    }

    pub fn set_dword(&self, name: &str, v: u32) -> Result<(), i32> {
        self.set_raw(name, REG_TYPE_DWORD, &v.to_le_bytes())
    }

    pub fn set_multi_sz(&self, name: &str, items: &[&str]) -> Result<(), i32> {
        let mut w: Vec<u16> = Vec::new();
        for s in items {
            w.extend(s.encode_utf16());
            w.push(0);
        }
        w.push(0);
        let bytes: Vec<u8> = w.iter().flat_map(|c| c.to_le_bytes()).collect();
        self.set_raw(name, REG_TYPE_MULTI_SZ, &bytes)
    }

    /// Supprime une valeur ; absente = succès.
    pub fn delete_value(&self, name: &str) -> Result<(), i32> {
        let n = wide(name);
        match unsafe { RegDeleteValueW(self.0, n.as_ptr()) } {
            ERROR_SUCCESS | 2 => Ok(()),
            e => Err(e),
        }
    }

    pub fn set_string(&self, name: Option<&str>, value: &str) -> Result<(), i32> {
        let n = opt_wide(name);
        let np = n.as_ref().map_or(std::ptr::null(), |v| v.as_ptr());
        let v = wide(value);
        let r = unsafe { RegSetValueExW(self.0, np, 0, REG_SZ, v.as_ptr() as *const u8, (v.len() * 2) as u32) };
        if r == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(r)
        }
    }
}

pub fn delete_tree(root: Hkey, path: &str) -> i32 {
    let p = wide(path);
    unsafe { RegDeleteTreeW(root, p.as_ptr()) }
}

/// Pilote ASIO déclaré dans `HKLM\SOFTWARE\ASIO`.
#[derive(Debug, Clone)]
pub struct DriverEntry {
    pub name: String,
    pub clsid: Option<crate::Guid>,
    pub description: String,
}

pub fn list_asio_drivers() -> Vec<DriverEntry> {
    let Some(root) = RegKey::open(HKEY_LOCAL_MACHINE, "SOFTWARE\\ASIO") else {
        return Vec::new();
    };
    root.subkeys()
        .into_iter()
        .map(|name| {
            let key = RegKey::open(HKEY_LOCAL_MACHINE, &format!("SOFTWARE\\ASIO\\{name}"));
            let clsid = key.as_ref().and_then(|k| k.get_string(Some("CLSID"))).and_then(|s| crate::Guid::parse(&s));
            let description = key.as_ref().and_then(|k| k.get_string(Some("Description"))).unwrap_or_else(|| name.clone());
            DriverEntry { name, clsid, description }
        })
        .collect()
}

pub fn find_asio_driver(name: &str) -> Option<DriverEntry> {
    list_asio_drivers().into_iter().find(|d| d.name.eq_ignore_ascii_case(name))
}

/// Chemin de la DLL enregistrée pour un CLSID (`InprocServer32`).
pub fn inproc_server_path(clsid: &crate::Guid) -> Option<String> {
    RegKey::open(HKEY_CLASSES_ROOT, &format!("CLSID\\{clsid}\\InprocServer32")).and_then(|k| k.get_string(None))
}
