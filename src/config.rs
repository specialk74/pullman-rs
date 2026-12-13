//! Configurazione del tabellone. All'avvio è quella di `device.env` (letta in compilazione
//! da `build.rs`) oppure quella salvata dalla pagina web; in entrambi i casi i valori sono
//! già stati controllati da [`crate::settings::validate`].

use alloc::{
    string::{String, ToString},
    vec::Vec,
};

use crate::{
    schedule::Schedule,
    settings::{self, Settings},
};

/// Righe (passaggi) che stanno sul display per ogni palina.
pub const MAX_ROWS: u8 = 8;

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    /// Reti Wi-Fi da provare in ordine: (SSID, password; vuota = rete aperta).
    pub networks: Vec<(String, String)>,
    pub stops: Vec<Stop>,
    pub refresh_secs: u32,
    pub max_departures: u8,
    /// Minuti all'arrivo da cui i minuti mancanti lampeggiano (0 = mai).
    pub blink_mins: u8,
    /// Fascia oraria a luminosità ridotta (`None` = mai).
    pub night: Option<Schedule>,
    /// Luminosità del display in quella fascia, in percentuale.
    pub night_brightness: u8,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Stop {
    /// Numero della palina GTT (quello scritto sulla fermata), es. "470".
    pub code: String,
    /// Linee da mostrare; vuoto = tutte.
    pub lines: Vec<String>,
    /// Quando la palina è attiva (richieste e display); vuoto = sempre.
    pub schedule: Schedule,
}

/// Versione del firmware: quella della release (CI, es. `0.1.14`) o, compilato a mano,
/// quella della release con lo stesso codice più `-dev` / `-mod` (vedi build.rs).
pub const VERSION: &str = env!("PULLMAN_VERSION");

/// Firmware generico (`DEVICE_ENV=none`, quello delle release): nessuna configurazione
/// compilata, si usa quella salvata nella flash.
pub const GENERIC: bool = matches!(env!("CFG_GENERIC").as_bytes(), b"1");

/// Le impostazioni di `device.env`, compilate nel firmware (vuote se [`GENERIC`]).
pub fn compiled_settings() -> Settings {
    let values = [
        ("WIFI_SSID", env!("CFG_WIFI_SSID")),
        ("WIFI_PASSWORD", env!("CFG_WIFI_PASSWORD")),
        ("WIFI_SSID2", env!("CFG_WIFI_SSID2")),
        ("WIFI_PASSWORD2", env!("CFG_WIFI_PASSWORD2")),
        ("STOP1", env!("CFG_STOP1")),
        ("STOP2", env!("CFG_STOP2")),
        ("STOP3", env!("CFG_STOP3")),
        ("STOP4", env!("CFG_STOP4")),
        ("STOP5", env!("CFG_STOP5")),
        ("STOP6", env!("CFG_STOP6")),
        ("REFRESH_SECS", env!("CFG_REFRESH_SECS")),
        ("MAX_DEPARTURES", env!("CFG_MAX_DEPARTURES")),
        ("BLINK_MINS", env!("CFG_BLINK_MINS")),
        ("NIGHT_HOURS", env!("CFG_NIGHT_HOURS")),
        ("NIGHT_BRIGHTNESS", env!("CFG_NIGHT_BRIGHTNESS")),
    ];
    values.into_iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
}

impl Config {
    /// Da impostazioni già controllate.
    pub fn from_settings(s: &Settings) -> Self {
        let s = settings::with_defaults(s.clone());
        let get = |k: &str| s.get(k).map(String::as_str).unwrap_or("");
        let mut networks = Vec::new();
        for (ssid, password) in [("WIFI_SSID", "WIFI_PASSWORD"), ("WIFI_SSID2", "WIFI_PASSWORD2")] {
            if !get(ssid).is_empty() {
                networks.push((get(ssid).to_string(), get(password).to_string()));
            }
        }
        Config {
            networks,
            stops: settings::STOP_KEYS.iter().filter_map(|k| Stop::parse(get(k))).collect(),
            refresh_secs: get("REFRESH_SECS").parse().unwrap_or(30),
            max_departures: get("MAX_DEPARTURES").parse::<u8>().unwrap_or(6).clamp(1, MAX_ROWS),
            blink_mins: get("BLINK_MINS").parse().unwrap_or(5),
            night: Some(get("NIGHT_HOURS").trim())
                .filter(|v| !v.is_empty())
                .and_then(|v| Schedule::parse(v).ok()),
            night_brightness: get("NIGHT_BRIGHTNESS").parse().unwrap_or(20),
        }
    }
}

impl Stop {
    /// `numero | linee separate da virgola | fasce orarie`; `None` se vuota.
    /// Le fasce sono già state controllate da build.rs.
    fn parse(s: &str) -> Option<Self> {
        let mut parts = s.split('|').map(str::trim);
        let code = parts.next().filter(|c| !c.is_empty())?.to_string();
        let lines = parts
            .next()
            .unwrap_or("")
            .split([',', ';', ' '])
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(|l| l.to_ascii_uppercase())
            .collect();
        let schedule = Schedule::parse(parts.next().unwrap_or("")).unwrap_or_default();
        Some(Stop { code, lines, schedule })
    }

    /// Vero se la linea va mostrata secondo il filtro della palina.
    pub fn wants_line(&self, line: &str) -> bool {
        self.lines.is_empty() || self.lines.iter().any(|l| l.eq_ignore_ascii_case(line))
    }
}
