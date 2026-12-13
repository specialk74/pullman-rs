//! Cosa mostrare sul display, indipendente dal tipo di schermo.
//!
//! Le altre parti del firmware chiamano [`show`] / [`show_message`]; il task del display
//! (in [`lcd`] per l'ESP32-S3, in [`oled`] per l'ESP32-C3) ruota le pagine e ridisegna.

use alloc::{
    string::{String, ToString},
    vec::Vec,
};

use core::sync::atomic::{AtomicU8, Ordering};

use embassy_futures::select::{Either3, select3};
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, signal::Signal};
use embassy_time::{Duration, Instant, Timer};

use crate::gtt::Board;

#[cfg(feature = "esp32s3")]
pub mod lcd;
#[cfg(feature = "esp32c3")]
pub mod oled;

/// Ogni quanto si passa alla palina successiva, se ce n'è più di una.
const PAGE_SECS: u64 = 10;
/// Con questi minuti (o meno) all'arrivo i minuti mancanti lampeggiano; 0 = mai.
static BLINK_MINS: AtomicU8 = AtomicU8::new(5);

/// Luminosità del display in percentuale (fascia notturna, vedi `NIGHT_HOURS`).
static BRIGHTNESS: AtomicU8 = AtomicU8::new(100);

pub fn set_brightness(pct: u8) {
    BRIGHTNESS.store(pct.min(100), Ordering::Relaxed);
}

pub fn set_blink_mins(mins: u8) {
    BLINK_MINS.store(mins, Ordering::Relaxed);
}
/// Mezzo periodo del lampeggio.
const BLINK_MS: u64 = 500;

/// Cosa deve mostrare il display.
#[derive(Clone)]
pub enum Screen {
    /// Schermo spento (nessuna palina nella sua fascia oraria).
    Off,
    Message {
        title: String,
        lines: Vec<String>,
        error: bool,
    },
    Boards {
        boards: Vec<Board>,
        /// Ora del server al momento della risposta (Unix UTC) e istante locale corrispondente.
        server_time: Option<(i64, Instant)>,
        /// Ultimo aggiornamento riuscito (Unix UTC).
        updated: Option<i64>,
        /// Se l'ultimo aggiornamento è fallito: perché (i dati mostrati sono vecchi).
        stale: Option<String>,
    },
}

static SCREEN: Signal<CriticalSectionRawMutex, Screen> = Signal::new();
/// Messaggio temporaneo sopra la schermata corrente (es. indirizzo IP col tasto BOOT).
static OVERLAY: Signal<CriticalSectionRawMutex, (String, Vec<String>, Duration)> = Signal::new();

/// Mostra un messaggio per `duration`, poi torna la schermata di prima (anche se era spenta).
pub fn show_overlay(title: &str, lines: &[&str], duration: Duration) {
    OVERLAY.signal((title.to_string(), lines.iter().map(|l| l.to_string()).collect(), duration));
}

/// Richiesta di passare subito alla pagina successiva (tocco sul display dell'S3).
static NEXT_PAGE: Signal<CriticalSectionRawMutex, ()> = Signal::new();

/// Pagina successiva; se c'è un messaggio temporaneo (es. indirizzo IP), lo chiude.
pub fn next_page() {
    NEXT_PAGE.signal(());
}

pub fn show(screen: Screen) {
    SCREEN.signal(screen);
}

pub fn show_message(title: &str, lines: &[&str], error: bool) {
    show(Screen::Message {
        title: title.to_string(),
        lines: lines.iter().map(|l| l.to_string()).collect(),
        error,
    });
}

/// Una pagina del tabellone da disegnare: una o più paline ([`Renderer::boards_per_page`]).
pub struct BoardPage<'a> {
    pub boards: &'a [Board],
    pub page: usize,
    pub pages: usize,
    /// Ora corrente stimata (Unix UTC), se nota.
    pub now: Option<i64>,
    pub updated: Option<i64>,
    pub stale: Option<&'a str>,
    /// Fase "spenta" del lampeggio: i passaggi imminenti ([`is_soon`]) non mostrano i minuti.
    pub blink_off: bool,
}

