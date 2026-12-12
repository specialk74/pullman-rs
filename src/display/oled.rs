//! OLED SSD1306 da 0,42" (72x40, monocromatico) delle schede ESP32-C3 con display integrato.
//!
//! Font 5x8: 14 caratteri x 5 righe. Riga 1: palina e ora; righe 2-5: un passaggio per
//! riga, `linea  minuti orario`, con `~` davanti ai minuti se l'orario è solo programmato.

use alloc::{format, string::String};

use embedded_graphics::{
    mono_font::{MonoTextStyle, iso_8859_1::FONT_5X8},
    pixelcolor::BinaryColor,
    prelude::*,
    text::{Baseline, Text},
};
use esp_hal::{Blocking, i2c::master::I2c};
use ssd1306::{I2CDisplayInterface, Ssd1306, mode::BufferedGraphicsMode, prelude::*, size::DisplaySize72x40};

use super::{BoardPage, Renderer, fit, minutes_label, wrap};
use crate::timeutil;

pub type Oled = Ssd1306<I2CInterface<I2c<'static, Blocking>>, DisplaySize72x40, BufferedGraphicsMode<DisplaySize72x40>>;

const COLS: usize = 14;
const ROW_H: i32 = 8;
const ROWS: usize = 5;

/// Prepara il display; `None` se non risponde (il firmware funziona lo stesso, col log seriale).
pub fn init(i2c: I2c<'static, Blocking>) -> Option<Oled> {
    let mut oled = Ssd1306::new(I2CDisplayInterface::new(i2c), DisplaySize72x40, DisplayRotation::Rotate0)
        .into_buffered_graphics_mode();
    oled.init().ok()?;
    Some(oled)
}

#[embassy_executor::task]
pub async fn display_task(oled: Oled) {
    super::run(OledRenderer(oled)).await
}

struct OledRenderer(Oled);

impl OledRenderer {
    fn rows(&mut self, rows: &[String]) {
        self.0.clear_buffer();
        let style = MonoTextStyle::new(&FONT_5X8, BinaryColor::On);
        for (i, row) in rows.iter().take(ROWS).enumerate() {
            let _ = Text::with_baseline(&fit(row, COLS), Point::new(0, i as i32 * ROW_H), style, Baseline::Top).draw(&mut self.0);
        }
        let _ = self.0.flush();
    }
}

impl Renderer for OledRenderer {
    fn message(&mut self, title: &str, lines: &[String], error: bool) {
        let mut rows = alloc::vec![if error { format!("! {title}") } else { String::from(title) }];
        for line in lines {
            rows.extend(wrap(line, COLS));
        }
        self.rows(&rows);
    }

    fn board(&mut self, p: &BoardPage<'_>) {
        let board = p.board;
        // Riga 1: nome (troncato) e ora, oppure "!" se l'ultimo aggiornamento è fallito.
        let right = match (p.stale, p.now) {
            (Some(_), _) => String::from("!"),
            (None, Some(n)) => {
                let (h, m) = timeutil::local_hm(n);
                format!("{h:02}:{m:02}")
            }
            (None, None) => String::new(),
        };
        let title_w = COLS - right.len() - usize::from(!right.is_empty());
        let mut rows = alloc::vec![format!("{:<title_w$}{}{right}", fit(&board.title, title_w), if right.is_empty() { "" } else { " " })];

        if board.unknown {
            rows.push(format!("Palina {}", board.code));
            rows.push(String::from("non trovata"));
        } else if board.departures.is_empty() {
            rows.push(String::from("Nessun"));
            rows.push(String::from("passaggio"));
        }
        for d in board.departures.iter().take(ROWS - 1) {
            let (h, m) = timeutil::local_hm(d.unix);
            let mins = p
                .now
                .map(|now| {
                    let label = minutes_label(d.unix, now);
                    if d.realtime || label.is_empty() { label } else { format!("~{label}") }
                })
                .unwrap_or_default();
            rows.push(format!("{:<4}{:>4} {h:02}:{m:02}", fit(&d.line, 4), mins));
        }
        self.rows(&rows);
    }
}
