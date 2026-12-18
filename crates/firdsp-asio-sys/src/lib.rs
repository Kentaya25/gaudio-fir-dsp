//! Définitions ASIO écrites à partir de l'ABI publique de l'interface `IASIO` (Windows x64).
//!
//! Sous Windows x64 il n'existe qu'une seule convention d'appel : la vtable C++ d'`IASIO` se déclare donc
//! comme une simple table de pointeurs de fonctions `extern "system"`, `this` en premier argument.
//! (En 32 bits il faudrait `thiscall` : non pris en charge pour l'instant.)

#![cfg(all(windows, target_arch = "x86_64"))]

use std::ffi::{c_char, c_void};
use std::fmt;

pub mod driver;
pub mod registry;
pub mod sample;

pub type AsioBool = i32;
pub type AsioError = i32;

pub const ASIO_TRUE: AsioBool = 1;
pub const ASIO_FALSE: AsioBool = 0;

pub const ASE_OK: AsioError = 0;
pub const ASE_SUCCESS: AsioError = 0x3f48_47a0;
pub const ASE_NOT_PRESENT: AsioError = -1000;
pub const ASE_HW_MALFUNCTION: AsioError = -999;
pub const ASE_INVALID_PARAMETER: AsioError = -998;
pub const ASE_INVALID_MODE: AsioError = -997;
pub const ASE_SP_NOT_ADVANCING: AsioError = -996;
pub const ASE_NO_CLOCK: AsioError = -995;
pub const ASE_NO_MEMORY: AsioError = -994;

pub fn error_name(e: AsioError) -> &'static str {
    match e {
        ASE_OK => "ASE_OK",
        ASE_SUCCESS => "ASE_SUCCESS",
        ASE_NOT_PRESENT => "ASE_NotPresent",
        ASE_HW_MALFUNCTION => "ASE_HWMalfunction",
        ASE_INVALID_PARAMETER => "ASE_InvalidParameter",
        ASE_INVALID_MODE => "ASE_InvalidMode",
        ASE_SP_NOT_ADVANCING => "ASE_SPNotAdvancing",
        ASE_NO_CLOCK => "ASE_NoClock",
        ASE_NO_MEMORY => "ASE_NoMemory",
        _ => "erreur inconnue",
    }
}

/// Sélecteurs de `asioMessage`.
pub mod msg {
    pub const SELECTOR_SUPPORTED: i32 = 1;
    pub const ENGINE_VERSION: i32 = 2;
    pub const RESET_REQUEST: i32 = 3;
    pub const BUFFER_SIZE_CHANGE: i32 = 4;
    pub const RESYNC_REQUEST: i32 = 5;
    pub const LATENCIES_CHANGED: i32 = 6;
    pub const SUPPORTS_TIME_INFO: i32 = 7;
    pub const SUPPORTS_TIME_CODE: i32 = 8;
    pub const OVERLOAD: i32 = 15;
}

