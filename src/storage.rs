//! Salvataggio delle impostazioni nella partizione `config` (vedi `partitions.csv`), che
//! non viene toccata quando si riflasha il firmware.
//!
//! Formato: `b"PCF2"` + lunghezza del testo (u32 LE) + impronta di `device.env` al momento
//! del salvataggio (u32 LE) + testo `CHIAVE=valore` (vedi [`crate::settings`]).
//! L'impronta serve a capire se nel frattempo è stato flashato un `device.env` diverso:
//! in quel caso vale il nuovo `device.env`.

use alloc::vec::Vec;

use esp_bootloader_esp_idf::partitions::{self, FlashRegion, FlashStorage, PARTITION_TABLE_MAX_LEN};

use crate::settings::{self, Settings};

const LABEL: &str = "config";
const MAGIC: [u8; 4] = *b"PCF2";
const HEADER_LEN: usize = 12;
const SECTOR: usize = 4096;
const MAX_TEXT: usize = 2 * SECTOR - HEADER_LEN;

#[derive(Debug)]
pub enum StorageError {
    Flash(partitions::Error),
    NoPartition,
    TooBig,
}

impl From<partitions::Error> for StorageError {
    fn from(e: partitions::Error) -> Self {
        Self::Flash(e)
    }
}

fn with_region<R>(
    flash: &mut FlashStorage<'_>,
    f: impl FnOnce(&mut FlashRegion<'_, '_>) -> Result<R, StorageError>,
) -> Result<R, StorageError> {
    let mut table = [0u8; PARTITION_TABLE_MAX_LEN];
    let pt = partitions::read_partition_table(flash, &mut table)?;
    let entry = pt.iter().find(|p| p.label_as_str() == LABEL).ok_or(StorageError::NoPartition)?;
    let mut region = entry.as_flash_region(flash)?;
    f(&mut region)
}

/// Impostazioni salvate e impronta di `device.env` di allora; `Ok(None)` se non ce ne sono.
pub fn load(flash: &mut FlashStorage<'_>) -> Result<Option<(u32, Settings)>, StorageError> {
    with_region(flash, |region| {
        let mut header = [0u8; HEADER_LEN];
        region.read(0, &mut header)?;
        if header[..4] != MAGIC {
            return Ok(None);
        }
        let len = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as usize;
        let base = u32::from_le_bytes([header[8], header[9], header[10], header[11]]);
        if len == 0 || len > MAX_TEXT {
            return Ok(None);
        }
        let mut text = alloc::vec![0u8; len.next_multiple_of(4)];
        region.read(HEADER_LEN as u32, &mut text)?;
        text.truncate(len);
        let parsed = core::str::from_utf8(&text)
            .ok()
            .and_then(|t| settings::parse(t).ok())
            .map(settings::with_defaults)
            .filter(|s| settings::validate(s).is_ok());
        Ok(parsed.map(|s| (base, s)))
    })
}

pub fn save(flash: &mut FlashStorage<'_>, base: u32, s: &Settings) -> Result<(), StorageError> {
    let text = settings::to_text(s, true);
    if text.len() > MAX_TEXT {
        return Err(StorageError::TooBig);
    }
    let mut data = Vec::with_capacity(HEADER_LEN + text.len() + 4);
    data.extend_from_slice(&MAGIC);
    data.extend_from_slice(&(text.len() as u32).to_le_bytes());
    data.extend_from_slice(&base.to_le_bytes());
    data.extend_from_slice(text.as_bytes());
    data.resize(data.len().next_multiple_of(4), 0xFF);

    with_region(flash, |region| {
        region.erase(0, data.len().next_multiple_of(SECTOR) as u32)?;
        region.write(0, &data)?;
        Ok(())
    })
}
