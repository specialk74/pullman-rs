//! Passaggi in tempo reale dall'API OpenTripPlanner di Muoversi a Torino
//! (la stessa usata dall'app GTT). Una sola richiesta GraphQL per tutte le paline.

use alloc::{
    collections::BTreeMap,
    format,
    string::{String, ToString},
    vec::Vec,
};
use core::fmt::Write;

use serde::Deserialize;

use crate::config::Config;

#[derive(Clone, Debug)]
pub struct Departure {
    pub line: String,
    pub headsign: String,
    /// Orario di partenza (tempo reale se disponibile), Unix UTC.
    pub unix: i64,
    pub realtime: bool,
}

#[derive(Clone, Debug)]
pub struct Board {
    pub code: String,
    pub title: String,
    pub departures: Vec<Departure>,
    /// La palina non esiste (numero sbagliato?).
    pub unknown: bool,
}

/// Corpo JSON della richiesta GraphQL; i numeri di palina sono già validati (solo cifre).
pub fn build_request(cfg: &Config) -> String {
    let mut q = String::from("{");
    for (i, stop) in cfg.stops.iter().enumerate() {
        // Con il filtro sulle linee servono più passaggi per trovarne abbastanza.
        let n = if stop.lines.is_empty() { cfg.max_departures as u32 + 2 } else { 30 };
        let _ = write!(
            q,
            "s{i}:stop(id:\\\"gtt:{code}\\\"){{name stoptimesWithoutPatterns(numberOfDepartures:{n},omitNonPickups:true){{realtime realtimeDeparture serviceDay headsign trip{{route{{shortName}}}}}}}} ",
            code = stop.code,
        );
    }
    q.push('}');
    format!("{{\"query\":\"{q}\"}}")
}

#[derive(Deserialize)]
struct Response {
    data: Option<BTreeMap<String, Option<StopResp>>>,
}

#[derive(Deserialize)]
struct StopResp {
    name: Option<String>,
    #[serde(rename = "stoptimesWithoutPatterns", default)]
    times: Vec<StopTime>,
}

#[derive(Deserialize)]
struct StopTime {
    #[serde(default)]
    realtime: bool,
    #[serde(rename = "realtimeDeparture")]
    departure: i64,
    #[serde(rename = "serviceDay")]
    service_day: i64,
    headsign: Option<String>,
    trip: Option<Trip>,
}

#[derive(Deserialize)]
struct Trip {
    route: Option<Route>,
}

#[derive(Deserialize)]
struct Route {
    #[serde(rename = "shortName")]
    short_name: Option<String>,
}

pub fn parse_response(cfg: &Config, body: &[u8]) -> Result<Vec<Board>, serde_json::Error> {
    let resp: Response = serde_json::from_slice(body)?;
    let mut data = resp.data.unwrap_or_default();

    let boards = cfg
        .stops
        .iter()
        .enumerate()
        .map(|(i, stop)| {
            let found = data.remove(&format!("s{i}")).flatten();
            let unknown = found.is_none();
            let (official, times) = found.map(|s| (s.name, s.times)).unwrap_or((None, Vec::new()));

            let mut departures: Vec<Departure> = times
                .into_iter()
                .filter_map(|t| {
                    let line = t.trip?.route?.short_name?;
                    stop.wants_line(&line).then(|| Departure {
                        line,
                        headsign: t.headsign.unwrap_or_default(),
                        unix: t.service_day + t.departure,
                        realtime: t.realtime,
                    })
                })
                .collect();
            departures.sort_by_key(|d| d.unix);
            departures.truncate(cfg.max_departures as usize);

            let title = if !stop.name.is_empty() {
                stop.name.clone()
            } else {
                official.map(|n| title_case(&n)).unwrap_or_else(|| format!("Palina {}", stop.code))
            };

            Board {
                code: stop.code.clone(),
                title,
                departures,
                unknown,
            }
        })
        .collect();
    Ok(boards)
}

/// "PORTA NUOVA" -> "Porta Nuova" (i nomi ufficiali sono tutti maiuscoli).
pub fn title_case(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut start = true;
    for c in s.chars() {
        if start {
            out.extend(c.to_uppercase());
        } else {
            out.extend(c.to_lowercase());
        }
        start = !c.is_alphanumeric();
    }
    out
}

/// Destinazione leggibile: "PARELLA, PIAZZA CAMPANELLA" -> "Parella, Piazza Campanella".
pub fn pretty_headsign(s: &str) -> String {
    if s.is_empty() { "-".to_string() } else { title_case(s) }
}