/// `ASIOSamples` et `ASIOTimeStamp` : entier 64 bits découpé en deux mots.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct AsioI64 {
    pub hi: u32,
    pub lo: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AsioClockSource {
    pub index: i32,
    pub associated_channel: i32,
    pub associated_group: i32,
    pub is_current_source: AsioBool,
    pub name: [c_char; 32],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AsioChannelInfo {
    pub channel: i32,
    pub is_input: AsioBool,
    pub is_active: AsioBool,
    pub channel_group: i32,
    pub sample_type: i32,
    pub name: [c_char; 32],
}

impl AsioChannelInfo {
    pub fn new(channel: i32, is_input: bool) -> Self {
        AsioChannelInfo {
            channel,
            is_input: is_input as AsioBool,
            is_active: 0,
            channel_group: 0,
            sample_type: 0,
            name: [0; 32],
        }
    }

    pub fn name(&self) -> String {
        c_buf_to_string(&self.name)
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct AsioBufferInfo {
    pub is_input: AsioBool,
    pub channel_num: i32,
    pub buffers: [*mut c_void; 2],
}

pub type BufferSwitchFn = unsafe extern "C" fn(double_buffer_index: i32, direct_process: AsioBool);
pub type SampleRateDidChangeFn = unsafe extern "C" fn(rate: f64);
pub type AsioMessageFn = unsafe extern "C" fn(selector: i32, value: i32, message: *mut c_void, opt: *mut f64) -> i32;
pub type BufferSwitchTimeInfoFn =
    unsafe extern "C" fn(params: *mut c_void, double_buffer_index: i32, direct_process: AsioBool) -> *mut c_void;

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct AsioCallbacks {
    pub buffer_switch: Option<BufferSwitchFn>,
    pub sample_rate_did_change: Option<SampleRateDidChangeFn>,
    pub asio_message: Option<AsioMessageFn>,
    pub buffer_switch_time_info: Option<BufferSwitchTimeInfoFn>,
}

/// Objet COM `IASIO` : un pointeur vers sa vtable.
#[repr(C)]
pub struct IAsio {
    pub vtbl: *const IAsioVtbl,
}

type This = *mut IAsio;

#[repr(C)]
pub struct IAsioVtbl {
    pub query_interface: unsafe extern "system" fn(This, *const Guid, *mut *mut c_void) -> i32,
    pub add_ref: unsafe extern "system" fn(This) -> u32,
    pub release: unsafe extern "system" fn(This) -> u32,
    pub init: unsafe extern "system" fn(This, sys_handle: *mut c_void) -> AsioBool,
    pub get_driver_name: unsafe extern "system" fn(This, name: *mut c_char),
    pub get_driver_version: unsafe extern "system" fn(This) -> i32,
    pub get_error_message: unsafe extern "system" fn(This, msg: *mut c_char),
    pub start: unsafe extern "system" fn(This) -> AsioError,
    pub stop: unsafe extern "system" fn(This) -> AsioError,
    pub get_channels: unsafe extern "system" fn(This, inputs: *mut i32, outputs: *mut i32) -> AsioError,
    pub get_latencies: unsafe extern "system" fn(This, input: *mut i32, output: *mut i32) -> AsioError,
    pub get_buffer_size: unsafe extern "system" fn(This, min: *mut i32, max: *mut i32, pref: *mut i32, gran: *mut i32) -> AsioError,
    pub can_sample_rate: unsafe extern "system" fn(This, rate: f64) -> AsioError,
    pub get_sample_rate: unsafe extern "system" fn(This, rate: *mut f64) -> AsioError,
    pub set_sample_rate: unsafe extern "system" fn(This, rate: f64) -> AsioError,
    pub get_clock_sources: unsafe extern "system" fn(This, clocks: *mut AsioClockSource, num: *mut i32) -> AsioError,
    pub set_clock_source: unsafe extern "system" fn(This, reference: i32) -> AsioError,
    pub get_sample_position: unsafe extern "system" fn(This, pos: *mut AsioI64, stamp: *mut AsioI64) -> AsioError,
    pub get_channel_info: unsafe extern "system" fn(This, info: *mut AsioChannelInfo) -> AsioError,
    pub create_buffers: unsafe extern "system" fn(
        This,
        infos: *mut AsioBufferInfo,
        num_channels: i32,
        buffer_size: i32,
        callbacks: *mut AsioCallbacks,
    ) -> AsioError,
    pub dispose_buffers: unsafe extern "system" fn(This) -> AsioError,
    pub control_panel: unsafe extern "system" fn(This) -> AsioError,
    pub future: unsafe extern "system" fn(This, selector: i32, opt: *mut c_void) -> AsioError,
    pub output_ready: unsafe extern "system" fn(This) -> AsioError,
}

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Guid {
    pub data1: u32,
    pub data2: u16,
    pub data3: u16,
    pub data4: [u8; 8],
}

impl Guid {
    pub const fn from_u128(v: u128) -> Self {
        Guid {
            data1: (v >> 96) as u32,
            data2: ((v >> 80) & 0xffff) as u16,
            data3: ((v >> 64) & 0xffff) as u16,
            data4: (v as u64).to_be_bytes(),
        }
    }

    /// Accepte `{XXXXXXXX-XXXX-XXXX-XXXX-XXXXXXXXXXXX}` avec ou sans accolades.
    pub fn parse(s: &str) -> Option<Self> {
        let hex: String = s.trim().trim_start_matches('{').trim_end_matches('}').chars().filter(|c| *c != '-').collect();
        if hex.len() != 32 {
            return None;
        }
        u128::from_str_radix(&hex, 16).ok().map(Self::from_u128)
    }
}

impl fmt::Display for Guid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let d = &self.data4;
        write!(
            f,
            "{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
            self.data1, self.data2, self.data3, d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7]
        )
    }
}