/// Disegno su uno schermo concreto.
pub(crate) trait Renderer {
    /// Spegne lo schermo; il primo disegno successivo lo riaccende.
    fn off(&mut self);
    fn message(&mut self, title: &str, lines: &[String], error: bool);
    fn board(&mut self, page: &BoardPage<'_>);
    /// Luminosità in percentuale; vale anche per i disegni successivi (non riaccende uno
    /// schermo spento).
    fn brightness(&mut self, pct: u8);
    /// Quante paline stanno in una pagina, visti i loro passaggi.
    fn boards_per_page(&self, _boards: &[Board]) -> usize {
        1
    }
    /// Cambio di fase del lampeggio; di base ridisegna tutto, un display lento può
    /// ridisegnare solo i minuti dei passaggi imminenti.
    fn blink(&mut self, page: &BoardPage<'_>) {
        self.board(page);
    }
}

/// Passaggio imminente: mancano `BLINK_MINS` minuti o meno (o è già "ora").
pub fn is_soon(departure: i64, now: i64) -> bool {
    let mins = BLINK_MINS.load(Ordering::Relaxed) as i64;
    mins > 0 && (departure - now).div_euclid(60) <= mins
}

/// Ciclo del task del display: riceve le schermate, ruota le pagine, ridisegna solo
/// quando cambia qualcosa (pagina o minuto corrente) per ridurre lo sfarfallio.
pub(crate) async fn run(mut r: impl Renderer) -> ! {
    let mut screen: Option<Screen> = None;
    let mut page = 0usize;
    let mut page_started = Instant::now();
    let mut last_key: Option<(usize, i64)> = None;
    let mut last_blink_off = false;
    let mut overlay_until: Option<Instant> = None;
    let mut brightness: Option<u8> = None;

    loop {
        let wanted = BRIGHTNESS.load(Ordering::Relaxed);
        if brightness != Some(wanted) {
            r.brightness(wanted);
            brightness = Some(wanted);
        }
        match select3(SCREEN.wait(), OVERLAY.wait(), Timer::after(Duration::from_millis(BLINK_MS / 2))).await {
            Either3::First(new) => {
            let keep_page = matches!((&screen, &new), (Some(Screen::Boards { boards: a, .. }), Screen::Boards { boards: b, .. }) if a.len() == b.len());
            if !keep_page {
                page = 0;
                page_started = Instant::now();
            }
            screen = Some(new);
            last_key = None;
            }
            Either3::Second((title, lines, duration)) => {
                r.message(&title, &lines, false);
                overlay_until = Some(Instant::now() + duration);
            }
            Either3::Third(()) => {}
        }

        // Tocco: pagina successiva, oppure chiude il messaggio temporaneo.
        let mut next = NEXT_PAGE.try_take().is_some();
        if let Some(until) = overlay_until {
            if Instant::now() < until && !next {
                continue;
            }
            overlay_until = None;
            last_key = None; // torna la schermata di prima
            next = false;
        }

        match &screen {
            None => {}
            Some(Screen::Off) => {
                if last_key.is_none() {
                    r.off();
                    last_key = Some((0, 0));
                }
            }
            Some(Screen::Message { title, lines, error }) => {
                if last_key.is_none() {
                    r.message(title, lines, *error);
                    last_key = Some((0, 0));
                }
            }
            Some(Screen::Boards { boards, server_time, updated, stale }) => {
                let per_page = r.boards_per_page(boards).max(1);
                let pages = boards.len().div_ceil(per_page).max(1);
                page %= pages;
                if pages > 1 && (next || page_started.elapsed() >= Duration::from_secs(PAGE_SECS)) {
                    page = (page + 1) % pages;
                    page_started = Instant::now();
                }
                let now = server_time.map(|(t, at)| t + at.elapsed().as_secs() as i64);
                let key = (page, now.map(|n| n / 60).unwrap_or(0));
                let shown = boards.get(page * per_page..((page + 1) * per_page).min(boards.len())).unwrap_or(&[]);
                if !shown.is_empty() {
                    let soon = now.is_some_and(|n| shown.iter().flat_map(|b| &b.departures).any(|d| is_soon(d.unix, n)));
                    let blink_off = soon && (Instant::now().as_millis() / BLINK_MS) % 2 == 1;
                    let p = BoardPage {
                        boards: shown,
                        page,
                        pages,
                        now,
                        updated: *updated,
                        stale: stale.as_deref(),
                        blink_off,
                    };
                    if last_key != Some(key) {
                        r.board(&p);
                    } else if blink_off != last_blink_off {
                        r.blink(&p);
                    }
                    last_key = Some(key);
                    last_blink_off = blink_off;
                }
            }
        }
    }
}

/// Minuti mancanti alla partenza: "ora", "12'", oppure vuoto oltre i 99 minuti.
pub fn minutes_label(departure: i64, now: i64) -> String {
    match (departure - now).div_euclid(60) {
        ..=0 => "ora".to_string(),
        m @ 1..=99 => alloc::format!("{m}'"),
        _ => String::new(),
    }
}

/// Tronca a `max` caratteri, terminando con "." se il testo è stato accorciato.
pub fn fit(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
        out.push('.');
        out
    }
}

/// Testo a capo per parole entro `max` caratteri per riga.
pub fn wrap(s: &str, max: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for word in s.split_whitespace() {
        if !cur.is_empty() && cur.chars().count() + 1 + word.chars().count() > max {
            out.push(core::mem::take(&mut cur));
        }
        if !cur.is_empty() {
            cur.push(' ');
        }
        cur.push_str(word);
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}
