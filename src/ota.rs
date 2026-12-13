//! Aggiornamento del firmware via rete (OTA), come nei sensori di cronotermo.
//!
//! L'immagine (`espflash save-image`, non `--merge`) viene scritta nello slot non in uso
//! (`ota_0`/`ota_1` di `partitions.csv`), riletta e controllata (magic, chip, segmenti,
//! checksum, SHA-256 in coda) prima di attivarla e riavviare: se qualcosa non torna resta
//! attivo il firmware di prima. Il firmware nuovo resta "in prova" finché non riceve i
//! passaggi da GTT; se non ci riesce entro qualche minuto torna da solo a quello di prima
//! (vedi [`init`]).

use core::sync::atomic::{AtomicBool, Ordering};

use alloc::{format, string::String};

use embassy_net::tcp::TcpSocket;
use esp_bootloader_esp_idf::{
    ota::OtaImageState,
    ota_updater::OtaUpdater,
    partitions::{self, AutoFlashRegion, FlashStorage, PARTITION_TABLE_MAX_LEN},
};
use esp_println::println;
use sha2::{Digest, Sha256};

/// Nome del chip, come nei file delle release (`pullman-<chip>.bin`), e il suo id
/// nell'intestazione delle immagini ESP.
#[cfg(feature = "esp32c3")]
pub const CHIP: (&str, u16) = ("esp32c3", 0x0005);
#[cfg(feature = "esp32s3")]
pub const CHIP: (&str, u16) = ("esp32s3", 0x0009);

const SECTOR: usize = 4096;

