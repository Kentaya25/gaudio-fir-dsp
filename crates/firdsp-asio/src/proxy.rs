//! L'objet COM `IASIO` de FIR DSP : il ouvre le vrai pilote et s'intercale dans chaque tampon.
//!
//! Chemin audio d'une sortie corrigée :
//! ```text
//! hôte écrit dans NOTRE tampon → (retour de bufferSwitch ou outputReady) → conversion f32
//!   → préampli + biquads + FIR (latence nulle, bloc = tampon ASIO) → conversion → tampon du vrai pilote
//! ```
//! Les sorties sans filtre et toutes les entrées utilisent directement les tampons du vrai pilote : bit-perfect.
//!
//! Un thread de surveillance relit les réglages dès que l'application FIR DSP les modifie : nouveaux filtres
//! et ON/OFF sont appliqués en direct, par un fondu d'un tampon (pas de clic). Il publie aussi l'état du
//! pilote (`status.toml`) pour l'application.

use std::cell::UnsafeCell;
use std::ffi::{c_char, c_void};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicPtr, AtomicU32, AtomicU64, Ordering::*};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

use firdsp_asio_sys::driver::AsioDriver;
use firdsp_asio_sys::sample::{bytes_per_sample, read_f32, type_name, write_f32};
use firdsp_asio_sys::*;
use firdsp_core::chain::ChannelChain;

use crate::config::{self, Config, Status};
use crate::log::log;
use crate::plan::plan;

pub static OBJECTS: AtomicI32 = AtomicI32::new(0);
static INSTANCE: AtomicPtr<ProxyObject> = AtomicPtr::new(null_mut());

#[repr(C)]
pub struct ProxyObject {
    vtbl: *const IAsioVtbl,
    refs: AtomicU32,
    state: UnsafeCell<Proxy>,
}

pub fn create() -> *mut ProxyObject {
    OBJECTS.fetch_add(1, SeqCst);
    Box::into_raw(Box::new(ProxyObject { vtbl: &VTBL, refs: AtomicU32::new(1), state: UnsafeCell::new(Proxy::default()) }))
}

/// Tampon aligné sur 64 octets (certains hôtes font des accès SIMD alignés).
#[derive(Clone, Copy)]
#[repr(C, align(64))]
struct Line([u8; 64]);

struct AlignedBuf(Vec<Line>);

impl AlignedBuf {
    fn new(bytes: usize) -> Self {
        AlignedBuf(vec![Line([0; 64]); bytes.div_ceil(64)])
    }
    fn ptr(&mut self) -> *mut u8 {
        self.0.as_mut_ptr() as *mut u8
    }
}

struct Route {
    channel: u32,
    sample_type: i32,
    bytes: usize,
    host_bufs: [AlignedBuf; 2],
    real_bufs: [*mut u8; 2],
    chain: Box<ChannelChain>,
    /// Nouvelle chaîne déposée par le thread de surveillance, prise par le thread audio.
    pending: AtomicPtr<ChannelChain>,
    /// Ancienne chaîne rendue par le thread audio, libérée par le thread de surveillance.
    retired: AtomicPtr<ChannelChain>,
    dry: Vec<f32>,
    work: Vec<f32>,
    alt: Vec<f32>,
}

impl Drop for Route {
    fn drop(&mut self) {
        for p in [self.pending.swap(null_mut(), SeqCst), self.retired.swap(null_mut(), SeqCst)] {
            if !p.is_null() {
                drop(unsafe { Box::from_raw(p) });
            }
        }
    }
}

#[derive(Default)]
struct Stats {
    callbacks: AtomicU64,
    worst_ns_window: AtomicU64,
    worst_ns_total: AtomicU64,
    non_finite: AtomicU64,
}

