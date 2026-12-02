//! A bounded DWARF 4 line-program reader for linked little-endian Android ELF.
//! Debug paths are untrusted display strings. They never become filesystem paths.
use super::{NativeSourceHint, Segment};
use aps_platform::CancellationToken;
use std::{collections::HashSet, sync::Arc};

const BYTE_LIMIT: usize = 8 * 1024 * 1024;
const ROW_LIMIT: usize = 200_000;
const FILE_LIMIT: usize = 8192;
const PATH_LIMIT: usize = 1024;
const PATH_BUDGET: usize = 4 * 1024 * 1024;

#[derive(Clone, Default)]
pub(super) struct Lines {
    rows: Vec<Range>,
    max_end: Vec<u64>,
    ambiguous_paths: HashSet<Arc<str>>,
}

#[derive(Clone)]
struct Range {
    start: u64,
    end: u64,
    location: Option<Location>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Location {
    file: Arc<str>,
    line: u32,
}

impl Lines {
    pub(super) fn parse(
        mut bytes: &[u8],
        address_width: usize,
        segments: &[Segment],
        cancel: &CancellationToken,
    ) -> Option<Self> {
        if bytes.len() > BYTE_LIMIT || segments.len() > 16 {
            return None;
        }
        let mut rows = Vec::new();
        let mut path_bytes = 0usize;
        let mut seen_paths = HashSet::new();
        let mut ambiguous_paths = HashSet::new();
        while !bytes.is_empty() {
            if cancel.is_cancelled() {
                return None;
            }
            // DWARF32 unit lengths only. Reject padding, reserved encodings
            // and unsupported units rather than silently omitting ambiguity.
            let length = uint(&mut bytes, 4)?;
            if length >= 0xfffffff0 {
                return None;
            }
            let mut unit = take(&mut bytes, length as usize)?;
            let files = parse_unit(
                &mut unit,
                address_width,
                segments,
                &mut rows,
                &mut path_bytes,
                cancel,
            )?;
            // DWARF4 line programs need not contain the compilation directory.
            // Do not let repeated entries share a path-only exact binding.
            for path in files.into_iter().flatten() {
                if !seen_paths.insert(Arc::clone(&path)) {
                    ambiguous_paths.insert(path);
                }
            }
        }
        rows.sort_unstable_by_key(|row| (row.start, row.end));
        let max_end = rows
            .iter()
            .scan(0, |max, row| {
                *max = (*max).max(row.end);
                Some(*max)
            })
            .collect();
        Some(Self {
            rows,
            max_end,
            ambiguous_paths,
        })
    }

