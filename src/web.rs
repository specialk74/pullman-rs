//! Pagina web di configurazione, raggiungibile all'indirizzo IP della scheda (porta 80).
//!
//! - `GET /`: modulo con tutte le impostazioni (le password Wi-Fi non vengono mostrate:
//!   un campo password vuoto lascia quella salvata)
//! - `POST /save`: controlla, salva in flash e applica subito; se cambiano le reti Wi-Fi,
//!   la scheda si riavvia
//! - `GET /config.env`: backup delle impostazioni, senza reti Wi-Fi e password
//! - `POST /upload`: ripristino da un backup: aggiorna solo le chiavi presenti nel file,
//!   reti Wi-Fi e password escluse
//! - `GET /version`: `pullman <versione> <slot> <chip> <stato GTT>`, per il Raspberry Pi
//!   (stato GTT: `ok`, `errore`, `fuori-orario` o `-` se non ancora chiesto)
//! - `GET /departures.json`: passaggi in JSON, per Home Assistant (vedi
//!   [`status::departures_json`])
//! - `GET /status`: stato in testo (firmware, Wi-Fi e segnale, da quanto è accesa, ultimo
//!   aggiornamento e ultimo errore), come nella pagina
//! - `POST /ota`: corpo = immagine del firmware (vedi [`crate::ota`]); poi riavvio
//! - `POST /rollback`: torna al firmware di prima (l'altro slot) e riavvia

use core::sync::atomic::{AtomicU8, Ordering};

use alloc::{
    format,
    string::{String, ToString},
    vec::Vec,
};

use embassy_net::{Stack, tcp::TcpSocket};
use embassy_executor::Spawner;
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, mutex::Mutex, signal::Signal};
use embassy_time::{Duration, Timer};
use embedded_io_async::Write;
use esp_bootloader_esp_idf::partitions::FlashStorage;
use esp_println::println;

use crate::{
    config::{self, Config},
    ota,
    settings::{self, KEYS, STOP_KEYS, Settings, WIFI_KEYS},
    status,
    storage,
};

/// Nuova configurazione da applicare (la riceve il ciclo principale).
pub static CONFIG_UPDATE: Signal<CriticalSectionRawMutex, Config> = Signal::new();

/// Esito dell'ultima richiesta a GTT, per `/version` (il Pi lo controlla dopo un OTA).
#[derive(Clone, Copy)]
#[repr(u8)]
pub enum GttStatus {
    Unknown = 0,
    Ok = 1,
    Error = 2,
    OffHours = 3,
}

static GTT_STATUS: AtomicU8 = AtomicU8::new(GttStatus::Unknown as u8);

pub fn set_gtt_status(s: GttStatus) {
    GTT_STATUS.store(s as u8, Ordering::Relaxed);
}

fn gtt_status() -> &'static str {
    match GTT_STATUS.load(Ordering::Relaxed) {
        1 => "ok",
        2 => "errore",
        3 => "fuori-orario",
        _ => "-",
    }
}

const MAX_HEADER: usize = 2048;
const MAX_BODY: usize = 8192;

struct Request {
    method: String,
    path: String,
    content_length: Option<usize>,
    /// Corpo intero; per `POST /ota` solo i primi byte arrivati con l'intestazione.
    body: Vec<u8>,
}

/// Esito da mostrare in cima alla pagina: (testo, è un errore).
type Notice = Option<(String, bool)>;

/// Stato condiviso dai task del server web.
struct WebState {
    flash: FlashStorage<'static>,
    current: Settings,
    /// Impronta del device.env di riferimento (vedi [`storage`]).
    base: u32,
    /// Slot OTA in esecuzione (es. "Ota0"), per `/version` e la pagina.
    slot: String,
}

static STATE: Mutex<CriticalSectionRawMutex, Option<WebState>> = Mutex::new(None);

/// Task del server web. Ognuno serve una connessione alla volta; con due, mentre uno chiude
/// la sua l'altro è già in ascolto: una richiesta subito dopo l'altra (il Pi: `/version`
/// poi `POST /ota`) non trova la porta chiusa.
const WEB_TASKS: usize = 2;

/// Avvia il server web sulla porta 80.
pub fn start(spawner: Spawner, stack: Stack<'static>, mut flash: FlashStorage<'static>, current: Settings, base: u32) {
    let slot = ota::init(&mut flash);
    *STATE.try_lock().expect("server web già avviato") = Some(WebState { flash, current, base, slot });
    for _ in 0..WEB_TASKS {
        spawner.spawn(web_task(stack).unwrap());
    }
}