struct Watcher {
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

#[derive(Default)]
pub struct Proxy {
    real: Option<AsioDriver>,
    error: String,
    config: Option<Config>,
    host_cb: AsioCallbacks,
    our_cb: AsioCallbacks,
    routes: Vec<Route>,
    buffer_size: usize,
    sample_rate: f64,
    extra_latency: i32,
    running: bool,
    current_index: AtomicI32,
    processed: AtomicBool,
    /// Demandé par les réglages (ON/OFF de l'application).
    bypass_target: AtomicBool,
    /// Fréquence changée pendant le fonctionnement : filtres hors circuit jusqu'à createBuffers.
    rate_mismatch: AtomicBool,
    /// État effectif côté thread audio.
    bypass_now: bool,
    stats: Stats,
    watcher: Option<Watcher>,
}

impl Drop for Proxy {
    fn drop(&mut self) {
        self.stop_watcher();
        if let Some(real) = &mut self.real {
            if self.running {
                let _ = real.stop();
            }
            if !self.routes.is_empty() {
                let _ = real.dispose_buffers();
            }
        }
    }
}


fn base_dir() -> PathBuf {
    config::shared_dir()
}

fn host_name() -> String {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .unwrap_or_default()
}


struct SendPtr(*mut Proxy);
unsafe impl Send for SendPtr {}

fn mtime(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

impl Proxy {
    fn finish(&mut self, index: i32) {
        if !self.processed.swap(true, AcqRel) {
            self.process_outputs(index);
        }
    }

    /// Thread audio : aucune allocation, aucun verrou, aucune entrée/sortie.
    fn process_outputs(&mut self, index: i32) {
        let t0 = Instant::now();
        let idx = (index & 1) as usize;
        let was_bypass = self.bypass_now;
        let will_bypass = self.bypass_target.load(Acquire) || self.rate_mismatch.load(Acquire);
        let n = self.buffer_size;
        for r in &mut self.routes {
            let src = r.host_bufs[idx].ptr();
            let dst = r.real_bufs[idx];
            if dst.is_null() {
                continue;
            }
            let newer = r.pending.swap(null_mut(), AcqRel);
            let mut old = (!newer.is_null()).then(|| std::mem::replace(&mut r.chain, unsafe { Box::from_raw(newer) }));

            unsafe {
                if (was_bypass && will_bypass && old.is_none()) || !read_f32(r.sample_type, src, &mut r.dry) {
                    // Hors circuit stable (ou format inconnu) : copie brute, bit-perfect.
                    std::ptr::copy_nonoverlapping(src, dst, r.bytes * n);
                } else {
                    // Signal « avant » : sec si on était hors circuit, sinon chaîne actuelle (ou ancienne).
                    r.work.copy_from_slice(&r.dry);
                    if !was_bypass {
                        match old.as_mut() {
                            Some(o) => o.process(&mut r.work),
                            None => r.chain.process(&mut r.work),
                        }
                    }
                    // Transition (ON/OFF ou nouveau filtre) : fondu d'un tampon vers le signal « après ».
                    if was_bypass != will_bypass || old.is_some() {
                        r.alt.copy_from_slice(&r.dry);
                        if !will_bypass {
                            if was_bypass {
                                r.chain.reset();
                            }
                            r.chain.process(&mut r.alt);
                        }
                        let step = 1.0 / n as f32;
                        for (i, (w, a)) in r.work.iter_mut().zip(&r.alt).enumerate() {
                            let t = (i + 1) as f32 * step;
                            *w = *w * (1.0 - t) + *a * t;
                        }
                    }
                    if r.work.iter().any(|v| !v.is_finite()) {
                        r.work.fill(0.0);
                        r.chain.reset();
                        self.stats.non_finite.fetch_add(1, Relaxed);
                    }
                    write_f32(r.sample_type, &r.work, dst);
                    if let Some(o) = old {
                        let raw = Box::into_raw(o);
                        if r.retired.compare_exchange(null_mut(), raw, AcqRel, Acquire).is_err() {
                            // Cas improbable : le thread de surveillance n'a pas encore libéré la précédente.
                            std::mem::forget(Box::from_raw(raw));
                        }
                    }
                }
            }
        }
        self.bypass_now = will_bypass;
        self.stats.callbacks.fetch_add(1, Relaxed);
        let ns = t0.elapsed().as_nanos() as u64;
        self.stats.worst_ns_window.fetch_max(ns, Relaxed);
        self.stats.worst_ns_total.fetch_max(ns, Relaxed);
    }

    /// Prépare les sorties corrigées et remplace leurs tampons par les nôtres dans `infos`.
    fn build_routes(&mut self, infos: &mut [AsioBufferInfo]) {
        let Some(cfg) = self.config.clone() else { return };
        let Some(real) = &self.real else { return };
        let size = self.buffer_size;

        // Sorties déclarées, utilisées par le logiciel et dans un format connu.
        let mut slots = Vec::new();
        for o in &cfg.outputs {
            let ch = o.channel as i32 - 1;
            let Some(i) = infos.iter().position(|b| b.is_input == ASIO_FALSE && b.channel_num == ch) else { continue };
            match real.channel_info(ch, false) {
                Ok(info) => match bytes_per_sample(info.sample_type) {
                    Some(bytes) => slots.push((o.channel, i, info.sample_type, bytes)),
                    None => log(&format!("sortie {} : {} → transmise sans correction", o.channel, type_name(info.sample_type))),
                },
                Err(e) => log(&format!("sortie {} : infos canal indisponibles ({})", o.channel, error_name(e))),
            }
        }

        let (plan, err) = plan(&cfg, self.sample_rate, &|c| slots.iter().any(|s| s.0 == c), &base_dir());
        if !err.is_empty() {
            self.error = err;
        }
        for (channel, i, st, bytes) in slots {
            let Some(chain) = plan.chain_for(channel, size) else { continue };
            let mut host_bufs = [AlignedBuf::new(bytes * size), AlignedBuf::new(bytes * size)];
            let info = &mut infos[i];
            let real_bufs = [info.buffers[0] as *mut u8, info.buffers[1] as *mut u8];
            info.buffers = [host_bufs[0].ptr() as *mut c_void, host_bufs[1].ptr() as *mut c_void];
            self.routes.push(Route {
                channel,
                sample_type: st,
                bytes,
                host_bufs,
                real_bufs,
                chain: Box::new(chain),
                pending: AtomicPtr::new(null_mut()),
                retired: AtomicPtr::new(null_mut()),
                dry: vec![0.0; size],
                work: vec![0.0; size],
                alt: vec![0.0; size],
            });
        }
        if plan.auto_db != 0.0 {
            log(&format!("préampli automatique : {:+.2} dB", plan.auto_db));
        }
        self.extra_latency = if cfg.report_latency { plan.max_delay as i32 } else { 0 };
        let bypass = !cfg.enabled;
        self.bypass_target.store(bypass, Release);
        self.bypass_now = bypass;
        if bypass {
            log("correction coupée (OFF) : transmission bit-perfect");
        }
    }

    fn status(&self, running: bool) -> Status {
        let budget_ns = if self.sample_rate > 0.0 { self.buffer_size as f64 / self.sample_rate * 1e9 } else { 0.0 };
        let worst = self.stats.worst_ns_window.swap(0, Relaxed) as f64;
        Status {
            host: host_name(),
            running,
            sample_rate: self.sample_rate,
            buffer_size: self.buffer_size as u32,
            corrected: self.routes.iter().map(|r| r.channel).collect(),
            bypassed: self.bypass_target.load(Relaxed) || self.rate_mismatch.load(Relaxed),
            extra_latency: self.extra_latency,
            load_percent: if budget_ns > 0.0 { 100.0 * worst / budget_ns } else { 0.0 },
            updated: config::now_unix(),
            message: self.error.clone(),
        }
    }

    fn start_watcher(&mut self) {
        self.stop_watcher();
        let stop = Arc::new(AtomicBool::new(false));
        let ptr = SendPtr(self as *mut Proxy);
        let s = stop.clone();
        let handle = std::thread::Builder::new().name("FIR DSP surveillance".into()).spawn(move || {
            let ptr = ptr;
            let _ = catch_unwind(AssertUnwindSafe(|| watch(ptr.0, &s)));
        });
        self.watcher = handle.ok().map(|h| Watcher { stop, handle: Some(h) });
    }

    fn stop_watcher(&mut self) {
        if let Some(mut w) = self.watcher.take() {
            w.stop.store(true, SeqCst);
            if let Some(h) = w.handle.take() {
                let _ = h.join();
            }
        }
    }
}

/// Thread de surveillance : libère les anciennes chaînes, applique les nouveaux réglages, publie l'état.
fn watch(p: *mut Proxy, stop: &AtomicBool) {
    // Seuls les champs atomiques et ceux figés pendant le fonctionnement (routes, fréquence…) sont touchés ici.
    let p = unsafe { &*p };
    let path = config::config_path();
    let mut last_mtime = mtime(&path);
    let mut last_status = Instant::now() - Duration::from_secs(10);
    let mut current = p.config.clone();
    while !stop.load(Acquire) {
        std::thread::sleep(Duration::from_millis(150));
        for r in &p.routes {
            let old = r.retired.swap(null_mut(), AcqRel);
            if !old.is_null() {
                drop(unsafe { Box::from_raw(old) });
            }
        }
        let m = mtime(&path);
        if m != last_mtime {
            last_mtime = m;
            std::thread::sleep(Duration::from_millis(50)); // laisse l'écriture se terminer
            match config::load(&path) {
                Ok(cfg) => {
                    reload(p, current.as_ref(), &cfg);
                    current = Some(cfg);
                }
                Err(e) => log(&format!("réglages illisibles, ignorés : {e}")),
            }
        }
        if last_status.elapsed() >= Duration::from_millis(500) {
            config::write_status(&p.status(p.running));
            last_status = Instant::now();
        }
    }
}

fn reload(p: &Proxy, old: Option<&Config>, cfg: &Config) {
    p.bypass_target.store(!cfg.enabled, Release);
    if old.is_some_and(|o| !o.target.eq_ignore_ascii_case(&cfg.target)) {
        log("carte changée : relance l'audio du logiciel pour l'utiliser");
    }
    // Seules les chaînes changent en direct : comparer sans le champ `enabled`.
    let strip = |c: &Config| Config { enabled: true, ..c.clone() };
    if old.is_some_and(|o| strip(o) == strip(cfg)) {
        log(if cfg.enabled { "correction activée (ON)" } else { "correction coupée (OFF)" });
        return;
    }
    let channels: Vec<u32> = p.routes.iter().map(|r| r.channel).collect();
    let (plan, _) = plan(cfg, p.sample_rate, &|c| channels.contains(&c), &base_dir());
    for r in &p.routes {
        let chain = plan.chain_for(r.channel, p.buffer_size).unwrap_or_else(|| {
            log(&format!("sortie {} : plus de filtre (neutre ; bit-perfect au prochain démarrage audio)", r.channel));
            ChannelChain::new_fixed_block(0.0, &[], None, p.buffer_size)
        });
        let prev = r.pending.swap(Box::into_raw(Box::new(chain)), AcqRel);
        if !prev.is_null() {
            drop(unsafe { Box::from_raw(prev) }); // jamais pris par le thread audio
        }
    }
    for (c, _) in &plan.items {
        if !channels.contains(c) {
            log(&format!("sortie {c} : nouvelle sortie, relance l'audio du logiciel pour l'activer"));
        }
    }
    log("réglages appliqués en direct");
}

fn instance<'a>() -> Option<&'a mut Proxy> {
    let p = INSTANCE.load(Acquire);
    if p.is_null() {
        None
    } else {
        Some(unsafe { &mut *(*p).state.get() })
    }
}

unsafe fn state<'a>(this: *mut IAsio) -> &'a mut Proxy {
    &mut *(*(this as *mut ProxyObject)).state.get()
}

fn guard<T>(fallback: T, f: impl FnOnce() -> T) -> T {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|_| {
        log("erreur interne (panique interceptée)");
        fallback
    })
}

// ───────────────────────── Callbacks appelés par le vrai pilote ─────────────────────────

unsafe extern "C" fn cb_buffer_switch(index: i32, direct: AsioBool) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let Some(p) = instance() else { return };
        p.current_index.store(index, Release);
        p.processed.store(false, Release);
        if let Some(f) = p.host_cb.buffer_switch {
            f(index, direct);
        }
        p.finish(index);
    }));
}

