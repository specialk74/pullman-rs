//! Calcoli di data/ora senza librerie: l'ora corrente arriva da NTP e dall'intestazione
//! HTTP `Date` delle risposte del server, il fuso è quello italiano (CET/CEST).

/// Giorni dal 1970-01-01 (algoritmo di H. Hinnant).
pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn year_of(unix: i64) -> i64 {
    let z = unix.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    yoe + era * 400 + if m <= 2 { 1 } else { 0 }
}

/// Ultima domenica del mese (marzo e ottobre hanno 31 giorni), in giorni dal 1970.
fn last_sunday_31(y: i64, m: u32) -> i64 {
    let last = days_from_civil(y, m, 31);
    // 1970-01-01 era giovedì: (giorni + 4) % 7 == 0 -> domenica
    last - (last + 4).rem_euclid(7)
}

/// Scarto dall'UTC in secondi per l'Italia: ora legale dall'ultima domenica di marzo
/// all'ultima di ottobre, alle 01:00 UTC.
pub fn italy_offset(unix: i64) -> i64 {
    let y = year_of(unix);
    let start = last_sunday_31(y, 3) * 86_400 + 3600;
    let end = last_sunday_31(y, 10) * 86_400 + 3600;
    if (start..end).contains(&unix) { 7200 } else { 3600 }
}

/// Ora e minuti locali.
pub fn local_hm(unix: i64) -> (u32, u32) {
    let secs = (unix + italy_offset(unix)).rem_euclid(86_400);
    ((secs / 3600) as u32, ((secs % 3600) / 60) as u32)
}

/// Giorno della settimana locale (0 = lunedì) e minuti dalla mezzanotte locale.
pub fn local_weekday_minute(unix: i64) -> (u8, u16) {
    let local = unix + italy_offset(unix);
    // 1970-01-01 era giovedì (3 contando da lunedì = 0)
    let weekday = (local.div_euclid(86_400) + 3).rem_euclid(7) as u8;
    let minute = (local.rem_euclid(86_400) / 60) as u16;
    (weekday, minute)
}

/// Interpreta una data HTTP (IMF-fixdate), es. `Sat, 12 Dec 2026 17:04:23 GMT`.
pub fn parse_http_date(s: &str) -> Option<i64> {
    let mut it = s.split_whitespace();
    let _weekday = it.next()?;
    let day: u32 = it.next()?.parse().ok()?;
    let month = match it.next()? {
        "Jan" => 1,
        "Feb" => 2,
        "Mar" => 3,
        "Apr" => 4,
        "May" => 5,
        "Jun" => 6,
        "Jul" => 7,
        "Aug" => 8,
        "Sep" => 9,
        "Oct" => 10,
        "Nov" => 11,
        "Dec" => 12,
        _ => return None,
    };
    let year: i64 = it.next()?.parse().ok()?;
    let mut hms = it.next()?.split(':');
    let h: i64 = hms.next()?.parse().ok()?;
    let mi: i64 = hms.next()?.parse().ok()?;
    let se: i64 = hms.next()?.parse().ok()?;
    Some(days_from_civil(year, month, day) * 86_400 + h * 3600 + mi * 60 + se)
}
