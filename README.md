# pullman-rs

Tabellone dei prossimi passaggi GTT (Torino) su ESP32, in Rust bare-metal
(`no_std`, esp-hal + embassy). I dati in tempo reale arrivano dall'API
OpenTripPlanner di Muoversi a Torino (la stessa dell'app GTT), via HTTPS.

Schede supportate:

| Comando | Scheda | Display |
|---|---|---|
| `cargo c3` | ESP32-C3 con OLED 0,42" integrato | SSD1306 72x40, I2C SDA=5 SCL=6 |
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

## Display

- **OLED (C3):** font 7x13 grassetto; riga 1 "#NNN" (numero di palina) e ora (`!` se
  l'ultimo aggiornamento è fallito); poi due passaggi, uno per riga: `linea  minuti` (l'orario oltre i 99
  minuti). `~` davanti ai minuti =
  orario solo programmato, senza tempo reale.
- **LCD (S3):** una pagina per palina con linea, destinazione, orario e minuti mancanti
  (verdi se in tempo reale).

Con più paline le pagine ruotano ogni 10 secondi.

## Note

- La Waveshare ESP32-S3-Touch-LCD-2 in prova riceve il Wi-Fi circa 30 dB sotto il
  normale, anche con il firmware ufficiale ESP-IDF: problema hardware della scheda
  (componente D2 montato sull'antenna, segnalato a Waveshare).
- Con la toolchain Rust 1.100 serve esp-hal 1.3: con esp-hal 1.2 il chip si blocca
  prima di `main` e si riavvia ogni ~10 secondi senza scrivere niente.
