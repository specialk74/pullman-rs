//! LCD ST7789 320x240 (in orizzontale) della Waveshare ESP32-S3-Touch-LCD-2.

use alloc::{format, string::String, vec::Vec};

use embedded_graphics::{
    mono_font::{
        MonoFont,
        MonoTextStyle,
        iso_8859_1::{FONT_7X13, FONT_10X20},
    },
    pixelcolor::{Rgb565, Rgb888},
    prelude::*,
    primitives::{PrimitiveStyle, Rectangle},
    text::{Alignment, Baseline, Text, TextStyleBuilder},
};
use embedded_hal_bus::spi::ExclusiveDevice;
use esp_hal::{
    Blocking,
    delay::Delay,
    gpio::Output,
    ledc::{
        LowSpeed,
        channel::{Channel, ChannelIFace},
    },
    spi::master::Spi,
};
use mipidsi::{NoResetPin, interface::SpiInterface, models::ST7789};
use profont::{PROFONT_18_POINT, PROFONT_24_POINT};

use super::{BoardPage, Renderer, fit, is_soon, minutes_label, wrap};
use crate::{gtt::Board, timeutil};

pub type Lcd = mipidsi::Display<
    SpiInterface<'static, ExclusiveDevice<Spi<'static, Blocking>, Output<'static>, Delay>, Output<'static>>,
    ST7789,
    NoResetPin,
>;

const WIDTH: i32 = 320;
const HEIGHT: i32 = 240;
const HEADER_H: i32 = 30;
const ROW_Y0: i32 = 34;
const ROW_H: i32 = 32; // 6 righe da 16x29 (profont 24 punti)
const FOOTER_Y: i32 = 226;

#[embassy_executor::task]
pub async fn display_task(lcd: Lcd, backlight: Backlight) {
    super::run(LcdRenderer { lcd, backlight, level: 100, dark: false }).await
}

/// Retroilluminazione in PWM (LEDC), per regolarne la luminosità.
pub type Backlight = Channel<'static, LowSpeed>;

/// Display e retroilluminazione.
struct LcdRenderer {
    lcd: Lcd,
    backlight: Backlight,
    /// Luminosità in percentuale quando lo schermo è acceso.
    level: u8,
    /// Schermo spento (fuori orario).
    dark: bool,
}

impl LcdRenderer {
    fn light(&mut self) {
        self.dark = false;
        let _ = self.backlight.set_duty(self.level);
    }
}

fn rgb(r: u8, g: u8, b: u8) -> Rgb565 {
    Rgb888::new(r, g, b).into()
}
fn header_bg() -> Rgb565 {
    rgb(25, 50, 95)
}
/// Striscia col numero di palina, quando una pagina ne mostra più d'una.
fn label_bg() -> Rgb565 {
    rgb(45, 45, 70)
}
fn line_bg() -> Rgb565 {
    rgb(240, 150, 30)
}
fn realtime_fg() -> Rgb565 {
    rgb(80, 230, 100)
}
/// Minuti solo da orario programmato (non in tempo reale): sull'OLED c'è la tilde.
fn scheduled_fg() -> Rgb565 {
    rgb(255, 140, 0)
}
fn muted_fg() -> Rgb565 {
    rgb(160, 160, 160)
}
fn error_fg() -> Rgb565 {
    rgb(255, 90, 80)
}

impl LcdRenderer {
    fn text(&mut self, s: &str, x: i32, y: i32, font: &'static MonoFont<'static>, color: Rgb565, align: Alignment) {
        let style = MonoTextStyle::new(font, color);
        let ts = TextStyleBuilder::new().alignment(align).baseline(Baseline::Top).build();
        let _ = Text::with_text_style(s, Point::new(x, y), style, ts).draw(&mut self.lcd);
    }

    fn fill(&mut self, x: i32, y: i32, w: i32, h: i32, color: Rgb565) {
        let _ = Rectangle::new(Point::new(x, y), Size::new(w as u32, h as u32))
            .into_styled(PrimitiveStyle::with_fill(color))
            .draw(&mut self.lcd);
    }

