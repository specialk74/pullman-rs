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

Con la scheda collegata al Wi-Fi, premi **BOOT** (sull'S3 anche: tieni premuto il display
per un secondo): per 10 secondi il display mostra
l'indirizzo IP. Aprilo nel browser (es. `http://192.168.1.96`) per cambiare paline, linee,
orari, aggiornamento, passaggi per palina, soglia del lampeggio, luminosità notturna e
reti Wi-Fi.

- **Stato** (in cima alla pagina, e in testo su `http://<ip>/status`): versione e slot
  del firmware, da quanto è accesa, rete Wi-Fi col segnale in dBm (ottimo / buono /
  debole / pessimo: utile per trovare la posizione migliore), ultimo aggiornamento
  riuscito, ultimo errore, stato GTT.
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
4. Il firmware nuovo resta **in prova** finché non riceve i passaggi da GTT (fuori orario
   fa una sola richiesta di prova, senza mostrarla). Se in 10 minuti non ci riesce, torna
   da solo al firmware di prima, anche se il Pi non c'è.

Il firmware generico usa la configurazione salvata nella flash: ogni firmware compilato
con `device.env` (USB) la salva lì all'avvio. Quindi il **primo** firmware va flashato via
USB (`cargo c3` / `cargo s3`, che scrive anche la tabella delle partizioni con i due slot);
da lì in poi gli aggiornamenti arrivano dal Pi.

- `GET /version` → `pullman <versione> <slot> <chip> <stato GTT>` (es. `pullman 0.1.7 Ota1 esp32c3 ok`).
- A mano dal Mac: `tools/ota.sh c3 <ip>` (con `DEVICE_ENV=none` per il firmware generico).
- Versione di un firmware compilato a mano (USB o `ota.sh`): quella della release con lo
  stesso codice più `-dev` (es. `0.1.14-dev`), o `-mod` se ci sono modifiche non ancora
  committate. È diversa da ogni release, quindi al giro dopo il Pi rimette la release:
  per tenere un firmware di prova, togli la scheda da `BOARDS`.

### Ripristino su un Raspberry Pi nuovo

Sul Pi non c'è niente da salvare: le release stanno su GitHub, la configurazione di ogni
scheda nella sua flash. `~/pullman/firmware` e `~/pullman/.stato` si ricreano da soli.
Servono solo gli indirizzi IP delle schede e, per gli avvisi, il bot Telegram.

1. **Prima di iniziare**
   - Gli IP delle schede: premi BOOT, il display mostra IP e versione per 10 secondi.
     Conviene riservarli nel router (DHCP statico), altrimenti possono cambiare.
   - Per Telegram: il token del bot e l'id della chat, gli stessi di cronotermo (sono nel
     vecchio `config.ini`, se c'è; altrimenti un bot nuovo da @BotFather).

2. **Raspberry Pi OS** con utente `pi`, in rete e con l'accesso SSH attivo. Dal Mac:
   ```sh
   ssh-copy-id pi@<ip-del-pi>
   ```

3. **Programmi** (di solito già presenti in Raspberry Pi OS):
   ```sh
   sudo apt update
   sudo apt install -y curl python3 coreutils util-linux cron
   ```
   (`flock` è in `util-linux`, `sha256sum` in `coreutils`.)

4. **Script e configurazione**
   ```sh
   mkdir -p ~/pullman && cd ~/pullman
   curl -fsSLO https://raw.githubusercontent.com/specialk74/pullman-rs/main/tools/update-pullman.sh
   curl -fsSL -o pullman.env https://raw.githubusercontent.com/specialk74/pullman-rs/main/tools/pullman.env.example
   chmod +x update-pullman.sh
   nano pullman.env
   ```
   In `pullman.env`:
   ```sh
   BOARDS="192.168.1.96 192.168.1.50"       # IP delle schede, separati da spazi
   GITHUB_REPO=specialk74/pullman-rs
   TELEGRAM_CONFIG=/home/pi/Spesa/config.ini  # vedi il punto 5
   NOTIFY_SUCCESS=0                           # 1: avvisa anche quando va bene
   ```

5. **Telegram (facoltativo).** Se `/home/pi/Spesa/config.ini` (di Spesa/cronotermo) non
   c'è, crea un file con queste due righe e metti il suo percorso in `TELEGRAM_CONFIG`:
   ```ini
   TELEGRAM_TOKEN=123456789:ABC...
   TELEGRAM_CHAT_ID=123456789
   ```
   Senza `TELEGRAM_CONFIG` gli aggiornamenti funzionano lo stesso, solo senza avvisi.

