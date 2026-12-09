//! Module de traitement du son Windows (« APO », Audio Processing Object).
//!
//! Windows le charge dans son moteur audio (`audiodg.exe`) comme effet de sortie (EFX) d'une sortie de
//! la carte, par exemple « Playback 3/4 » de l'Orion : tout ce que joue Windows (Spotify, navigateur,
//! YouTube…) le traverse, après le mélange, sans pilote ni sortie supplémentaire.
//!
//! Format : flottants 32 bits entrelacés (format interne du moteur audio). Les voies sans filtre
//! sont recopiées telles quelles. Réglages : `%ProgramData%\FIR DSP\windows.toml`, publiés par
//! l'application et relus en direct (fondu d'un tampon, sans clic), comme pour le pilote ASIO.

use std::cell::UnsafeCell;
use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicPtr, AtomicU32, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

use firdsp_asio_sys::Guid;
use firdsp_core::chain::ChannelChain;

use crate::config::{self, Config, Status};
use crate::integration::FIRDSP_APO_CLSID;
use crate::log::log;
use crate::plan::plan;

pub const IID_IAUDIOPROCESSINGOBJECT: Guid = Guid::from_u128(0xFD7F2B29_24D0_4B5C_B177_592C39F9CA10);
const IID_IUNKNOWN: Guid = Guid::from_u128(0x00000000_0000_0000_C000_000000000046);
const IID_RT: Guid = Guid::from_u128(0x9E1D6A6D_DDBC_4E95_A4C7_AD64BA37846C);
const IID_CONFIGURATION: Guid = Guid::from_u128(0x0E5ED805_ABA6_49C3_8F9A_2B8C889C4FA8);
const IID_SYSTEM_EFFECTS: Guid = Guid::from_u128(0x5FA00F27_ADD6_499A_8A9D_6B98521FA75B);
const IID_SYSTEM_EFFECTS2: Guid = Guid::from_u128(0xBAFE99D2_7436_44CE_9E0E_4D89AFBFFF56);
const SUBTYPE_IEEE_FLOAT: Guid = Guid::from_u128(0x00000003_0000_0010_8000_00AA00389B71);

/// APO_FLAG_INPLACE | SAMPLESPERFRAME_MUST_MATCH | FRAMESPERSECOND_MUST_MATCH | BITSPERSAMPLE_MUST_MATCH.
pub const APO_FLAGS: u32 = 0x1 | 0x2 | 0x4 | 0x8;

const S_OK: i32 = 0;
const E_POINTER: i32 = 0x8000_4003u32 as i32;
const E_NOINTERFACE: i32 = 0x8000_4002u32 as i32;
const E_OUTOFMEMORY: i32 = 0x8007_000Eu32 as i32;
const E_FAIL: i32 = 0x8000_4005u32 as i32;
const APOERR_ALREADY_UNLOCKED: i32 = 0x887D_0006u32 as i32;
const APOERR_FORMAT_NOT_SUPPORTED: i32 = 0x887D_0003u32 as i32;
const APOERR_NUM_CONNECTIONS_INVALID: i32 = 0x887D_0007u32 as i32;

const BUFFER_SILENT: u32 = 2;
const BUFFER_VALID: u32 = 1;

/// Taille des partitions du convolueur : latence ajoutée par le traitement par blocs (5,3 ms à 48 kHz).
const BLOCK: usize = 256;

pub static APO_OBJECTS: AtomicI32 = AtomicI32::new(0);

#[link(name = "ole32")]
extern "system" {
    fn CoTaskMemAlloc(cb: usize) -> *mut c_void;
}

// ───────────────────────── Structures Windows ─────────────────────────

#[repr(C)]
struct ConnectionProperty {
    buffer: usize,
    valid_frames: u32,
    flags: u32,
    signature: u32,
}

#[repr(C)]
struct ConnectionDescriptor {
    kind: u32,
    buffer: usize,
    max_frames: u32,
    format: *mut MediaType,
    signature: u32,
}

#[repr(C)]
struct UncompressedFormat {
    format_type: Guid,
    samples_per_frame: u32,
    bytes_per_container: u32,
    valid_bits: u32,
    frames_per_second: f32,
    channel_mask: u32,
}

#[repr(C)]
struct MediaType {
    vtbl: *const MediaTypeVtbl,
}

#[repr(C)]
struct MediaTypeVtbl {
    query_interface: unsafe extern "system" fn(*mut MediaType, *const Guid, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut MediaType) -> u32,
    release: unsafe extern "system" fn(*mut MediaType) -> u32,
    is_compressed_format: unsafe extern "system" fn(*mut MediaType, *mut i32) -> i32,
    is_equal: unsafe extern "system" fn(*mut MediaType, *mut MediaType, *mut u32) -> i32,
    get_audio_format: unsafe extern "system" fn(*mut MediaType) -> *const c_void,
    get_uncompressed_audio_format: unsafe extern "system" fn(*mut MediaType, *mut UncompressedFormat) -> i32,
}

