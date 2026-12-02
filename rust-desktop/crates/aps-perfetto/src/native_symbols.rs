//! Bounded offline symbol and optional DWARF line-table resolution for an
//! explicitly selected Android ELF. No file execution or DWARF path reads.
//! The line table names a compiler path, not a verified source snapshot.

mod dwarf;
use aps_contracts::{SourceDigest, SourceDigestBuilder};
use aps_platform::CancellationToken;
use std::{fmt, fs::File, io::Read, path::Path};

const FILE_LIMIT: usize = 128 * 1024 * 1024;
const TABLE_LIMIT: usize = 1_048_576;
const NAME_LIMIT: usize = 4096;
const NAME_BUDGET: usize = 16 * 1024 * 1024;
const NOTE_LIMIT: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ElfAbi {
    Arm,
    Arm64,
    X86,
    X86_64,
    Riscv64,
}
impl ElfAbi {
    pub fn from_android_abi(name: &str) -> Option<Self> {
        match name {
            "armeabi-v7a" => Some(Self::Arm),
            "arm64-v8a" => Some(Self::Arm64),
            "x86" => Some(Self::X86),
            "x86_64" => Some(Self::X86_64),
            "riscv64" => Some(Self::Riscv64),
            _ => None,
        }
    }

    /// Class, encoding and machine as observed from the actual executable.
    /// Platform defaults and a library file name are not ABI evidence.
    pub fn from_elf_header(bytes: &[u8]) -> Option<Self> {
        if bytes.get(..4)? != b"\x7fELF" || bytes.get(5..7)? != [1, 1] {
            return None;
        }
        match (*bytes.get(4)?, word16(bytes, 18).ok()?) {
            (1, 40) => Some(Self::Arm),
            (2, 183) => Some(Self::Arm64),
            (1, 3) => Some(Self::X86),
            (2, 62) => Some(Self::X86_64),
            (2, 243) => Some(Self::Riscv64),
            _ => None,
        }
    }

    pub fn android_name(self) -> &'static str {
        match self {
            Self::Arm => "armeabi-v7a",
            Self::Arm64 => "arm64-v8a",
            Self::X86 => "x86",
            Self::X86_64 => "x86_64",
            Self::Riscv64 => "riscv64",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NativeSymbolError {
    InvalidFile,
    InputLimit,
    Cancelled,
    InvalidElf,
    MissingBuildId,
    BuildIdMismatch,
    AbiMismatch,
    InvalidMapping,
}
impl fmt::Display for NativeSymbolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidFile => "Select a readable regular ELF file",
            Self::InputLimit => "ELF exceeds the local symbolization budget",
            Self::Cancelled => "ELF lookup was cancelled",
            Self::InvalidElf => "Unsupported or malformed Android ELF",
            Self::MissingBuildId => "A nonempty GNU build ID is required",
            Self::BuildIdMismatch => "ELF build ID does not match this frame",
            Self::AbiMismatch => "ELF ABI does not match the observed ABI",
            Self::InvalidMapping => {
                "Cannot verify the frame address against an executable ELF mapping"
            }
        })
    }
}
impl std::error::Error for NativeSymbolError {}

