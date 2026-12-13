//! Le impostazioni in forma testuale `CHIAVE=valore`, come in `device.env`: stesso formato
//! per `device.env`, per il salvataggio in flash e per i file di backup della pagina web.
//!
//! Usa solo `core` e `alloc`: lo stesso file è incluso da `build.rs`, quindi `device.env`,
//! pagina web e backup sono controllati con le stesse regole.

use alloc::{
    collections::BTreeMap,
    format,
    string::{String, ToString},
    vec::Vec,
};

use crate::schedule::Schedule;

/// Chiave -> valore.
pub type Settings = BTreeMap<String, String>;

/// Tutte le chiavi, nell'ordine dei file, con il valore di default.
pub const KEYS: &[(&str, &str)] = &[
    ("WIFI_SSID", ""),
    ("WIFI_PASSWORD", ""),
    ("WIFI_SSID2", ""),
    ("WIFI_PASSWORD2", ""),
    ("STOP1", ""),
    ("STOP2", ""),
    ("STOP3", ""),
    ("STOP4", ""),
    ("STOP5", ""),
    ("STOP6", ""),
    ("REFRESH_SECS", "30"),
    ("MAX_DEPARTURES", "6"),
    ("BLINK_MINS", "5"),
    ("NIGHT_HOURS", ""),
    ("NIGHT_BRIGHTNESS", "20"),
];

/// Le prime chiavi di [`KEYS`], quelle della prima versione: entrano sempre nell'impronta
/// ([`fingerprint`]). Quelle aggiunte dopo solo se diverse dal default, così l'impronta di
/// un `device.env` già salvato non cambia aggiornando il firmware.
const FINGERPRINT_BASE_KEYS: usize = 13;

/// Chiavi delle reti Wi-Fi: non finiscono nei backup e non vengono caricate da un backup.
pub const WIFI_KEYS: &[&str] = &["WIFI_SSID", "WIFI_PASSWORD", "WIFI_SSID2", "WIFI_PASSWORD2"];

pub const STOP_KEYS: &[&str] = &["STOP1", "STOP2", "STOP3", "STOP4", "STOP5", "STOP6"];

pub fn is_wifi_key(k: &str) -> bool {
    WIFI_KEYS.contains(&k)
}

/// Legge le righe `CHIAVE=valore` (righe vuote e `#` ignorate). Restituisce solo le
/// chiavi presenti nel testo; errore se una chiave non esiste o manca l'`=`.
pub fn parse(text: &str) -> Result<Settings, String> {
    let mut out = Settings::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.trim().trim_start_matches('\u{feff}');
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (k, v) = line
            .split_once('=')
            .ok_or_else(|| format!("riga {}: manca '=' in \"{line}\"", n + 1))?;
        let k = k.trim();
        if !KEYS.iter().any(|(name, _)| *name == k) {
            return Err(format!("riga {}: chiave sconosciuta {k}", n + 1));
        }
        out.insert(k.to_string(), v.trim().trim_matches('"').to_string());
    }
    Ok(out)
}

/// Completa con i default: chiavi mancanti, o vuote quando il default non è vuoto.
pub fn with_defaults(mut s: Settings) -> Settings {
    for (k, default) in KEYS {
        let v = s.entry(k.to_string()).or_default();
        if v.is_empty() {
            *v = default.to_string();
        }
    }
    s
}

fn get<'a>(s: &'a Settings, k: &str) -> &'a str {
    s.get(k).map(String::as_str).unwrap_or("")
}

