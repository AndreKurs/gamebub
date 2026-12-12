use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::Path,
};

use time::{Date, Month, OffsetDateTime, Time};

use crate::device::Device;

use super::{CoreManager, Stage};

const SECTOR_SIZE: u64 = 512;
const RECORD_SIZE: usize = 28;
const MAGIC: [u8; 4] = *b"GCS1";

#[derive(Clone, Copy, Default)]
struct Record {
    generation: u32,
    // Console-owned settings encoded by the core. Zero length is represented
    // by a tombstone, so a reset is journaled like an ordinary update.
    preferences: Option<(u32, u8)>,
    clock_offset: i64,
}

impl Record {
    fn decode(bytes: [u8; RECORD_SIZE]) -> Option<Self> {
        let saved_crc = u32::from_le_bytes(bytes[24..28].try_into().unwrap());
        if bytes[..4] != MAGIC || crc32fast::hash(&bytes[..24]) != saved_crc || bytes[13] > 1 {
            return None;
        }
        let low = u32::from_le_bytes(bytes[8..12].try_into().unwrap());
        Some(Self {
            generation: u32::from_le_bytes(bytes[4..8].try_into().unwrap()),
            preferences: (bytes[13] == 1).then_some((low, bytes[12])),
            clock_offset: i64::from_le_bytes(bytes[16..24].try_into().unwrap()),
        })
    }

    fn encode(self) -> [u8; RECORD_SIZE] {
        let mut bytes = [0; RECORD_SIZE];
        bytes[..4].copy_from_slice(&MAGIC);
        bytes[4..8].copy_from_slice(&self.generation.to_le_bytes());
        if let Some((low, high)) = self.preferences {
            bytes[8..12].copy_from_slice(&low.to_le_bytes());
            bytes[12] = high;
            bytes[13] = 1;
        }
        bytes[16..24].copy_from_slice(&self.clock_offset.to_le_bytes());
        let crc = crc32fast::hash(&bytes[..24]);
        bytes[24..28].copy_from_slice(&crc.to_le_bytes());
        bytes
    }
}

fn load(path: &Path) -> io::Result<Record> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Record::default()),
        Err(err) => return Err(err),
    };
    let mut latest: Option<Record> = None;
    for offset in [0, SECTOR_SIZE] {
        file.seek(SeekFrom::Start(offset))?;
        let mut bytes = [0; RECORD_SIZE];
        match file.read_exact(&mut bytes) {
            Ok(()) => {
                if let Some(record) = Record::decode(bytes) {
                    if latest
                        .is_none_or(|old| record.generation.wrapping_sub(old.generation) as i32 > 0)
                    {
                        latest = Some(record);
                    }
                }
            }
            Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => {}
            Err(err) => return Err(err),
        }
    }
    Ok(latest.unwrap_or_default())
}

fn store(path: &Path, record: Record) -> io::Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?;
    // Put consecutive records in different sectors. The last good record
    // survives an interrupted overwrite of the other sector.
    file.seek(SeekFrom::Start(
        u64::from(record.generation & 1) * SECTOR_SIZE,
    ))?;
    file.write_all(&record.encode())?;
    file.sync_all()
}

fn bcd(value: u8) -> u8 {
    (value / 10) << 4 | value % 10
}

fn from_bcd(value: u8) -> io::Result<u8> {
    let (high, low) = (value >> 4, value & 15);
    if high > 9 || low > 9 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid BCD digit",
        ));
    }
    Ok(high * 10 + low)
}

fn decode_clock(date: u32, time: u32) -> io::Result<OffsetDateTime> {
    let [day, month, year, _] = date.to_le_bytes();
    let [second, minute, hour, _] = time.to_le_bytes();
    let year = i32::from(from_bcd(year)?);
    // The Neo Geo Pocket uses a two-digit year spanning 1991–2090.
    let year = if year > 90 { 1900 + year } else { 2000 + year };
    let invalid = |err| io::Error::new(io::ErrorKind::InvalidData, err);
    let month = Month::try_from(from_bcd(month)?).map_err(invalid)?;
    let date = Date::from_calendar_date(year, month, from_bcd(day)?).map_err(invalid)?;
    let time =
        Time::from_hms(from_bcd(hour)?, from_bcd(minute)?, from_bcd(second)?).map_err(invalid)?;
    Ok(OffsetDateTime::new_utc(date, time))
}

fn encode_clock(dt: OffsetDateTime) -> (u32, u32) {
    let date = [
        bcd(dt.day()),
        bcd(u8::from(dt.month())),
        bcd(dt.year().rem_euclid(100) as u8),
        0,
    ];
    let weekday = dt.weekday().number_days_from_sunday();
    let year_mod_four = dt.year().rem_euclid(4) as u8;
    let time = [
        bcd(dt.second()),
        bcd(dt.minute()),
        bcd(dt.hour()),
        year_mod_four << 4 | weekday,
    ];
    (u32::from_le_bytes(date), u32::from_le_bytes(time))
}

fn apply(
    path: &Path,
    now: OffsetDateTime,
    op: u32,
    args: &[u32],
    response: &mut [u32],
) -> io::Result<()> {
    let previous = load(path)?;
    let record = match op {
        0 => previous,
        1 | 3 => {
            let clock_offset = if op == 1 {
                decode_clock(args[2], args[3])?.unix_timestamp() - now.unix_timestamp()
            } else {
                previous.clock_offset
            };
            let record = Record {
                generation: previous.generation.wrapping_add(1),
                preferences: Some((args[0], args[1] as u8)),
                clock_offset,
            };
            store(path, record)?;
            record
        }
        2 => {
            let record = Record {
                generation: previous.generation.wrapping_add(1),
                ..Record::default()
            };
            store(path, record)?;
            record
        }
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Unknown console settings operation",
            ))
        }
    };
    let dt = now.saturating_add(time::Duration::seconds(record.clock_offset));
    let (date, time) = encode_clock(dt);
    let (low, high) = record.preferences.unwrap_or_default();
    response.copy_from_slice(&[
        u32::from(record.preferences.is_some()),
        low,
        date | (u32::from(high) << 24),
        time,
    ]);
    Ok(())
}

impl CoreManager {
    pub(super) fn handle_console_settings(&mut self, args: &[u32], response: &mut [u32]) -> bool {
        if self.stage != Stage::Running {
            return false;
        }
        let id = args[0] as u16;
        let operation = args[0] >> 16;
        let core = self.core_info.as_ref().unwrap();
        let Some(index) = core.files.iter().position(|f| {
            f.id == id
                && f.on_demand
                && !f.read_only
                && f.filename.is_some()
                && u64::from(f.max_size) >= 2 * SECTOR_SIZE
        }) else {
            return false;
        };
        let Some(path) = self.selected_files[index].as_deref() else {
            return false;
        };
        let now = Device::lock().get_datetime();
        match apply(path, now, operation, &args[1..], response) {
            Ok(()) => true,
            Err(err) => {
                log::error!("Console settings operation {operation} failed: {err}");
                false
            }
        }
    }
}