#[derive(Clone, Copy, Debug)]
pub struct NativeFrameAddress<'a> {
    pub build_id: &'a str,
    pub abi: ElfAbi,
    pub rel_pc: u64,
    /// These are Perfetto stack_profile_mapping fields, in the same frame's
    /// exact mapping, not a host address or a mapping from another process.
    pub mapping_start_offset: u64,
    pub mapping_exact_offset: u64,
    pub mapping_load_bias: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NativeSymbol {
    pub name: String,
    /// Virtual address in the verified ELF (not an absolute process address).
    pub address: u64,
    pub offset: u64,
    /// A compiler-emitted line candidate, not an authorized source location.
    pub source_hint: Option<NativeSourceHint>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NativeSourceHint {
    pub compiler_path: std::sync::Arc<str>,
    pub line: u32,
    /// A path-only receipt cannot select between separate DWARF file entries.
    pub unique_file_key: bool,
}

#[derive(Clone)]
pub struct NativeSymbolFile {
    abi: ElfAbi,
    build_id: String,
    digest: SourceDigest,
    byte_len: u64,
    executable_segments: Vec<Segment>,
    functions: Vec<Function>,
    max_end_by_index: Vec<u64>,
    lines: dwarf::Lines,
}

#[derive(Clone, Copy, Eq, PartialEq)]
struct Segment {
    offset: u64,
    address: u64,
    length: u64,
    alignment: u64,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct Function {
    start: u64,
    end: u64,
    name: String,
}

impl NativeSymbolFile {
    pub fn open(path: &Path, cancel: &CancellationToken) -> Result<Self, NativeSymbolError> {
        check_cancel(cancel)?;
        let expected =
            std::fs::symlink_metadata(path).map_err(|_| NativeSymbolError::InvalidFile)?;
        if !expected.is_file() {
            return Err(NativeSymbolError::InvalidFile);
        }
        if expected.len() > FILE_LIMIT as u64 {
            return Err(NativeSymbolError::InputLimit);
        }
        let mut file = File::open(path).map_err(|_| NativeSymbolError::InvalidFile)?;
        let initial = file
            .metadata()
            .map_err(|_| NativeSymbolError::InvalidFile)?;
        if !same_file(&expected, &initial) {
            return Err(NativeSymbolError::InvalidFile);
        }
        let mut contents = Vec::new();
        contents
            .try_reserve_exact(initial.len() as usize)
            .map_err(|_| NativeSymbolError::InputLimit)?;
        let mut digest = SourceDigestBuilder::default();
        let mut buffer = [0u8; 64 * 1024];
        loop {
            check_cancel(cancel)?;
            let size = file
                .read(&mut buffer)
                .map_err(|_| NativeSymbolError::InvalidFile)?;
            if size == 0 {
                break;
            }
            if contents.len() + size > initial.len() as usize {
                return Err(NativeSymbolError::InvalidFile);
            }
            contents.extend_from_slice(&buffer[..size]);
            digest.update(&buffer[..size]);
        }
        if contents.len() as u64 != initial.len()
            || !same_file(
                &initial,
                &file
                    .metadata()
                    .map_err(|_| NativeSymbolError::InvalidFile)?,
            )
            || !same_file(
                &initial,
                &std::fs::symlink_metadata(path).map_err(|_| NativeSymbolError::InvalidFile)?,
            )
        {
            return Err(NativeSymbolError::InvalidFile);
        }
        Self::decode(&contents, digest.finish(), cancel)
    }

    pub fn abi(&self) -> ElfAbi {
        self.abi
    }
    pub fn build_id(&self) -> &str {
        &self.build_id
    }
    pub fn digest(&self) -> SourceDigest {
        self.digest
    }
    pub fn byte_len(&self) -> u64 {
        self.byte_len
    }

    pub fn resolve(
        &self,
        frame: NativeFrameAddress<'_>,
    ) -> Result<Option<NativeSymbol>, NativeSymbolError> {
        if self.abi != frame.abi {
            return Err(NativeSymbolError::AbiMismatch);
        }
        if !self.build_id.eq_ignore_ascii_case(frame.build_id) {
            return Err(NativeSymbolError::BuildIdMismatch);
        }
        // Perfetto's heapprofd rel_pc includes the observed load bias and the
        // ELF-local mapping offset. Recover the file position, then derive a
        // virtual address from the matching executable PT_LOAD (not ASLR).
        let position = frame
            .rel_pc
            .checked_sub(frame.mapping_load_bias)
            .ok_or(NativeSymbolError::InvalidMapping)?;
        let mapping_offset = frame
            .mapping_exact_offset
            .checked_sub(frame.mapping_start_offset)
            .ok_or(NativeSymbolError::InvalidMapping)?;
        if position < mapping_offset {
            return Err(NativeSymbolError::InvalidMapping);
        }
        let mut addresses = self.executable_segments.iter().filter_map(|segment| {
            let delta = position.checked_sub(segment.offset)?;
            if delta >= segment.length
                || mapping_offset < align_down(segment.offset, segment.alignment)
            {
                return None;
            }
            segment.address.checked_add(delta)
        });
        let address = addresses.next().ok_or(NativeSymbolError::InvalidMapping)?;
        if addresses.any(|candidate| candidate != address) {
            return Err(NativeSymbolError::InvalidMapping);
        }
        let first_possible = self.max_end_by_index.partition_point(|&end| end <= address);
        let last_possible = self
            .functions
            .partition_point(|symbol| symbol.start <= address);
        let Some(candidates) = self.functions.get(first_possible..last_possible) else {
            return Ok(None);
        };
        let mut hits = candidates.iter().filter(|symbol| address < symbol.end);
        let Some(first) = hits.next() else {
            return Ok(None);
        };
        // Aliases or overlapping declarations are not a unique resolution.
        if hits.any(|candidate| candidate.name != first.name || candidate.start != first.start) {
            return Ok(None);
        }
        Ok(Some(NativeSymbol {
            name: first.name.clone(),
            address,
            offset: address - first.start,
            source_hint: self.lines.resolve(address),
        }))
    }

    fn decode(
        bytes: &[u8],
        digest: SourceDigest,
        cancel: &CancellationToken,
    ) -> Result<Self, NativeSymbolError> {
        use NativeSymbolError::InvalidElf;
        let abi = ElfAbi::from_elf_header(bytes).ok_or(InvalidElf)?;
        let elf = Layout::read(bytes)?;
        let mut build_id = None;
        let mut note_bytes = 0usize;
        let mut executable_segments = Vec::new();
        if word32(bytes, 20)? != 1 || !matches!(word16(bytes, 16)?, 2 | 3) {
            return Err(InvalidElf);
        }
        let flags = word32(bytes, if elf.wide { 48 } else { 36 })?;
        // Android armeabi-v7a is the EABI soft-float calling convention.
        if abi == ElfAbi::Arm && flags & 0x400 != 0 {
            return Err(InvalidElf);
        }
        for row in elf.programs.chunks_exact(elf.program_size) {
            check_cancel(cancel)?;
            let kind = word32(row, 0)?;
            let (flags, offset, address, length, memory, alignment) = if elf.wide {
                (
                    word32(row, 4)?,
                    word64(row, 8)?,
                    word64(row, 16)?,
                    word64(row, 32)?,
                    word64(row, 40)?,
                    word64(row, 48)?,
                )
            } else {
                (
                    word32(row, 24)?,
                    u64::from(word32(row, 4)?),
                    u64::from(word32(row, 8)?),
                    u64::from(word32(row, 16)?),
                    u64::from(word32(row, 20)?),
                    u64::from(word32(row, 28)?),
                )
            };
            if kind == 4 {
                // PT_NOTE
                add_notes(
                    bounded(bytes, offset, length)?,
                    &mut note_bytes,
                    &mut build_id,
                )?;
            } else if kind == 1 && flags & 1 != 0 && length != 0 {
                // Require executable bytes. Debug-only ELF without the matching
                // file-backed executable mapping intentionally stays unresolved.
                bounded(bytes, offset, length)?;
                if length > memory
                    || address.checked_add(memory).is_none()
                    || alignment > 1
                        && (!alignment.is_power_of_two()
                            || address % alignment != offset % alignment)
                {
                    return Err(InvalidElf);
                }
                executable_segments.push(Segment {
                    offset,
                    address,
                    length,
                    alignment: alignment.max(1),
                });
            }
        }
        let mut sections = Vec::new();
        for row in elf.sections.chunks_exact(elf.section_size) {
            check_cancel(cancel)?;
            let (flags, address, offset, length, link, entry_size) = if elf.wide {
                (
                    word64(row, 8)?,
                    word64(row, 16)?,
                    word64(row, 24)?,
                    word64(row, 32)?,
                    word32(row, 40)?,
                    word64(row, 56)?,
                )
            } else {
                (
                    u64::from(word32(row, 8)?),
                    u64::from(word32(row, 12)?),
                    u64::from(word32(row, 16)?),
                    u64::from(word32(row, 20)?),
                    word32(row, 24)?,
                    u64::from(word32(row, 36)?),
                )
            };
            let kind = word32(row, 4)?;
            if kind == 7 {
                // SHT_NOTE
                add_notes(
                    bounded(bytes, offset, length)?,
                    &mut note_bytes,
                    &mut build_id,
                )?;
            }
            sections.push(Section {
                name: word32(row, 0)?,
                kind,
                flags,
                address,
                offset,
                length,
                link,
                entry_size,
            });
        }
        let build_id = build_id.ok_or(NativeSymbolError::MissingBuildId)?;
        let mut functions = Vec::new();
        let mut inspected = 0;
        let mut string_bytes: usize = 0;
        let symbol_size = if elf.wide { 24 } else { 16 };
        for section in sections.iter().filter(|s| matches!(s.kind, 2 | 11)) {
            if section.entry_size != symbol_size as u64 || section.length % section.entry_size != 0
            {
                return Err(InvalidElf);
            }
            let symbols = bounded(bytes, section.offset, section.length)?;
            let strings = sections
                .get(section.link as usize)
                .filter(|s| s.kind == 3)
                .ok_or(InvalidElf)?;
            let strings = bounded(bytes, strings.offset, strings.length)?;
            for row in symbols.chunks_exact(symbol_size) {
                inspected += 1;
                if inspected > TABLE_LIMIT {
                    return Err(NativeSymbolError::InputLimit);
                }
                if inspected % 256 == 0 {
                    check_cancel(cancel)?;
                }
                let (info, target, value, size) = if elf.wide {
                    (row[4], word16(row, 6)?, word64(row, 8)?, word64(row, 16)?)
                } else {
                    (
                        row[12],
                        word16(row, 14)?,
                        u64::from(word32(row, 4)?),
                        u64::from(word32(row, 8)?),
                    )
                };
                if info & 0xf != 2 || size == 0 || target == 0 || target >= 0xff00 {
                    continue;
                }
                let Some(text) = sections.get(target as usize).filter(|s| s.flags & 4 != 0) else {
                    continue;
                };
                // ARM ELF uses bit zero of a function symbol to mark Thumb.
                let value = if abi == ElfAbi::Arm {
                    value & !1
                } else {
                    value
                };
                let Some(end) = value.checked_add(size) else {
                    continue;
                };
                let text_end = text.address.checked_add(text.length).ok_or(InvalidElf)?;
                if value < text.address || end > text_end {
                    continue;
                }
                let start = word32(row, 0)? as usize;
                let available = strings
                    .get(start..start.saturating_add(NAME_LIMIT).min(strings.len()))
                    .ok_or(InvalidElf)?;
                let Some(nul) = available.iter().position(|b| *b == 0) else {
                    continue;
                };
                let Ok(name) = std::str::from_utf8(&available[..nul]) else {
                    continue;
                };
                if name.is_empty() || name.chars().any(char::is_control) {
                    continue;
                }
                string_bytes = string_bytes.saturating_add(name.len());
                if string_bytes > NAME_BUDGET {
                    return Err(NativeSymbolError::InputLimit);
                }
                functions.push(Function {
                    start: value,
                    end,
                    name: name.into(),
                });
            }
        }
        functions.sort_unstable();
        functions.dedup();
        let max_end_by_index = functions
            .iter()
            .scan(0, |max, item| {
                *max = (*max).max(item.end);
                Some(*max)
            })
            .collect();
        // Bad, missing or unsupported DWARF does not invalidate function data.
        let lines = line_table(bytes, &elf, &sections)
            .and_then(|table| {
                dwarf::Lines::parse(
                    table,
                    if elf.wide { 8 } else { 4 },
                    &executable_segments,
                    cancel,
                )
            })
            .unwrap_or_default();
        check_cancel(cancel)?;
        Ok(Self {
            abi,
            build_id,
            digest,
            byte_len: bytes.len() as u64,
            executable_segments,
            functions,
            max_end_by_index,
            lines,
        })
    }
}

fn check_cancel(cancel: &CancellationToken) -> Result<(), NativeSymbolError> {
    if cancel.is_cancelled() {
        Err(NativeSymbolError::Cancelled)
    } else {
        Ok(())
    }
}

fn same_file(a: &std::fs::Metadata, b: &std::fs::Metadata) -> bool {
    let same = b.is_file() && a.len() == b.len() && a.modified().ok() == b.modified().ok();
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        same && a.dev() == b.dev()
            && a.ino() == b.ino()
            && a.ctime() == b.ctime()
            && a.ctime_nsec() == b.ctime_nsec()
    }
    #[cfg(not(unix))]
    {
        same && a.created().ok() == b.created().ok()
    }
}

fn align_down(value: u64, alignment: u64) -> u64 {
    value & !(alignment - 1)
}

struct Layout<'a> {
    wide: bool,
    programs: &'a [u8],
    program_size: usize,
    sections: &'a [u8],
    section_size: usize,
    string_section: usize,
}

