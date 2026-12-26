#!/usr/bin/env bash
# Gira SUL Raspberry Pi, da cron: se su GitHub c'è una release di pullman-rs più nuova del
# firmware delle schede, la scarica e la installa via rete (OTA), una scheda alla volta.
# Stesso schema di update-sensors.sh di cronotermo.
#
# Per ogni scheda di BOARDS (pullman.env):
#   1. GET /version: "pullman <versione> <slot> <chip> <stato GTT>"; se ha già la versione
#      della release, o non risponde, non fa niente;
#   2. POST /ota con l'immagine del suo chip (la scheda la controlla prima di attivarla);
#   3. aspetta che torni in rete con la versione nuova;
#   4. se prima riceveva i passaggi da GTT (stato "ok"), aspetta che ci riesca anche con il
#      firmware nuovo (o che sia fuori orario); altrimenti POST /rollback: torna a quello di prima.
# Al primo problema si ferma e avvisa su Telegram (se configurato); quella versione non
# viene ritentata su quella scheda finché non esce la prossima.
#
# Anche questo script viaggia nella release: se quello della release è diverso (e senza
# errori di sintassi) lo sostituisce, e vale dal giro successivo. Va copiato a mano solo la
# prima volta.
#
# Uso: ~/pullman/update-pullman.sh [--auto]   (--auto: da cron, tace se non c'è niente)
#
# Installazione sul Pi (una volta):
#   mkdir -p ~/pullman && cd ~/pullman
#   curl -fsSLO https://raw.githubusercontent.com/specialk74/pullman-rs/main/tools/update-pullman.sh
#   curl -fsSL -o pullman.env https://raw.githubusercontent.com/specialk74/pullman-rs/main/tools/pullman.env.example
#   chmod +x update-pullman.sh && nano pullman.env      # indirizzi delle schede
#   ( crontab -l; echo '*/5 * * * * $HOME/pullman/update-pullman.sh --auto >> $HOME/pullman/update.log 2>&1' ) | crontab -

set -euo pipefail

DIR=$(cd "$(dirname "$0")" && pwd) # ~/pullman
AUTO=0
[[ ${1:-} == --auto ]] && AUTO=1

