//! Stato della scheda per la pagina web e `/status`: Wi-Fi e segnale, da quanto è accesa,
//! ultimo aggiornamento riuscito e ultimo errore.

use alloc::{format, string::String};
use core::cell::RefCell;

use critical_section::Mutex;
use embassy_time::Instant;

use crate::timeutil;

#[derive(Clone, Default)]
pub struct Status {
    /// Rete Wi-Fi a cui è collegata (vuoto = nessuna).
    pub ssid: String,
    /// Segnale della rete in dBm.
    pub rssi: Option<i32>,
    /// Ultima risposta GTT riuscita: istante locale e ora (Unix UTC) se nota.
    pub last_ok: Option<(Instant, Option<i64>)>,
    /// Ultimo errore: istante locale e descrizione.
    pub last_error: Option<(Instant, String)>,
}

static STATUS: Mutex<RefCell<Status>> = Mutex::new(RefCell::new(Status {
    ssid: String::new(),
    rssi: None,
    last_ok: None,
    last_error: None,
}));

fn update(f: impl FnOnce(&mut Status)) {
    critical_section::with(|cs| f(&mut STATUS.borrow_ref_mut(cs)));
}

pub fn get() -> Status {
    critical_section::with(|cs| STATUS.borrow_ref(cs).clone())
}

/// Rete Wi-Fi collegata (`None` = scollegata) e segnale.
pub fn set_wifi(ssid: Option<&str>, rssi: Option<i32>) {
    update(|s| {
        s.ssid = ssid.map(String::from).unwrap_or_default();
        s.rssi = rssi;
    });
}

pub fn gtt_ok(now: Option<i64>) {
    update(|s| s.last_ok = Some((Instant::now(), now)));
}

pub fn error(msg: &str) {
    update(|s| s.last_error = Some((Instant::now(), String::from(msg))));
}

/// Qualità del segnale Wi-Fi a parole.
pub fn signal_label(rssi: i32) -> &'static str {
    match rssi {
        -60.. => "ottimo",
        -70..=-61 => "buono",
        -80..=-71 => "debole",
        _ => "pessimo",
    }
}

/// "2 g 3 h", "3 h 12 min", "5 min", "40 s".
pub fn duration(secs: u64) -> String {
    let (d, h, m) = (secs / 86_400, secs / 3600 % 24, secs / 60 % 60);
    if d > 0 {
        format!("{d} g {h} h")
    } else if h > 0 {
        format!("{h} h {m} min")
    } else if m > 0 {
        format!("{m} min")
    } else {
        format!("{secs} s")
    }
}

/// "18:42 (3 min fa)" se l'ora è nota, altrimenti "3 min fa".
pub fn ago(at: Instant, unix: Option<i64>) -> String {
    let ago = format!("{} fa", duration(at.elapsed().as_secs()));
    match unix {
        Some(t) => {
            let (h, m) = timeutil::local_hm(t);
            format!("{h:02}:{m:02} ({ago})")
        }
        None => ago,
    }
}

/// Righe `chiave: valore` dello stato (anche per `/status`).
pub fn lines() -> alloc::vec::Vec<(&'static str, String)> {
    let s = get();
    let mut out = alloc::vec![("Acceso da", duration(Instant::now().as_secs()))];
    out.push((
        "Wi-Fi",
        match (s.ssid.is_empty(), s.rssi) {
            (true, _) => "non collegato".into(),
            (false, Some(r)) => format!("{} · {r} dBm ({})", s.ssid, signal_label(r)),
            (false, None) => s.ssid.clone(),
        },
    ));
    out.push((
        "Ultimo aggiornamento",
        s.last_ok.map(|(at, t)| ago(at, t)).unwrap_or_else(|| "nessuno".into()),
    ));
    out.push((
        "Ultimo errore",
        s.last_error.map(|(at, e)| format!("{e} ({} fa)", duration(at.elapsed().as_secs()))).unwrap_or_else(|| "nessuno".into()),
    ));
    out
}