/// (voies, fréquence) si le format est en flottants 32 bits.
unsafe fn float_format(mt: *mut MediaType) -> Option<(usize, f64)> {
    if mt.is_null() {
        return None;
    }
    let mut f: UncompressedFormat = std::mem::zeroed();
    if ((*(*mt).vtbl).get_uncompressed_audio_format)(mt, &mut f) < 0 {
        return None;
    }
    (f.format_type == SUBTYPE_IEEE_FLOAT && f.bytes_per_container == 4 && f.samples_per_frame > 0)
        .then_some((f.samples_per_frame as usize, f.frames_per_second as f64))
}

#[repr(C)]
struct RegProperties {
    clsid: Guid,
    flags: u32,
    friendly_name: [u16; 256],
    copyright: [u16; 256],
    major_version: u32,
    minor_version: u32,
    min_input_connections: u32,
    max_input_connections: u32,
    min_output_connections: u32,
    max_output_connections: u32,
    max_instances: u32,
    num_apo_interfaces: u32,
    apo_interfaces: [Guid; 1],
}

// ───────────────────────── Objet COM (4 interfaces) ─────────────────────────

#[repr(C)]
struct ApoVtbl {
    query_interface: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    reset: unsafe extern "system" fn(*mut c_void) -> i32,
    get_latency: unsafe extern "system" fn(*mut c_void, *mut i64) -> i32,
    get_registration_properties: unsafe extern "system" fn(*mut c_void, *mut *mut RegProperties) -> i32,
    initialize: unsafe extern "system" fn(*mut c_void, u32, *const u8) -> i32,
    is_input_format_supported: unsafe extern "system" fn(*mut c_void, *mut MediaType, *mut MediaType, *mut *mut MediaType) -> i32,
    is_output_format_supported: unsafe extern "system" fn(*mut c_void, *mut MediaType, *mut MediaType, *mut *mut MediaType) -> i32,
    get_input_channel_count: unsafe extern "system" fn(*mut c_void, *mut u32) -> i32,
}

#[repr(C)]
struct RtVtbl {
    query_interface: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    apo_process: unsafe extern "system" fn(*mut c_void, u32, *mut *mut ConnectionProperty, u32, *mut *mut ConnectionProperty),
    calc_input_frames: unsafe extern "system" fn(*mut c_void, u32) -> u32,
    calc_output_frames: unsafe extern "system" fn(*mut c_void, u32) -> u32,
}

#[repr(C)]
struct ConfigVtbl {
    query_interface: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    lock_for_process:
        unsafe extern "system" fn(*mut c_void, u32, *mut *mut ConnectionDescriptor, u32, *mut *mut ConnectionDescriptor) -> i32,
    unlock_for_process: unsafe extern "system" fn(*mut c_void) -> i32,
}

#[repr(C)]
struct Fx2Vtbl {
    query_interface: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    get_effects_list: unsafe extern "system" fn(*mut c_void, *mut *mut Guid, *mut u32, *mut c_void) -> i32,
}

#[repr(C)]
struct InnerVtbl {
    query_interface: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
}

/// IUnknown d'un objet COM quelconque (l'objet « extérieur » du moteur audio).
#[repr(C)]
struct RawUnknown {
    vtbl: *const InnerVtbl,
}

/// Un pointeur de table par interface : COM passe à chaque méthode l'adresse du pointeur de son interface.
///
/// Le moteur audio de Windows **agrège** ses modules : il crée l'objet avec son propre IUnknown
/// (« extérieur ») et reçoit notre IUnknown « intérieur » (non délégant). Les IUnknown de nos interfaces
/// délèguent alors à l'extérieur, comme l'exigent les règles d'agrégation COM.
#[repr(C)]
pub struct ApoObject {
    apo: *const ApoVtbl,
    rt: *const RtVtbl,
    cfg: *const ConfigVtbl,
    fx2: *const Fx2Vtbl,
    inner: *const InnerVtbl,
    outer: *mut RawUnknown,
    refs: AtomicU32,
    state: UnsafeCell<Apo>,
}

const OFF_APO: usize = 0;
const OFF_RT: usize = 8;
const OFF_CFG: usize = 16;
const OFF_FX2: usize = 24;
const OFF_INNER: usize = 32;

unsafe fn obj(this: *mut c_void, offset: usize) -> *mut ApoObject {
    (this as *mut u8).sub(offset) as *mut ApoObject
}

fn create(outer: *mut RawUnknown) -> *mut ApoObject {
    crate::log::set_target(config::windows_dir(), "windows.log");
    APO_OBJECTS.fetch_add(1, SeqCst);
    Box::into_raw(Box::new(ApoObject {
        apo: &APO_VTBL,
        rt: &RT_VTBL,
        cfg: &CFG_VTBL,
        fx2: &FX2_VTBL,
        inner: &INNER_VTBL,
        outer,
        refs: AtomicU32::new(1),
        state: UnsafeCell::new(Apo::default()),
    }))
}

