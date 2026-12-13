//! OLED SSD1306 da 0,42" (72x40, monocromatico) delle schede ESP32-C3 con display integrato.
//!
//! Font 7x13 grassetto: 10 caratteri x 3 righe. Riga 1: numero di palina e ora; righe 2-3: un passaggio per riga,
//! `linea  minuti` (l'orario solo se mancano più di 99 minuti), con `~` davanti ai minuti
//! se l'orario è solo programmato. I messaggi (avvio, errori, indirizzo IP) usano il font 5x8:
//! 14 caratteri x 5 righe.

use alloc::{format, string::String};

use embedded_graphics::mono_font::{MonoFont, iso_8859_1::FONT_5X8};

use embedded_graphics::{
    mono_font::{MonoTextStyle, iso_8859_1::FONT_7X13_BOLD},
    pixelcolor::BinaryColor,
    prelude::*,
    text::{Baseline, Text},
};
use esp_hal::{Blocking, i2c::master::I2c};
use ssd1306::{I2CDisplayInterface, Ssd1306, mode::BufferedGraphicsMode, prelude::*, size::DisplaySize72x40};

use super::{BoardPage, Renderer, fit, is_soon, minutes_label, wrap};
use crate::timeutil;

pub type Oled = Ssd1306<I2CInterface<I2c<'static, Blocking>>, DisplaySize72x40, BufferedGraphicsMode<DisplaySize72x40>>;

/// Font grande del tabellone: 10 caratteri x 3 righe.
const COLS: usize = 10;
const ROWS: usize = 3;
/// Font piccolo dei messaggi: 14 caratteri x 5 righe.
const MSG_COLS: usize = 14;
const MSG_ROWS: usize = 5;

/// Prepara il display; `None` se non risponde (il firmware funziona lo stesso, col log seriale).
pub fn init(i2c: I2c<'static, Blocking>) -> Option<Oled> {
    let mut oled = Ssd1306::new(I2CDisplayInterface::new(i2c), DisplaySize72x40, DisplayRotation::Rotate0)
        .into_buffered_graphics_mode();
    oled.init().ok()?;
    Some(oled)
}

#[embassy_executor::task]
pub async fn display_task(oled: Oled) {
    super::run(OledRenderer { oled, dark: false }).await
}

struct OledRenderer {
    oled: Oled,
    dark: bool,
}

impl OledRenderer {
    fn rows(&mut self, rows: &[String]) {
        self.draw(rows, &FONT_7X13_BOLD, COLS, ROWS);
    }

    fn draw(&mut self, rows: &[String], font: &MonoFont<'_>, cols: usize, max_rows: usize) {
        if self.dark {
            let _ = self.oled.set_display_on(true);
            self.dark = false;
        }
        self.oled.clear_buffer();
        let style = MonoTextStyle::new(font, BinaryColor::On);
        let row_h = font.character_size.height as i32;
        for (i, row) in rows.iter().take(max_rows).enumerate() {
            let _ = Text::with_baseline(&fit(row, cols), Point::new(0, i as i32 * row_h), style, Baseline::Top).draw(&mut self.oled);
        }
        let _ = self.oled.flush();
    }
}

impl Renderer for OledRenderer {
    fn brightness(&mut self, pct: u8) {
        let contrast = (pct as u16 * 255 / 100) as u8;
        let _ = self.oled.set_brightness(Brightness::custom(if pct < 10 { 1 } else { 2 }, contrast));
    }

    fn off(&mut self) {
        self.oled.clear_buffer();
        let _ = self.oled.flush();
        let _ = self.oled.set_display_on(false);
        self.dark = true;
    }

    fn message(&mut self, title: &str, lines: &[String], error: bool) {
        let mut rows = alloc::vec![if error { format!("! {title}") } else { String::from(title) }];
        for line in lines {
            rows.extend(wrap(line, MSG_COLS));
        }
        self.draw(&rows, &FONT_5X8, MSG_COLS, MSG_ROWS);
    }

    fn board(&mut self, p: &BoardPage<'_>) {
        let board = &p.boards[0]; // una palina per pagina
        // Riga 1: numero di palina e ora (se ci sta), oppure "!" se l'ultimo aggiornamento è fallito.
        let right = match (p.stale, p.now) {
            (Some(_), _) => String::from("!"),
            (None, Some(n)) if board.title.chars().count() + 6 <= COLS => {
                let (h, m) = timeutil::local_hm(n);
                format!("{h:02}:{m:02}")
            }
            _ => String::new(),
        };
        let title_w = COLS - right.len() - usize::from(!right.is_empty());
        let mut rows = alloc::vec![format!("{:<title_w$}{}{right}", fit(&board.title, title_w), if right.is_empty() { "" } else { " " })];

        if board.unknown {
            rows.push(String::from("Palina non"));
            rows.push(String::from("trovata"));
        } else if board.departures.is_empty() {
            rows.push(String::from("Nessun"));
            rows.push(String::from("passaggio"));
        }
        for d in board.departures.iter().take(ROWS - 1) {
            let mins = p.now.map(|now| minutes_label(d.unix, now)).unwrap_or_default();
            let right = if p.blink_off && p.now.is_some_and(|n| is_soon(d.unix, n)) {
                String::new() // lampeggio: fase spenta
            } else if mins.is_empty() {
                // oltre i 99 minuti (o ora sconosciuta): l'orario
                let (h, m) = timeutil::local_hm(d.unix);
                format!("{h:02}:{m:02}")
            } else if d.realtime {
                mins
            } else {
                format!("~{mins}")
            };
            rows.push(format!("{:<4}{:>6}", fit(&d.line, 4), right));
        }
        self.rows(&rows);
    }
}
