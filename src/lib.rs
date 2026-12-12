//! Tabellone dei passaggi GTT (Torino) per Waveshare ESP32-S3-Touch-LCD-2.
//!
//! - [`config`]: configurazione (Wi-Fi, paline, linee) letta da `device.env` in compilazione
//! - [`gtt`]: query GraphQL all'API OpenTripPlanner di Muoversi a Torino e parsing
//! - [`https`]: client HTTPS minimale (mbedtls) sopra embassy-net
//! - [`display`]: disegno su LCD ST7789

#![no_std]

extern crate alloc;

pub mod config;
pub mod display;
pub mod gtt;
pub mod https;
pub mod timeutil;