/// Pour la fabrique de classe. Avec un objet extérieur, seule l'interface IUnknown (intérieure) peut être demandée.
pub unsafe fn create_instance(outer: *mut c_void, iid: *const Guid, ppv: *mut *mut c_void) -> i32 {
    if ppv.is_null() || iid.is_null() {
        return E_POINTER;
    }
    *ppv = null_mut();
    if !outer.is_null() && *iid != IID_IUNKNOWN {
        return E_NOINTERFACE;
    }
    let o = match catch_unwind(|| create(outer as *mut RawUnknown)) {
        Ok(o) => o,
        Err(_) => return E_OUTOFMEMORY,
    };
    if !outer.is_null() {
        *ppv = (o as *mut u8).add(OFF_INNER) as *mut c_void; // référence de création = celle de l'extérieur
        return S_OK;
    }
    let hr = qi(o, iid, ppv);
    release_obj(o); // la référence de création ; il reste celle prise par qi en cas de succès
    hr
}

// IUnknown intérieur (non délégant) : gère la durée de vie de l'objet.
unsafe extern "system" fn inner_qi(this: *mut c_void, iid: *const Guid, ppv: *mut *mut c_void) -> i32 {
    let o = obj(this, OFF_INNER);
    if !iid.is_null() && *iid == IID_IUNKNOWN && !ppv.is_null() {
        (*o).refs.fetch_add(1, SeqCst);
        *ppv = this;
        return S_OK;
    }
    qi(o, iid, ppv)
}
unsafe extern "system" fn inner_add_ref(this: *mut c_void) -> u32 {
    (*obj(this, OFF_INNER)).refs.fetch_add(1, SeqCst) + 1
}
unsafe extern "system" fn inner_release(this: *mut c_void) -> u32 {
    release_obj(obj(this, OFF_INNER))
}
static INNER_VTBL: InnerVtbl = InnerVtbl { query_interface: inner_qi, add_ref: inner_add_ref, release: inner_release };

/// Interfaces non délégantes : renvoie le pointeur demandé et prend une référence **via l'interface**
/// (donc sur l'objet extérieur s'il y en a un).
unsafe fn qi(o: *mut ApoObject, iid: *const Guid, ppv: *mut *mut c_void) -> i32 {
    if ppv.is_null() {
        return E_POINTER;
    }
    *ppv = null_mut();
    if iid.is_null() {
        return E_POINTER;
    }
    let iid = *iid;
    let base = o as *mut u8;
    let p = if iid == IID_IUNKNOWN && (*o).outer.is_null() || iid == IID_IAUDIOPROCESSINGOBJECT || iid == IID_SYSTEM_EFFECTS {
        base.add(OFF_APO)
    } else if iid == IID_RT {
        base.add(OFF_RT)
    } else if iid == IID_CONFIGURATION {
        base.add(OFF_CFG)
    } else if iid == IID_SYSTEM_EFFECTS2 {
        base.add(OFF_FX2)
    } else {
        return E_NOINTERFACE;
    };
    add_ref_obj(o);
    *ppv = p as *mut c_void;
    S_OK
}

/// AddRef/Release « publics » : délégués à l'objet extérieur quand le module est agrégé.
unsafe fn add_ref_obj(o: *mut ApoObject) -> u32 {
    let outer = (*o).outer;
    if outer.is_null() {
        (*o).refs.fetch_add(1, SeqCst) + 1
    } else {
        ((*(*outer).vtbl).add_ref)(outer as *mut c_void)
    }
}

unsafe fn release_public(o: *mut ApoObject) -> u32 {
    let outer = (*o).outer;
    if outer.is_null() {
        release_obj(o)
    } else {
        ((*(*outer).vtbl).release)(outer as *mut c_void)
    }
}

unsafe fn qi_public(o: *mut ApoObject, iid: *const Guid, ppv: *mut *mut c_void) -> i32 {
    let outer = (*o).outer;
    if outer.is_null() {
        qi(o, iid, ppv)
    } else {
        ((*(*outer).vtbl).query_interface)(outer as *mut c_void, iid, ppv)
    }
}

unsafe fn release_obj(o: *mut ApoObject) -> u32 {
    let left = (*o).refs.fetch_sub(1, SeqCst) - 1;
    if left == 0 {
        let _ = catch_unwind(AssertUnwindSafe(|| drop(Box::from_raw(o))));
        APO_OBJECTS.fetch_sub(1, SeqCst);
    }
    left
}

macro_rules! iunknown {
    ($qi:ident, $add:ident, $rel:ident, $off:expr) => {
        unsafe extern "system" fn $qi(this: *mut c_void, iid: *const Guid, ppv: *mut *mut c_void) -> i32 {
            qi_public(obj(this, $off), iid, ppv)
        }
        unsafe extern "system" fn $add(this: *mut c_void) -> u32 {
            add_ref_obj(obj(this, $off))
        }
        unsafe extern "system" fn $rel(this: *mut c_void) -> u32 {
            release_public(obj(this, $off))
        }
    };
}
iunknown!(apo_qi, apo_add_ref, apo_release, OFF_APO);
iunknown!(rt_qi, rt_add_ref, rt_release, OFF_RT);
iunknown!(cfg_qi, cfg_add_ref, cfg_release, OFF_CFG);
iunknown!(fx2_qi, fx2_add_ref, fx2_release, OFF_FX2);

