//! Bounded random access to the ExtraMetadata, IMU and exposure records.
//! The commonly used X6 format has no field 5 required by read_trailer().
use super::{regular, InsvError, Result, Rig};
use sha2::{Digest, Sha256};
use std::{
    fs::{File, OpenOptions},
    io::{BufReader, Read, Seek, SeekFrom, Take},
    path::Path,
    sync::Mutex,
};

const MAX_RECORDS: usize = 512;
const MAX_METADATA: usize = 1 << 20;
const TAIL: u64 = insta360_stitch::TAIL_LENGTH as u64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Layout {
    Split,
    TwoTracks { reversed: bool },
}

#[derive(Clone, Copy)]
struct Entry {
    offset: u64,
    size: usize,
}

#[derive(Default)]
struct Index {
    digest: Sha256,
    metadata: Option<Entry>,
    // Optional metadata must never poison an otherwise usable calibration.
    motion: [Option<Entry>; 13],
    seen: [bool; 13],
}

fn u32le(bytes: &[u8]) -> u64 {
    u64::from(u32::from_le_bytes(bytes[..4].try_into().unwrap()))
}

fn at(file: &mut File, offset: u64, size: usize) -> Result<Vec<u8>> {
    file.seek(SeekFrom::Start(offset))?;
    let mut bytes = vec![0; size];
    file.read_exact(&mut bytes)?;
    Ok(bytes)
}

impl Index {
    fn read(file: &mut File) -> Result<Self> {
        let length = file.metadata()?.len();
        let last = length.checked_sub(TAIL).ok_or(InsvError::Invalid)?;
        let tail = at(file, last, TAIL as usize)?;
        let total =
            insta360_stitch::trailer_length(&tail, length).map_err(|_| InsvError::Invalid)?;
        let start = length - total;
        let mut index = Self::default();
        index.digest.update(b"OOOSplat/INSV/1");
        index.digest.update(&tail);
        let mut end = last;
        // Newer cameras have a directory. Earlier ones must be walked
        // backwards, using the six-byte footer after each record.
        if tail[1] == 0 {
            let n = u32le(&tail[2..]);
            if n == 0 || n > (10 * MAX_RECORDS) as u64 || !n.is_multiple_of(10) || n > last - start
            {
                return Err(InsvError::Invalid);
            }
            end -= n;
            let table = at(file, end, n as usize)?;
            index.digest.update(&table);
            for row in table.as_chunks::<10>().0 {
                let size = u32le(&row[2..]);
                if size != 0 {
                    index.add(row[0], row[1], start + u32le(&row[6..]), size, end)?;
                }
            }
        } else {
            end += 6; // exclusive end of the last record footer
            for _ in 0..MAX_RECORDS {
                if end == start {
                    break;
                }
                if end < start + 6 {
                    return Err(InsvError::Invalid);
                }
                end -= 6;
                let footer = at(file, end, 6)?;
                index.digest.update(&footer);
                let size = u32le(&footer[2..]);
                if size > end - start {
                    return Err(InsvError::Invalid);
                }
                index.add(footer[1], footer[0], end - size, size, end)?;
                end -= size;
            }
            if end != start {
                return Err(InsvError::Invalid);
            }
        }
        Ok(index)
    }

    fn add(&mut self, id: u8, format: u8, offset: u64, size: u64, end: u64) -> Result<()> {
        let valid = offset <= end && size <= end - offset;
        let entry = Entry {
            offset,
            size: size as usize,
        };
        if id == 1 {
            if !valid
                || format != 1
                || entry.size > MAX_METADATA
                || self.metadata.replace(entry).is_some()
            {
                return Err(InsvError::Invalid);
            }
        } else if matches!(id, 3 | 4 | 6 | 12) {
            let i = usize::from(id);
            self.motion[i] = (valid && !self.seen[i] && format == 0).then_some(entry);
            self.seen[i] = true;
        }
        Ok(())
    }
}

fn varint(bytes: &mut &[u8]) -> Result<u64> {
    let mut value = 0;
    for shift in (0..64).step_by(7) {
        let (&byte, rest) = bytes.split_first().ok_or(InsvError::Invalid)?;
        *bytes = rest;
        if shift == 63 && byte > 1 {
            break;
        }
        value |= u64::from(byte & 127) << shift;
        if byte < 128 {
            return Ok(value);
        }
    }
    Err(InsvError::Invalid)
}

