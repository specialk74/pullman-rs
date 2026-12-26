//! Stato della scheda per la pagina web e `/status`: Wi-Fi e segnale, da quanto è accesa,
//! ultimo aggiornamento riuscito e ultimo errore.

use alloc::{format, string::String, vec::Vec};
use core::cell::RefCell;

use critical_section::Mutex;
use embassy_time::Instant;

use crate::{
    gtt::{Board, title_case},
    timeutil,
};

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
pub fn lines() -> Vec<(&'static str, String)> {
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

/// Ultimi passaggi ricevuti, con l'ora (Unix UTC, istante locale) per ricalcolare i
/// minuti a ogni richiesta; `None` fuori orario.
type Snapshot = (Vec<Board>, Option<(i64, Instant)>);
static BOARDS: Mutex<RefCell<Option<Snapshot>>> = Mutex::new(RefCell::new(None));

pub fn set_boards(boards: &[Board], clock: Option<(i64, Instant)>) {
    critical_section::with(|cs| *BOARDS.borrow_ref_mut(cs) = Some((boards.to_vec(), clock)));
}

/// Fuori orario: nessun passaggio da mostrare.
pub fn clear_boards() {
    critical_section::with(|cs| *BOARDS.borrow_ref_mut(cs) = None);
}

fn json_str(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into())
}

/// Passaggi in JSON, per Home Assistant e simili (`GET /departures.json`):
///
/// ```json
/// {"active":true,"ok":true,"error":null,"updated_secs_ago":12,"stops":[{"stop":"903","unknown":false,
///   "departures":[{"line":"35","destination":"Piazza Castello","time":"18:45",
///   "minutes":3,"realtime":true}]}]}
/// ```
///
/// `active` è falso fuori orario (`stops` vuoto); `ok` è falso se l'ultima richiesta a GTT
/// è fallita (`error` dice perché; i passaggi sono gli ultimi ricevuti); `minutes` è negativo per un passaggio
/// appena avvenuto, `null` se l'ora non è nota.
pub fn departures_json() -> String {
    let snapshot = critical_section::with(|cs| BOARDS.borrow_ref(cs).clone());
    let s = get();
    let updated = s.last_ok.map(|(at, _)| format!("{}", at.elapsed().as_secs())).unwrap_or_else(|| "null".into());
    // Dati aggiornati: l'ultima richiesta a GTT è riuscita (nessun errore dopo l'ultimo
    // aggiornamento). Altrimenti `error` dice perché e i minuti vengono da dati vecchi.
    let error = match (&s.last_error, s.last_ok) {
        (Some((at_err, e)), Some((at_ok, _))) if *at_err > at_ok => Some(e.as_str()),
        (Some((_, e)), None) => Some(e.as_str()),
        _ => None,
    };
    let head = format!(
        "\"ok\":{},\"error\":{},\"updated_secs_ago\":{updated}",
        error.is_none(),
        error.map(json_str).unwrap_or_else(|| "null".into())
    );
    let Some((boards, clock)) = snapshot else {
        return format!("{{\"active\":false,{head},\"stops\":[]}}");
    };
    let now = clock.map(|(t, at)| t + at.elapsed().as_secs() as i64);
    let mut out = format!("{{\"active\":true,{head},\"stops\":[");
    for (i, b) in boards.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&format!("{{\"stop\":{},\"unknown\":{},\"departures\":[", json_str(&b.code), b.unknown));
        for (j, d) in b.departures.iter().enumerate() {
            if j > 0 {
                out.push(',');
            }
            let (h, m) = timeutil::local_hm(d.unix);
            let minutes = now.map(|n| format!("{}", (d.unix - n).div_euclid(60))).unwrap_or_else(|| "null".into());
            out.push_str(&format!(
                "{{\"line\":{},\"destination\":{},\"time\":\"{h:02}:{m:02}\",\"minutes\":{minutes},\"realtime\":{}}}",
                json_str(&d.line),
                json_str(&title_case(&d.headsign)),
                d.realtime
            ));
        }
        out.push_str("]}");
    }
    out.push_str("]}");
    out
}
