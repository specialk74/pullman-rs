//! Configurazione del tabellone, letta da `device.env` in compilazione (vedi `build.rs`,
//! che controlla anche i valori: qui arrivano già validi).

use alloc::{
    string::{String, ToString},
    vec::Vec,
};

use crate::schedule::Schedule;

/// Righe (passaggi) che stanno sul display per ogni palina.
pub const MAX_ROWS: u8 = 8;

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    /// Reti Wi-Fi da provare in ordine: (SSID, password; vuota = rete aperta).
    pub networks: Vec<(String, String)>,
    pub stops: Vec<Stop>,
    pub refresh_secs: u32,
    pub max_departures: u8,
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

impl Config {
    /// Quella compilata da device.env.
    pub fn compiled() -> Self {
        let mut networks = Vec::new();
        for (ssid, password) in [
            (env!("CFG_WIFI_SSID"), env!("CFG_WIFI_PASSWORD")),
            (env!("CFG_WIFI_SSID2"), env!("CFG_WIFI_PASSWORD2")),
        ] {
            if !ssid.is_empty() {
                networks.push((ssid.to_string(), password.to_string()));
            }
        }
        let stops = [
            env!("CFG_STOP1"),
            env!("CFG_STOP2"),
            env!("CFG_STOP3"),
            env!("CFG_STOP4"),
            env!("CFG_STOP5"),
            env!("CFG_STOP6"),
        ]
        .into_iter()
        .filter_map(Stop::parse)
        .collect();

        Config {
            networks,
            stops,
            refresh_secs: env!("CFG_REFRESH_SECS").parse().unwrap_or(30),
            max_departures: env!("CFG_MAX_DEPARTURES").parse::<u8>().unwrap_or(6).clamp(1, MAX_ROWS),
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
