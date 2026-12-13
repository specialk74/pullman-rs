# pullman-rs

Tabellone dei prossimi passaggi GTT (Torino) su ESP32, in Rust bare-metal
(`no_std`, esp-hal + embassy). I dati in tempo reale arrivano dall'API
OpenTripPlanner di Muoversi a Torino (la stessa dell'app GTT), via HTTPS.

Schede supportate:

| Comando | Scheda | Display |
|---|---|---|
| `cargo c3` | ESP32-C3 con OLED 0,42" integrato | SSD1306 72x40, I2C SDA=5 SCL=6; BOOT = GPIO9 |
| `cargo s3` | Waveshare ESP32-S3-Touch-LCD-2 | ST7789 320x240, SPI |

## Configurazione

`device.env` (escluso da git: contiene le password del Wi-Fi), da `device.env.example`:
una o due reti Wi-Fi (la seconda è di riserva, indirizzo via DHCP), da una a sei paline
con le linee da mostrare, intervallo di aggiornamento e passaggi per palina.

```
STOP1=470 | 56, 13 | Lun-Sab 07:30-09:00   # numero palina | linee (vuoto = tutte) | orari
```

Orari: fasce `giorni HH:MM-HH:MM` separate da virgola (es. `Lun-Ven 07:30-09:00, Sab
10:00-12:00`); vuoto = sempre. Fuori dalle sue fasce una palina non viene chiesta a GTT
né mostrata; se nessuna è attiva il display si spegne e non parte nessuna richiesta.
L'ora arriva da NTP (`pool.ntp.org`) all'avvio e ogni 6 ore.

Viene letto in compilazione (`build.rs`, stesso sistema di cronotermo): dopo una modifica
si ricompila e si riflasha. Gli errori (es. numero di palina non valido) fermano la
compilazione. Per un altro file: `DEVICE_ENV=altro.env cargo c3`.

## Pagina web

Con la scheda collegata al Wi-Fi, premi **BOOT**: per 10 secondi il display mostra
l'indirizzo IP. Aprilo nel browser (es. `http://192.168.1.96`) per cambiare paline, linee,
orari, aggiornamento, passaggi per palina, soglia del lampeggio e reti Wi-Fi.

- **Salva:** controlla i valori (stesse regole di `device.env`), li salva in flash e li
  applica subito. Se cambiano le reti Wi-Fi la scheda si riavvia. Password vuota = invariata.
- **Scarica la configurazione:** file `pullman-config.env` nello stesso formato di
  `device.env`, senza reti Wi-Fi e password.
- **Ripristina:** carica un file di backup; si aggiornano solo le chiavi presenti nel file,
  reti Wi-Fi e password escluse anche se ci sono.

Quanto salvato dalla pagina resta valido anche riflashando il firmware, finché `device.env`
non cambia: se si flasha un `device.env` diverso, vale quello (per tornare alle impostazioni
della pagina, ricarica un backup). La configurazione sta nella partizione `config` di
`partitions.csv`.

## Compilare e flashare

Toolchain `esp` di espup (Rust 1.100), usata per entrambi i chip:

```sh
source ~/export-esp.sh
cargo c3        # ESP32-C3: compila, flasha e apre il monitor seriale
cargo s3        # ESP32-S3
```

Solo compilazione: `cargo build-c3` / `cargo build-s3`.

Nel monitor seriale si vedono le reti Wi-Fi trovate (con il segnale), l'indirizzo IP e,
a ogni aggiornamento, i passaggi di ogni palina.

## Aggiornamenti via rete (OTA)

Stesso sistema dei sensori di cronotermo:

1. A ogni push su `main` la CI (`.github/workflows/ci.yml`) compila il **firmware
   generico** (`DEVICE_ENV=none`: senza configurazione né password) per C3 e S3 e, se il
   firmware è cambiato, pubblica la release `v<versione>` con `pullman-esp32c3.bin`,
   `pullman-esp32s3.bin` e `SHA256SUMS`. Versione: `tools/version.sh` (0.1.0, 0.1.1, ...).
2. Sul Raspberry Pi `tools/update-pullman.sh --auto`, da cron ogni 5 minuti, chiede a
   GitHub l'ultima release; se una scheda di `BOARDS` (in `~/pullman/pullman.env`) ha una
   versione diversa, le manda l'immagine del suo chip (`POST /ota`), aspetta che torni in
   rete con la versione nuova e, se prima riceveva i passaggi da GTT, che ci riesca ancora;
   altrimenti `POST /rollback` al firmware di prima. Avvisi su Telegram come cronotermo.
   Installazione: vedi l'intestazione di `tools/update-pullman.sh`. Log: `~/pullman/update.log`.
3. La scheda scrive l'immagine nello slot libero (`ota_0`/`ota_1` di `partitions.csv`), la
   controlla (chip, segmenti, checksum, SHA-256) e solo allora la attiva e si riavvia.

Il firmware generico usa la configurazione salvata nella flash: ogni firmware compilato
con `device.env` (USB) la salva lì all'avvio. Quindi il **primo** firmware va flashato via
USB (`cargo c3` / `cargo s3`, che scrive anche la tabella delle partizioni con i due slot);
da lì in poi gli aggiornamenti arrivano dal Pi.

- `GET /version` → `pullman <versione> <slot> <chip> <stato GTT>` (es. `pullman 0.1.7 Ota1 esp32c3 ok`).
- A mano dal Mac: `tools/ota.sh c3 <ip>` (con `DEVICE_ENV=none` per il firmware generico).

## Display

- **OLED (C3):** font 7x13 grassetto; riga 1 il numero di palina e ora (`!` se
  l'ultimo aggiornamento è fallito); poi due passaggi, uno per riga: `linea  minuti` (l'orario oltre i 99
  minuti). `~` davanti ai minuti =
  orario solo programmato, senza tempo reale.
- **LCD (S3):** passaggi in font grande: linea, orario e minuti mancanti, verdi se in
  tempo reale, arancioni se solo da orario programmato. Con pochi passaggi più paline
  stanno nella stessa pagina, ognuna con una striscia col suo numero (2 paline con
  `MAX_DEPARTURES=2`, 3 con 1); altrimenti una palina per pagina (numero in alto), fino
  a 6 passaggi.

Se le paline non stanno tutte in una pagina, le pagine ruotano ogni 10 secondi.

## Note

- La Waveshare ESP32-S3-Touch-LCD-2 in prova riceve il Wi-Fi circa 30 dB sotto il
  normale, anche con il firmware ufficiale ESP-IDF: problema hardware della scheda
  (componente D2 montato sull'antenna, segnalato a Waveshare).
- Con la toolchain Rust 1.100 serve esp-hal 1.3: con esp-hal 1.2 il chip si blocca
  prima di `main` e si riavvia ogni ~10 secondi senza scrivere niente.