/// Errore da restituire al client HTTP: (stato, messaggio).
pub type HttpError = (&'static str, String);

fn e500(e: partitions::Error) -> HttpError {
    ("500 Internal Server Error", format!("{e:?}"))
}

/// Firmware appena installato via OTA e non ancora confermato (vedi [`init`]).
static PENDING: AtomicBool = AtomicBool::new(false);

/// All'avvio: slot in esecuzione (es. "Ota0", "nessuno" se la tabella delle partizioni non
/// ha slot OTA) e se il firmware è appena stato installato.
///
/// Il bootloader non torna da solo al firmware di prima (ESP-IDF lo fa solo con
/// `CONFIG_BOOTLOADER_APP_ROLLBACK_ENABLE`, spento di serie): un firmware nuovo resta "in
/// prova" finché non riceve i passaggi da GTT ([`confirm`]); se non ci riesce, il ciclo
/// principale torna al firmware di prima ([`rollback`]).
pub fn init(flash: &mut FlashStorage<'_>) -> String {
    let mut pt_buf = [0u8; PARTITION_TABLE_MAX_LEN];
    match OtaUpdater::new(flash, &mut pt_buf) {
        Ok(mut ota) => {
            let slot = ota.selected_partition().map(|s| format!("{s:?}")).unwrap_or_else(|_| "?".into());
            let state = ota.current_ota_state();
            println!("OTA: in esecuzione dallo slot {slot}, stato {state:?}");
            if matches!(state, Ok(OtaImageState::New | OtaImageState::PendingVerify)) {
                println!("OTA: firmware nuovo, in prova fino alla prima risposta da GTT");
                PENDING.store(true, Ordering::Relaxed);
            }
            slot
        }
        Err(e) => {
            println!("OTA non disponibile ({e:?}): riflasha via USB (cargo c3 / cargo s3)");
            "nessuno".into()
        }
    }
}

/// Firmware nuovo non ancora confermato.
pub fn pending() -> bool {
    PENDING.load(Ordering::Relaxed)
}

/// Il firmware nuovo funziona (ha ricevuto i passaggi da GTT): resta quello attivo.
pub fn confirm(flash: &mut FlashStorage<'_>) {
    let mut pt_buf = [0u8; PARTITION_TABLE_MAX_LEN];
    let result = OtaUpdater::new(flash, &mut pt_buf).and_then(|mut ota| ota.set_current_ota_state(OtaImageState::Valid));
    match result {
        Ok(()) => println!("OTA: firmware nuovo confermato"),
        Err(e) => println!("OTA: impossibile confermare il firmware: {e:?}"),
    }
    PENDING.store(false, Ordering::Relaxed);
}

/// Riceve `total` byte di immagine (i primi sono `already`, arrivati con l'intestazione
/// HTTP), li scrive nello slot libero, li controlla e attiva lo slot.
pub async fn receive(
    socket: &mut TcpSocket<'_>,
    flash: &mut FlashStorage<'_>,
    total: usize,
    already: &[u8],
) -> Result<String, HttpError> {
    let mut pt_buf = [0u8; PARTITION_TABLE_MAX_LEN];
    let mut ota = OtaUpdater::new(flash, &mut pt_buf).map_err(e500)?;
    let (mut region, target) = ota.next_partition().map_err(e500)?;
    if total < 64 || total > region.partition_size() {
        return Err((
            "413 Content Too Large",
            format!("immagine di {total} byte, lo slot ne contiene {}", region.partition_size()),
        ));
    }
    println!("OTA: ricevo {total} byte nello slot {target:?}");

    // a settori da 4 KiB, scritti man mano
    let mut buf = alloc::vec![0u8; SECTOR];
    let mut written = 0usize;
    let mut fill = already.len().min(buf.len()).min(total);
    buf[..fill].copy_from_slice(&already[..fill]);
    while written < total {
        while fill < buf.len() && written + fill < total {
            let want = (buf.len() - fill).min(total - written - fill);
            let n = socket
                .read(&mut buf[fill..fill + want])
                .await
                .map_err(|_| ("400 Bad Request", String::from("ricezione interrotta")))?;
            if n == 0 {
                return Err(("400 Bad Request", format!("ricevuti solo {} byte", written + fill)));
            }
            fill += n;
        }
        if written == 0 {
            if buf[0] != 0xE9 {
                return Err((
                    "422 Unprocessable Content",
                    "non è un'immagine ESP (usa espflash save-image senza --merge)".into(),
                ));
            }
            let chip = u16::from_le_bytes([buf[12], buf[13]]);
            if chip != CHIP.1 {
                return Err(("422 Unprocessable Content", format!("immagine per un altro chip (id {chip}), questo è {}", CHIP.0)));
            }
        }
        // La flash si programma solo portando bit da 1 a 0: lo slot contiene il firmware
        // di prima, quindi ogni settore va cancellato (tutto 0xFF) prima di scriverlo.
        region
            .erase(written as u32, (written + SECTOR) as u32)
            .map_err(|e| ("500 Internal Server Error", format!("cancellazione: {e:?}")))?;
        // scritture a multipli di 4 byte: l'ultimo pezzo si completa con 0xFF (= cancellato)
        let len = fill.next_multiple_of(4);
        buf[fill..len].fill(0xFF);
        region
            .write(written as u32, &buf[..len])
            .map_err(|e| ("500 Internal Server Error", format!("scrittura: {e:?}")))?;
        written += fill;
        fill = 0;
        if written % (64 * 1024) < SECTOR {
            println!("OTA: {} / {} KiB", written / 1024, total / 1024);
        }
    }

    verify(&mut region, total, &mut buf).map_err(|m| ("422 Unprocessable Content", m))?;
    ota.activate_next_partition().map_err(e500)?;
    ota.set_current_ota_state(OtaImageState::New).map_err(e500)?;
    Ok(format!("immagine di {total} byte verificata e attivata nello slot {target:?}: riavvio\n"))
}

/// Riattiva il firmware dell'altro slot (quello di prima), dopo averlo controllato.
pub fn rollback(flash: &mut FlashStorage<'_>) -> Result<String, HttpError> {
    let mut pt_buf = [0u8; PARTITION_TABLE_MAX_LEN];
    let mut ota = OtaUpdater::new(flash, &mut pt_buf).map_err(e500)?;
    let (mut region, target) = ota.next_partition().map_err(e500)?;
    let size = region.partition_size();
    let mut magic = [0u8; 1];
    region.read(0, &mut magic).map_err(e500)?;
    if magic[0] != 0xE9 {
        return Err(("409 Conflict", "nell'altro slot non c'è un firmware".into()));
    }
    let mut buf = alloc::vec![0u8; SECTOR];
    verify(&mut region, size, &mut buf).map_err(|m| ("409 Conflict", format!("firmware dell'altro slot non valido: {m}")))?;
    ota.activate_next_partition().map_err(e500)?;
    ota.set_current_ota_state(OtaImageState::New).map_err(e500)?;
    Ok(format!("torno al firmware dello slot {target:?}: riavvio\n"))
}

/// Controlla l'immagine scritta: intestazione, segmenti, checksum e SHA-256 finale.
fn verify(region: &mut AutoFlashRegion<'_, '_>, total: usize, buf: &mut [u8]) -> Result<(), String> {
    let mut read = |offset: usize, out: &mut [u8]| region.read(offset as u32, out).map_err(|e| format!("rilettura: {e:?}"));
    let mut header = [0u8; 24];
    read(0, &mut header)?;
    let segments = header[1] as usize;
    let hash_appended = header[23] == 1;

    let mut pos = 24;
    let mut checksum = 0xEFu8;
    let mut sha = Sha256::new();
    sha.update(header);
    for _ in 0..segments {
        let mut seg = [0u8; 8];
        read(pos, &mut seg)?;
        sha.update(seg);
        let seg_len = u32::from_le_bytes([seg[4], seg[5], seg[6], seg[7]]) as usize;
        pos += 8;
        if pos + seg_len > total {
            return Err(format!("segmento oltre la fine dell'immagine ({pos} + {seg_len} > {total})"));
        }
        let mut done = 0;
        while done < seg_len {
            let n = (seg_len - done).min(buf.len());
            read(pos + done, &mut buf[..n])?;
            sha.update(&buf[..n]);
            checksum = buf[..n].iter().fold(checksum, |c, b| c ^ b);
            done += n;
        }
        pos += seg_len;
    }
    // padding fino a un multiplo di 16, con il checksum nell'ultimo byte
    let end = (pos + 1).next_multiple_of(16);
    if end > total {
        return Err("immagine troncata".into());
    }
    let mut tail = [0u8; 16];
    read(pos, &mut tail[..end - pos])?;
    sha.update(&tail[..end - pos]);
    if tail[end - pos - 1] != checksum {
        return Err("checksum dei segmenti sbagliato".into());
    }
    if hash_appended {
        if end + 32 > total {
            return Err("manca lo SHA-256 in coda".into());
        }
        let mut expected = [0u8; 32];
        read(end, &mut expected)?;
        if sha.finalize().as_slice() != expected {
            return Err("SHA-256 sbagliato".into());
        }
    }
    Ok(())
}