impl<'a> Layout<'a> {
    fn read(data: &'a [u8]) -> Result<Self, NativeSymbolError> {
        use NativeSymbolError::InvalidElf;
        let wide = data.get(4) == Some(&2);
        let (phoff, shoff, base, ehsize, program_size, section_size) = if wide {
            (word64(data, 32)?, word64(data, 40)?, 52, 64, 56, 64)
        } else {
            (
                u64::from(word32(data, 28)?),
                u64::from(word32(data, 32)?),
                40,
                52,
                32,
                40,
            )
        };
        let phnum = usize::from(word16(data, base + 4)?);
        let shnum = usize::from(word16(data, base + 8)?);
        if usize::from(word16(data, base)?) != ehsize
            || phnum == 0xffff
            || shnum == 0 && shoff != 0
            || phnum != 0
                && (phoff < ehsize as u64 || usize::from(word16(data, base + 2)?) != program_size)
            || shnum != 0
                && (shoff < ehsize as u64 || usize::from(word16(data, base + 6)?) != section_size)
        {
            return Err(InvalidElf);
        }
        Ok(Self {
            wide,
            program_size,
            section_size,
            string_section: usize::from(word16(data, base + 10)?),
            programs: bounded(data, phoff, (phnum * program_size) as u64)?,
            sections: bounded(data, shoff, (shnum * section_size) as u64)?,
        })
    }
}

