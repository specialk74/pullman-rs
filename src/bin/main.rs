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
use embassy_futures::select::{Either, select};
use pullman_rs::{
    config::{self, Config, Stop},
    display::{self, Screen},
    gtt::{self, Board},
    https,
    settings,
    ota,
    sntp,
    status,
    storage,
    timeutil,
    watchdog,
    web,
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

/// Con una palina in orario e nessun dato da GTT per questo tempo (Wi-Fi appeso, rete
/// persa...), la scheda si riavvia: riparte da capo con Wi-Fi, DHCP e TLS.
const NO_DATA_REBOOT: Duration = Duration::from_secs(30 * 60);
/// Un firmware appena installato via OTA che in questo tempo non riceve i passaggi da GTT
/// torna da solo a quello di prima.
const VERIFY_TIMEOUT: Duration = Duration::from_secs(10 * 60);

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
    // Riavvio automatico se il firmware si blocca (vedi watchdog.rs)
    spawner.spawn(watchdog::watchdog_task(TimerGroup::new(p.TIMG1).wdt).unwrap());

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

        // Retroilluminazione in PWM (LEDC, 5 kHz come la demo Waveshare): la gestisce il task
        // del display (luminosità ridotta in fascia notturna, spenta fuori orario).
        let backlight = {
            use esp_hal::{
                gpio::DriveMode,
                ledc::{
                    LSGlobalClkSource,
                    Ledc,
                    LowSpeed,
                    channel::{self, ChannelIFace},
                    timer::{self, TimerIFace},
                },
            };
            let mut ledc = Ledc::new(p.LEDC);
            ledc.set_global_slow_clock(LSGlobalClkSource::APBClk);
            let bl_timer = mk_static!(timer::Timer<'static, LowSpeed>, ledc.timer::<LowSpeed>(timer::Number::Timer0));
            bl_timer
                .configure(timer::config::Config {
                    duty: timer::config::Duty::Duty10Bit,
                    clock_source: timer::LSClockSource::APBClk,
                    frequency: Rate::from_khz(5),
                })
                .unwrap();
            let mut ch = ledc.channel::<LowSpeed>(channel::Number::Channel0, p.GPIO1);
            ch.configure(channel::config::Config { timer: bl_timer, duty_pct: 100, drive_mode: DriveMode::PushPull })
                .unwrap();
            ch
        };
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
        spawner.spawn(display::lcd::display_task(lcd, backlight).unwrap());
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

    // --- Configurazione: quella salvata dalla pagina web, se device.env non è cambiato ---
    let mut flash = esp_hal::flash::Flash::new(p.FLASH, Default::default()).expect("flash");
    let compiled = config::compiled_settings();
    let base = settings::fingerprint(&compiled);
    println!("Pullman GTT {}{}", config::VERSION, if config::GENERIC { " (generico)" } else { "" });
    let saved = match storage::load(&mut flash) {
        Ok(v) => v,
        Err(e) => {
            println!("Lettura della configurazione salvata fallita: {e:?}");
            None
        }
    };
    // Impronta del device.env di riferimento, scritta con ogni salvataggio dalla pagina web.
    // Il firmware generico tiene quella già salvata: così un device.env rimesso via USB
    // vale solo se è davvero diverso da quello di partenza.
    let (base, current) = match saved {
        // Firmware delle release (OTA): vale sempre quella salvata.
        Some((b, saved)) if config::GENERIC => {
            println!("Configurazione: quella salvata nella flash");
            (b, saved)
        }
        Some((b, saved)) if b == base => {
            println!("Configurazione: quella salvata (pagina web o device.env)");
            (b, saved)
        }
        None if config::GENERIC => {
            println!("Nessuna configurazione nella flash: flasha via USB un firmware con device.env");
            display::show_message("Senza config.", &["Flasha via USB", "con device.env"], true);
            loop {
                watchdog::alive(); // si aspetta il flash via USB: niente riavvii
                Timer::after(Duration::from_secs(60)).await;
            }
        }
        // device.env nuovo o diverso: vale lui, e si salva, così lo ritrova anche un
        // firmware generico installato dopo via OTA.
        _ => {
            println!("Configurazione: device.env (salvata nella flash)");
            if let Err(e) = storage::save(&mut flash, base, &compiled) {
                println!("Salvataggio della configurazione fallito: {e:?}");
            }
            (base, compiled)
        }
    };
    let mut cfg = Config::from_settings(&current);
    display::set_blink_mins(cfg.blink_mins);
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
        mk_static!(StackResources<8>, StackResources::new()),
        seed,
    );
    spawner.spawn(wifi_task(controller, cfg.networks.clone()).unwrap());
    spawner.spawn(net_task(runner).unwrap());
    web::start(spawner, stack, flash, current, base);

    // --- Tasto BOOT: mostra l'indirizzo IP (per aprire la pagina web) ---
    {
        use esp_hal::gpio::{Input, InputConfig, Pull};
        #[cfg(feature = "esp32s3")]
        let pin = p.GPIO0;
        #[cfg(feature = "esp32c3")]
        let pin = p.GPIO9;
        let button = Input::new(pin, InputConfig::default().with_pull(Pull::Up));
        spawner.spawn(button_task(button, stack).unwrap());
    }
    // --- Touch (solo S3): tocco = pagina successiva, pressione lunga = IP e versione ---
    #[cfg(feature = "esp32s3")]
    {
        use esp_hal::{
            i2c::master::{Config as I2cConfig, I2c},
            time::Rate,
        };
        let i2c = I2c::new(p.I2C0, I2cConfig::default().with_frequency(Rate::from_khz(400)))
            .unwrap()
            .with_sda(p.GPIO48)
            .with_scl(p.GPIO47);
        spawner.spawn(touch_task(i2c, stack).unwrap());
    }

    // --- Aggiornamento periodico dei passaggi ---
    let ssids = cfg.networks.iter().map(|(s, _)| format!("\"{s}\"")).collect::<Vec<_>>().join(" o ");
    let connecting = format!("Connessione a {ssids}...");
    let mut last: Option<(Vec<Board>, Option<i64>)> = None;
    // Ora corrente: (Unix UTC, istante locale in cui era valida), da NTP o da GTT.
    let mut clock: Option<(i64, Instant)> = None;
    let mut ntp_synced: Option<Instant> = None;
    // Paline attive all'ultimo giro (per segnalare i cambi sul log).
    let mut prev_active: Option<Vec<usize>> = None;
    // Configurazione nuova dalla pagina web, da applicare al prossimo giro.
    let mut new_cfg: Option<Config> = None;
    // Ultima risposta GTT riuscita (o ultimo giro fuori orario, quando non se ne chiedono).
    let mut last_ok = Instant::now();
    let boot = Instant::now();

    loop {
        watchdog::alive();
        if ota::pending() && boot.elapsed() > VERIFY_TIMEOUT {
            println!("Firmware nuovo senza passaggi da GTT da {} minuti: torno a quello di prima", boot.elapsed().as_secs() / 60);
            web::rollback_firmware().await;
        }
        if last_ok.elapsed() > NO_DATA_REBOOT {
            println!("Nessun dato da GTT da {} minuti: riavvio", last_ok.elapsed().as_secs() / 60);
            Timer::after(Duration::from_millis(200)).await;
            esp_hal::system::software_reset();
        }
        if let Some(c) = new_cfg.take() {
            println!("Nuova configurazione dalla pagina web: paline {:?}", c.stops);
            cfg = c;
            display::set_blink_mins(cfg.blink_mins);
            prev_active = None;
            last = None;
        }
        let refresh = Duration::from_secs(cfg.refresh_secs as u64);
        let retry = Duration::from_secs(15).min(refresh);

        if !stack.is_config_up() {
            if last.is_none() && prev_active.as_ref().is_none_or(|a| !a.is_empty()) {
                display::show_message("Pullman GTT", &[&connecting], false);
            }
            if with_timeout(Duration::from_secs(60), stack.wait_config_up()).await.is_err() {
                status::error("Wi-Fi non connesso");
                match &last {
                    Some((boards, updated)) => show_boards(boards, clock, *updated, Some("Wi-Fi non connesso")),
                    None if prev_active.as_ref().is_some_and(|a| a.is_empty()) => {}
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

        // Ora da NTP all'avvio e poi ogni 6 ore (in orario la corregge anche GTT).
        if ntp_synced.is_none_or(|t| t.elapsed() > Duration::from_secs(6 * 3600)) {
            match sntp::now(stack).await {
                Some(t) => {
                    clock = Some((t, Instant::now()));
                    ntp_synced = Some(Instant::now());
                    let (h, m) = timeutil::local_hm(t);
                    println!("Ora da NTP: {h:02}:{m:02}");
                }
                None => println!("NTP non risponde: uso l'ora delle risposte GTT"),
            }
        }

        // Paline nella loro fascia oraria; se l'ora non è nota, tutte (la prima risposta
        // GTT la fornisce e al giro dopo si filtra).
        let now = clock.map(|(t, at)| t + at.elapsed().as_secs() as i64);
        // Luminosità ridotta nella fascia notturna (NIGHT_HOURS).
        let night = match (&cfg.night, now) {
            (Some(sch), Some(n)) => {
                let (wd, min) = timeutil::local_weekday_minute(n);
                sch.is_active(wd, min)
            }
            _ => false,
        };
        display::set_brightness(if night { cfg.night_brightness } else { 100 });
        let active: Vec<usize> = (0..cfg.stops.len())
            .filter(|&i| {
                now.is_none_or(|n| {
                    let (wd, min) = timeutil::local_weekday_minute(n);
                    cfg.stops[i].schedule.is_active(wd, min)
                })
            })
            .collect();
        if prev_active.as_ref() != Some(&active) {
            let codes: Vec<&str> = active.iter().map(|&i| cfg.stops[i].code.as_str()).collect();
            println!("Paline attive: {codes:?}");
            if prev_active.is_some() {
                last = None; // i dati vecchi riguardano altre paline
            }
            if active.is_empty() {
                println!("Fuori orario: nessuna richiesta a GTT, display spento");
                status::clear_boards();
                display::show(Screen::Off);
            }
            prev_active = Some(active.clone());
        }

        if active.is_empty() {
            // Fuori orario: nessuna richiesta, display spento; si ricontrolla ogni 30 s.
            // Solo un firmware appena installato fa una richiesta di prova, per confermarsi.
            if ota::pending() {
                let all: Vec<&Stop> = cfg.stops.iter().collect();
                let request = gtt::build_request(&all, cfg.max_departures);
                match https::post_graphql(stack, tls.reference(), &request).await {
                    Ok(resp) if gtt::parse_response(&all, cfg.max_departures, &resp.body).is_ok() => {
                        println!("Richiesta di prova a GTT riuscita");
                        status::gtt_ok(clock.map(|(t, at)| t + at.elapsed().as_secs() as i64));
                        web::confirm_firmware().await;
                    }
                    Ok(_) => status::error("dati GTT non validi"),
                    Err(e) => {
                        println!("Richiesta di prova a GTT fallita: {e:?}");
                        status::error(e.short());
                    }
                }
            }
            web::set_gtt_status(web::GttStatus::OffHours);
            last_ok = Instant::now();
            new_cfg = pause(Duration::from_secs(30)).await;
            continue;
        }

        let stops: Vec<&Stop> = active.iter().map(|&i| &cfg.stops[i]).collect();
        let request = gtt::build_request(&stops, cfg.max_departures);
        let error: &str = match https::post_graphql(stack, tls.reference(), &request).await {
            Ok(resp) => {
                let had_time = clock.is_some();
                if let Some(date) = resp.date {
                    clock = Some((date, Instant::now()));
                }
                if !had_time && clock.is_some() {
                    continue; // ora nota solo adesso: si rifiltrano le paline per fascia
                }
                match gtt::parse_response(&stops, cfg.max_departures, &resp.body) {
                    Ok(boards) => {
                        web::set_gtt_status(web::GttStatus::Ok);
                        last_ok = Instant::now();
                        if ota::pending() {
                            web::confirm_firmware().await;
                        }
                        log_boards(&boards, clock.map(|(t, _)| t));
                        let updated = clock.map(|(t, at)| t + at.elapsed().as_secs() as i64);
                        status::gtt_ok(updated);
                        status::set_boards(&boards, clock);
                        show_boards(&boards, clock, updated, None);
                        last = Some((boards, updated));
                        new_cfg = pause(refresh).await;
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

        web::set_gtt_status(web::GttStatus::Error);
        status::error(error);
        match &last {
            Some((boards, updated)) => show_boards(boards, clock, *updated, Some(error)),
            None => display::show_message("Errore", &[error, "Riprovo tra poco."], true),
        }
        new_cfg = pause(retry).await;
    }
}

/// Attende `d`, o meno se arriva una nuova configurazione dalla pagina web.
async fn pause(d: Duration) -> Option<Config> {
    match select(Timer::after(d), web::CONFIG_UPDATE.wait()).await {
        Either::First(()) => None,
        Either::Second(c) => Some(c),
    }
}

/// Mostra per 10 secondi l'indirizzo IP della scheda (e della pagina web) e la versione del
/// firmware.
fn show_info(stack: embassy_net::Stack<'static>) {
    let fw = format!("FW {}", config::VERSION);
    match stack.config_v4() {
        Some(c) => {
            let ip = format!("{}", c.address.address());
            println!("Indirizzo IP: {ip} (pagina web http://{ip})");
            display::show_overlay("Indirizzo IP", &[&ip, &fw], Duration::from_secs(10));
        }
        None => display::show_overlay("Indirizzo IP", &["Wi-Fi non", "connesso", &fw], Duration::from_secs(10)),
    }
}

/// Tasto BOOT: indirizzo IP e versione ([`show_info`]).
#[embassy_executor::task]
async fn button_task(button: esp_hal::gpio::Input<'static>, stack: embassy_net::Stack<'static>) {
    loop {
        if button.is_low() {
            show_info(stack);
            while button.is_low() {
                Timer::after(Duration::from_millis(50)).await;
            }
        }
        Timer::after(Duration::from_millis(50)).await;
    }
}

/// Touch del display (CST816D su I2C, indirizzo 0x15): un tocco passa alla pagina
/// successiva (o chiude il messaggio con l'IP), una pressione lunga mostra IP e versione.
#[cfg(feature = "esp32s3")]
#[embassy_executor::task]
async fn touch_task(mut i2c: esp_hal::i2c::master::I2c<'static, esp_hal::Blocking>, stack: embassy_net::Stack<'static>) {
    const ADDR: u8 = 0x15;
    const FINGERS: u8 = 0x02; // numero di dita sul display
    const LONG_PRESS: Duration = Duration::from_millis(800);

    let mut id = [0u8];
    match i2c.write_read(ADDR, &[0xA7], &mut id) {
        Ok(()) => println!("Touch CST816 trovato (id {:02X})", id[0]),
        Err(e) => println!("Touch non trovato ({e:?}): continuo senza"),
    }
    // Niente sospensione automatica: altrimenti a riposo non risponde sull'I2C.
    let _ = i2c.write(ADDR, &[0xFE, 0x01]);

    let mut pressed: Option<Instant> = None;
    let mut long_done = false;
    loop {
        let mut n = [0u8];
        let down = i2c.write_read(ADDR, &[FINGERS], &mut n).is_ok() && n[0] > 0;
        match (down, pressed) {
            (true, None) => {
                pressed = Some(Instant::now());
                long_done = false;
            }
            (true, Some(at)) if !long_done && at.elapsed() >= LONG_PRESS => {
                show_info(stack);
                long_done = true;
            }
            (false, Some(_)) => {
                if !long_done {
                    display::next_page();
                }
                pressed = None;
            }
            _ => {}
        }
        Timer::after(Duration::from_millis(40)).await;
    }
}

/// Riepilogo sul log seriale di ogni aggiornamento riuscito.
fn log_boards(boards: &[Board], now: Option<i64>) {
    for b in boards {
        println!("Palina {} ({}): {} passaggi", b.code, b.title, b.departures.len());
        for d in &b.departures {
            let (h, m) = timeutil::local_hm(d.unix);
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
                // Finché resta collegato, segnale aggiornato ogni 10 s per la pagina di stato.
                loop {
                    status::set_wifi(Some(ssid), controller.rssi().ok());
                    match select(controller.wait_for_disconnect_async(), Timer::after(Duration::from_secs(10))).await {
                        Either::First(_) => break,
                        Either::Second(()) => {}
                    }
                }
                status::set_wifi(None, None);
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