#[embassy_executor::task(pool_size = WEB_TASKS)]
async fn web_task(stack: Stack<'static>) {
    let mut rx = [0u8; 2048];
    let mut tx = [0u8; 2048];
    loop {
        let mut socket = TcpSocket::new(stack, &mut rx, &mut tx);
        socket.set_timeout(Some(Duration::from_secs(10)));
        if socket.accept(80).await.is_err() {
            continue;
        }
        let mut reboot = false;
        if let Some(req) = read_request(&mut socket).await {
            println!("Web: {} {}", req.method, req.path);
            // Una richiesta alla volta su flash e configurazione (un OTA fa aspettare l'altra).
            let mut guard = STATE.lock().await;
            let st = guard.as_mut().expect("stato del server web");
            reboot = handle(&mut socket, req, st).await;
        }
        let _ = socket.flush().await;
        socket.close();
        Timer::after(Duration::from_millis(100)).await;
        socket.abort();
        if reboot {
            println!("Riavvio");
            Timer::after(Duration::from_secs(1)).await;
            esp_hal::system::software_reset();
        }
    }
}

/// Il firmware appena installato riceve i passaggi da GTT: resta quello attivo.
pub async fn confirm_firmware() {
    let mut guard = STATE.lock().await;
    if let Some(st) = guard.as_mut() {
        ota::confirm(&mut st.flash);
    }
}

/// Il firmware appena installato non riesce a ricevere i passaggi: si torna a quello di
/// prima e si riavvia. Se nell'altro slot non c'è un firmware valido, si tiene questo.
pub async fn rollback_firmware() {
    let mut guard = STATE.lock().await;
    let Some(st) = guard.as_mut() else { return };
    match ota::rollback(&mut st.flash) {
        Ok(msg) => {
            println!("OTA: {msg}");
            Timer::after(Duration::from_millis(200)).await;
            esp_hal::system::software_reset();
        }
        Err((_, e)) => {
            println!("OTA: impossibile tornare al firmware di prima ({e}): tengo questo");
            ota::confirm(&mut st.flash);
        }
    }
}

/// Risponde a una richiesta; `true` se poi la scheda deve riavviarsi.
async fn handle(socket: &mut TcpSocket<'_>, req: Request, st: &mut WebState) -> bool {
    let mut reboot = false;
    let path = req.path.split('?').next().unwrap_or("");
    let _ = match (req.method.as_str(), path) {
        ("GET", "/") => send_page(socket, &st.current, None, &st.slot).await,
        ("GET", "/departures.json") => {
            let json = status::departures_json();
            respond(socket, "200 OK", "application/json", "", json.as_bytes()).await
        }
        ("GET", "/status") => {
            let text: String = status_lines(&st.slot).iter().map(|(k, v)| format!("{k}: {v}\n")).collect();
            respond(socket, "200 OK", "text/plain; charset=utf-8", "", text.as_bytes()).await
        }
        ("GET", "/version") => {
            let v = format!("pullman {} {} {} {}\n", config::VERSION, st.slot, ota::CHIP.0, gtt_status());
            respond(socket, "200 OK", "text/plain; charset=utf-8", "", v.as_bytes()).await
        }
        ("POST", "/ota") => {
            let result = match req.content_length {
                None => Err(("411 Length Required", String::from("manca Content-Length"))),
                Some(total) => ota::receive(socket, &mut st.flash, total, &req.body).await,
            };
            reboot = result.is_ok();
            reply_text(socket, result).await
        }
        ("POST", "/rollback") => {
            let result = ota::rollback(&mut st.flash);
            reboot = result.is_ok();
            reply_text(socket, result).await
        }
        ("GET", "/config.env") => {
            let body = format!(
                "# Configurazione Pullman GTT (senza reti Wi-Fi e password)\n{}",
                settings::to_text(&st.current, false)
            );
            respond(
                socket,
                "200 OK",
                "text/plain; charset=utf-8",
                "Content-Disposition: attachment; filename=\"pullman-config.env\"\r\n",
                body.as_bytes(),
            )
            .await
        }
        ("POST", "/save") => {
            let form = parse_form(&req.body);
            let candidate = from_form(&st.current, &form);
            let (notice, shown, r) = apply(&mut st.flash, st.base, &mut st.current, candidate, None);
            reboot = r;
            send_page(socket, &shown, notice, &st.slot).await
        }
        ("POST", "/upload") => {
            let form = parse_form(&req.body);
            let text = form.iter().find(|(k, _)| k == "file").map(|(_, v)| v.as_str()).unwrap_or("");
            match settings::parse(text) {
                Err(e) => send_page(socket, &st.current, Some((format!("File non valido: {e}"), true)), &st.slot).await,
                Ok(parsed) if parsed.is_empty() => {
                    send_page(socket, &st.current, Some(("Il file non contiene impostazioni.".into(), true)), &st.slot).await
                }
                Ok(parsed) => {
                    let mut candidate = st.current.clone();
                    let (updated, ignored) = settings::merge_backup(&mut candidate, parsed);
                    let mut note = format!("Dal file: {} valori ({}).", updated.len(), updated.join(", "));
                    if !ignored.is_empty() {
                        note.push_str(" Reti Wi-Fi e password nel file ignorate.");
                    }
                    let (notice, shown, r) = apply(&mut st.flash, st.base, &mut st.current, candidate, Some(note));
                    reboot = r;
                    send_page(socket, &shown, notice, &st.slot).await
                }
            }
        }
        _ => respond(socket, "404 Not Found", "text/plain", "", b"Pagina non trovata").await,
    };
    reboot
}

