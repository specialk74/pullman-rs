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

use crate::config::Stop;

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

/// Corpo JSON della richiesta GraphQL per le paline indicate; i numeri di palina sono già
/// validati (solo cifre).
pub fn build_request(stops: &[&Stop], max_departures: u8) -> String {
    let mut q = String::from("{");
    for (i, stop) in stops.iter().enumerate() {
        // Con il filtro sulle linee servono più passaggi per trovarne abbastanza.
        let n = if stop.lines.is_empty() {
            max_departures as u32 + 2
        } else {
            30
        };
        let _ = write!(
            q,
            "s{i}:stop(id:\\\"gtt:{code}\\\"){{stoptimesWithoutPatterns(numberOfDepartures:{n},omitNonPickups:true){{realtime realtimeDeparture serviceDay headsign trip{{route{{shortName}}}}}}}} ",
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

/// Passaggi delle paline `stops` (le stesse, nello stesso ordine, di [`build_request`]).
pub fn parse_response(stops: &[&Stop], max_departures: u8, body: &[u8]) -> Result<Vec<Board>, serde_json::Error> {
    let resp: Response = serde_json::from_slice(body)?;
    let mut data = resp.data.unwrap_or_default();

    let boards = stops
        .iter()
        .enumerate()
        .map(|(i, stop)| {
            let found = data.remove(&format!("s{i}")).flatten();
            let unknown = found.is_none();
            let times = found.map(|s| s.times).unwrap_or_default();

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
            departures.truncate(max_departures as usize);

            let title = format!("{}", stop.code);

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
    if s.is_empty() {
        "-".to_string()
    } else {
        title_case(s)
    }
}