unsafe extern "C" fn cb_buffer_switch_time_info(params: *mut c_void, index: i32, direct: AsioBool) -> *mut c_void {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(p) = instance() else { return params };
        p.current_index.store(index, Release);
        p.processed.store(false, Release);
        let r = if let Some(f) = p.host_cb.buffer_switch_time_info {
            f(params, index, direct)
        } else {
            if let Some(f) = p.host_cb.buffer_switch {
                f(index, direct);
            }
            params
        };
        p.finish(index);
        r
    }))
    .unwrap_or(params)
}

unsafe extern "C" fn cb_sample_rate_did_change(rate: f64) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let Some(p) = instance() else { return };
        if (rate - p.sample_rate).abs() > 0.5 {
            p.rate_mismatch.store(true, Release);
        }
        if let Some(f) = p.host_cb.sample_rate_did_change {
            f(rate);
        }
    }));
}

unsafe extern "C" fn cb_asio_message(selector: i32, value: i32, message: *mut c_void, opt: *mut f64) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(p) = instance() else { return 0 };
        match p.host_cb.asio_message {
            Some(f) => f(selector, value, message, opt),
            None => 0,
        }
    }))
    .unwrap_or(0)
}

// ───────────────────────── Méthodes IASIO appelées par l'hôte ─────────────────────────