static APO_VTBL: ApoVtbl = ApoVtbl {
    query_interface: apo_qi,
    add_ref: apo_add_ref,
    release: apo_release,
    reset,
    get_latency,
    get_registration_properties,
    initialize,
    is_input_format_supported: is_format_supported,
    is_output_format_supported: is_format_supported,
    get_input_channel_count,
};
static RT_VTBL: RtVtbl = RtVtbl {
    query_interface: rt_qi,
    add_ref: rt_add_ref,
    release: rt_release,
    apo_process,
    calc_input_frames,
    calc_output_frames,
};
static CFG_VTBL: ConfigVtbl = ConfigVtbl {
    query_interface: cfg_qi,
    add_ref: cfg_add_ref,
    release: cfg_release,
    lock_for_process,
    unlock_for_process,
};
static FX2_VTBL: Fx2Vtbl =
    Fx2Vtbl { query_interface: fx2_qi, add_ref: fx2_add_ref, release: fx2_release, get_effects_list };

unsafe fn state<'a>(this: *mut c_void, off: usize) -> &'a mut Apo {
    &mut *(*obj(this, off)).state.get()
}

fn guard<T>(fallback: T, f: impl FnOnce() -> T) -> T {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or(fallback)
}

// ───────────────────────── État et moteur ─────────────────────────

/// Partagé entre le thread audio et le thread de surveillance.
struct Shared {
    /// Nouvelle chaîne par voie (Slot), déposée par la surveillance.
    pending: Vec<AtomicPtr<Slot>>,
    /// Ancienne chaîne rendue par le thread audio, libérée par la surveillance.
    retired: Vec<AtomicPtr<Slot>>,
    bypass_target: AtomicBool,
    reset_request: AtomicBool,
    stop: AtomicBool,
    worst_ns_window: AtomicU64,
    non_finite: AtomicU64,
    callbacks: AtomicU64,
    /// Retard total annoncé (échantillons) : bloc + retard propre du filtre.
    latency: AtomicUsize,
    rate: f64,
    channels: usize,
    max_frames: usize,
}

impl Drop for Shared {
    fn drop(&mut self) {
        for p in self.pending.iter().chain(&self.retired) {
            let s = p.swap(null_mut(), SeqCst);
            if !s.is_null() {
                drop(unsafe { Box::from_raw(s) });
            }
        }
    }
}

/// Chaîne d'une voie ; `None` = voie transmise telle quelle.
struct Slot(Option<ChannelChain>);

struct Engine {
    shared: Arc<Shared>,
    slots: Vec<Box<Slot>>,
    bypass_now: bool,
    dry: Vec<f32>,
    work: Vec<f32>,
    alt: Vec<f32>,
    /// Trames de silence consécutives reçues, pour laisser finir la queue du filtre puis s'arrêter.
    silent_run: usize,
    tail: usize,
}

#[derive(Default)]
pub struct Apo {
    engine: Option<Engine>,
    watcher: Option<JoinHandle<()>>,
    channels: u32,
}