/// Stato della scheda per la pagina e `/status`.
fn status_lines(slot: &str) -> Vec<(&'static str, String)> {
    let mut out = alloc::vec![(
        "Firmware",
        format!(
            "{} ({}, slot {slot}){}",
            config::VERSION,
            ota::CHIP.0,
            if ota::pending() { ", in prova fino alla prima risposta GTT" } else { "" }
        ),
    )];
    out.extend(status::lines());
    out.push(("Stato GTT", gtt_status().into()));
    out
}

/// Controlla `candidate`; se valida e diversa dalla attuale la salva e la applica.
/// Restituisce l'esito, le impostazioni da mostrare e se serve riavviare.
fn apply(
    flash: &mut FlashStorage<'static>,
    base: u32,
    current: &mut Settings,
    candidate: Settings,
    note: Option<String>,
) -> (Notice, Settings, bool) {
    let candidate = settings::with_defaults(candidate);
    let prefix = note.map(|n| n + " ").unwrap_or_default();
    if let Err(e) = settings::validate(&candidate) {
        // Si mostrano i valori inseriti, così si corregge senza riscrivere tutto.
        return (Some((format!("{prefix}Non salvato: {e}"), true)), candidate, false);
    }
    if candidate == *current {
        return (Some((format!("{prefix}Nessuna modifica."), false)), candidate, false);
    }
    if let Err(e) = storage::save(flash, base, &candidate) {
        println!("Salvataggio in flash fallito: {e:?}");
        return (Some((format!("{prefix}Errore di scrittura nella flash."), true)), candidate, false);
    }
    let wifi_changed = WIFI_KEYS.iter().any(|k| candidate.get(*k) != current.get(*k));
    *current = candidate.clone();
    CONFIG_UPDATE.signal(Config::from_settings(&candidate));
    let msg = if wifi_changed {
        "Salvato. Reti Wi-Fi cambiate: la scheda si riavvia."
    } else {
        "Salvato e applicato."
    };
    (Some((format!("{prefix}{msg}"), false)), candidate, wifi_changed)
}

/// Impostazioni dai campi del modulo (le chiavi assenti restano come sono).
fn from_form(current: &Settings, form: &[(String, String)]) -> Settings {
    let field = |k: &str| form.iter().find(|(n, _)| n == k).map(|(_, v)| v.trim().to_string());
    let mut s = current.clone();
    for (k, _) in KEYS {
        if STOP_KEYS.contains(k) {
            if let (Some(num), Some(lines), Some(hours)) =
                (field(&format!("{k}_num")), field(&format!("{k}_lines")), field(&format!("{k}_hours")))
            {
                let v = if num.is_empty() && lines.is_empty() && hours.is_empty() {
                    String::new()
                } else {
                    format!("{num} | {lines} | {hours}")
                };
                s.insert(k.to_string(), v);
            }
        } else if k.starts_with("WIFI_PASSWORD") {
            // vuota = invariata
            if let Some(v) = field(k).filter(|v| !v.is_empty()) {
                s.insert(k.to_string(), v);
            }
        } else if let Some(v) = field(k) {
            s.insert(k.to_string(), v);
        }
    }
    // Rete di riserva tolta: via anche la sua password.
    if s.get("WIFI_SSID2").is_none_or(|v| v.is_empty()) {
        s.insert("WIFI_PASSWORD2".into(), String::new());
    }
    s
}