struct Section {
    name: u32,
    kind: u32,
    flags: u64,
    address: u64,
    offset: u64,
    length: u64,
    link: u32,
    entry_size: u64,
}

fn line_table<'a>(bytes: &'a [u8], elf: &Layout<'_>, sections: &[Section]) -> Option<&'a [u8]> {
    let names = sections.get(elf.string_section).filter(|s| s.kind == 3)?;
    let names = bounded(bytes, names.offset, names.length).ok()?;
    let mut tables = sections.iter().filter(|section| {
        names
            .get(section.name as usize..)
            .is_some_and(|name| name.starts_with(b".debug_line\0"))
    });
    let section = tables.next()?;
    // Plain SHT_PROGBITS only; no decompression or external/split debug lookup.
    if tables.next().is_some() || section.kind != 1 || section.flags & 0x800 != 0 {
        return None;
    }
    bounded(bytes, section.offset, section.length).ok()
}

fn add_notes(
    mut notes: &[u8],
    used_bytes: &mut usize,
    found: &mut Option<String>,
) -> Result<(), NativeSymbolError> {
    *used_bytes = used_bytes.saturating_add(notes.len());
    if *used_bytes > NOTE_LIMIT {
        return Err(NativeSymbolError::InputLimit);
    }
    while !notes.is_empty() {
        use NativeSymbolError::InvalidElf;
        let names = u64::from(word32(notes, 0)?);
        let descs = u64::from(word32(notes, 4)?);
        let kind = word32(notes, 8)?;
        let padded = |length: u64| (length + 3) & !3;
        let name = bounded(notes, 12, names)?;
        let desc = bounded(notes, 12 + padded(names), descs)?;
        notes = notes
            .get((12 + padded(names) + padded(descs)) as usize..)
            .ok_or(InvalidElf)?;
        if kind != 3 || name != b"GNU\0" {
            continue;
        }
        if desc.is_empty() || desc.len() > 64 || desc.iter().all(|byte| *byte == 0) {
            return Err(NativeSymbolError::MissingBuildId);
        }
        let mut hex = String::with_capacity(desc.len() * 2);
        use std::fmt::Write;
        for byte in desc {
            let _ = write!(&mut hex, "{byte:02x}");
        }
        if found.as_ref().is_some_and(|before| *before != hex) {
            return Err(InvalidElf);
        }
        *found = Some(hex);
    }
    Ok(())
}

