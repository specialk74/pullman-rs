//! LCD ST7789 320x240 (in orizzontale) della Waveshare ESP32-S3-Touch-LCD-2.

use alloc::{format, string::String};

use embedded_graphics::{
    mono_font::{
        MonoFont,
        MonoTextStyle,
        iso_8859_1::{FONT_6X10, FONT_9X15, FONT_9X15_BOLD, FONT_10X20},
    },
    pixelcolor::{Rgb565, Rgb888},
    prelude::*,
    primitives::{PrimitiveStyle, Rectangle},
    text::{Alignment, Baseline, Text, TextStyleBuilder},
};
use embedded_hal_bus::spi::ExclusiveDevice;
use esp_hal::{Blocking, delay::Delay, gpio::Output, spi::master::Spi};
use mipidsi::{NoResetPin, interface::SpiInterface, models::ST7789};

use super::{BoardPage, Renderer, fit, is_soon, minutes_label, wrap};
use crate::{gtt::pretty_headsign, timeutil};

pub type Lcd = mipidsi::Display<
    SpiInterface<'static, ExclusiveDevice<Spi<'static, Blocking>, Output<'static>, Delay>, Output<'static>>,
    ST7789,
    NoResetPin,
>;

const WIDTH: i32 = 320;
const HEIGHT: i32 = 240;
const HEADER_H: i32 = 30;
const ROW_Y0: i32 = 34;
const ROW_H: i32 = 24;
const FOOTER_Y: i32 = 228;

#[embassy_executor::task]
pub async fn display_task(lcd: Lcd, backlight: Output<'static>) {
    super::run(LcdRenderer(lcd, backlight)).await
}

/// Display e retroilluminazione.
struct LcdRenderer(Lcd, Output<'static>);

fn rgb(r: u8, g: u8, b: u8) -> Rgb565 {
    Rgb888::new(r, g, b).into()
}
fn header_bg() -> Rgb565 {
    rgb(25, 50, 95)
}
fn line_bg() -> Rgb565 {
    rgb(240, 150, 30)
}
fn realtime_fg() -> Rgb565 {
    rgb(80, 230, 100)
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
        let _ = Text::with_text_style(s, Point::new(x, y), style, ts).draw(&mut self.0);
    }

    fn fill(&mut self, x: i32, y: i32, w: i32, h: i32, color: Rgb565) {
        let _ = Rectangle::new(Point::new(x, y), Size::new(w as u32, h as u32))
            .into_styled(PrimitiveStyle::with_fill(color))
            .draw(&mut self.0);
    }

    fn header(&mut self, title: &str, right: &str) {
        self.fill(0, 0, WIDTH, HEADER_H, header_bg());
        let right_w = right.chars().count() as i32 * 10;
        let max_title = ((WIDTH - 12 - right_w - 8) / 10).max(4) as usize;
        self.text(&fit(title, max_title), 6, 5, &FONT_10X20, Rgb565::WHITE, Alignment::Left);
        self.text(right, WIDTH - 6, 5, &FONT_10X20, Rgb565::WHITE, Alignment::Right);
    }
}

impl LcdRenderer {
    /// Minuti mancanti (verde = tempo reale, bianco = orario programmato); i passaggi
    /// imminenti lampeggiano.
    fn minutes(&mut self, p: &BoardPage<'_>, d: &crate::gtt::Departure, y: i32) {
        let Some(now) = p.now else { return };
        if p.blink_off && is_soon(d.unix, now) {
            return;
        }
        let color = if d.realtime { realtime_fg() } else { Rgb565::WHITE };
        self.text(&minutes_label(d.unix, now), WIDTH - 6, y + 1, &FONT_10X20, color, Alignment::Right);
    }
}