/// Controlla impostazioni complete (vedi [`with_defaults`]).
pub fn validate(s: &Settings) -> Result<(), String> {
    if get(s, "WIFI_SSID").is_empty() {
        return Err("manca WIFI_SSID".into());
    }
    for k in ["WIFI_SSID", "WIFI_SSID2"] {
        if get(s, k).len() > 32 {
            return Err(format!("{k}: al massimo 32 caratteri"));
        }
    }
    for (ssid, pw) in [("WIFI_SSID", "WIFI_PASSWORD"), ("WIFI_SSID2", "WIFI_PASSWORD2")] {
        let p = get(s, pw);
        if !p.is_empty() && !(8..=63).contains(&p.len()) {
            return Err(format!("{pw}: da 8 a 63 caratteri (vuota = rete aperta)"));
        }
        if !p.is_empty() && get(s, ssid).is_empty() {
            return Err(format!("{pw} impostata ma {ssid} vuoto"));
        }
    }
    for k in STOP_KEYS {
        check_stop(get(s, k)).map_err(|e| format!("{k}: {e}"))?;
    }
    if STOP_KEYS.iter().all(|k| get(s, k).trim().is_empty()) {
        return Err("serve almeno una palina (STOP1...STOP6)".into());
    }
    let num = |k: &str, range: core::ops::RangeInclusive<u32>| -> Result<(), String> {
        match get(s, k).parse::<u32>() {
            Ok(v) if range.contains(&v) => Ok(()),
            _ => Err(format!("{k}: numero da {} a {}", range.start(), range.end())),
        }
    };
    num("REFRESH_SECS", 20..=600)?;
    num("MAX_DEPARTURES", 1..=8)?;
    num("BLINK_MINS", 0..=30)?;
    num("NIGHT_BRIGHTNESS", 0..=100)?;
    let night = get(s, "NIGHT_HOURS").trim();
    if !night.is_empty() {
        Schedule::parse(night).map_err(|e| format!("NIGHT_HOURS: {e}"))?;
    }
    Ok(())
}

/// `numero | linee | fasce orarie`; vuoto = palina non usata.
fn check_stop(s: &str) -> Result<(), String> {
    if s.trim().is_empty() {
        return Ok(());
    }
    let mut parts = s.split('|').map(str::trim);
    let code = parts.next().unwrap_or("");
    if !(1..=6).contains(&code.len()) || !code.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("numero palina \"{code}\" non valido (solo cifre)"));
    }
    for line in parts.next().unwrap_or("").split([',', ';', ' ']).map(str::trim).filter(|l| !l.is_empty()) {
        if line.len() > 8 || !line.chars().all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '/') {
            return Err(format!("linea \"{line}\" non valida"));
        }
    }
    let hours = parts.next().unwrap_or("");
    if let Err(e) = Schedule::parse(hours) {
        return Err(format!("fasce orarie \"{hours}\": {e} (esempio: Lun-Sab 07:30-09:00)"));
    }
    if parts.next().is_some() {
        return Err("troppi campi: atteso numero | linee | orari".into());
    }
    Ok(())
}

/// Testo `CHIAVE=valore`, una per riga, nell'ordine di [`KEYS`]; senza reti Wi-Fi se
/// `wifi` è falso (per i backup).
pub fn to_text(s: &Settings, wifi: bool) -> String {
    let mut out = String::new();
    for (k, _) in KEYS {
        if wifi || !is_wifi_key(k) {
            out.push_str(k);
            out.push('=');
            out.push_str(get(s, k));
            out.push('\n');
        }
    }
    out
}

/// Impronta (FNV-1a) delle impostazioni: serve a capire se `device.env` è cambiato.
pub fn fingerprint(s: &Settings) -> u32 {
    let mut text = String::new();
    for (i, (k, default)) in KEYS.iter().enumerate() {
        let v = get(s, k);
        if i < FINGERPRINT_BASE_KEYS || v != *default {
            text.push_str(k);
            text.push('=');
            text.push_str(v);
            text.push('\n');
        }
    }
    text.bytes()
        .fold(0x811c_9dc5u32, |h, b| (h ^ b as u32).wrapping_mul(0x0100_0193))
}

/// Unisce `new` a `base` (solo le chiavi presenti in `new`, reti Wi-Fi escluse).
/// Restituisce le chiavi aggiornate e quelle Wi-Fi ignorate.
pub fn merge_backup(base: &mut Settings, new: Settings) -> (Vec<String>, Vec<String>) {
    let (mut updated, mut ignored) = (Vec::new(), Vec::new());
    for (k, v) in new {
        if is_wifi_key(&k) {
            ignored.push(k);
        } else {
            base.insert(k.clone(), v);
            updated.push(k);
        }
    }
    (updated, ignored)
}
