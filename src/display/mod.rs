//! Cosa mostrare sul display, indipendente dal tipo di schermo.
//!
//! Le altre parti del firmware chiamano [`show`] / [`show_message`]; il task del display
//! (in [`lcd`] per l'ESP32-S3, in [`oled`] per l'ESP32-C3) ruota le pagine e ridisegna.

use alloc::{
    string::{String, ToString},
    vec::Vec,
};

use embassy_futures::select::{Either, select};
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, signal::Signal};
use embassy_time::{Duration, Instant, Timer};

use crate::gtt::Board;

#[cfg(feature = "esp32s3")]
pub mod lcd;
#[cfg(feature = "esp32c3")]
pub mod oled;

/// Ogni quanto si passa alla palina successiva, se ce n'è più di una.
const PAGE_SECS: u64 = 10;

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

/// Una pagina del tabellone da disegnare.
pub struct BoardPage<'a> {
    pub board: &'a Board,
    pub page: usize,
    pub pages: usize,
    /// Ora corrente stimata (Unix UTC), se nota.
    pub now: Option<i64>,
    pub updated: Option<i64>,
    pub stale: Option<&'a str>,
}

/// Disegno su uno schermo concreto.
pub(crate) trait Renderer {
    /// Spegne lo schermo; il primo disegno successivo lo riaccende.
    fn off(&mut self);
    fn message(&mut self, title: &str, lines: &[String], error: bool);
    fn board(&mut self, page: &BoardPage<'_>);
}

/// Ciclo del task del display: riceve le schermate, ruota le pagine, ridisegna solo
/// quando cambia qualcosa (pagina o minuto corrente) per ridurre lo sfarfallio.
pub(crate) async fn run(mut r: impl Renderer) -> ! {
    let mut screen: Option<Screen> = None;
    let mut page = 0usize;
    let mut page_started = Instant::now();
    let mut last_key: Option<(usize, i64)> = None;

    loop {
        if let Either::First(new) = select(SCREEN.wait(), Timer::after(Duration::from_secs(1))).await {
            let keep_page = matches!((&screen, &new), (Some(Screen::Boards { boards: a, .. }), Screen::Boards { boards: b, .. }) if a.len() == b.len());
            if !keep_page {
                page = 0;
                page_started = Instant::now();
            }
            screen = Some(new);
            last_key = None;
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
                if boards.len() > 1 && page_started.elapsed() >= Duration::from_secs(PAGE_SECS) {
                    page = (page + 1) % boards.len();
                    page_started = Instant::now();
                }
                let now = server_time.map(|(t, at)| t + at.elapsed().as_secs() as i64);
                let key = (page, now.map(|n| n / 60).unwrap_or(0));
                if last_key != Some(key)
                    && let Some(board) = boards.get(page)
                {
                    r.board(&BoardPage {
                        board,
                        page,
                        pages: boards.len(),
                        now,
                        updated: *updated,
                        stale: stale.as_deref(),
                    });
                    last_key = Some(key);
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
