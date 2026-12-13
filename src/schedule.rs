//! Fasce orarie in cui una palina è attiva, es. `Lun-Sab 07:30-09:00, Dom 10:00-12:00`.
//!
//! Solo `core`: lo stesso file è incluso da `build.rs` per controllare `device.env` in
//! compilazione, quindi sul dispositivo arrivano sempre fasce valide.
//!
//! Sintassi di una fascia: `[giorni] HH:MM-HH:MM`. Giorni: `Lun Mar Mer Gio Ven Sab Dom`,
//! uno solo o un intervallo (`Lun-Ven`, anche a cavallo: `Sab-Lun`); senza giorni = tutti.
//! Più fasce separate da virgola. Una fascia che finisce prima di iniziare (`23:00-01:00`)
//! prosegue nel giorno dopo. Nessuna fascia = palina sempre attiva.

pub const MAX_WINDOWS: usize = 4;

const DAYS: [&str; 7] = ["lun", "mar", "mer", "gio", "ven", "sab", "dom"];

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Window {
    /// Bit 0 = lunedì ... bit 6 = domenica.
    days: u8,
    /// Minuti dalla mezzanotte.
    start: u16,
    end: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Schedule {
    windows: [Window; MAX_WINDOWS],
    len: usize,
}

impl Schedule {
    pub fn parse(s: &str) -> Result<Self, &'static str> {
        let mut out = Schedule::default();
        for part in s.split(',').map(str::trim).filter(|p| !p.is_empty()) {
            if out.len == MAX_WINDOWS {
                return Err("troppe fasce orarie (massimo 4)");
            }
            out.windows[out.len] = parse_window(part)?;
            out.len += 1;
        }
        Ok(out)
    }

    /// Sempre attiva (nessuna fascia indicata).
    pub fn always(&self) -> bool {
        self.len == 0
    }

    /// Attiva nel giorno `weekday` (0 = lunedì) al minuto `minute` (0..1440) dell'ora locale.
    pub fn is_active(&self, weekday: u8, minute: u16) -> bool {
        if self.always() {
            return true;
        }
        let today = 1u8 << (weekday % 7);
        let yesterday = 1u8 << ((weekday + 6) % 7);
        self.windows[..self.len].iter().any(|w| {
            if w.start < w.end {
                w.days & today != 0 && (w.start..w.end).contains(&minute)
            } else {
                // a cavallo della mezzanotte
                (w.days & today != 0 && minute >= w.start) || (w.days & yesterday != 0 && minute < w.end)
            }
        })
    }
}

fn parse_window(s: &str) -> Result<Window, &'static str> {
    let (days, times) = match s.rsplit_once(char::is_whitespace) {
        Some((d, t)) => (parse_days(d.trim())?, t),
        None => (0x7f, s),
    };
    let (a, b) = times.split_once('-').ok_or("orario atteso nella forma HH:MM-HH:MM")?;
    let (start, end) = (parse_hm(a)?, parse_hm(b)?);
    if start == end {
        return Err("fascia oraria vuota (inizio = fine)");
    }
    Ok(Window { days, start, end })
}

fn parse_days(s: &str) -> Result<u8, &'static str> {
    let day = |d: &str| {
        DAYS.iter()
            .position(|n| n.eq_ignore_ascii_case(d.trim()))
            .ok_or("giorno non valido (usa Lun Mar Mer Gio Ven Sab Dom)")
    };
    match s.split_once('-') {
        None => Ok(1 << day(s)?),
        Some((a, b)) => {
            let (a, b) = (day(a)?, day(b)?);
            let mut mask = 0u8;
            let mut d = a;
            loop {
                mask |= 1 << d;
                if d == b {
                    break;
                }
                d = (d + 1) % 7;
            }
            Ok(mask)
        }
    }
}

fn parse_hm(s: &str) -> Result<u16, &'static str> {
    const ERR: &str = "ora non valida (usa HH:MM, es. 07:30)";
    let (h, m) = s.trim().split_once(':').ok_or(ERR)?;
    let h: u16 = h.parse().map_err(|_| ERR)?;
    let m: u16 = m.parse().map_err(|_| ERR)?;
    // 24:00 ammesso come fine giornata
    if m > 59 || h > 24 || (h == 24 && m != 0) {
        return Err(ERR);
    }
    Ok(h * 60 + m)
}