macro_rules! real {
    ($p:expr) => {
        match $p.real.as_mut() {
            Some(r) => r,
            None => return ASE_NOT_PRESENT,
        }
    };
}

unsafe extern "system" fn query_interface(this: *mut IAsio, iid: *const Guid, ppv: *mut *mut c_void) -> i32 {
    if ppv.is_null() {
        return 0x8000_4003u32 as i32; // E_POINTER
    }
    if !iid.is_null() && (*iid == IID_IUNKNOWN || *iid == FIRDSP_ASIO_CLSID) {
        add_ref(this);
        *ppv = this as *mut c_void;
        0
    } else {
        *ppv = null_mut();
        0x8000_4002u32 as i32 // E_NOINTERFACE
    }
}

unsafe extern "system" fn add_ref(this: *mut IAsio) -> u32 {
    (*(this as *mut ProxyObject)).refs.fetch_add(1, SeqCst) + 1
}

unsafe extern "system" fn release(this: *mut IAsio) -> u32 {
    let obj = this as *mut ProxyObject;
    let left = (*obj).refs.fetch_sub(1, SeqCst) - 1;
    if left == 0 {
        let _ = INSTANCE.compare_exchange(obj, null_mut(), SeqCst, SeqCst);
        guard((), || drop(Box::from_raw(obj)));
        OBJECTS.fetch_sub(1, SeqCst);
        log("pilote libéré");
    }
    left
}

