//! Riavvio automatico se il firmware si blocca.
//!
//! - Watchdog hardware (TIMG1): se per [`HW_TIMEOUT_SECS`] il task che lo "nutre" non
//!   gira (executor bloccato, ciclo infinito), l'hardware resetta la scheda.
//! - Ciclo principale: chiama [`alive`] a ogni giro; se tace per più di
//!   [`MAX_SILENCE_SECS`] (es. bloccato in attesa di qualcosa che non arriva) si riavvia.
//!
//! Il riavvio dopo troppo tempo senza dati da GTT (Wi-Fi appeso, rete persa) lo decide il
//! ciclo principale, che sa se una palina è in orario.

use core::sync::atomic::{AtomicU32, Ordering};

use embassy_time::{Duration, Instant, Timer};
use esp_hal::{
    peripherals::TIMG1,
    timer::timg::{MwdtStage, Wdt},
};
use esp_println::println;

/// Senza `feed()` per questo tempo, l'hardware resetta la scheda.
const HW_TIMEOUT_SECS: u64 = 60;
const FEED_EVERY: Duration = Duration::from_secs(5);
/// Il ciclo principale fa un giro almeno ogni `REFRESH_SECS` (al massimo 600 s), più la
/// richiesta a GTT: oltre questo silenzio è bloccato.
const MAX_SILENCE_SECS: u32 = 15 * 60;

/// Secondi dall'avvio dell'ultimo segno di vita del ciclo principale.
static LAST_ALIVE: AtomicU32 = AtomicU32::new(0);

fn now_secs() -> u32 {
    Instant::now().as_secs() as u32
}

/// Segno di vita del ciclo principale.
pub fn alive() {
    LAST_ALIVE.store(now_secs(), Ordering::Relaxed);
}

#[embassy_executor::task]
pub async fn watchdog_task(mut wdt: Wdt<TIMG1<'static>>) {
    alive();
    wdt.set_timeout(MwdtStage::Stage0, esp_hal::time::Duration::from_secs(HW_TIMEOUT_SECS));
    wdt.enable();
    loop {
        let silent = now_secs().saturating_sub(LAST_ALIVE.load(Ordering::Relaxed));
        if silent > MAX_SILENCE_SECS {
            println!("Watchdog: il ciclo principale è fermo da {silent} s: riavvio");
            Timer::after(Duration::from_millis(200)).await;
            esp_hal::system::software_reset();
        }
        wdt.feed();
        Timer::after(FEED_EVERY).await;
    }
}