impl Drop for Apo {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Apo {
    fn stop(&mut self) {
        if let Some(e) = &self.engine {
            e.shared.stop.store(true, SeqCst);
        }
        if let Some(h) = self.watcher.take() {
            let _ = h.join();
        }
        if let Some(e) = self.engine.take() {
            config::write_windows_status(&status(&e.shared, false, &[], ""));
        }
    }
}

/// Construit les chaînes des voies 1..=channels selon les réglages du son Windows.
fn build_slots(cfg: &Config, shared_rate: f64, channels: usize) -> (Vec<Option<ChannelChain>>, usize, Vec<u32>, String) {
    let (p, err) = plan(cfg, shared_rate, &|c| (c as usize) <= channels, &config::windows_dir());
    let slots: Vec<Option<ChannelChain>> = (1..=channels as u32).map(|c| p.stream_chain_for(c, BLOCK)).collect();
    let corrected: Vec<u32> = p.items.iter().map(|(c, _)| *c).collect();
    let latency = if corrected.is_empty() { 0 } else { BLOCK + p.max_delay };
    (slots, latency, corrected, err)
}

fn load_config() -> Option<Config> {
    let path = config::windows_config_path();
    match config::load(&path) {
        Ok(c) => Some(c),
        Err(e) => {
            if path.exists() {
                log(&format!("réglages illisibles : {e}"));
            }
            None
        }
    }
}

fn status(s: &Shared, running: bool, corrected: &[u32], message: &str) -> Status {
    let budget_ns = s.max_frames as f64 / s.rate * 1e9;
    let worst = s.worst_ns_window.swap(0, Relaxed) as f64;
    Status {
        host: "Windows".into(),
        running,
        sample_rate: s.rate,
        buffer_size: s.max_frames as u32,
        corrected: corrected.to_vec(),
        bypassed: s.bypass_target.load(Relaxed),
        extra_latency: s.latency.load(Relaxed) as i32,
        load_percent: if budget_ns > 0.0 { 100.0 * worst / budget_ns } else { 0.0 },
        updated: config::now_unix(),
        message: message.into(),
    }
}

fn mtime(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// Thread de surveillance : réglages en direct, libération des anciennes chaînes, état pour l'application.
fn watch(s: Arc<Shared>, mut current: Option<Config>, mut corrected: Vec<u32>, mut message: String) {
    let path = config::windows_config_path();
    let mut last_mtime = mtime(&path);
    let mut last_status = Instant::now() - Duration::from_secs(10);
    while !s.stop.load(Acquire) {
        std::thread::sleep(Duration::from_millis(150));
        for r in &s.retired {
            let old = r.swap(null_mut(), AcqRel);
            if !old.is_null() {
                drop(unsafe { Box::from_raw(old) });
            }
        }
        let m = mtime(&path);
        if m != last_mtime {
            last_mtime = m;
            std::thread::sleep(Duration::from_millis(50));
            let cfg = load_config().unwrap_or_else(|| Config { enabled: false, outputs: Vec::new(), ..Config::default() });
            s.bypass_target.store(!cfg.enabled, Release);
            let strip = |c: &Config| Config { enabled: true, ..c.clone() };
            if current.as_ref().is_some_and(|o| strip(o) == strip(&cfg)) {
                log(if cfg.enabled { "correction activée (ON)" } else { "correction coupée (OFF)" });
            } else {
                let (slots, latency, corr, err) = build_slots(&cfg, s.rate, s.channels);
                for (p, chain) in s.pending.iter().zip(slots) {
                    let prev = p.swap(Box::into_raw(Box::new(Slot(chain))), AcqRel);
                    if !prev.is_null() {
                        drop(unsafe { Box::from_raw(prev) });
                    }
                }
                s.latency.store(latency, Relaxed);
                corrected = corr;
                message = err;
                log("réglages appliqués en direct");
            }
            current = Some(cfg);
        }
        if last_status.elapsed() >= Duration::from_secs(1) {
            config::write_windows_status(&status(&s, true, &corrected, &message));
            last_status = Instant::now();
        }
    }
}

impl Engine {
    /// Thread temps réel : aucune allocation, aucun verrou, aucune entrée/sortie.
    unsafe fn process(&mut self, input: *const f32, output: *mut f32, frames: usize, silent_in: bool) -> u32 {
        let t0 = Instant::now();
        let s = &*self.shared;
        let ch = s.channels;
        let n = frames.min(s.max_frames);
        let in_place = input as *const u8 == output as *const u8;

        if s.reset_request.swap(false, AcqRel) {
            for slot in &mut self.slots {
                if let Some(c) = slot.0.as_mut() {
                    c.reset();
                }
            }
        }

        // Silence prolongé (queue du filtre terminée) : rien à calculer.
        if silent_in {
            self.silent_run = self.silent_run.saturating_add(n);
        } else {
            self.silent_run = 0;
        }
        let has_pending = s.pending.iter().any(|p| !p.load(Relaxed).is_null());
        if silent_in && self.silent_run > self.tail && !has_pending {
            if !in_place {
                std::ptr::write_bytes(output, 0, n * ch);
            }
            return BUFFER_SILENT;
        }

        let was_bypass = self.bypass_now;
        let will_bypass = s.bypass_target.load(Acquire);
        for c in 0..ch {
            let newer = s.pending[c].swap(null_mut(), AcqRel);
            let mut old = (!newer.is_null()).then(|| std::mem::replace(&mut self.slots[c], Box::from_raw(newer)));
            let before = !was_bypass && old.as_ref().map_or(self.slots[c].0.is_some(), |o| o.0.is_some());
            let after = !will_bypass && self.slots[c].0.is_some();

            if !before && !after && old.is_none() {
                // Voie sans traitement : recopie (ou zéros si l'entrée est silencieuse).
                for i in 0..n {
                    let v = if silent_in { 0.0 } else { *input.add(i * ch + c) };
                    *output.add(i * ch + c) = v;
                }
                continue;
            }
            let dry = &mut self.dry[..n];
            for (i, d) in dry.iter_mut().enumerate() {
                *d = if silent_in { 0.0 } else { *input.add(i * ch + c) };
            }
            let work = &mut self.work[..n];
            work.copy_from_slice(dry);
            if before {
                match old.as_mut() {
                    Some(o) => {
                        if let Some(chain) = o.0.as_mut() {
                            chain.process(work)
                        }
                    }
                    None => {
                        if let Some(chain) = self.slots[c].0.as_mut() {
                            chain.process(work)
                        }
                    }
                }
            }
            if before != after || old.is_some() {
                let alt = &mut self.alt[..n];
                alt.copy_from_slice(dry);
                if after {
                    if let Some(chain) = self.slots[c].0.as_mut() {
                        if !before && old.is_none() {
                            chain.reset();
                        }
                        chain.process(alt);
                    }
                }
                let step = 1.0 / n.max(1) as f32;
                for (i, (w, a)) in work.iter_mut().zip(alt.iter()).enumerate() {
                    let t = (i + 1) as f32 * step;
                    *w = *w * (1.0 - t) + *a * t;
                }
            }
            if work.iter().any(|v| !v.is_finite()) {
                work.fill(0.0);
                if let Some(chain) = self.slots[c].0.as_mut() {
                    chain.reset();
                }
                s.non_finite.fetch_add(1, Relaxed);
            }
            for (i, w) in work.iter().enumerate() {
                *output.add(i * ch + c) = *w;
            }
            if let Some(o) = old {
                let raw = Box::into_raw(o);
                if s.retired[c].compare_exchange(null_mut(), raw, AcqRel, Acquire).is_err() {
                    std::mem::forget(Box::from_raw(raw)); // improbable : la précédente n'est pas encore libérée
                }
            }
        }
        self.bypass_now = will_bypass;
        s.callbacks.fetch_add(1, Relaxed);
        s.worst_ns_window.fetch_max(t0.elapsed().as_nanos() as u64, Relaxed);
        BUFFER_VALID
    }
}

// ───────────────────────── IAudioProcessingObject ─────────────────────────

unsafe extern "system" fn reset(this: *mut c_void) -> i32 {
    guard(E_FAIL, || {
        if let Some(e) = &state(this, OFF_APO).engine {
            e.shared.reset_request.store(true, Release);
        }
        S_OK
    })
}

unsafe extern "system" fn get_latency(this: *mut c_void, t: *mut i64) -> i32 {
    guard(E_FAIL, || {
        if t.is_null() {
            return E_POINTER;
        }
        // Unités de 100 ns.
        *t = match &state(this, OFF_APO).engine {
            Some(e) => (e.shared.latency.load(Relaxed) as f64 / e.shared.rate * 1e7) as i64,
            None => 0,
        };
        S_OK
    })
}

unsafe extern "system" fn get_registration_properties(_this: *mut c_void, out: *mut *mut RegProperties) -> i32 {
    guard(E_FAIL, || {
        if out.is_null() {
            return E_POINTER;
        }
        let p = CoTaskMemAlloc(std::mem::size_of::<RegProperties>()) as *mut RegProperties;
        if p.is_null() {
            return E_OUTOFMEMORY;
        }
        let mut name = [0u16; 256];
        for (d, c) in name.iter_mut().zip("FIR DSP".encode_utf16()) {
            *d = c;
        }
        p.write(RegProperties {
            clsid: FIRDSP_APO_CLSID,
            flags: APO_FLAGS,
            friendly_name: name,
            copyright: name,
            major_version: 1,
            minor_version: 0,
            min_input_connections: 1,
            max_input_connections: 1,
            min_output_connections: 1,
            max_output_connections: 1,
            max_instances: u32::MAX,
            num_apo_interfaces: 1,
            apo_interfaces: [IID_IAUDIOPROCESSINGOBJECT],
        });
        *out = p;
        S_OK
    })
}

unsafe extern "system" fn initialize(_this: *mut c_void, _cb: u32, _data: *const u8) -> i32 {
    guard(E_FAIL, || {
        crate::log::set_target(config::windows_dir(), "windows.log");
        S_OK
    })
}

unsafe extern "system" fn is_format_supported(
    _this: *mut c_void,
    _opposite: *mut MediaType,
    requested: *mut MediaType,
    supported: *mut *mut MediaType,
) -> i32 {
    guard(E_FAIL, || {
        if supported.is_null() || requested.is_null() {
            return E_POINTER;
        }
        *supported = null_mut();
        if float_format(requested).is_none() {
            let mut f: UncompressedFormat = std::mem::zeroed();
            ((*(*requested).vtbl).get_uncompressed_audio_format)(requested, &mut f);
            log(&format!(
                "format refusé : {} voies, {} bits/{} octets, {} Hz, type {}",
                f.samples_per_frame, f.valid_bits, f.bytes_per_container, f.frames_per_second, f.format_type
            ));
            return APOERR_FORMAT_NOT_SUPPORTED;
        }
        ((*(*requested).vtbl).add_ref)(requested);
        *supported = requested;
        S_OK
    })
}

unsafe extern "system" fn get_input_channel_count(this: *mut c_void, n: *mut u32) -> i32 {
    if n.is_null() {
        return E_POINTER;
    }
    *n = state(this, OFF_APO).channels;
    S_OK
}

// ───────────────────────── IAudioProcessingObjectConfiguration ─────────────────────────

unsafe extern "system" fn lock_for_process(
    this: *mut c_void,
    n_in: u32,
    ins: *mut *mut ConnectionDescriptor,
    n_out: u32,
    outs: *mut *mut ConnectionDescriptor,
) -> i32 {
    guard(E_FAIL, || {
        crate::log::set_target(config::windows_dir(), "windows.log");
        if n_in != 1 || n_out != 1 || ins.is_null() || outs.is_null() {
            log(&format!("LockForProcess refusé : {n_in} entrée(s), {n_out} sortie(s)"));
            return APOERR_NUM_CONNECTIONS_INVALID;
        }
        let (din, dout) = (&**ins, &**outs);
        let Some((channels, rate)) = float_format(din.format) else {
            log("LockForProcess refusé : format d'entrée non flottant");
            return APOERR_FORMAT_NOT_SUPPORTED;
        };
        if float_format(dout.format).map(|f| f.0) != Some(channels) {
            log("LockForProcess refusé : formats d'entrée et de sortie différents");
            return APOERR_FORMAT_NOT_SUPPORTED;
        }
        let max_frames = din.max_frames.max(dout.max_frames).max(1) as usize;
        let apo = state(this, OFF_CFG);
        apo.stop();
        apo.channels = channels as u32;

        let cfg = load_config();
        let (chains, latency, corrected, err) = match &cfg {
            Some(c) => build_slots(c, rate, channels),
            None => ((0..channels).map(|_| None).collect(), 0, Vec::new(), String::new()),
        };
        let tail = chains.iter().flatten().map(|c| c.latency()).max().unwrap_or(0)
            + cfg.as_ref().map_or(0, |_| latency)
            + max_frames;
        let shared = Arc::new(Shared {
            pending: (0..channels).map(|_| AtomicPtr::new(null_mut())).collect(),
            retired: (0..channels).map(|_| AtomicPtr::new(null_mut())).collect(),
            bypass_target: AtomicBool::new(!cfg.as_ref().is_some_and(|c| c.enabled)),
            reset_request: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            worst_ns_window: AtomicU64::new(0),
            non_finite: AtomicU64::new(0),
            callbacks: AtomicU64::new(0),
            latency: AtomicUsize::new(latency),
            rate,
            channels,
            max_frames,
        });
        log(&format!(
            "démarrage : {channels} voie(s), {rate} Hz, {max_frames} trames max, voies corrigées {corrected:?}{}",
            if err.is_empty() { String::new() } else { format!(" — {err}") }
        ));
        let engine = Engine {
            bypass_now: shared.bypass_target.load(Relaxed),
            shared: shared.clone(),
            slots: chains.into_iter().map(|c| Box::new(Slot(c))).collect(),
            dry: vec![0.0; max_frames],
            work: vec![0.0; max_frames],
            alt: vec![0.0; max_frames],
            // Assez long pour couvrir n'importe quel filtre rechargé en direct (jusqu'à ~2,7 s à 48 kHz).
            silent_run: 0,
            tail: tail.max(1 << 17),
        };
        apo.engine = Some(engine);
        let s2 = shared.clone();
        apo.watcher = std::thread::Builder::new()
            .name("FIR DSP surveillance".into())
            .spawn(move || {
                let _ = catch_unwind(AssertUnwindSafe(|| watch(s2, cfg, corrected, err)));
            })
            .ok();
        S_OK
    })
}

unsafe extern "system" fn unlock_for_process(this: *mut c_void) -> i32 {
    guard(E_FAIL, || {
        let apo = state(this, OFF_CFG);
        if apo.engine.is_none() {
            return APOERR_ALREADY_UNLOCKED;
        }
        if let Some(e) = &apo.engine {
            log(&format!(
                "arrêt : {} tampons, valeurs invalides : {}",
                e.shared.callbacks.load(Relaxed),
                e.shared.non_finite.load(Relaxed)
            ));
        }
        apo.stop();
        S_OK
    })
}

// ───────────────────────── IAudioProcessingObjectRT ─────────────────────────

unsafe extern "system" fn apo_process(
    this: *mut c_void,
    n_in: u32,
    ins: *mut *mut ConnectionProperty,
    n_out: u32,
    outs: *mut *mut ConnectionProperty,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if n_in < 1 || n_out < 1 || ins.is_null() || outs.is_null() {
            return;
        }
        let (pin, pout) = (&mut **ins, &mut **outs);
        let frames = pin.valid_frames as usize;
        let apo = state(this, OFF_RT);
        let Some(e) = apo.engine.as_mut() else {
            // Non verrouillé : simple recopie.
            if pin.buffer != pout.buffer && pin.buffer != 0 && pout.buffer != 0 {
                std::ptr::copy_nonoverlapping(pin.buffer as *const f32, pout.buffer as *mut f32, frames * apo.channels as usize);
            }
            pout.valid_frames = pin.valid_frames;
            pout.flags = pin.flags;
            return;
        };
        if pin.buffer == 0 || pout.buffer == 0 {
            return;
        }
        let silent = pin.flags == BUFFER_SILENT;
        let flags = e.process(pin.buffer as *const f32, pout.buffer as *mut f32, frames, silent);
        pout.valid_frames = frames.min(e.shared.max_frames) as u32;
        pout.flags = flags;
    }));
}