async fn read_request(socket: &mut TcpSocket<'_>) -> Option<Request> {
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 512];
    let header_end = loop {
        if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break p + 4;
        }
        if buf.len() > MAX_HEADER {
            return None;
        }
        let n = socket.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = core::str::from_utf8(&buf[..header_end]).ok()?;
    let mut lines = head.split("\r\n");
    let mut first = lines.next()?.split(' ');
    let method = first.next()?.to_string();
    let path = first.next()?.to_string();
    let content_length_header = lines
        .filter_map(|l| l.split_once(':'))
        .find(|(k, _)| k.trim().eq_ignore_ascii_case("content-length"))
        .and_then(|(_, v)| v.trim().parse::<usize>().ok());
    let mut body = buf.split_off(header_end);
    // L'immagine del firmware arriva a pezzi direttamente nella flash (ota::receive).
    if method == "POST" && path.split('?').next() == Some("/ota") {
        return Some(Request { method, path, content_length: content_length_header, body });
    }
    let content_length = content_length_header.unwrap_or(0);
    if content_length > MAX_BODY {
        return None;
    }
    while body.len() < content_length {
        let n = socket.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    body.truncate(content_length);
    Some(Request { method, path, content_length: content_length_header, body })
}

async fn respond(
    socket: &mut TcpSocket<'_>,
    status: &str,
    content_type: &str,
    extra: &str,
    body: &[u8],
) -> Result<(), embassy_net::tcp::Error> {
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\n{extra}Connection: close\r\n\r\n",
        body.len()
    );
    socket.write_all(head.as_bytes()).await?;
    socket.write_all(body).await
}

async fn reply_text(socket: &mut TcpSocket<'_>, result: Result<String, ota::HttpError>) -> Result<(), embassy_net::tcp::Error> {
    let (status, text) = match result {
        Ok(t) => ("200 OK", t),
        Err((status, t)) => {
            println!("OTA: {status}: {t}");
            (status, t + "\n")
        }
    };
    respond(socket, status, "text/plain; charset=utf-8", "", text.as_bytes()).await
}

async fn send_page(socket: &mut TcpSocket<'_>, s: &Settings, notice: Notice, slot: &str) -> Result<(), embassy_net::tcp::Error> {
    let html = page(s, notice, slot);
    respond(socket, "200 OK", "text/html; charset=utf-8", "", html.as_bytes()).await
}

/// `application/x-www-form-urlencoded` -> coppie (nome, valore).
fn parse_form(body: &[u8]) -> Vec<(String, String)> {
    body.split(|&b| b == b'&')
        .filter(|p| !p.is_empty())
        .map(|pair| {
            let mut it = pair.splitn(2, |&b| b == b'=');
            let k = url_decode(it.next().unwrap_or(b""));
            let v = url_decode(it.next().unwrap_or(b""));
            (k, v)
        })
        .collect()
}