    fn header(&mut self, title: &str, right: &str) {
        self.fill(0, 0, WIDTH, HEADER_H, header_bg());
        let right_w = right.chars().count() as i32 * 12;
        let max_title = ((WIDTH - 12 - right_w - 8) / 12).max(4) as usize;
        self.text(&fit(title, max_title), 6, 4, &PROFONT_18_POINT, Rgb565::WHITE, Alignment::Left);
        self.text(right, WIDTH - 6, 4, &PROFONT_18_POINT, Rgb565::WHITE, Alignment::Right);
    }
}

impl LcdRenderer {
    /// Minuti mancanti (verde = tempo reale, arancione = solo orario programmato); i passaggi
    /// imminenti lampeggiano.
    fn minutes(&mut self, p: &BoardPage<'_>, d: &crate::gtt::Departure, y: i32) {
        let Some(now) = p.now else { return };
        if p.blink_off && is_soon(d.unix, now) {
            return;
        }
        let color = if d.realtime { realtime_fg() } else { scheduled_fg() };
        self.text(&minutes_label(d.unix, now), WIDTH - 6, y + 2, &PROFONT_24_POINT, color, Alignment::Right);
    }
}

/// Altezza della striscia col numero di palina, quando una pagina ne mostra più d'una.
const LABEL_H: i32 = 24;
/// Spazio tra una palina e la successiva nella stessa pagina.
const GAP: i32 = 4;
/// Righe di passaggi con una sola palina per pagina.
const MAX_ROWS: usize = ((FOOTER_Y - ROW_Y0) / ROW_H) as usize;

/// Righe da riservare a ogni palina quando ne stanno più d'una per pagina.
fn rows_per_board(boards: &[Board]) -> usize {
    boards.iter().map(|b| b.departures.len()).max().unwrap_or(0).clamp(1, MAX_ROWS)
}

/// Dove va ogni palina della pagina: (palina, y della striscia col numero se ce n'è
/// più d'una, y della prima riga, righe disponibili).
fn layout(boards: &[Board]) -> Vec<(&Board, Option<i32>, i32, usize)> {
    if boards.len() == 1 {
        return alloc::vec![(&boards[0], None, ROW_Y0, MAX_ROWS)];
    }
    let rows = rows_per_board(boards);
    let mut y = ROW_Y0;
    boards
        .iter()
        .map(|b| {
            let section = (b, Some(y), y + LABEL_H, rows);
            y += LABEL_H + rows as i32 * ROW_H + GAP;
            section
        })
        .collect()
}

impl LcdRenderer {
    /// I passaggi di una palina a partire da `y0`, al massimo `rows` righe.
    fn departures(&mut self, p: &BoardPage<'_>, board: &Board, y0: i32, rows: usize) {
        if board.unknown {
            self.text(&format!("Palina {} non trovata.", board.code), 6, y0 + 6, &FONT_10X20, error_fg(), Alignment::Left);
            if rows > 1 {
                self.text("Controlla il numero", 6, y0 + 32, &FONT_10X20, Rgb565::WHITE, Alignment::Left);
                self.text("nella configurazione.", 6, y0 + 54, &FONT_10X20, Rgb565::WHITE, Alignment::Left);
            }
        } else if board.departures.is_empty() {
            self.text("Nessun passaggio previsto", 6, y0 + 6, &FONT_10X20, muted_fg(), Alignment::Left);
        }
        for (i, d) in board.departures.iter().take(rows).enumerate() {
            let y = y0 + i as i32 * ROW_H;
            // Numero di linea su fondo colorato (senza destinazione: solo linea, orario, minuti)
            self.fill(4, y, 76, ROW_H - 2, line_bg());
            self.text(&fit(&d.line, 4), 42, y + 2, &PROFONT_24_POINT, Rgb565::BLACK, Alignment::Center);
            // Orario
            let (h, m) = timeutil::local_hm(d.unix);
            self.text(&format!("{h:02}:{m:02}"), 162, y + 2, &PROFONT_24_POINT, muted_fg(), Alignment::Center);
            self.minutes(p, d, y);
        }
    }
}