enum Value<'a> {
    Int(u64),
    Double(f64),
    Bytes(&'a [u8]),
    Other,
}

/// Only retain the fields used by this reader. Unknown repeated fields are
/// legal. Conflicting scalar values must not be resolved by field order.
pub(super) struct Fields<'a>(Vec<(u64, Value<'a>)>);

impl<'a> Fields<'a> {
    pub(super) fn parse(mut bytes: &'a [u8], wanted: &[u64]) -> Result<Self> {
        let mut fields = Vec::new();
        let mut count = 0;
        while !bytes.is_empty() {
            let tag = varint(&mut bytes)?;
            let key = tag >> 3;
            count += 1;
            if !(1..=0x1fff_ffff).contains(&key) || count > 8192 {
                return Err(InsvError::Invalid);
            }
            let value = if tag & 7 == 0 {
                Value::Int(varint(&mut bytes)?)
            } else {
                let len = match tag & 7 {
                    1 => 8,
                    2 => usize::try_from(varint(&mut bytes)?).map_err(|_| InsvError::Invalid)?,
                    5 => 4,
                    _ => return Err(InsvError::Invalid),
                };
                let (part, rest) = bytes.split_at_checked(len).ok_or(InsvError::Invalid)?;
                bytes = rest;
                match tag & 7 {
                    1 => Value::Double(f64::from_le_bytes(part.try_into().unwrap())),
                    2 => Value::Bytes(part),
                    _ => Value::Other,
                }
            };
            if wanted.contains(&key) {
                if let Some((_, old)) = fields.iter_mut().find(|(k, _)| *k == key) {
                    *old = Value::Other;
                } else {
                    fields.push((key, value));
                }
            }
        }
        Ok(Self(fields))
    }

    pub fn has(&self, key: u64) -> bool {
        self.value(key).is_some()
    }

    fn value(&self, key: u64) -> Option<&Value<'a>> {
        self.0.iter().find(|(k, _)| *k == key).map(|(_, v)| v)
    }

    pub(super) fn int(&self, key: u64) -> Result<u64> {
        match self.value(key) {
            Some(Value::Int(n)) => Ok(*n),
            None => Ok(0),
            _ => Err(InsvError::Invalid),
        }
    }

    pub(super) fn double(&self, key: u64) -> Option<f64> {
        match self.value(key) {
            Some(Value::Double(n)) if n.is_finite() => Some(*n),
            None => Some(0.0),
            _ => None,
        }
    }

    pub(super) fn bytes(&self, key: u64) -> Result<&'a [u8]> {
        match self.value(key) {
            Some(Value::Bytes(slice)) => Ok(slice),
            None => Ok(&[]),
            _ => Err(InsvError::Invalid),
        }
    }
}

#[derive(PartialEq, Eq)]
struct PairInfo {
    start: u64,
    created: u64,
    frame_rate: u64,
    group: Vec<u8>,
}

pub(super) struct Recording {
    pub model: &'static str,
    pub layout: Layout,
    pub rig: Rig,
    pub clock: Option<super::motion::Clock>,
    pair: Option<PairInfo>,
    index: Index,
    file: Mutex<File>,
}

fn input(path: &Path) -> Result<File> {
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = opts.open(path)?;
    regular(&file.metadata()?)?;
    Ok(file)
}

#[cfg(windows)]
fn identity(file: &File) -> Result<(u32, u32, u32)> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
    };
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the file owns a live handle, and info is writable until return.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok((
        info.dwVolumeSerialNumber,
        info.nFileIndexHigh,
        info.nFileIndexLow,
    ))
}

#[cfg(unix)]
fn identity(file: &File) -> Result<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let meta = file.metadata()?;
    Ok((meta.dev(), meta.ino()))
}