unsafe extern "system" fn init(this: *mut IAsio, sys_handle: *mut c_void) -> AsioBool {
    guard(ASIO_FALSE, || {
        let p = state(this);
        let path = config::config_path();
        let cfg = match config::load(&path) {
            Ok(c) => c,
            Err(_) if !path.exists() => Config::default(),
            Err(e) => {
                p.error = format!("Réglages illisibles, ouvre l'application FIR DSP : {e}");
                log(&p.error);
                return ASIO_FALSE;
            }
        };
        if cfg.target.trim().is_empty() {
            p.error = "Aucune carte son choisie : ouvre l'application FIR DSP".into();
            log(&p.error);
            return ASIO_FALSE;
        }
        if cfg.target.eq_ignore_ascii_case(FIRDSP_ASIO_NAME) || cfg.target.eq_ignore_ascii_case(firdsp_asio_sys::FIRDSP_ASIO_LEGACY_NAME) {
            p.error = "FIR DSP ne peut pas se choisir lui-même comme carte son".into();
            log(&p.error);
            return ASIO_FALSE;
        }
        // L'entrée de la carte peut être redirigée vers FIR DSP : on ouvre le vrai pilote par son identifiant d'origine.
        let loaded = crate::integration::real_asio_clsid(&cfg.target)
            .and_then(|clsid| AsioDriver::load_clsid(&clsid).map_err(|e| format!("{e}")));
        let mut real = match loaded {
            Ok(r) => r,
            Err(e) => {
                p.error = format!("{e}");
                log(&p.error);
                return ASIO_FALSE;
            }
        };
        if !real.init(sys_handle) {
            p.error = format!("{} : {}", cfg.target, real.error_message());
            log(&format!("échec de l'initialisation de la carte — {}", p.error));
            return ASIO_FALSE;
        }
        log(&format!("init : carte « {} » (version {}) dans {}", real.driver_name(), real.driver_version(), host_name()));
        p.real = Some(real);
        p.config = Some(cfg);
        p.error.clear();
        INSTANCE.store(this as *mut ProxyObject, Release);
        ASIO_TRUE
    })
}