impl Renderer for LcdRenderer {
    fn brightness(&mut self, pct: u8) {
        self.level = pct;
        if !self.dark {
            let _ = self.backlight.set_duty(pct);
        }
    }

    /// Più paline nella stessa pagina se i loro passaggi ci stanno (es. 2 paline da 2
    /// passaggi, 3 da 1); altrimenti una per pagina, con fino a [`MAX_ROWS`] passaggi.
    fn boards_per_page(&self, boards: &[Board]) -> usize {
        let section = LABEL_H + rows_per_board(boards) as i32 * ROW_H + GAP;
        ((FOOTER_Y - ROW_Y0 + GAP) / section).max(1) as usize
    }

    /// Solo la colonna dei minuti dei passaggi imminenti, per non far sfarfallare il resto.
    fn blink(&mut self, p: &BoardPage<'_>) {
        let Some(now) = p.now else { return };
        for (board, _, y0, rows) in layout(p.boards) {
            for (i, d) in board.departures.iter().take(rows).enumerate() {
                if is_soon(d.unix, now) {
                    let y = y0 + i as i32 * ROW_H;
                    self.fill(WIDTH - 70, y, 70, ROW_H - 1, Rgb565::BLACK);
                    self.minutes(p, d, y);
                }
            }
        }
    }

    fn off(&mut self) {
        let _ = self.lcd.clear(Rgb565::BLACK);
        self.dark = true;
        let _ = self.backlight.set_duty(0);
    }

    fn message(&mut self, title: &str, lines: &[String], error: bool) {
        self.light();
        let _ = self.lcd.clear(Rgb565::BLACK);
        self.header(title, "");
        let color = if error { error_fg() } else { Rgb565::WHITE };
        let mut y = HEADER_H + 14;
        for line in lines {
            for l in wrap(line, 31) {
                if y > HEIGHT - 20 {
                    return;
                }
                self.text(&l, 6, y, &FONT_10X20, color, Alignment::Left);
                y += 22;
            }
            y += 6;
        }
    }

    fn board(&mut self, p: &BoardPage<'_>) {
        self.light();
        let clock = p
            .now
            .map(|n| {
                let (h, m) = timeutil::local_hm(n);
                format!("{h:02}:{m:02}")
            })
            .unwrap_or_default();
        // Una palina: il suo numero nell'intestazione; più paline: ognuna ha la sua striscia.
        let title = match p.boards {
            [only] => only.title.as_str(),
            _ => "GTT",
        };
        self.header(title, &clock);
        self.fill(0, HEADER_H, WIDTH, FOOTER_Y - HEADER_H, Rgb565::BLACK);

        for (board, label_y, y0, rows) in layout(p.boards) {
            if let Some(ly) = label_y {
                self.fill(0, ly, WIDTH, LABEL_H - 2, label_bg());
                self.text(&board.title, 6, ly, &PROFONT_18_POINT, Rgb565::WHITE, Alignment::Left);
            }
            self.departures(p, board, y0, rows);
        }

        // Piè di pagina
        self.fill(0, FOOTER_Y, WIDTH, HEIGHT - FOOTER_Y, Rgb565::BLACK);
        let footer_y = FOOTER_Y + 1;
        match p.stale {
            Some(err) => self.text(&fit(&format!("Errore: {err}"), 26), 6, footer_y, &FONT_7X13, error_fg(), Alignment::Left),
            None => {
                self.text("tempo reale", 6, footer_y, &FONT_7X13, realtime_fg(), Alignment::Left);
                self.text("programmato", 6 + 12 * 7, footer_y, &FONT_7X13, scheduled_fg(), Alignment::Left);
            }
        }
        if p.pages > 1 {
            self.text(&format!("{}/{}", p.page + 1, p.pages), WIDTH / 2 + 50, footer_y, &FONT_7X13, muted_fg(), Alignment::Center);
        }
        if let Some(u) = p.updated {
            let (h, m) = timeutil::local_hm(u);
            self.text(&format!("agg. {h:02}:{m:02}"), WIDTH - 6, footer_y, &FONT_7X13, muted_fg(), Alignment::Right);
        }
    }
}