impl Recording {
    pub fn read(path: &Path) -> Result<Self> {
        let mut file = input(path)?;
        let mut index = Index::read(&mut file)?;
        let entry = index.metadata.ok_or(InsvError::Invalid)?;
        let message = at(&mut file, entry.offset, entry.size)?;
        index.digest.update(&message);
        let fields = Fields::parse(
            &message,
            &[
                2, 5, 7, 20, 24, 25, 26, 27, 28, 53, 54, 62, 65, 68, 79, 80, 111, 131, 176,
            ],
        )?;
        let model = match fields.bytes(2)? {
            b"Insta360 X3" => "Insta360 X3",
            b"Insta360 X4" => "Insta360 X4",
            b"Insta360 X4 Air" => "Insta360 X4 Air",
            b"Insta360 X5" => "Insta360 X5",
            b"Insta360 X6" => "Insta360 X6",
            _ => return Err(InsvError::Unsupported),
        };
        let group = Fields::parse(fields.bytes(26)?, &[1, 3])?;
        if fields.int(176)? != 0 || !matches!(group.int(1)?, 0 | 6 | 11 | 12 | 20 | 25) {
            return Err(InsvError::Unsupported);
        }
        // multi_track_order (80) binds stream 00 to its track. StreamType
        // alone is insufficient, including when it mentions reverse order.
        let layout = match (model, fields.int(79)?, fields.int(80)?, fields.int(131)?) {
            ("Insta360 X3", 0 | 1, 0, 0 | 2) => Layout::Split,
            (_, 2, order @ (1 | 2), 0 | 3 | 4) => Layout::TwoTracks {
                reversed: order == 1,
            },
            _ => return Err(InsvError::Unsupported),
        };
        let pair = if layout == Layout::Split {
            let id = group.bytes(3)?;
            if id.len() > 256 {
                return Err(InsvError::Invalid);
            }
            Some(PairInfo {
                start: fields.int(24)?,
                created: fields.int(7)?,
                frame_rate: fields.int(20)?,
                group: id.to_owned(),
            })
        } else {
            None
        };
        Ok(Self {
            model,
            layout,
            rig: Rig::parse(model, &fields, &message)?,
            clock: super::motion::Clock::parse(&fields),
            pair,
            index,
            file: Mutex::new(file),
        })
    }

    fn handle(&self) -> std::sync::MutexGuard<'_, File> {
        self.file.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn identity(self) -> Result<[u8; 32]> {
        let mut digest = self.index.digest;
        let mut file = self.file.into_inner().unwrap_or_else(|p| p.into_inner());
        // Only records used by the motion solver. Use the same bounds as
        // decoding, stream through a fixed buffer, and propagate short reads.
        let mut buffer = vec![0; 64 * 1024];
        for (id, max) in [
            (3, 20 * 8_000_000),
            (4, 16 * 1_050_000),
            (12, 16 * 1_050_000),
        ] {
            let Some(record) = self.index.motion[id].filter(|e| e.size <= max) else {
                continue;
            };
            file.seek(SeekFrom::Start(record.offset))?;
            let mut remaining = record.size;
            while remaining > 0 {
                let n = remaining.min(buffer.len());
                file.read_exact(&mut buffer[..n])?;
                digest.update(&buffer[..n]);
                remaining -= n;
            }
        }
        Ok(digest.finalize().into())
    }

    pub fn check_pair(&self, other: &Self) -> Result<()> {
        let Some(pair) = &self.pair else {
            return Err(InsvError::Mismatch);
        };
        if pair.start == 0
            || other.pair != self.pair
            || self.rig != other.rig
            || identity(&self.handle())? == identity(&other.handle())?
        {
            return Err(InsvError::Mismatch);
        }
        Ok(())
    }

    pub fn has(&self, id: usize) -> bool {
        self.index.motion[id].is_some()
    }

    /// Read lazily from the same authorized handle. Discard malformed motion
    /// data, but propagate a real I/O failure.
    pub fn samples<T>(
        &self,
        id: usize,
        stride: usize,
        limit: usize,
        decode: impl FnOnce(BufReader<Take<&mut File>>, usize) -> Result<Option<T>>,
    ) -> Result<Option<T>> {
        let Some(entry) = self.index.motion[id] else {
            return Ok(None);
        };
        let count = entry.size / stride;
        if !entry.size.is_multiple_of(stride) || count == 0 || count > limit {
            return Ok(None);
        }
        let mut file = self.handle();
        file.seek(SeekFrom::Start(entry.offset))?;
        decode(BufReader::new((&mut *file).take(entry.size as u64)), count)
    }
}
