#!/usr/bin/env bash
# Aggiorna una scheda via rete (OTA) dal Mac: compila il firmware, crea l'immagine dell'app
# e la manda a POST http://<ip>/ota. La scheda la controlla, la attiva e si riavvia; con
# GET /version si vede lo slot (Ota0/Ota1) e la versione nuova.
#
# Uso: tools/ota.sh <c3|s3> <ip-della-scheda> [immagine.bin già pronta]
#   DEVICE_ENV=none tools/ota.sh c3 192.168.1.96   (firmware generico, come le release)
# Il primo firmware con OTA va flashato via USB (cargo c3 / cargo s3), che scrive anche
# partitions.csv con i due slot.
#
# Attenzione: un firmware compilato con device.env porta con sé quella configurazione
# e, se è diversa da quella di partenza, la rimette (vedi README).

set -euo pipefail
cd "$(dirname "$0")/.."
chip=${1:?uso: tools/ota.sh <c3|s3> <ip> [immagine.bin]}
ip=${2:?manca l\'indirizzo IP della scheda}
image=${3:-}

if [[ -z $image ]]; then
    # shellcheck source=/dev/null
    source ~/export-esp.sh
    case $chip in
        c3) target=riscv32imc-unknown-none-elf; espchip=esp32c3; cargo build-c3 ;;
        s3) target=xtensa-esp32s3-none-elf; espchip=esp32s3; cargo build-s3 ;;
        *)  echo "chip sconosciuto: $chip (c3 o s3)" >&2; exit 1 ;;
    esac
    image=target/$target/release/pullman-$espchip.bin
    espflash save-image --chip "$espchip" "target/$target/release/pullman-rs" "$image"
fi

echo "prima:  $(curl -fsS -m 10 "http://$ip/version")"
echo "invio $(wc -c < "$image" | tr -d ' ') byte a $ip..."
curl -fsS -m 300 --retry 5 --retry-connrefused --retry-delay 1 --data-binary @"$image" -H 'Content-Type: application/octet-stream' "http://$ip/ota"
for _ in $(seq 1 30); do
    sleep 2
    if v=$(curl -fsS -m 5 "http://$ip/version" 2>/dev/null); then echo "dopo:   $v"; exit 0; fi
done
echo "la scheda non risponde dopo il riavvio: controlla il monitor seriale" >&2
exit 1