unsafe extern "system" fn calc_input_frames(_this: *mut c_void, n: u32) -> u32 {
    n
}

unsafe extern "system" fn calc_output_frames(_this: *mut c_void, n: u32) -> u32 {
    n
}

// ───────────────────────── IAudioSystemEffects2 ─────────────────────────

unsafe extern "system" fn get_effects_list(_this: *mut c_void, ids: *mut *mut Guid, count: *mut u32, _event: *mut c_void) -> i32 {
    if ids.is_null() || count.is_null() {
        return E_POINTER;
    }
    *ids = null_mut();
    *count = 0;
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn struct_layouts_match_windows() {
        assert_eq!(std::mem::size_of::<ConnectionProperty>(), 24);
        assert_eq!(std::mem::size_of::<ConnectionDescriptor>(), 40);
        assert_eq!(std::mem::size_of::<UncompressedFormat>(), 36);
        assert_eq!(std::mem::size_of::<RegProperties>(), 16 + 4 + 512 + 512 + 32 + 16);
        assert_eq!(std::mem::offset_of!(ApoObject, rt), OFF_RT);
        assert_eq!(std::mem::offset_of!(ApoObject, cfg), OFF_CFG);
        assert_eq!(std::mem::offset_of!(ApoObject, fx2), OFF_FX2);
        assert_eq!(std::mem::offset_of!(ApoObject, inner), OFF_INNER);
    }

    /// Agrégation COM comme le fait le moteur audio : l'extérieur reçoit l'IUnknown intérieur,
    /// les interfaces délèguent leurs références à l'extérieur, la libération de l'intérieur détruit l'objet.
    #[test]
    fn aggregation_follows_com_rules() {
        static OUTER_REFS: AtomicU32 = AtomicU32::new(1);
        unsafe extern "system" fn o_qi(_: *mut c_void, _: *const Guid, _: *mut *mut c_void) -> i32 {
            E_NOINTERFACE
        }
        unsafe extern "system" fn o_add(_: *mut c_void) -> u32 {
            OUTER_REFS.fetch_add(1, SeqCst) + 1
        }
        unsafe extern "system" fn o_rel(_: *mut c_void) -> u32 {
            OUTER_REFS.fetch_sub(1, SeqCst) - 1
        }
        static OUTER_VTBL: InnerVtbl = InnerVtbl { query_interface: o_qi, add_ref: o_add, release: o_rel };
        let mut outer = RawUnknown { vtbl: &OUTER_VTBL };
        unsafe {
            let mut inner: *mut c_void = null_mut();
            let hr = create_instance(&mut outer as *mut RawUnknown as *mut c_void, &IID_IUNKNOWN, &mut inner);
            assert_eq!(hr, S_OK);
            let before = APO_OBJECTS.load(SeqCst);
            let ivt = &**(inner as *const *const InnerVtbl);
            let mut rt: *mut c_void = null_mut();
            assert_eq!((ivt.query_interface)(inner, &IID_RT, &mut rt), S_OK);
            assert_eq!(OUTER_REFS.load(SeqCst), 2, "la référence va à l'extérieur");
            let rvt = &**(rt as *const *const RtVtbl);
            assert_eq!((rvt.calc_output_frames)(rt, 480), 480);
            (rvt.release)(rt);
            assert_eq!(OUTER_REFS.load(SeqCst), 1);
            assert_eq!((ivt.release)(inner), 0);
            assert_eq!(APO_OBJECTS.load(SeqCst), before - 1, "objet détruit");
        }
    }

    /// Simule le moteur audio : 2 voies entrelacées, filtre sur la voie 2 seulement.
    #[test]
    fn engine_processes_only_configured_channels() {
        let shared = Arc::new(Shared {
            pending: (0..2).map(|_| AtomicPtr::new(null_mut())).collect(),
            retired: (0..2).map(|_| AtomicPtr::new(null_mut())).collect(),
            bypass_target: AtomicBool::new(false),
            reset_request: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            worst_ns_window: AtomicU64::new(0),
            non_finite: AtomicU64::new(0),
            callbacks: AtomicU64::new(0),
            latency: AtomicUsize::new(0),
            rate: 48_000.0,
            channels: 2,
            max_frames: 480,
        });
        let mut e = Engine {
            shared,
            slots: vec![Box::new(Slot(None)), Box::new(Slot(Some(ChannelChain::new(-6.0206, &[], None, BLOCK))))],
            bypass_now: false,
            dry: vec![0.0; 480],
            work: vec![0.0; 480],
            alt: vec![0.0; 480],
            silent_run: 0,
            tail: 1000,
        };
        let mut buf: Vec<f32> = (0..960).map(|i| if i % 2 == 0 { 0.25 } else { 1.0 }).collect();
        let p = buf.as_mut_ptr();
        let flags = unsafe { e.process(p, p, 480, false) };
        assert_eq!(flags, BUFFER_VALID);
        assert!(buf.chunks(2).all(|f| f[0] == 0.25), "voie 1 intacte");
        assert!(buf.chunks(2).all(|f| (f[1] - 0.5).abs() < 1e-4), "voie 2 à −6 dB");
    }
}
