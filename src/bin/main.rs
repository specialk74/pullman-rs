//! Tabellone dei passaggi GTT per Waveshare ESP32-S3-Touch-LCD-2 (`cargo s3`) oppure
//! per ESP32-C3 con OLED da 0,42" (`cargo c3`).
//!
//! La configurazione (Wi-Fi, paline, linee) è in `device.env` e viene letta in
//! compilazione (vedi `build.rs`). La scheda si collega a una delle reti indicate
//! (indirizzo via DHCP) e mostra i prossimi passaggi alle paline scelte.
//!
//! Pin:
//! - ESP32-S3 (schema Waveshare): LCD SCLK=39 MOSI=38 MISO=40 CS=45 DC=42 BL=1
//! - ESP32-C3: OLED SSD1306 72x40 su I2C, SDA=5 SCL=6

#![no_std]
#![no_main]

extern crate alloc;

use alloc::{format, string::String, vec::Vec};

use embassy_executor::Spawner;
use embassy_net::{Runner, StackResources};
use embassy_time::{Duration, Instant, Timer, with_timeout};
use esp_backtrace as _;
use esp_hal::{
    clock::CpuClock,
    rng::{Rng, Trng, TrngSource},
    timer::timg::TimerGroup,
};
use esp_println::println;
use esp_radio::wifi::{
    AuthenticationMethodConfig,
    Config as WifiConfig,
    Interface,
    WifiController,
    scan::ScanConfig,
    sta::StationConfig,
};
use mbedtls_rs::Tls;
use pullman_rs::{
    config::Config,
    display::{self, Screen},
    gtt::{self, Board},
    https,
};
use static_cell::StaticCell;
use tinyrlibc as _;

esp_bootloader_esp_idf::esp_app_desc!();

#[cfg(not(any(feature = "esp32s3", feature = "esp32c3")))]
compile_error!("scegli il chip: cargo s3 (ESP32-S3) oppure cargo c3 (ESP32-C3)");

/// Heap oltre alla RAM recuperata dal bootloader: serve a Wi-Fi, TLS e JSON.
#[cfg(feature = "esp32s3")]
const HEAP_SIZE: usize = 128 * 1024;
#[cfg(feature = "esp32c3")]
const HEAP_SIZE: usize = 96 * 1024;

macro_rules! mk_static {
    ($t:ty, $val:expr) => {{
        static CELL: StaticCell<$t> = StaticCell::new();
        CELL.uninit().write($val)
    }};
}

