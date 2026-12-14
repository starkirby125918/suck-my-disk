//! Accept only the flat release layout. Never extract an archive-supplied
//! path or inherit permissions, links, timestamps or extended attributes.
use super::*;
use flate2::bufread::GzDecoder;
use std::io::Cursor;

fn field<const N: usize>(data: &[u8], offset: usize) -> Option<[u8; N]> {
    data.get(offset..)?.get(..N)?.try_into().ok()
}

// Static format sanity checks, not an attempt to load or run a program.
fn executable(name: &str, data: &[u8]) -> Option<bool> {
    if name.ends_with(".exe") {
        let start = u32::from_le_bytes(field(data, 60)?) as usize;
        let pe = data.get(start..)?;
        let sections = u16::from_le_bytes(field(pe, 6)?) as usize;
        let optional = u16::from_le_bytes(field(pe, 20)?) as usize;
        let flags = u16::from_le_bytes(field(pe, 22)?);
        let subsystem = u16::from_le_bytes(field(pe, 24 + 68)?);
        return Some(
            data.starts_with(b"MZ")
                && start >= 64
                && pe.starts_with(b"PE\0\0\x64\x86")
                && (1..=96).contains(&sections)
                && flags & 0x2002 == 2 // executable, not a DLL
                && optional >= 112
                && pe.len() >= 24 + optional + 40 * sections
                && u16::from_le_bytes(field(pe, 24)?) == 0x20b // PE32+
                && u32::from_le_bytes(field(pe, 24 + 16)?) != 0
                && subsystem == if name == "smd.exe" { 3 } else { 2 },
        );
    }
    let offset = u64::from_le_bytes(field(data, 32)?);
    let count = u16::from_le_bytes(field(data, 56)?);
    Some(
        data.starts_with(b"\x7fELF\x02\x01\x01")
            && matches!(u16::from_le_bytes(field(data, 16)?), 2 | 3) // ET_EXEC or PIE
            && u16::from_le_bytes(field(data, 18)?) == 0x3e
            && u32::from_le_bytes(field(data, 20)?) == 1
            && u64::from_le_bytes(field(data, 24)?) != 0
            && u16::from_le_bytes(field(data, 52)?) == 64
            && u16::from_le_bytes(field(data, 54)?) == 56
            && count > 0
            && offset >= 64
            && offset.checked_add(56 * u64::from(count))? <= data.len() as u64,
    )
}

struct Contents {
    files: Files,
    left: u64,
    required: &'static [&'static str],
}

impl Contents {
    fn add(&mut self, name: &[u8], size: u64, reader: impl Read) -> Result<(), String> {
        let name = std::str::from_utf8(name).map_err(|_| "Invalid archive entry name")?;
        let binary = self.required.contains(&name);
        if !binary && !matches!(name, "LICENSE" | "README.md" | "README.zh-CN.md") {
            return Err("Unexpected path in the update package".into());
        }
        if size == 0 || size > self.left || self.files.contains_key(name) {
            return Err("Empty, oversized or duplicate archive entry".into());
        }
        let mut data = Vec::new();
        reader
            .take(size + 1)
            .read_to_end(&mut data)
            .map_err(io_error)?;
        if data.len() as u64 != size || (binary && executable(name, &data) != Some(true)) {
            return Err("Wrong executable format, architecture or length".into());
        }
        self.left -= size;
        self.files.insert(name.into(), data);
        Ok(())
    }

    fn zip(&mut self, bytes: &[u8]) -> Result<(), String> {
        let mut archive =
            zip::ZipArchive::new(Cursor::new(bytes)).map_err(|_| "Invalid ZIP archive")?;
        if archive.len() > 5 || archive.offset() != 0 {
            return Err("Unexpected ZIP layout".into());
        }
        // Also reject duplicates hidden by the central-directory name map,
        // unlisted local entries, mismatched headers and overlapping ranges.
        archive
            .validate_header_consistency()
            .map_err(|_| "Inconsistent ZIP headers")?;
        for i in 0..archive.len() {
            let file = archive.by_index(i).map_err(|_| "Unreadable ZIP entry")?;
            if !file.is_file()
                || file.is_symlink()
                || file.encrypted()
                || file.enclosed_name().is_none()
                || file
                    .unix_mode()
                    .is_some_and(|m| !matches!(m & 0o170000, 0 | 0o100000))
            {
                return Err("Unsupported ZIP entry type".into());
            }
            let name = file.name_raw().to_vec();
            self.add(&name, file.size(), file)?;
        }
        Ok(())
    }

    fn tar(&mut self, bytes: &[u8]) -> Result<(), String> {
        let gz = GzDecoder::new(bytes);
        let mut stream = gz.take(MAX_EXPANDED + (1 << 20));
        let mut archive = tar::Archive::new(&mut stream);
        for entry in archive.entries().map_err(io_error)?.raw(true) {
            let file = entry.map_err(io_error)?;
            if !file.header().entry_type().is_file() || file.link_name_bytes().is_some() {
                return Err("Unsupported tar entry type".into());
            }
            let name = file.path_bytes().into_owned();
            self.add(&name, file.size(), file)?;
        }
        // Check the gzip CRC, bound padding and reject extra members.
        let mut tail = Vec::new();
        stream
            .by_ref()
            .take((1 << 20) + 1)
            .read_to_end(&mut tail)
            .map_err(io_error)?;
        if tail.len() > 1 << 20
            || tail.iter().any(|&b| b != 0)
            || stream.limit() == 0
            || !stream.into_inner().into_inner().is_empty()
        {
            return Err("Unexpected tar or gzip trailer".into());
        }
        Ok(())
    }
}

pub(super) fn inspect(name: &str, bytes: &[u8]) -> Result<Files, String> {
    let required: &[&str] = match name {
        WINDOWS => &["smd.exe", "smd-gui.exe"],
        LINUX => &["smd"],
        LINUX_GUI => &["smd-gui"],
        _ => return Err("Unexpected update package".into()),
    };
    let mut contents = Contents {
        files: Files::new(),
        left: MAX_EXPANDED,
        required,
    };
    if name == WINDOWS {
        contents.zip(bytes)?;
    } else {
        contents.tar(bytes)?;
    }
    if !required
        .iter()
        .all(|&name| contents.files.contains_key(name))
    {
        return Err("Required binary is missing".into());
    }
    Ok(contents.files)
}