unsafe extern "system" fn get_driver_name(_this: *mut IAsio, name: *mut c_char) {
    guard((), || {
        if !name.is_null() {
            // Entrée de la carte redirigée : les logiciels doivent continuer à voir le nom de la carte.
            let shown = crate::integration::hooked_driver_name().unwrap_or_else(|| FIRDSP_ASIO_NAME.to_owned());
            string_to_c_buf(&shown, std::slice::from_raw_parts_mut(name, 32));
        }
    })
}

unsafe extern "system" fn get_driver_version(_this: *mut IAsio) -> i32 {
    1
}

unsafe extern "system" fn get_error_message(this: *mut IAsio, msg: *mut c_char) {
    guard((), || {
        if msg.is_null() {
            return;
        }
        let p = state(this);
        let text = if p.error.is_empty() { p.real.as_ref().map(|r| r.error_message()).unwrap_or_default() } else { p.error.clone() };
        string_to_c_buf(&text, std::slice::from_raw_parts_mut(msg, 124));
    })
}

unsafe extern "system" fn start(this: *mut IAsio) -> AsioError {
    guard(ASE_HW_MALFUNCTION, || {
        let p = state(this);
        let real = real!(p);
        let e = (real.vt().start)(real.raw());
        p.running = e == ASE_OK;
        e
    })
}

unsafe extern "system" fn stop(this: *mut IAsio) -> AsioError {
    guard(ASE_HW_MALFUNCTION, || {
        let p = state(this);
        let real = real!(p);
        let e = (real.vt().stop)(real.raw());
        p.running = false;
        e
    })
}

unsafe extern "system" fn get_channels(this: *mut IAsio, i: *mut i32, o: *mut i32) -> AsioError {
    guard(ASE_HW_MALFUNCTION, || {
        let real = real!(state(this));
        (real.vt().get_channels)(real.raw(), i, o)
    })
}

unsafe extern "system" fn get_latencies(this: *mut IAsio, i: *mut i32, o: *mut i32) -> AsioError {
    guard(ASE_HW_MALFUNCTION, || {
        let p = state(this);
        let extra = p.extra_latency;
        let real = real!(p);
        let e = (real.vt().get_latencies)(real.raw(), i, o);
        if e == ASE_OK && !o.is_null() {
            *o += extra;
        }
        e
    })
}