    pub(super) fn resolve(&self, address: u64) -> Option<NativeSourceHint> {
        let first = self.max_end.partition_point(|end| *end <= address);
        let last = self.rows.partition_point(|row| row.start <= address);
        // Refuse very dense overlaps rather than scanning arbitrarily many
        // units for every frame in a captured stack.
        if last.checked_sub(first)? > 64 {
            return None;
        }
        let mut hits = self.rows[first..last]
            .iter()
            .filter(|row| address < row.end);
        let location = hits.next()?.location.as_ref()?;
        if hits.any(|row| row.location.as_ref() != Some(location)) {
            return None;
        }
        Some(NativeSourceHint {
            compiler_path: Arc::clone(&location.file),
            line: location.line,
            unique_file_key: !self.ambiguous_paths.contains(&location.file),
        })
    }
}

fn parse_unit(
    unit: &mut &[u8],
    address_width: usize,
    segments: &[Segment],
    ranges: &mut Vec<Range>,
    path_bytes: &mut usize,
    cancel: &CancellationToken,
) -> Option<Vec<Option<Arc<str>>>> {
    if uint(unit, 2)? != 4 {
        return None;
    }
    let header_size = uint(unit, 4)? as usize;
    let mut header = take(unit, header_size)?;
    let minimum = u64::from(byte(&mut header)?);
    let max_ops = byte(&mut header)?;
    let default_statement = byte(&mut header)?;
    let line_base = i64::from(byte(&mut header)? as i8);
    let line_range = byte(&mut header)?;
    let opcode_base = byte(&mut header)?;
    // Linked scalar ELF only; VLIW op-index semantics are unsupported.
    if minimum == 0 || max_ops != 1 || default_statement > 1 || line_range == 0 || opcode_base < 13
    {
        return None;
    }
    let operand_counts = take(&mut header, usize::from(opcode_base - 1))?;
    if operand_counts.get(..12)? != [0, 1, 1, 1, 1, 0, 0, 0, 1, 0, 0, 1] {
        return None;
    }
    let mut directories = Vec::new();
    loop {
        let directory = cstr(&mut header)?;
        if directory.is_empty() {
            break;
        }
        if directories.len() == FILE_LIMIT {
            return None;
        }
        directories.push(directory);
    }
    let mut files = Vec::new();
    while add_file(&mut header, &directories, &mut files, path_bytes)? {}
    if !header.is_empty() {
        return None;
    }

    let mut address = 0u64;
    let mut file_index = 1u64;
    let mut line = 1i64;
    let mut previous: Option<Range> = None;
    let mut sequence_open = false;
    let mut steps = 0usize;
    while !unit.is_empty() {
        steps += 1;
        if steps.is_multiple_of(1024) && cancel.is_cancelled() {
            return None;
        }
        let opcode = byte(unit)?;
        let mut advance = 0;
        let mut emit = false;
        let mut end_sequence = false;
        match opcode {
            0 => {
                let length = usize::try_from(uleb(unit)?).ok()?;
                let mut arguments = take(unit, length)?;
                match byte(&mut arguments)? {
                    1 => {
                        emit = true;
                        end_sequence = true;
                    }
                    2 => {
                        let next = uint(&mut arguments, address_width)?;
                        if previous.as_ref().is_some_and(|row| next < row.start) {
                            return None;
                        }
                        // Reject a discontinuous set_address inside a sequence:
                        // the earlier row must not bridge an unknown interval.
                        if previous.is_some() && next != address {
                            return None;
                        }
                        address = next;
                        sequence_open = true;
                    }
                    3 => {
                        if !add_file(&mut arguments, &directories, &mut files, path_bytes)? {
                            return None;
                        }
                    }
                    4 => {
                        uleb(&mut arguments)?;
                    }
                    _ => return None,
                }
                if !arguments.is_empty() {
                    return None;
                }
            }
            1 => emit = true,
            2 => advance = uleb(unit)?,
            3 => line = line.checked_add(sleb(unit)?)?,
            4 => file_index = uleb(unit)?,
            5 | 12 => {
                uleb(unit)?;
            }
            6 | 7 | 10 | 11 => {}
            8 => advance = u64::from((255 - opcode_base) / line_range),
            9 => address = address.checked_add(uint(unit, 2)?)?,
            opcode if opcode >= opcode_base => {
                let adjusted = opcode - opcode_base;
                advance = u64::from(adjusted / line_range);
                line = line.checked_add(line_base + i64::from(adjusted % line_range))?;
                emit = true;
            }
            _ => return None,
        }
        address = address.checked_add(advance.checked_mul(minimum)?)?;
        if !emit {
            continue;
        }
        let location = if end_sequence {
            None
        } else {
            file_index
                .checked_sub(1)
                .and_then(|index| usize::try_from(index).ok())
                .and_then(|index| files.get(index))
                .and_then(Option::as_ref)
                .zip(u32::try_from(line).ok().filter(|line| *line > 0))
                .map(|(file, line)| Location {
                    file: Arc::clone(file),
                    line,
                })
        };
        let mut next = Range {
            start: address,
            end: address,
            location,
        };
        if let Some(mut old) = previous.take() {
            if address < old.start {
                return None;
            }
            if address == old.start {
                // Contradictory rows at the same address don't have a unique
                // source hint. Preserve the ambiguity through the next range.
                if next.location != old.location {
                    next.location = None;
                }
            } else {
                old.end = address;
                // Code eliminated by the linker or an unsupported range
                // cannot lend a location to executable bytes.
                if segments.iter().any(|segment| {
                    old.start >= segment.address
                        && segment
                            .address
                            .checked_add(segment.length)
                            .is_some_and(|end| old.end <= end)
                }) {
                    if ranges.len() == ROW_LIMIT {
                        return None;
                    }
                    ranges.push(old);
                }
            }
        }
        if end_sequence {
            address = 0;
            file_index = 1;
            line = 1;
            sequence_open = false;
        } else {
            previous = Some(next);
            sequence_open = true;
        }
    }
    (!sequence_open && previous.is_none()).then_some(files)
}

/// Returns false only for the file table terminator.
fn add_file(
    input: &mut &[u8],
    dirs: &[&str],
    files: &mut Vec<Option<Arc<str>>>,
    path_bytes: &mut usize,
) -> Option<bool> {
    let name = cstr(input)?;
    if name.is_empty() {
        return Some(false);
    }
    if files.len() == FILE_LIMIT {
        return None;
    }
    let directory = usize::try_from(uleb(input)?).ok()?;
    uleb(input)?;
    uleb(input)?;
    let directory = if directory == 0 {
        ""
    } else {
        dirs.get(directory - 1)?
    };
    let path = if directory.is_empty() || name.starts_with('/') {
        name.to_owned()
    } else {
        format!("{directory}/{name}")
    };
    *path_bytes = path_bytes.checked_add(path.len())?;
    if *path_bytes > PATH_BUDGET {
        return None;
    }
    // Do not pass paths with terminal escapes, bidi control, or misleading
    // newline/tab characters to the desktop. No decoding or normalization.
    files.push(
        (path.len() <= PATH_LIMIT && path.bytes().all(|byte| (0x20..=0x7e).contains(&byte)))
            .then(|| Arc::from(path)),
    );
    Some(true)
}

fn take<'a>(input: &mut &'a [u8], len: usize) -> Option<&'a [u8]> {
    let (value, tail) = input.split_at_checked(len)?;
    *input = tail;
    Some(value)
}

fn byte(input: &mut &[u8]) -> Option<u8> {
    Some(take(input, 1)?[0])
}

fn uint(input: &mut &[u8], width: usize) -> Option<u64> {
    let mut value = [0; 8];
    value.get_mut(..width)?.copy_from_slice(take(input, width)?);
    Some(u64::from_le_bytes(value))
}

fn cstr<'a>(input: &mut &'a [u8]) -> Option<&'a str> {
    let end = input
        .iter()
        .take(PATH_LIMIT + 1)
        .position(|&byte| byte == 0)?;
    std::str::from_utf8(&take(input, end + 1)?[..end]).ok()
}

fn uleb(input: &mut &[u8]) -> Option<u64> {
    let mut value = 0;
    for shift in (0..64).step_by(7) {
        let next = byte(input)?;
        if shift == 63 && next > 1 {
            return None;
        }
        value |= u64::from(next & 0x7f) << shift;
        if next < 128 {
            return Some(value);
        }
    }
    None
}

fn sleb(input: &mut &[u8]) -> Option<i64> {
    let mut value = 0;
    for shift in (0..64).step_by(7) {
        let next = byte(input)?;
        if shift == 63 && !matches!(next, 0 | 0x7f) {
            return None;
        }
        value |= u64::from(next & 0x7f) << shift;
        if next < 128 {
            if next & 0x40 != 0 && shift < 57 {
                value |= u64::MAX << (shift + 7);
            }
            return Some(value as i64);
        }
    }
    None
}
