//! Commandes ASIO de l'outil `firdsp` : liste des pilotes et sonde (envoie uniquement du silence).

use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Result};
use firdsp_asio_sys::driver::AsioDriver;
use firdsp_asio_sys::registry::{inproc_server_path, list_asio_drivers};
use firdsp_asio_sys::sample::{bytes_per_sample, type_name};
use firdsp_asio_sys::*;

#[link(name = "user32")]
extern "system" {
    fn GetDesktopWindow() -> *mut c_void;
}

pub fn list() -> Result<()> {
    let drivers = list_asio_drivers();
    if drivers.is_empty() {
        println!("Aucun pilote ASIO trouvé.");
    }
    for d in drivers {
        let dll = d.clsid.as_ref().and_then(inproc_server_path).unwrap_or_else(|| "(DLL 64 bits non enregistrée)".into());
        println!("{}\n    {}", d.name, dll);
    }
    Ok(())
}

static CALLS: AtomicU64 = AtomicU64::new(0);
static RESET_REQUESTED: AtomicBool = AtomicBool::new(false);
/// (tampon A, tampon B, octets) des sorties actives, mises à zéro à chaque cycle.
static OUTPUTS: Mutex<Vec<(usize, usize, usize)>> = Mutex::new(Vec::new());

unsafe extern "C" fn on_buffer_switch(index: i32, _direct: AsioBool) {
    if let Ok(outs) = OUTPUTS.try_lock() {
        for &(a, b, bytes) in outs.iter() {
            let p = if index & 1 == 0 { a } else { b } as *mut u8;
            std::ptr::write_bytes(p, 0, bytes);
        }
    }
    CALLS.fetch_add(1, Relaxed);
}

unsafe extern "C" fn on_rate_change(_rate: f64) {}

unsafe extern "C" fn on_message(selector: i32, value: i32, _msg: *mut c_void, _opt: *mut f64) -> i32 {
    match selector {
        msg::SELECTOR_SUPPORTED => matches!(
            value,
            msg::ENGINE_VERSION | msg::RESET_REQUEST | msg::RESYNC_REQUEST | msg::LATENCIES_CHANGED
        ) as i32,
        msg::ENGINE_VERSION => 2,
        msg::RESET_REQUEST => {
            RESET_REQUESTED.store(true, Relaxed);
            1
        }
        msg::RESYNC_REQUEST | msg::LATENCIES_CHANGED => 1,
        _ => 0,
    }
}

static mut CALLBACKS: AsioCallbacks = AsioCallbacks {
    buffer_switch: Some(on_buffer_switch),
    sample_rate_did_change: Some(on_rate_change),
    asio_message: Some(on_message),
    buffer_switch_time_info: None,
};

/// Ouvre un pilote, affiche ses caractéristiques et le fait tourner en n'envoyant que du silence.
pub fn probe(name: Option<&str>, dll: Option<&Path>, config: Option<&Path>, seconds: f64, channels: &[u32]) -> Result<()> {
    if let Some(c) = config {
        std::env::set_var("FIRDSP_CONFIG", c);
    }
    unsafe { CoInitializeEx(std::ptr::null_mut(), COINIT_APARTMENTTHREADED) };

    let mut drv = match (dll, name) {
        (Some(path), _) => AsioDriver::load_from_dll(path, &FIRDSP_ASIO_CLSID)?,
        (None, Some(n)) => AsioDriver::load_by_name(n)?,
        (None, None) => bail!("indiquez un nom de pilote ou --dll"),
    };
    if !drv.init(unsafe { GetDesktopWindow() }) {
        bail!("init refusé : {}", drv.error_message());
    }
    let asio_err = |e: AsioError| anyhow!("{} ({e})", error_name(e));

    println!("Pilote        : {} (version {})", drv.driver_name(), drv.driver_version());
    let (nin, nout) = drv.channels().map_err(asio_err)?;
    println!("Canaux        : {nin} entrées, {nout} sorties");
    let (min, max, pref, gran) = drv.buffer_size().map_err(asio_err)?;
    println!("Tampons       : min {min}, max {max}, préféré {pref}, granularité {gran}");
    let sr = drv.sample_rate().map_err(asio_err)?;
    let rates: Vec<String> =
        [44_100.0, 48_000.0, 88_200.0, 96_000.0, 176_400.0, 192_000.0].iter().filter(|&&r| drv.can_sample_rate(r)).map(|r| format!("{}", r / 1000.0)).collect();
    println!("Fréquence     : {sr} Hz (possibles : {} kHz)", rates.join(", "));

    let mut infos = Vec::new();
    for &c in channels {
        if c == 0 || c as i32 > nout {
            bail!("sortie {c} inexistante (1 à {nout})");
        }
        let ci = drv.channel_info(c as i32 - 1, false).map_err(asio_err)?;
        println!("Sortie {c:<6} : « {} », {}", ci.name(), type_name(ci.sample_type));
        infos.push((ci.sample_type, AsioBufferInfo { is_input: ASIO_FALSE, channel_num: c as i32 - 1, buffers: [std::ptr::null_mut(); 2] }));
    }

    let mut bufs: Vec<AsioBufferInfo> = infos.iter().map(|(_, b)| *b).collect();
    unsafe { drv.create_buffers(&mut bufs, pref, std::ptr::addr_of_mut!(CALLBACKS)) }.map_err(asio_err)?;
    {
        let mut outs = OUTPUTS.lock().unwrap();
        outs.clear();
        for ((st, _), b) in infos.iter().zip(&bufs) {
            let bytes = bytes_per_sample(*st).unwrap_or(4) * pref as usize;
            outs.push((b.buffers[0] as usize, b.buffers[1] as usize, bytes));
            unsafe {
                std::ptr::write_bytes(b.buffers[0] as *mut u8, 0, bytes);
                std::ptr::write_bytes(b.buffers[1] as *mut u8, 0, bytes);
            }
        }
    }
    let (lin, lout) = drv.latencies().map_err(asio_err)?;
    println!(
        "Latences      : entrée {lin} éch. ({:.1} ms), sortie {lout} éch. ({:.1} ms)",
        lin as f64 * 1000.0 / sr,
        lout as f64 * 1000.0 / sr
    );
    println!("Ready (outputReady) : {}", if drv.output_ready() == ASE_OK { "pris en charge" } else { "non" });

    println!("Lecture de {seconds} s de silence…");
    CALLS.store(0, Relaxed);
    drv.start().map_err(asio_err)?;
    let t0 = Instant::now();
    std::thread::sleep(Duration::from_secs_f64(seconds));
    let elapsed = t0.elapsed().as_secs_f64();
    drv.stop().map_err(asio_err)?;
    let calls = CALLS.load(Relaxed);
    let expected = elapsed * sr / pref as f64;
    println!("Cycles audio  : {calls} reçus, ≈ {expected:.0} attendus ({:.1} %)", 100.0 * calls as f64 / expected);
    if RESET_REQUESTED.load(Relaxed) {
        println!("⚠ Le pilote a demandé une réinitialisation pendant le test.");
    }
    OUTPUTS.lock().unwrap().clear();
    drv.dispose_buffers().map_err(asio_err)?;
    drop(drv);
    Ok(())
}

pub fn default_dll() -> PathBuf {
    std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("firdsp_asio.dll"))).unwrap_or_default()
}