impl fmt::Debug for Guid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

pub const IID_IUNKNOWN: Guid = Guid::from_u128(0x00000000_0000_0000_C000_000000000046);
pub const IID_ICLASSFACTORY: Guid = Guid::from_u128(0x00000001_0000_0000_C000_000000000046);

/// Identifiant COM du pilote « Gaudio FIR DSP ».
pub const FIRDSP_ASIO_CLSID: Guid = Guid::from_u128(0x6F3C1E2A_8B4D_4E71_9A55_2D7C0B9E4F13);
pub const FIRDSP_ASIO_NAME: &str = "Gaudio FIR DSP";
/// Nom du pilote avant la version 0.2 (retiré du registre à l'installation).
pub const FIRDSP_ASIO_LEGACY_NAME: &str = "FIR DSP ASIO";

pub fn c_buf_to_string(buf: &[c_char]) -> String {
    let bytes: Vec<u8> = buf.iter().take_while(|&&c| c != 0).map(|&c| c as u8).collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Copie `s` dans un tampon C (tronqué, toujours terminé par un zéro).
pub fn string_to_c_buf(s: &str, buf: &mut [c_char]) {
    if buf.is_empty() {
        return;
    }
    let n = s.len().min(buf.len() - 1);
    for (d, &b) in buf.iter_mut().zip(&s.as_bytes()[..n]) {
        *d = b as c_char;
    }
    buf[n] = 0;
}

#[link(name = "ole32")]
extern "system" {
    pub fn CoInitializeEx(reserved: *mut c_void, coinit: u32) -> i32;
    pub fn CoUninitialize();
    pub fn CoCreateInstance(clsid: *const Guid, outer: *mut c_void, ctx: u32, iid: *const Guid, ppv: *mut *mut c_void) -> i32;
}

pub const CLSCTX_INPROC_SERVER: u32 = 1;
pub const COINIT_APARTMENTTHREADED: u32 = 2;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guid_roundtrip() {
        let s = "{A221AC06-F052-45FF-A21C-A9F2802F083C}";
        let g = Guid::parse(s).unwrap();
        assert_eq!(g.data1, 0xA221AC06);
        assert_eq!(g.data4, [0xA2, 0x1C, 0xA9, 0xF2, 0x80, 0x2F, 0x08, 0x3C]);
        assert_eq!(g.to_string(), s);
        assert_eq!(IID_IUNKNOWN.to_string(), "{00000000-0000-0000-C000-000000000046}");
    }

    #[test]
    fn layouts_match_the_asio_abi() {
        use std::mem::{offset_of, size_of};
        assert_eq!(size_of::<AsioChannelInfo>(), 52);
        assert_eq!(size_of::<AsioClockSource>(), 48);
        assert_eq!(size_of::<AsioBufferInfo>(), 24);
        assert_eq!(offset_of!(AsioBufferInfo, buffers), 8);
        assert_eq!(size_of::<AsioCallbacks>(), 32);
        assert_eq!(size_of::<IAsioVtbl>(), 24 * 8);
    }

    #[test]
    fn c_strings() {
        let mut buf = [1 as c_char; 8];
        string_to_c_buf("FIR DSP ASIO", &mut buf);
        assert_eq!(c_buf_to_string(&buf), "FIR DSP");
    }
}