impl Renderer for LcdRenderer {
    /// Solo la colonna dei minuti dei passaggi imminenti, per non far sfarfallare il resto.
    fn blink(&mut self, p: &BoardPage<'_>) {
        let Some(now) = p.now else { return };
        let max_rows = ((FOOTER_Y - ROW_Y0) / ROW_H) as usize;
        for (i, d) in p.board.departures.iter().take(max_rows).enumerate() {
            if is_soon(d.unix, now) {
                let y = ROW_Y0 + i as i32 * ROW_H;
                self.fill(WIDTH - 60, y, 60, ROW_H - 1, Rgb565::BLACK);
                self.minutes(p, d, y);
            }
        }
    }

    fn off(&mut self) {
        let _ = self.0.clear(Rgb565::BLACK);
        self.1.set_low();
    }

    fn message(&mut self, title: &str, lines: &[String], error: bool) {
        self.1.set_high();
        let _ = self.0.clear(Rgb565::BLACK);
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
        self.1.set_high();
        let board = p.board;
        let clock = p
            .now
            .map(|n| {
                let (h, m) = timeutil::local_hm(n);
                format!("{h:02}:{m:02}")
            })
            .unwrap_or_default();
        self.header(&board.title, &clock);

        let max_rows = ((FOOTER_Y - ROW_Y0) / ROW_H) as usize;
        let rows_end = ROW_Y0 + max_rows as i32 * ROW_H;
        self.fill(0, HEADER_H, WIDTH, rows_end - HEADER_H, Rgb565::BLACK);

        if board.unknown {
            self.text(&format!("Palina {} non trovata.", board.code), 6, ROW_Y0 + 8, &FONT_10X20, error_fg(), Alignment::Left);
            self.text("Controlla il numero", 6, ROW_Y0 + 34, &FONT_10X20, Rgb565::WHITE, Alignment::Left);
            self.text("in device.env.", 6, ROW_Y0 + 56, &FONT_10X20, Rgb565::WHITE, Alignment::Left);
        } else if board.departures.is_empty() {
            self.text("Nessun passaggio previsto", 6, ROW_Y0 + 8, &FONT_10X20, muted_fg(), Alignment::Left);
        }

        for (i, d) in board.departures.iter().take(max_rows).enumerate() {
            let y = ROW_Y0 + i as i32 * ROW_H;
            // Numero di linea su fondo colorato
            self.fill(4, y, 46, ROW_H - 3, line_bg());
            self.text(&fit(&d.line, 5), 27, y + 3, &FONT_9X15_BOLD, Rgb565::BLACK, Alignment::Center);
            // Destinazione
            self.text(&fit(&pretty_headsign(&d.headsign), 16), 56, y + 3, &FONT_9X15, Rgb565::WHITE, Alignment::Left);
            // Orario
            let (h, m) = timeutil::local_hm(d.unix);
            self.text(&format!("{h:02}:{m:02}"), 205, y + 3, &FONT_9X15, muted_fg(), Alignment::Left);
            self.minutes(p, d, y);
        }

        // Piè di pagina
        self.fill(0, FOOTER_Y, WIDTH, HEIGHT - FOOTER_Y, Rgb565::BLACK);
        let footer_y = FOOTER_Y + 1;
        match p.stale {
            Some(err) => self.text(&fit(&format!("Errore: {err}"), 36), 6, footer_y, &FONT_6X10, error_fg(), Alignment::Left),
            None => self.text("verde = tempo reale", 6, footer_y, &FONT_6X10, realtime_fg(), Alignment::Left),
        }
        if p.pages > 1 {
            self.text(&format!("{}/{}", p.page + 1, p.pages), WIDTH / 2 + 40, footer_y, &FONT_6X10, muted_fg(), Alignment::Center);
        }
        if let Some(u) = p.updated {
            let (h, m) = timeutil::local_hm(u);
            self.text(&format!("agg. {h:02}:{m:02}"), WIDTH - 6, footer_y, &FONT_6X10, muted_fg(), Alignment::Right);
        }
    }
}