unsafe extern "system" fn get_buffer_size(this: *mut IAsio, a: *mut i32, b: *mut i32, c: *mut i32, d: *mut i32) -> AsioError {
    guard(ASE_HW_MALFUNCTION, || {
        let real = real!(state(this));
        (real.vt().get_buffer_size)(real.raw(), a, b, c, d)
    })
}

unsafe extern "system" fn can_sample_rate(this: *mut IAsio, rate: f64) -> AsioError {
    guard(ASE_HW_MALFUNCTION, || {
        let real = real!(state(this));
        (real.vt().can_sample_rate)(real.raw(), rate)
    })
}

unsafe extern "system" fn get_sample_rate(this: *mut IAsio, rate: *mut f64) -> AsioError {
    guard(ASE_HW_MALFUNCTION, || {
        let real = real!(state(this));
        (real.vt().get_sample_rate)(real.raw(), rate)
    })
}

unsafe extern "system" fn set_sample_rate(this: *mut IAsio, rate: f64) -> AsioError {
    guard(ASE_HW_MALFUNCTION, || {
        let p = state(this);
        let real = real!(p);
        let e = (real.vt().set_sample_rate)(real.raw(), rate);
        if e == ASE_OK && !p.routes.is_empty() && (rate - p.sample_rate).abs() > 0.5 {
            p.rate_mismatch.store(true, Release);
            log(&format!("fréquence changée en {rate} Hz avec les tampons actifs : correction suspendue"));
        }
        e
    })
}

unsafe extern "system" fn get_clock_sources(this: *mut IAsio, c: *mut AsioClockSource, n: *mut i32) -> AsioError {
    guard(ASE_HW_MALFUNCTION, || {
        let real = real!(state(this));
        (real.vt().get_clock_sources)(real.raw(), c, n)
    })
}

unsafe extern "system" fn set_clock_source(this: *mut IAsio, r: i32) -> AsioError {
    guard(ASE_HW_MALFUNCTION, || {
        let real = real!(state(this));
        (real.vt().set_clock_source)(real.raw(), r)
    })
}

unsafe extern "system" fn get_sample_position(this: *mut IAsio, pos: *mut AsioI64, ts: *mut AsioI64) -> AsioError {
    // Appelé depuis le thread audio par beaucoup d'hôtes : pas de journalisation ici.
    let Some(real) = state(this).real.as_ref() else { return ASE_NOT_PRESENT };
    (real.vt().get_sample_position)(real.raw(), pos, ts)
}

unsafe extern "system" fn get_channel_info(this: *mut IAsio, info: *mut AsioChannelInfo) -> AsioError {
    guard(ASE_HW_MALFUNCTION, || {
        let real = real!(state(this));
        (real.vt().get_channel_info)(real.raw(), info)
    })
}