fn url_decode(s: &[u8]) -> String {
    let hex = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
    let mut out = Vec::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        match s[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < s.len() => match (hex(s[i + 1]), hex(s[i + 2])) {
                (Some(h), Some(l)) => {
                    out.push(h * 16 + l);
                    i += 2;
                }
                _ => out.push(b'%'),
            },
            b => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

fn page(s: &Settings, notice: Notice, slot: &str) -> String {
    let get = |k: &str| esc(s.get(k).map(String::as_str).unwrap_or(""));
    let mut h = String::with_capacity(8192);
    h.push_str(concat!(
        "<!DOCTYPE html><html lang=it><head><meta charset=utf-8>",
        "<meta name=viewport content='width=device-width,initial-scale=1'>",
        "<title>Pullman GTT</title><style>",
        "body{font-family:system-ui,sans-serif;max-width:46rem;margin:1rem auto;padding:0 1rem;color:#222}",
        "h1{font-size:1.4rem}h2{font-size:1.1rem;margin-top:1.6rem;border-bottom:1px solid #ccc}",
        "label{display:block;margin:.5rem 0 .1rem;font-size:.9rem;color:#555}",
        "input{font-size:1rem;padding:.35rem;box-sizing:border-box;width:100%}",
        "table{width:100%;border-collapse:collapse}td,th{padding:.2rem;text-align:left;font-size:.9rem}",
        ".n{width:5.5rem}.l{width:8rem}button{font-size:1rem;padding:.5rem 1.2rem;margin-top:1rem}",
        ".ok,.err{padding:.6rem;border-radius:4px}.ok{background:#e3f4e1}.err{background:#fbe3e1}",
        "small{color:#666}.st td:first-child{color:#555;width:11rem}</style></head><body><h1>Pullman GTT</h1>",
    ));
    if let Some((msg, error)) = notice {
        h.push_str(&format!("<p class={}>{}</p>", if error { "err" } else { "ok" }, esc(&msg)));
    }

    h.push_str("<h2>Stato</h2><table class=st>");
    for (k, v) in status_lines(slot) {
        h.push_str(&format!("<tr><td>{k}</td><td>{}</td></tr>", esc(&v)));
    }
    h.push_str("</table>");

    h.push_str("<form method=post action=/save><h2>Paline</h2><table><tr><th>Numero</th><th>Linee</th><th>Orari</th></tr>");
    for k in STOP_KEYS {
        let v = s.get(*k).map(String::as_str).unwrap_or("");
        let mut parts = v.split('|').map(str::trim);
        let (num, lines, hours) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""), parts.next().unwrap_or(""));
        h.push_str(&format!(
            "<tr><td class=n><input name={k}_num value='{}' inputmode=numeric></td>\
             <td class=l><input name={k}_lines value='{}' placeholder=tutte></td>\
             <td><input name={k}_hours value='{}' placeholder=sempre></td></tr>",
            esc(num),
            esc(lines),
            esc(hours)
        ));
    }
    h.push_str(concat!(
        "</table><small>Numero: quello scritto sulla fermata. Linee: separate da virgola, vuoto = tutte. ",
        "Orari: es. <code>Lun-Sab 07:30-09:00</code>, più fasce separate da virgola, vuoto = sempre. ",
        "Fuori orario la palina non viene chiesta a GTT né mostrata. Riga vuota = palina non usata.</small>",
        "<h2>Display</h2>",
    ));
    h.push_str(&format!(
        "<label>Aggiornamento ogni (secondi, 20-600)</label><input name=REFRESH_SECS type=number min=20 max=600 value='{}'>\
         <label>Passaggi per palina (1-8)</label><input name=MAX_DEPARTURES type=number min=1 max=8 value='{}'>\
         <label>Minuti mancanti lampeggianti da (0-30, 0 = mai)</label><input name=BLINK_MINS type=number min=0 max=30 value='{}'>\
         <label>Fascia a luminosità ridotta (es. 21:00-07:00, vuoto = mai)</label><input name=NIGHT_HOURS value='{}'>\
         <label>Luminosità in quella fascia (%, 0-100)</label><input name=NIGHT_BRIGHTNESS type=number min=0 max=100 value='{}'>",
        get("REFRESH_SECS"),
        get("MAX_DEPARTURES"),
        get("BLINK_MINS"),
        get("NIGHT_HOURS"),
        get("NIGHT_BRIGHTNESS")
    ));
    h.push_str("<h2>Wi-Fi</h2><small>Cambiando le reti la scheda si riavvia. Password vuota = invariata.</small>");
    for (n, ssid, pw) in [("Rete", "WIFI_SSID", "WIFI_PASSWORD"), ("Rete di riserva", "WIFI_SSID2", "WIFI_PASSWORD2")] {
        h.push_str(&format!(
            "<label>{n}</label><input name={ssid} value='{}' maxlength=32>\
             <label>Password {}</label><input name={pw} type=password placeholder=invariata autocomplete=off>",
            get(ssid),
            if n == "Rete" { "" } else { "di riserva" }
        ));
    }
    h.push_str("<button>Salva</button></form>");

    h.push_str(concat!(
        "<h2>Backup</h2><p><a href=/config.env download>Scarica la configurazione</a> ",
        "<small>(senza reti Wi-Fi e password)</small></p>",
        "<form method=post action=/upload id=up><label>Ripristina da un file di backup ",
        "(si aggiornano solo i valori presenti nel file; reti Wi-Fi e password ignorate)</label>",
        "<input type=file id=f accept='.env,.txt,text/plain'>",
        "<textarea name=file id=t hidden></textarea>",
        "<button type=button onclick='up()'>Carica</button></form>",
        "<script>async function up(){const f=document.getElementById('f').files[0];",
        "if(!f){alert('Scegli un file');return}",
        "document.getElementById('t').value=await f.text();document.getElementById('up').submit()}</script>",
    ));
    h.push_str(&format!(
        "<p><small>Firmware {} ({}, slot {slot}). Aggiornamenti automatici dal Raspberry Pi.</small></p></body></html>",
        config::VERSION,
        ota::CHIP.0
    ));
    h
}
