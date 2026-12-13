//! Ora corrente da un server NTP (SNTP, un solo pacchetto UDP): serve a sapere se una
//! palina è nella sua fascia oraria senza dover fare richieste a GTT.

use embassy_net::{
    IpAddress,
    Stack,
    dns::DnsQueryType,
    udp::{PacketMetadata, UdpSocket},
};
use embassy_time::{Duration, with_timeout};

const SERVER: &str = "pool.ntp.org";
/// Secondi tra il 1900-01-01 (epoca NTP) e il 1970-01-01 (epoca Unix).
const NTP_TO_UNIX: i64 = 2_208_988_800;

/// Ora corrente (Unix UTC), o `None` se il server non risponde.
pub async fn now(stack: Stack<'_>) -> Option<i64> {
    let addr: IpAddress = *with_timeout(Duration::from_secs(10), stack.dns_query(SERVER, DnsQueryType::A))
        .await
        .ok()?
        .ok()?
        .first()?;

    let mut rx_meta = [PacketMetadata::EMPTY; 2];
    let mut tx_meta = [PacketMetadata::EMPTY; 2];
    let mut rx_buf = [0u8; 128];
    let mut tx_buf = [0u8; 128];
    let mut socket = UdpSocket::new(stack, &mut rx_meta, &mut rx_buf, &mut tx_meta, &mut tx_buf);
    socket.bind(40123).ok()?;

    // Richiesta client: LI = 0, versione 4, modo 3 (client)
    let mut packet = [0u8; 48];
    packet[0] = 0x23;
    socket.send_to(&packet, (addr, 123)).await.ok()?;

    let (n, _) = with_timeout(Duration::from_secs(5), socket.recv_from(&mut packet)).await.ok()?.ok()?;
    if n < 48 || packet[0] & 0x07 != 4 {
        return None; // non è una risposta del server
    }
    // Transmit timestamp: secondi dal 1900 nei byte 40..44
    let secs = u32::from_be_bytes([packet[40], packet[41], packet[42], packet[43]]) as i64;
    (secs != 0).then(|| secs - NTP_TO_UNIX)
}