#[esp_rtos::main]
async fn main(spawner: Spawner) -> ! {
    let p = esp_hal::init(esp_hal::Config::default().with_cpu_clock(CpuClock::max()));

    esp_alloc::heap_allocator!(#[esp_hal::ram(reclaimed)] size: esp_bootloader_esp_idf::RECLAIMED_MEMORY_SIZE);
    esp_alloc::heap_allocator!(size: HEAP_SIZE);

    let timg0 = TimerGroup::new(p.TIMG0);
    esp_rtos::start(timg0.timer0);

    // --- Display ---
    #[cfg(feature = "esp32s3")]
    {
        use embedded_hal_bus::spi::ExclusiveDevice;
        use esp_hal::{
            delay::Delay,
            gpio::{Level, Output, OutputConfig},
            spi::{
                Mode,
                master::{Config as SpiConfig, Spi},
            },
            time::Rate,
        };
        use mipidsi::{
            Builder,
            interface::SpiInterface,
            models::ST7789,
            options::{ColorInversion, Orientation, Rotation},
        };

        // Retroilluminazione: l'uscita resta in una statica, quindi sempre accesa.
        mk_static!(Output<'static>, Output::new(p.GPIO1, Level::High, OutputConfig::default()));
        let spi = Spi::new(
            p.SPI2,
            SpiConfig::default().with_frequency(Rate::from_mhz(40)).with_mode(Mode::_0),
        )
        .unwrap()
        .with_sck(p.GPIO39)
        .with_mosi(p.GPIO38)
        .with_miso(p.GPIO40);
        let cs = Output::new(p.GPIO45, Level::High, OutputConfig::default());
        let dc = Output::new(p.GPIO42, Level::Low, OutputConfig::default());
        let spi_dev = ExclusiveDevice::new(spi, cs, Delay::new()).unwrap();
        let di = SpiInterface::new(spi_dev, dc, mk_static!([u8; 1024], [0; 1024]));
        let lcd = Builder::new(ST7789, di)
            .display_size(240, 320)
            .orientation(Orientation::new().rotate(Rotation::Deg90))
            .invert_colors(ColorInversion::Inverted)
            .init(&mut Delay::new())
            .unwrap();
        spawner.spawn(display::lcd::display_task(lcd).unwrap());
    }
    #[cfg(feature = "esp32c3")]
    {
        use esp_hal::{
            i2c::master::{Config as I2cConfig, I2c},
            time::Rate,
        };

        let mut i2c = I2c::new(p.I2C0, I2cConfig::default().with_frequency(Rate::from_khz(400)))
            .unwrap()
            .with_sda(p.GPIO5)
            .with_scl(p.GPIO6);
        // Indirizzi presenti sul bus: il display di solito è 0x3C.
        let found: Vec<u8> = (0x08u8..0x78).filter(|a| i2c.write(*a, &[]).is_ok()).collect();
        println!("I2C: dispositivi agli indirizzi {found:02X?}");
        match display::oled::init(i2c) {
            Some(oled) => spawner.spawn(display::oled::display_task(oled).unwrap()),
            None => println!("Display OLED non trovato: continuo solo col log seriale"),
        }
    }
    display::show_message("Pullman GTT", &["Avvio..."], false);

    let cfg = Config::compiled();
    println!(
        "Paline: {:?}, reti: {:?}",
        cfg.stops,
        cfg.networks.iter().map(|(s, _)| s.as_str()).collect::<Vec<_>>()
    );

    // --- TLS: sorgente di entropia hardware per mbedtls (prima di avviare il Wi-Fi) ---
    let _trng_source = mk_static!(TrngSource<'static>, TrngSource::new(p.RNG, p.ADC1));
    let trng = mk_static!(Trng, Trng::try_new().unwrap());
    let tls = Tls::new(trng).unwrap();

    // --- Wi-Fi e rete (DHCP) ---
    let mut controller = WifiController::new(p.WIFI, Default::default()).expect("inizializzazione Wi-Fi");
    // Il default di esp-radio (5 dBm) è spesso troppo poco per il router di casa.
    let _ = controller.set_max_tx_power(80);
    let rng = Rng::new();
    let seed = ((rng.random() as u64) << 32) | rng.random() as u64;
    let (stack, runner) = embassy_net::new(
        Interface::station(),
        embassy_net::Config::dhcpv4(Default::default()),
        mk_static!(StackResources<4>, StackResources::new()),
        seed,
    );
    spawner.spawn(wifi_task(controller, cfg.networks.clone()).unwrap());
    spawner.spawn(net_task(runner).unwrap());

    // --- Aggiornamento periodico dei passaggi ---
    let ssids = cfg.networks.iter().map(|(s, _)| format!("\"{s}\"")).collect::<Vec<_>>().join(" o ");
    let connecting = format!("Connessione a {ssids}...");
    let request = gtt::build_request(&cfg);
    let refresh = Duration::from_secs(cfg.refresh_secs as u64);
    let retry = Duration::from_secs(15).min(refresh);
    let mut last: Option<(Vec<Board>, Option<i64>)> = None;
    let mut server_time: Option<(i64, Instant)> = None;

    loop {
        if !stack.is_config_up() {
            if last.is_none() {
                display::show_message("Pullman GTT", &[&connecting], false);
            }
            if with_timeout(Duration::from_secs(60), stack.wait_config_up()).await.is_err() {
                match &last {
                    Some((boards, updated)) => show_boards(boards, server_time, *updated, Some("Wi-Fi non connesso")),
                    None => display::show_message(
                        "Wi-Fi non connesso",
                        &[&format!("Reti {ssids} non raggiungibili o password errata."), "Controlla device.env."],
                        true,
                    ),
                }
                continue;
            }
            if let Some(c) = stack.config_v4() {
                println!("Indirizzo IP: {}", c.address);
            }
        }

        let error: &str = match https::post_graphql(stack, tls.reference(), &request).await {
            Ok(resp) => {
                if let Some(date) = resp.date {
                    server_time = Some((date, Instant::now()));
                }
                match gtt::parse_response(&cfg, &resp.body) {
                    Ok(boards) => {
                        log_boards(&boards, server_time.map(|(t, _)| t));
                        let updated = server_time.map(|(t, at)| t + at.elapsed().as_secs() as i64);
                        show_boards(&boards, server_time, updated, None);
                        last = Some((boards, updated));
                        Timer::after(refresh).await;
                        continue;
                    }
                    Err(e) => {
                        println!("Risposta GTT non valida: {e:?}");
                        "dati GTT non validi"
                    }
                }
            }
            Err(e) => {
                println!("Richiesta GTT fallita: {e:?}");
                e.short()
            }
        };

        match &last {
            Some((boards, updated)) => show_boards(boards, server_time, *updated, Some(error)),
            None => display::show_message("Errore", &[error, "Riprovo tra poco."], true),
        }
        Timer::after(retry).await;
    }
}

/// Riepilogo sul log seriale di ogni aggiornamento riuscito.
fn log_boards(boards: &[Board], now: Option<i64>) {
    for b in boards {
        println!("Palina {} ({}): {} passaggi", b.code, b.title, b.departures.len());
        for d in &b.departures {
            let (h, m) = pullman_rs::timeutil::local_hm(d.unix);
            let mins = now.map(|n| (d.unix - n).div_euclid(60)).unwrap_or(0);
            let rt = if d.realtime { "tempo reale" } else { "programmato" };
            println!("  {:>4}  {h:02}:{m:02}  tra {mins} min  ({rt})  {}", d.line, d.headsign);
        }
    }
}

fn show_boards(boards: &[Board], server_time: Option<(i64, Instant)>, updated: Option<i64>, stale: Option<&str>) {
    display::show(Screen::Boards {
        boards: boards.to_vec(),
        server_time,
        updated,
        stale: stale.map(String::from),
    });
}

/// Collega e ricollega il Wi-Fi, provando le reti di device.env in ordine
/// (stessa logica del firmware di cronotermo).
#[embassy_executor::task]
async fn wifi_task(mut controller: WifiController<'static>, networks: Vec<(String, String)>) {
    // Elenco delle reti visibili col loro segnale: utile se il collegamento non riesce.
    match controller.scan_async(&ScanConfig::default().with_max(15)).await {
        Ok(aps) => {
            for ap in aps {
                println!("Rete vista: {:?} canale {} segnale {} dBm", ap.ssid, ap.channel, ap.signal_strength);
            }
        }
        Err(e) => println!("Scansione Wi-Fi fallita: {e:?}"),
    }
    let mut next = 0;
    loop {
        let (ssid, password) = &networks[next % networks.len()];
        let (ssid, password) = (ssid.as_str(), password.as_str());
        next += 1;
        let auth = if password.is_empty() {
            AuthenticationMethodConfig::Open
        } else {
            AuthenticationMethodConfig::Wpa2Personal(password.try_into().expect("password Wi-Fi troppo lunga"))
        };
        let cfg = WifiConfig::Station(
            StationConfig::default()
                .with_ssid(ssid.try_into().expect("SSID troppo lungo"))
                .with_authentication(auth),
        );
        if let Err(e) = controller.set_config(&cfg) {
            println!("Configurazione Wi-Fi \"{ssid}\": {e:?}");
            Timer::after(Duration::from_secs(5)).await;
            continue;
        }
        println!("Collegamento a \"{ssid}\"...");
        match controller.connect_async().await {
            Ok(_) => {
                println!("Wi-Fi collegato a \"{ssid}\"");
                next -= 1; // se cade, si riprova prima la stessa rete
                let _ = controller.wait_for_disconnect_async().await;
                println!("Wi-Fi \"{ssid}\" scollegato");
            }
            Err(e) => println!("Collegamento a \"{ssid}\" non riuscito: {e:?}"),
        }
        Timer::after(Duration::from_secs(3)).await;
    }
}

#[embassy_executor::task]
async fn net_task(mut runner: Runner<'static, Interface>) {
    runner.run().await
}