unsafe extern "system" fn create_buffers(
    this: *mut IAsio,
    infos: *mut AsioBufferInfo,
    n: i32,
    size: i32,
    callbacks: *mut AsioCallbacks,
) -> AsioError {
    guard(ASE_HW_MALFUNCTION, || {
        let p = state(this);
        if callbacks.is_null() || infos.is_null() || n <= 0 || size <= 0 {
            return ASE_INVALID_PARAMETER;
        }
        if p.real.is_none() {
            return ASE_NOT_PRESENT;
        }
        p.stop_watcher();
        // Relit les réglages : l'application a pu les changer depuis init.
        if let Ok(c) = config::load(&config::config_path()) {
            p.config = Some(c);
        }
        p.host_cb = *callbacks;
        p.our_cb = AsioCallbacks {
            buffer_switch: Some(cb_buffer_switch),
            sample_rate_did_change: Some(cb_sample_rate_did_change),
            asio_message: Some(cb_asio_message),
            buffer_switch_time_info: Some(cb_buffer_switch_time_info),
        };
        p.routes.clear();
        p.extra_latency = 0;
        p.buffer_size = size as usize;
        p.rate_mismatch.store(false, Release);
        INSTANCE.store(this as *mut ProxyObject, Release);

        let real = p.real.as_mut().unwrap();
        let e = (real.vt().create_buffers)(real.raw(), infos, n, size, &mut p.our_cb);
        if e != ASE_OK {
            log(&format!("createBuffers refusé par la carte : {}", error_name(e)));
            return e;
        }
        p.sample_rate = real.sample_rate().unwrap_or(0.0);
        log(&format!("createBuffers : {n} canaux, tampon {size}, {} Hz", p.sample_rate));
        let infos = std::slice::from_raw_parts_mut(infos, n as usize);
        if p.sample_rate > 0.0 {
            p.build_routes(infos);
        } else {
            log("fréquence inconnue : aucune correction");
        }
        if p.routes.is_empty() {
            log("aucune sortie corrigée : transmission bit-perfect");
        }
        p.start_watcher();
        ASE_OK
    })
}

unsafe extern "system" fn dispose_buffers(this: *mut IAsio) -> AsioError {
    guard(ASE_HW_MALFUNCTION, || {
        let p = state(this);
        p.stop_watcher();
        let real = real!(p);
        let e = (real.vt().dispose_buffers)(real.raw());
        let calls = p.stats.callbacks.load(Relaxed);
        if calls > 0 && p.sample_rate > 0.0 {
            let worst_us = p.stats.worst_ns_total.load(Relaxed) as f64 / 1000.0;
            let budget_us = p.buffer_size as f64 / p.sample_rate * 1e6;
            log(&format!(
                "bilan : {calls} tampons, pire traitement {worst_us:.0} µs ({:.0} % du temps disponible), valeurs invalides : {}",
                100.0 * worst_us / budget_us,
                p.stats.non_finite.load(Relaxed)
            ));
        }
        p.stats = Stats::default();
        p.routes.clear();
        config::write_status(&p.status(false));
        e
    })
}

unsafe extern "system" fn control_panel(_this: *mut IAsio) -> AsioError {
    // Le bouton « Panneau de configuration ASIO » des logiciels ouvre l'application FIR DSP.
    guard(ASE_NOT_PRESENT, || match crate::app_path() {
        Some(exe) if exe.exists() => match std::process::Command::new(exe).spawn() {
            Ok(_) => ASE_OK,
            Err(_) => ASE_NOT_PRESENT,
        },
        _ => ASE_NOT_PRESENT,
    })
}

unsafe extern "system" fn future(this: *mut IAsio, selector: i32, opt: *mut c_void) -> AsioError {
    guard(ASE_HW_MALFUNCTION, || {
        let real = real!(state(this));
        (real.vt().future)(real.raw(), selector, opt)
    })
}

unsafe extern "system" fn output_ready(this: *mut IAsio) -> AsioError {
    // Appelé depuis le thread audio, pendant bufferSwitch : on corrige avant que le pilote n'envoie.
    let p = state(this);
    let index = p.current_index.load(Acquire);
    let _ = catch_unwind(AssertUnwindSafe(|| p.finish(index)));
    let Some(real) = p.real.as_ref() else { return ASE_NOT_PRESENT };
    (real.vt().output_ready)(real.raw())
}

static VTBL: IAsioVtbl = IAsioVtbl {
    query_interface,
    add_ref,
    release,
    init,
    get_driver_name,
    get_driver_version,
    get_error_message,
    start,
    stop,
    get_channels,
    get_latencies,
    get_buffer_size,
    can_sample_rate,
    get_sample_rate,
    set_sample_rate,
    get_clock_sources,
    set_clock_source,
    get_sample_position,
    get_channel_info,
    create_buffers,
    dispose_buffers,
    control_panel,
    future,
    output_ready,
};