# shellcheck source=/dev/null
source "$DIR/pullman.env"
BOARDS=${BOARDS:-}
GITHUB_REPO=${GITHUB_REPO:-specialk74/pullman-rs}
NOTIFY_SUCCESS=${NOTIFY_SUCCESS:-0}
GITHUB_API=${GITHUB_API:-https://api.github.com}
GITHUB_DOWNLOAD=${GITHUB_DOWNLOAD:-https://github.com}
# Token GitHub facoltativo, di sola lettura, comune a tutte le app del Pi: le API di GitHub
# senza token concedono 60 richieste l'ora per indirizzo, e gli script delle app (ogni 5
# minuti) le esaurivano. Con il token sono 5000. Senza token, o se GitHub lo rifiuta, la
# richiesta riparte anonima come prima.
GITHUB_TOKEN_FILE=${GITHUB_TOKEN_FILE:-$HOME/.config/github-token}
GITHUB_TOKEN=$([[ -r $GITHUB_TOKEN_FILE ]] && tr -d ' \r\n' < "$GITHUB_TOKEN_FILE" || true)
# curl verso le API di GitHub; il token passa da un file descriptor, non dagli argomenti
# (che sul Pi chiunque vede con ps)
gh_api() {
    if [[ -n $GITHUB_TOKEN ]] && curl -H @<(printf 'Authorization: Bearer %s\n' "$GITHUB_TOKEN") "$@"; then
        return 0
    fi
    curl "$@"
}
FIRMWARE_DIR=$DIR/firmware
STATE_DIR=$DIR/.stato
[[ -n $BOARDS ]] || exit 0

log() { echo "$(date '+%Y-%m-%d %H:%M:%S') pullman: $*"; }
say() { [[ $AUTO == 1 ]] || log "$@"; } # solo a mano: da cron "niente da fare" non si scrive

# Telegram (TELEGRAM_CONFIG: un config.ini con TELEGRAM_TOKEN e TELEGRAM_CHAT_ID)
telegram() {
    [[ -n ${TELEGRAM_CONFIG:-} && -f $TELEGRAM_CONFIG ]] || return 0
    local token chat
    token=$(sed -n 's/^ *TELEGRAM_TOKEN *[=:] *//p' "$TELEGRAM_CONFIG" | head -1 | tr -d '\r ')
    chat=$(sed -n 's/^ *TELEGRAM_CHAT_ID *[=:] *//p' "$TELEGRAM_CONFIG" | head -1 | tr -d '\r ')
    [[ -n $token && -n $chat ]] || return 0
    curl -s -m 20 -o /dev/null "https://api.telegram.org/bot$token/sendMessage" \
        --data-urlencode "chat_id=$chat" --data-urlencode "text=$1" || true
}

exec 8>"$DIR/.update-pullman.lock"
flock -n 8 || { [[ $AUTO == 1 ]] && exit 0; echo "Un altro aggiornamento è in corso" >&2; exit 1; }
mkdir -p "$STATE_DIR" "$FIRMWARE_DIR"

# --- Ultima release su GitHub, scaricata una volta sola -------------------------------
info=$(gh_api -fsS -m 30 "$GITHUB_API/repos/$GITHUB_REPO/releases/latest") \
    || { say "GitHub non risponde"; exit 0; }
FW=$(python3 -c 'import json,sys; print(json.load(sys.stdin)["tag_name"].lstrip("v"))' <<<"$info")
[[ $FW =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { log "versione della release non valida: $FW"; exit 1; }
release=$FIRMWARE_DIR/$FW
if [[ ! -f $release/SHA256SUMS ]]; then
    tmp=$(mktemp -d "$FIRMWARE_DIR/.scarico-XXXXXX")
    trap 'rm -rf "$tmp"' EXIT
    for f in SHA256SUMS pullman-esp32c3.bin pullman-esp32s3.bin; do
        curl -fsSL -m 300 -o "$tmp/$f" "$GITHUB_DOWNLOAD/$GITHUB_REPO/releases/download/v$FW/$f" \
            || { log "download di $f della release $FW non riuscito"; exit 1; }
    done
    # lo script c'è nelle release più nuove; se SHA256SUMS lo elenca, il controllo sotto
    # fallisce anche quando il download non riesce
    curl -fsSL -m 60 -o "$tmp/update-pullman.sh" \
        "$GITHUB_DOWNLOAD/$GITHUB_REPO/releases/download/v$FW/update-pullman.sh" 2>/dev/null \
        || rm -f "$tmp/update-pullman.sh"
    (cd "$tmp" && sha256sum -c --quiet SHA256SUMS) || { log "checksum della release $FW sbagliato"; exit 1; }
    mv "$tmp" "$release"
    trap - EXIT
    log "scaricata la release $FW"
    # si tengono solo le ultime 3
    ls -1d "$FIRMWARE_DIR"/[0-9]* 2>/dev/null | sort -V | head -n -3 | xargs -r rm -rf
fi

# --- Questo script, dalla release (già controllato con SHA256SUMS) ----------------------
# mv sostituisce il file senza toccare quello che bash sta eseguendo: vale dal prossimo giro
new_script=$release/update-pullman.sh
if [[ -f $new_script ]] && ! cmp -s "$new_script" "$DIR/update-pullman.sh"; then
    if bash -n "$new_script"; then
        cp "$new_script" "$DIR/update-pullman.sh.new" && chmod 755 "$DIR/update-pullman.sh.new" \
            && mv "$DIR/update-pullman.sh.new" "$DIR/update-pullman.sh" \
            && log "script aggiornato con quello della release $FW"
    else
        log "lo script della release $FW ha errori di sintassi: tengo quello di prima"
    fi
fi

# "pullman 0.1.7 Ota0 esp32c3 ok" → variabili; falso se non risponde
read_version() { # $1 ip
    local line
    line=$(curl -fsS -m 10 "http://$1/version" 2>/dev/null) || return 1
    read -r name ver slot chip status <<<"$line"
    [[ $name == pullman && -n $ver ]]
}

wait_version() { # $1 ip, $2 versione attesa, $3 secondi
    local start=$SECONDS
    while (( SECONDS - start < $3 )); do
        sleep 5
        read_version "$1" && [[ $ver == "$2" ]] && return 0
    done
    return 1
}

for ip in $BOARDS; do
    if ! read_version "$ip"; then
        say "$ip non risponde: salto"
        continue
    fi
    [[ $ver == "$FW" ]] && { say "$ip ha già $FW"; continue; }
    failed=$STATE_DIR/$ip.fallita
    [[ -f $failed && $(cat "$failed") == "$FW" ]] && continue
    image=$release/pullman-$chip.bin
    [[ -f $image ]] || { log "$ip: nessuna immagine per $chip nella release $FW"; continue; }

    old=$ver
    was_ok=0
    [[ $status == ok ]] && was_ok=1
    log "$ip ($chip): $old → $FW"
    rm -f "$STATE_DIR/risposta" "$STATE_DIR/errore"
    # La scheda serve una connessione alla volta e per un attimo, dopo /version, non
    # accetta la successiva ("connection refused"): si riprova, non è ancora partito niente.
    # I messaggi di curl (anche dei tentativi rifiutati) vanno a parte: in $code solo il
    # codice HTTP finale.
    code=$(curl -sS -m 300 --retry 5 --retry-connrefused --retry-delay 1 \
        -o "$STATE_DIR/risposta" -w '%{http_code}' --data-binary @"$image" \
        -H 'Content-Type: application/octet-stream' "http://$ip/ota" 2>"$STATE_DIR/errore") || true
    # Se la connessione cade curl non crea il file: non deve fermare lo script (set -e)
    reply="HTTP $code"
    [[ -f $STATE_DIR/risposta ]] && reply+=" $(tr -d '\n' < "$STATE_DIR/risposta")"
    [[ $code != 200 && -s $STATE_DIR/errore ]] && reply+=" ($(tail -1 "$STATE_DIR/errore"))"
    if [[ $code != 200 ]]; then
        log "  invio non riuscito: $reply"
        echo "$FW" > "$failed"
        telegram "⚠️ Pullman: la scheda $ip non ha accettato il firmware $FW: $reply. È rimasta alla $old."
        exit 1
    fi
    log "  $reply"

    if ! wait_version "$ip" "$FW" 180; then
        echo "$FW" > "$failed"
        if read_version "$ip"; then
            log "  dopo il riavvio è alla $ver invece della $FW"
            telegram "⚠️ Pullman: la scheda $ip dopo l'aggiornamento è alla $ver invece della $FW"
        else
            log "  non torna in rete dopo l'aggiornamento"
            telegram "🚨 Pullman: la scheda $ip non torna in rete dopo l'aggiornamento al firmware $FW: serve ricollegarla via USB (cargo c3 / cargo s3)"
        fi
        exit 1
    fi

    if [[ $was_ok == 1 ]]; then
        # prima riceveva i passaggi: deve riuscirci anche adesso (o essere fuori orario)
        start=$SECONDS
        until read_version "$ip" && [[ $status == ok || $status == fuori-orario ]]; do
            if (( SECONDS - start > 180 )); then
                log "  con la $FW non riceve i passaggi da GTT (stato: ${status:-?}): torno alla $old"
                echo "$FW" > "$failed"
                curl -fsS -m 30 --retry 5 --retry-connrefused --retry-delay 1 -X POST "http://$ip/rollback" || true
                if wait_version "$ip" "$old" 180; then
                    telegram "⚠️ Pullman: con il firmware $FW la scheda $ip non riceveva i passaggi: è tornata alla $old"
                else
                    telegram "🚨 Pullman: con il firmware $FW la scheda $ip non riceve i passaggi e il ritorno alla $old non è riuscito: serve un intervento"
                fi
                exit 1
            fi
            sleep 10
        done
        log "  passaggi GTT di nuovo ricevuti ($status)"
    fi
    rm -f "$failed"
    log "  $ip aggiornata a $FW"
    [[ $NOTIFY_SUCCESS == 1 ]] && telegram "✅ Pullman: scheda $ip aggiornata al firmware $FW"
done
exit 0