fn bounded(data: &[u8], offset: u64, len: u64) -> Result<&[u8], NativeSymbolError> {
    let offset = usize::try_from(offset).map_err(|_| NativeSymbolError::InvalidElf)?;
    let len = usize::try_from(len).map_err(|_| NativeSymbolError::InvalidElf)?;
    offset
        .checked_add(len)
        .and_then(|end| data.get(offset..end))
        .ok_or(NativeSymbolError::InvalidElf)
}

fn word16(data: &[u8], at: usize) -> Result<u16, NativeSymbolError> {
    Ok(u16::from_le_bytes(
        bounded(data, at as u64, 2)?.try_into().unwrap(),
    ))
}
fn word32(data: &[u8], at: usize) -> Result<u32, NativeSymbolError> {
    Ok(u32::from_le_bytes(
        bounded(data, at as u64, 4)?.try_into().unwrap(),
    ))
}
fn word64(data: &[u8], at: usize) -> Result<u64, NativeSymbolError> {
    Ok(u64::from_le_bytes(
        bounded(data, at as u64, 8)?.try_into().unwrap(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u16_at(out: &mut [u8], at: usize, v: u16) {
        out[at..at + 2].copy_from_slice(&v.to_le_bytes());
    }
    fn u32_at(out: &mut [u8], at: usize, v: u32) {
        out[at..at + 4].copy_from_slice(&v.to_le_bytes());
    }
    fn u64_at(out: &mut [u8], at: usize, v: u64) {
        out[at..at + 8].copy_from_slice(&v.to_le_bytes());
    }

    /// Small independent ELF64 fixture: real program, section and symbol
    /// headers; nonzero vaddr–offset bias, optional conflicting build-id note.
    fn fixture(machine: u16, build_last: u8) -> Vec<u8> {
        let mut b = vec![0; 0x540];
        b[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
        u16_at(&mut b, 16, 3);
        u16_at(&mut b, 18, machine);
        u32_at(&mut b, 20, 1);
        u64_at(&mut b, 32, 64);
        u64_at(&mut b, 40, 0x400);
        u16_at(&mut b, 52, 64);
        u16_at(&mut b, 54, 56);
        u16_at(&mut b, 56, 2);
        u16_at(&mut b, 58, 64);
        u16_at(&mut b, 60, 5);
        // RX PT_LOAD. Text lies 0x20 bytes into this segment.
        u32_at(&mut b, 64, 1);
        u32_at(&mut b, 68, 5);
        u64_at(&mut b, 72, 0x100);
        u64_at(&mut b, 80, 0x1100);
        u64_at(&mut b, 96, 0x80);
        u64_at(&mut b, 104, 0x80);
        u64_at(&mut b, 112, 0x100);
        // A GNU build ID is emitted in both note tables.
        u32_at(&mut b, 120, 4);
        u64_at(&mut b, 128, 0x200);
        u64_at(&mut b, 152, 20);
        u32_at(&mut b, 0x200, 4);
        u32_at(&mut b, 0x204, 4);
        u32_at(&mut b, 0x208, 3);
        b[0x20c..0x210].copy_from_slice(b"GNU\0");
        b[0x210..0x214].copy_from_slice(&[0x12, 0x34, 0x56, build_last]);
        // Text executable section at index 1.
        u32_at(&mut b, 0x444, 1);
        u64_at(&mut b, 0x448, 6);
        u64_at(&mut b, 0x450, 0x1120);
        u64_at(&mut b, 0x458, 0x120);
        u64_at(&mut b, 0x460, 0x20);
        // Symbol table at index 2; string table at index 3.
        u32_at(&mut b, 0x484, 2);
        u64_at(&mut b, 0x498, 0x260);
        u64_at(&mut b, 0x4a0, 48);
        u32_at(&mut b, 0x4a8, 3);
        u64_at(&mut b, 0x4b8, 24);
        u32_at(&mut b, 0x4c4, 3);
        u64_at(&mut b, 0x4d8, 0x300);
        u64_at(&mut b, 0x4e0, 32);
        b[0x301..0x307].copy_from_slice(b"hot_fn");
        u32_at(&mut b, 0x278, 1);
        b[0x27c] = 0x12;
        u16_at(&mut b, 0x27e, 1);
        u64_at(&mut b, 0x280, 0x1120);
        u64_at(&mut b, 0x288, 16);
        // Section variant of the same note at index 4.
        u32_at(&mut b, 0x504, 7);
        u64_at(&mut b, 0x518, 0x200);
        u64_at(&mut b, 0x520, 20);
        b
    }

    fn parse(bytes: &[u8]) -> Result<NativeSymbolFile, NativeSymbolError> {
        NativeSymbolFile::decode(
            bytes,
            SourceDigest::from_bytes([0; 32]),
            &CancellationToken::new(),
        )
    }

    fn query() -> NativeFrameAddress<'static> {
        NativeFrameAddress {
            build_id: "12345678",
            abi: ElfAbi::Arm64,
            rel_pc: 0x1128,
            mapping_start_offset: 0x4000,
            mapping_exact_offset: 0x4100,
            mapping_load_bias: 0x1000,
        }
    }

    #[test]
    fn build_and_abi_must_match_before_mapped_address_is_looked_up() {
        let elf = parse(&fixture(183, 0x78)).unwrap();
        let symbol = elf.resolve(query()).unwrap().unwrap();
        assert_eq!(
            (symbol.name.as_str(), symbol.address, symbol.offset),
            ("hot_fn", 0x1128, 8)
        );
        for (machine, build, expected) in [
            (62, 0x78, NativeSymbolError::AbiMismatch),
            (183, 0x88, NativeSymbolError::BuildIdMismatch),
        ] {
            assert_eq!(
                parse(&fixture(machine, build)).unwrap().resolve(query()),
                Err(expected)
            );
        }
        assert_eq!(
            elf.resolve(NativeFrameAddress {
                rel_pc: 0x128,
                mapping_load_bias: 0,
                ..query()
            })
            .unwrap()
            .unwrap(),
            symbol
        );
        assert_eq!(
            elf.resolve(NativeFrameAddress {
                rel_pc: 0x1130,
                ..query()
            }),
            Ok(None)
        );
        assert_eq!(
            elf.resolve(NativeFrameAddress {
                mapping_exact_offset: 0x4100,
                mapping_start_offset: 0x4200,
                ..query()
            }),
            Err(NativeSymbolError::InvalidMapping)
        );
        assert_eq!(
            elf.resolve(NativeFrameAddress {
                mapping_exact_offset: 0x5000,
                ..query()
            }),
            Err(NativeSymbolError::InvalidMapping)
        );
    }

    fn line_fixture(conflicting_row: bool) -> Vec<u8> {
        let mut bytes = fixture(183, 0x78);
        bytes.resize(0x5c0, 0);
        u16_at(&mut bytes, 60, 7);
        u16_at(&mut bytes, 62, 5);
        let names = b"\0.shstrtab\0.debug_line\0";
        bytes[0x320..0x320 + names.len()].copy_from_slice(names);
        u32_at(&mut bytes, 0x540, 1);
        u32_at(&mut bytes, 0x544, 3);
        u64_at(&mut bytes, 0x558, 0x320);
        u64_at(&mut bytes, 0x560, names.len() as u64);
        u32_at(&mut bytes, 0x580, 11);
        u32_at(&mut bytes, 0x584, 1);
        u64_at(&mut bytes, 0x598, 0x340);
        let mut header = vec![1, 1, 1, 251, 14, 13, 0, 1, 1, 1, 1, 0, 0, 0, 1, 0, 0, 1];
        header.extend(b"compiler/root\0\0large.c\0\x01\0\0\0");
        let mut program = vec![0, 9, 2];
        program.extend(0x1120u64.to_le_bytes());
        program.extend([3, 41, 1, 2, 8, 3, 1, 1]);
        if conflicting_row {
            program.extend([3, 1, 1]);
        }
        program.extend([2, 8, 0, 1, 1]);
        let length = 6 + header.len() + program.len();
        let mut line_table = (length as u32).to_le_bytes().to_vec();
        line_table.extend(4u16.to_le_bytes());
        line_table.extend((header.len() as u32).to_le_bytes());
        line_table.extend(header);
        line_table.extend(program);
        bytes[0x340..0x340 + line_table.len()].copy_from_slice(&line_table);
        u64_at(&mut bytes, 0x5a0, line_table.len() as u64);
        bytes
    }

    #[test]
    fn dwarf_hint_requires_verified_elf_and_a_unique_bounded_line() {
        let elf = parse(&line_fixture(false)).unwrap();
        let hint = elf.resolve(query()).unwrap().unwrap().source_hint.unwrap();
        assert_eq!(
            (&*hint.compiler_path, hint.line),
            ("compiler/root/large.c", 43)
        );
        assert!(hint.unique_file_key);
        assert_eq!(
            elf.resolve(NativeFrameAddress {
                build_id: "bad",
                ..query()
            }),
            Err(NativeSymbolError::BuildIdMismatch)
        );
        assert_eq!(
            elf.resolve(NativeFrameAddress {
                abi: ElfAbi::X86_64,
                ..query()
            }),
            Err(NativeSymbolError::AbiMismatch)
        );
        assert_eq!(
            parse(&line_fixture(true))
                .unwrap()
                .resolve(query())
                .unwrap()
                .unwrap()
                .source_hint,
            None
        );
    }

    #[test]
    fn repeated_dwarf_file_entries_are_not_exact_receipt_keys() {
        let mut bytes = line_fixture(false);
        let size = word64(&bytes, 0x5a0).unwrap() as usize;
        bytes.copy_within(0x340..0x340 + size, 0x340 + size);
        u64_at(&mut bytes, 0x5a0, (size * 2) as u64);
        let hint = parse(&bytes)
            .unwrap()
            .resolve(query())
            .unwrap()
            .unwrap()
            .source_hint
            .unwrap();
        assert_eq!(
            (&*hint.compiler_path, hint.line),
            ("compiler/root/large.c", 43)
        );
        assert!(!hint.unique_file_key);
    }

    #[test]
    fn unsupported_or_truncated_dwarf_preserves_known_function_only() {
        let mut bytes = line_fixture(false);
        for offset in [0x344, 0x340] {
            bytes[offset] = 0xff;
            let resolved = parse(&bytes).unwrap().resolve(query()).unwrap().unwrap();
            assert_eq!(resolved.name, "hot_fn");
            assert_eq!(resolved.source_hint, None);
            bytes = line_fixture(false);
        }
    }

    #[test]
    fn no_guess_for_stripped_or_ambiguous_functions() {
        let mut bytes = fixture(183, 0x78);
        // A distinct overlapping symbol alias, not another evidence source
        // pointing to exactly the same declaration.
        b_add_alias(&mut bytes);
        assert_eq!(parse(&bytes).unwrap().resolve(query()), Ok(None));
        u32_at(&mut bytes, 0x484, 1);
        assert_eq!(parse(&bytes).unwrap().resolve(query()), Ok(None));
    }

    fn b_add_alias(bytes: &mut [u8]) {
        u64_at(bytes, 0x4a0, 72);
        let symbol = bytes[0x278..0x290].to_vec();
        bytes[0x290..0x2a8].copy_from_slice(&symbol);
        u32_at(bytes, 0x290, 16);
        bytes[0x310..0x315].copy_from_slice(b"alias");
    }

    #[test]
    fn conflicts_bad_ranges_truncated_input_and_missing_ids_fail_closed() {
        let mut bytes = fixture(183, 0x78);
        let mut conflicting = bytes[0x200..0x214].to_vec();
        conflicting[19] = 0xa2;
        bytes[0x220..0x234].copy_from_slice(&conflicting);
        u64_at(&mut bytes, 0x518, 0x220);
        assert_eq!(parse(&bytes).err(), Some(NativeSymbolError::InvalidElf));
        u32_at(&mut bytes, 120, 0);
        u32_at(&mut bytes, 0x504, 0);
        assert_eq!(parse(&bytes).err(), Some(NativeSymbolError::MissingBuildId));
        let bytes = fixture(183, 0x78);
        for end in 0..bytes.len() {
            assert!(
                parse(&bytes[..end]).is_err(),
                "accepted truncated ELF length {end}"
            );
        }
    }

    #[test]
    fn abi_header_is_independent_of_platform_and_filename() {
        assert_eq!(
            ElfAbi::from_elf_header(&fixture(183, 0x78)[..20]),
            Some(ElfAbi::Arm64)
        );
        let mut ieee = fixture(183, 0x78);
        ieee[5] = 2;
        assert_eq!(ElfAbi::from_elf_header(&ieee), None);
        assert_eq!(ElfAbi::from_android_abi("arm64"), None);
        assert_eq!(ElfAbi::from_android_abi("x86_64"), Some(ElfAbi::X86_64));
    }

    #[test]
    fn explicit_regular_file_hashes_the_same_bytes_as_are_parsed() {
        let dir = aps_platform::TempWorkspace::create(&std::env::temp_dir()).unwrap();
        let file = dir.path().join("explicitly-selected.bin");
        let bytes = fixture(183, 0x78);
        std::fs::write(&file, &bytes).unwrap();
        let cancel = CancellationToken::new();
        let symbol_file = NativeSymbolFile::open(&file, &cancel).unwrap();
        assert_eq!(
            symbol_file.digest(),
            SourceDigest::hash_file(&file, FILE_LIMIT as u64).unwrap()
        );
        assert_eq!(symbol_file.byte_len(), bytes.len() as u64);
        cancel.cancel();
        assert_eq!(
            NativeSymbolFile::open(&file, &cancel).err(),
            Some(NativeSymbolError::Cancelled)
        );
        #[cfg(unix)]
        {
            let symlink = dir.path().join("symlink");
            std::os::unix::fs::symlink(&file, &symlink).unwrap();
            assert_eq!(
                NativeSymbolFile::open(&symlink, &CancellationToken::new()).err(),
                Some(NativeSymbolError::InvalidFile)
            );
        }
    }

    #[test]
    #[ignore = "requires an LLVM-built Android ELF and independently measured coordinates"]
    fn resolves_llvm_built_android_elf() {
        let input = |key| std::env::var(format!("APS_TEST_NATIVE_SYMBOLS_{key}")).unwrap();
        let read_hex = |key| u64::from_str_radix(input(key).trim_start_matches("0x"), 16).unwrap();
        let cancel = CancellationToken::new();
        let elf = NativeSymbolFile::open(Path::new(&input("ELF")), &cancel).unwrap();
        let symbol = elf
            .resolve(NativeFrameAddress {
                build_id: &input("BUILD_ID"),
                abi: ElfAbi::from_android_abi(&input("ABI")).unwrap(),
                rel_pc: read_hex("REL_PC"),
                mapping_start_offset: 0,
                mapping_exact_offset: 0,
                mapping_load_bias: read_hex("LOAD_BIAS"),
            })
            .unwrap()
            .unwrap();
        assert_eq!(symbol.name, input("SYMBOL"));
        assert_eq!(symbol.address, read_hex("ADDRESS"));
        if let Ok(line) = std::env::var("APS_TEST_NATIVE_SYMBOLS_LINE") {
            let hint = symbol.source_hint.expect("missing DWARF line candidate");
            assert_eq!(hint.line, line.parse::<u32>().unwrap());
            assert!(hint.compiler_path.ends_with(&input("FILE_SUFFIX")));
        }
    }
}
