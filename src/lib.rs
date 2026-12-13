//! Tabellone dei passaggi GTT (Torino) per ESP32-C3 (OLED) e Waveshare ESP32-S3-Touch-LCD-2.
//!
//! - [`config`]: configurazione (Wi-Fi, paline, linee), da `device.env` o dalla pagina web
//! - [`settings`]: formato `CHIAVE=valore` e controlli (condivisi con `build.rs`)
//! - [`storage`]: salvataggio delle impostazioni in flash
//! - [`web`]: pagina web di configurazione, con backup e ripristino, e endpoint per il Pi
//! - [`ota`]: aggiornamento del firmware via rete
//! - [`gtt`]: query GraphQL all'API OpenTripPlanner di Muoversi a Torino e parsing
//! - [`https`]: client HTTPS minimale (mbedtls) sopra embassy-net
//! - [`schedule`]: fasce orarie in cui ogni palina è attiva
//! - [`sntp`]: ora corrente da un server NTP
//! - [`display`]: disegno su OLED SSD1306 o LCD ST7789

#![no_std]

extern crate alloc;

pub mod config;
pub mod display;
pub mod gtt;
pub mod https;
pub mod ota;
pub mod schedule;
pub mod settings;
pub mod sntp;
pub mod status;
pub mod storage;
pub mod web;
pub mod timeutil;
pub mod watchdog;
