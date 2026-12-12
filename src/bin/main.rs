//! Demo Rust bare-metal (esp-hal 1.x) per Waveshare ESP32-S3-Touch-LCD-2
//!
//! - Display ST7789T3 240x320 su SPI (mipidsi + embedded-graphics)
//! - Touch CST816D su I2C (lettura registri diretta, indirizzo 0x15)
//!
//! Pin (dallo schema elettrico Waveshare):
//!   LCD:   SCLK=GPIO39  MOSI=GPIO38  MISO=GPIO40  CS=GPIO45  DC=GPIO42  BL=GPIO1
//!   SD:    CS=GPIO41 (stesso bus SPI del display)
//!   I2C:   SDA=GPIO48  SCL=GPIO47  (touch CST816D + IMU QMI8658)
//!   Touch: INT=GPIO46   IMU INT1=GPIO3   Batteria ADC=GPIO5

#![no_std]
#![no_main]

use core::fmt::Write;

use embedded_graphics::{
    mono_font::{MonoTextStyle, ascii::FONT_10X20},
    pixelcolor::Rgb565,
    prelude::*,
    primitives::{Circle, PrimitiveStyle, Rectangle},
    text::Text,
};
use embedded_hal_bus::spi::ExclusiveDevice;
use esp_backtrace as _;
use esp_hal::{
    delay::Delay,
    gpio::{Level, Output, OutputConfig},
    i2c::master::{Config as I2cConfig, I2c},
    main,
    spi::{
        Mode,
        master::{Config as SpiConfig, Spi},
    },
    time::Rate,
};
use esp_println::println;
use mipidsi::{Builder, interface::SpiInterface, models::ST7789, options::ColorInversion};

esp_bootloader_esp_idf::esp_app_desc!();

const CST816_ADDR: u8 = 0x15;
const W: i32 = 240;
const H: i32 = 320;

#[main]
fn main() -> ! {
    let p = esp_hal::init(esp_hal::Config::default());
    let delay = Delay::new();

    // --- Retroilluminazione ---
    let _backlight = Output::new(p.GPIO1, Level::High, OutputConfig::default());

    // --- Bus SPI del display ---
    let spi = Spi::new(
        p.SPI2,
        SpiConfig::default()
            .with_frequency(Rate::from_mhz(40))
            .with_mode(Mode::_0),
    )
    .unwrap()
    .with_sck(p.GPIO39)
    .with_mosi(p.GPIO38)
    .with_miso(p.GPIO40);

    let cs = Output::new(p.GPIO45, Level::High, OutputConfig::default());
    let dc = Output::new(p.GPIO42, Level::Low, OutputConfig::default());
    // Per condividere il bus con la SD (CS=GPIO41) usa embedded_hal_bus::spi::RefCellDevice
    let spi_dev = ExclusiveDevice::new(spi, cs, delay).unwrap();

    let mut buffer = [0u8; 512];
    let di = SpiInterface::new(spi_dev, dc, &mut buffer);

    // Il reset del pannello non è collegato a un GPIO: mipidsi usa il reset software.
    let mut init_delay = Delay::new();
    let mut display = Builder::new(ST7789, di)
        .display_size(240, 320)
        .invert_colors(ColorInversion::Inverted) // pannello IPS: serve l'inversione
        // .color_order(mipidsi::options::ColorOrder::Bgr) // se rosso e blu risultano scambiati
        .init(&mut init_delay)
        .unwrap();

    display.clear(Rgb565::BLACK).unwrap();

    let title = MonoTextStyle::new(&FONT_10X20, Rgb565::CSS_ORANGE);
    let info = MonoTextStyle::new(&FONT_10X20, Rgb565::WHITE);
    Text::new("Ciao da Rust!", Point::new(55, 30), title)
        .draw(&mut display)
        .unwrap();
    Text::new("Tocca lo schermo", Point::new(40, 60), info)
        .draw(&mut display)
        .unwrap();

    // --- I2C: touch CST816D (e IMU QMI8658 sullo stesso bus) ---
    let mut i2c = I2c::new(
        p.I2C0,
        I2cConfig::default().with_frequency(Rate::from_khz(400)),
    )
    .unwrap()
    .with_sda(p.GPIO48)
    .with_scl(p.GPIO47);

    println!("Avvio completato");

    let coord_area = Rectangle::new(Point::new(0, H - 30), Size::new(W as u32, 30));
    let dot = PrimitiveStyle::with_fill(Rgb565::CSS_DEEP_SKY_BLUE);

    loop {
        if let Some((x, y)) = read_touch(&mut i2c) {
            // punto dove si tocca
            Circle::with_center(Point::new(x, y), 9)
                .into_styled(dot)
                .draw(&mut display)
                .unwrap();

            // coordinate in basso
            coord_area
                .into_styled(PrimitiveStyle::with_fill(Rgb565::BLACK))
                .draw(&mut display)
                .unwrap();
            let mut s = TextBuf::new();
            let _ = write!(s, "x={x:3}  y={y:3}");
            Text::new(s.as_str(), Point::new(50, H - 10), info)
                .draw(&mut display)
                .unwrap();
        }
        delay.delay_millis(15);
    }
}

/// Legge un punto dal CST816D. Restituisce None se nessun dito è appoggiato
/// (il chip in idle può anche non rispondere: l'errore I2C viene ignorato).
fn read_touch(i2c: &mut I2c<'_, esp_hal::Blocking>) -> Option<(i32, i32)> {
    let mut buf = [0u8; 5]; // reg 0x02: n. dita, XH, XL, YH, YL
    i2c.write_read(CST816_ADDR, &[0x02], &mut buf).ok()?;
    if buf[0] == 0 {
        return None;
    }
    let x = (((buf[1] & 0x0F) as i32) << 8) | buf[2] as i32;
    let y = (((buf[3] & 0x0F) as i32) << 8) | buf[4] as i32;
    (x < W && y < H).then_some((x, y))
}

/// Piccolo buffer di testo senza allocazioni.
struct TextBuf {
    data: [u8; 32],
    len: usize,
}

impl TextBuf {
    fn new() -> Self {
        Self {
            data: [0; 32],
            len: 0,
        }
    }
    fn as_str(&self) -> &str {
        core::str::from_utf8(&self.data[..self.len]).unwrap_or("")
    }
}

impl Write for TextBuf {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let b = s.as_bytes();
        let end = (self.len + b.len()).min(self.data.len());
        self.data[self.len..end].copy_from_slice(&b[..end - self.len]);
        self.len = end;
        Ok(())
    }
}