6. **Prova a mano**
   ```sh
   ~/pullman/update-pullman.sh
   ```
   Deve scrivere `scaricata la release X.Y.Z` e, per ogni scheda, `ha già X.Y.Z` oppure
   `... aggiornata a X.Y.Z`. Se una scheda `non risponde`, controlla l'IP (tasto BOOT) e
   che il Pi la raggiunga: `curl http://<ip-scheda>/version`.

7. **Cron**, ogni 5 minuti:
   ```sh
   ( crontab -l 2>/dev/null; echo '*/5 * * * * $HOME/pullman/update-pullman.sh --auto >> $HOME/pullman/update.log 2>&1' ) | crontab -
   crontab -l
   ```

8. **Controllo**: dopo la prossima release, `tail ~/pullman/update.log`. Con `--auto` il log
   resta vuoto finché non c'è niente da fare.

Se un aggiornamento fallisce, quella versione non viene più ritentata su quella scheda
(file `~/pullman/.stato/<ip>.fallita`): per riprovare, cancella il file o aspetta la
release successiva.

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

- **Luminosità notturna:** nella fascia `NIGHT_HOURS` (es. `21:00-07:00`, stesso formato
  degli orari delle paline; vuoto = mai) il display scende a `NIGHT_BRIGHTNESS` % (S3:
  retroilluminazione in PWM; C3: contrasto dell'OLED). Si imposta anche dalla pagina web.
- **Touch (S3):** un tocco passa alla pagina successiva (o chiude il messaggio con l'IP);
  tenendo premuto un secondo compaiono indirizzo IP e versione, come col tasto BOOT.

## Home Assistant

`http://<ip>/departures.json` dà i passaggi in JSON, con i minuti ricalcolati a ogni
richiesta:

```json
{"active":true,"updated_secs_ago":12,"stops":[{"stop":"903","unknown":false,
 "departures":[{"line":"35","destination":"Piazza Castello","time":"18:45",
 "minutes":3,"realtime":true}]}]}
```

`active` è `false` fuori orario (nessuna palina attiva, `stops` vuoto); `minutes` è
`null` se l'ora non è ancora nota. Esempio di sensore in `configuration.yaml`:

```yaml
rest:
  - resource: http://192.168.1.50/departures.json
    scan_interval: 30
    sensor:
      - name: "Bus 903 prossimo"
        unit_of_measurement: "min"
        value_template: >
          {% set s = value_json.stops | selectattr('stop', 'eq', '903') | list %}
          {{ s[0].departures[0].minutes if s and s[0].departures else none }}
        json_attributes_path: "$.stops[0]"
        json_attributes: [departures]
```

Da lì un'automazione può, per esempio, avvisare sul telefono o su uno smart speaker
quando il sensore scende sotto i 5 minuti.

### Avvisi su Alexa

`tools/homeassistant/pullman_bus.yaml` è un pacchetto pronto (installato in
`/config/packages/`, con `packages: !include_dir_named packages` sotto `homeassistant:`):
"Alexa, avvertimi quando arriva il 35" → Alexa dice tra quanti minuti arriva il 35 (alla palina 903),
poi lo annuncia sull'Echo del salone a 5, 4, 3, 2 e 1 minuto e quando arriva, e l'avviso
si spegne da solo (dopo un'ora comunque). Stessa cosa per l'81 (palina 6021). Gli
interruttori `input_boolean.avviso_bus_35` / `_81` arrivano ad Alexa con `emulated_hue`
(in `configuration.yaml`). Serve l'integrazione Alexa Media Player.

Le frasi sono routine dell'app Alexa (una per linea, la frase è fissa):
- `avvertimi quando arriva il 35` → Casa intelligente → Avviso 35 → Accendi
- `avvertimi quando arriva l'81` → Avviso 81 → Accendi
- `non avvertirmi più del 35` / `dell'81` → Spegni (facoltative)

Senza routine funzionano comunque "Alexa, accendi/spegni avviso 35".

## Riavvii automatici

- **Watchdog hardware:** se il firmware si blocca per più di 60 secondi, la scheda si
  riavvia da sola.
- **Ciclo principale fermo** per più di 15 minuti: riavvio.
- **Nessun dato da GTT per 30 minuti** con una palina in orario (Wi-Fi appeso, rete
  persa, GTT irraggiungibile): riavvio, che riparte da Wi-Fi, DHCP e TLS. Fuori orario non
  conta.

## Note

- La Waveshare ESP32-S3-Touch-LCD-2 in prova riceve il Wi-Fi circa 30 dB sotto il
  normale, anche con il firmware ufficiale ESP-IDF: problema hardware della scheda
  (componente D2 montato sull'antenna, segnalato a Waveshare).
- Con la toolchain Rust 1.100 serve esp-hal 1.3: con esp-hal 1.2 il chip si blocca
  prima di `main` e si riavvia ogni ~10 secondi senza scrivere niente.
