// SPDX-License-Identifier: GPL-3.0-only
//! UEFI 2.10 §33.3.6 string packages and Unicode Technical Standard #6.

use super::{INVALID, MAX_INPUT, Result, number, word};

const MAX_TEXT: usize = 65_536;
const MAX_IDS: usize = u16::MAX as usize + 1;
const LIMIT: &str = "HII string limit";
const DEFAULT_WINDOWS: [u32; 16] = [
    0x0000, 0x0080, 0x0100, 0x0300, 0x2000, 0x2080, 0x2100, 0x3000, 0x0080, 0x00c0, 0x0400, 0x0600,
    0x0900, 0x3040, 0x30a0, 0xff00,
];

struct Input<'a>(&'a [u8]);

impl<'a> Input<'a> {
    fn take(&mut self, size: usize) -> Result<&'a [u8]> {
        let (part, rest) = self.0.split_at_checked(size).ok_or(INVALID)?;
        self.0 = rest;
        Ok(part)
    }

    fn byte(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    fn le16(&mut self) -> Result<u16> {
        word(self.take(2)?, 0)
    }

    fn be16(&mut self) -> Result<u16> {
        Ok(self.le16()?.swap_bytes())
    }
}

fn window_offset(index: u8) -> Result<u32> {
    const SPECIAL: [u32; 7] = [0x00c0, 0x0250, 0x0370, 0x0530, 0x3040, 0x30a0, 0xff60];
    match index {
        1..=0x67 => Ok(u32::from(index) * 128),
        0x68..=0xa7 => Ok(u32::from(index) * 128 + 0xac00),
        0xf9..=0xff => Ok(SPECIAL[usize::from(index - 0xf9)]),
        _ => Err(INVALID.into()),
    }
}

// Each compressed string starts with a fresh set of package windows.
// The first eight are static, the last eight may be redefined by the stream.
struct Scsu {
    windows: [u32; 16],
    current: usize,
    unicode: bool,
}

impl Scsu {
    fn next(&mut self, input: &mut Input<'_>) -> Result<u32> {
        loop {
            let byte = input.byte()?;
            match (self.unicode, byte) {
                (false, 0 | 9 | 10 | 13 | 0x20..=0x7e) => return Ok(u32::from(byte)),
                (false, 0x80..=0xff) => {
                    return Ok(self.windows[self.current] + u32::from(byte - 0x80));
                }
                (false, 1..=8) => {
                    // SQn quotes one static or dynamic character without changing windows.
                    let arg = input.byte()?;
                    let index = usize::from(byte - 1) + if arg < 0x80 { 0 } else { 8 };
                    return Ok(self.windows[index] + u32::from(arg & 0x7f));
                }
                (false, 0x0b) | (true, 0xf1) => {
                    let arg = input.be16()?;
                    self.current = 8 + usize::from(arg >> 13);
                    self.windows[self.current] = 0x10000 + 128 * u32::from(arg & 0x1fff);
                    self.unicode = false;
                }
                (false, 0x0c) | (true, 0xf2) => return Err(INVALID.into()),
                (false, 0x0e) | (true, 0xf0) => return Ok(u32::from(input.be16()?)),
                (false, 0x0f) => self.unicode = true,
                (false, 0x10..=0x17) | (true, 0xe0..=0xe7) => {
                    self.current = 8 + usize::from(byte & 7);
                    self.unicode = false;
                }
                (false, 0x18..=0x1f) | (true, 0xe8..=0xef) => {
                    self.current = 8 + usize::from(byte & 7);
                    self.windows[self.current] = window_offset(input.byte()?)?;
                    self.unicode = false;
                }
                // UEFI font and style selections have no text in the plain IFR view.
                (false, 0x7f) => match input.byte()? {
                    0 | 1 => {
                        input.byte()?;
                    }
                    0x20..=0x2b => {}
                    _ => return Err(INVALID.into()),
                },
                (true, _) => return Ok(u32::from(u16::from_be_bytes([byte, input.byte()?]))),
            }
        }
    }
}

fn text(input: &mut Input<'_>, windows: Option<[u32; 16]>) -> Result<String> {
    let mut scsu = windows.map(|windows| Scsu {
        windows,
        current: 8,
        unicode: false,
    });
    let mut units = Vec::new();
    loop {
        let code = match &mut scsu {
            Some(decoder) => decoder.next(input)?,
            None => u32::from(input.le16()?),
        };
        match code {
            0 => break,
            0xf620..=0xf62b | 0xf700..=0xf8ff => continue,
            0xf000..=0xfcff => return Err(INVALID.into()),
            1..=0xffff => units.push(code as u16),
            _ => {
                let c = char::from_u32(code).ok_or(INVALID)?;
                units.extend_from_slice(c.encode_utf16(&mut [0; 2]));
            }
        }
        if units.len() > MAX_TEXT {
            return Err(LIMIT.into());
        }
    }
    let s = String::from_utf16(&units).map_err(|_| INVALID)?;
    if s.len() > MAX_TEXT {
        return Err(LIMIT.into());
    }
    Ok(s)
}

fn extension(input: &mut Input<'_>, tag: u8) -> Result<()> {
    let subtype = input.byte()?;
    let width = 1 << (tag - 0x30);
    let size = number(input.take(width)?, 0, width)? as usize;
    let body = input.take(size.checked_sub(width + 2).ok_or(INVALID)?)?;
    if subtype == 0x40 {
        // EFI_HII_SIBT_FONT is an EXT2 record with a UCS-2 font family name.
        if tag != 0x31 {
            return Err(INVALID.into());
        }
        let mut font = Input(body);
        font.take(7)?; // FontId, FontSize, FontStyle
        text(&mut font, None)?;
        if !font.0.is_empty() {
            return Err(INVALID.into());
        }
    }
    Ok(())
}

pub(super) fn strings(pkg: &[u8]) -> Result<Vec<String>> {
    let header = number(pkg, 4, 4)? as usize;
    let start = number(pkg, 8, 4)? as usize;
    if pkg.len() > MAX_INPUT
        || header < 47
        || header > start
        || start >= pkg.len()
        || !pkg[46..header].contains(&0)
    {
        return Err("Invalid HII string header".into());
    }

    let mut windows = [0; 16];
    for (i, base) in windows.iter_mut().enumerate() {
        *base = u32::from(word(pkg, 12 + i * 2)?);
    }
    if windows == [0; 16] {
        windows = DEFAULT_WINDOWS;
    }

    let mut input = Input(&pkg[start..]);
    // String ID 0 is reserved. A skipped ID is distinct from a valid empty string.
    let mut items: Vec<Option<String>> = vec![None];
    let mut budget = MAX_INPUT;
    loop {
        let tag = input.byte()?;
        match tag {
            0 => {
                return Ok(items
                    .into_iter()
                    .enumerate()
                    .map(|(id, s)| match (id, s) {
                        (0, _) => String::new(),
                        (_, Some(text)) => text,
                        (_, None) => format!("String #{id}"),
                    })
                    .collect());
            }
            0x10..=0x17 => {
                if tag & 1 != 0 {
                    input.byte()?; // FontIdentifier
                }
                let count = if tag & 2 != 0 {
                    usize::from(input.le16()?)
                } else {
                    1
                };
                if count > MAX_IDS - items.len() {
                    return Err(LIMIT.into());
                }
                let scsu = (tag & 4 == 0).then_some(windows);
                for _ in 0..count {
                    let s = text(&mut input, scsu)?;
                    budget = budget.checked_sub(s.len()).ok_or(LIMIT)?;
                    items.push(Some(s));
                }
            }
            0x20 => {
                if items.len() == MAX_IDS {
                    return Err(LIMIT.into());
                }
                let id = usize::from(input.le16()?);
                let prior = items.get(id).and_then(Option::as_ref).ok_or(INVALID)?;
                budget = budget.checked_sub(prior.len()).ok_or(LIMIT)?;
                items.push(Some(prior.clone()));
            }
            0x21 | 0x22 => {
                let count = if tag == 0x21 {
                    usize::from(input.le16()?)
                } else {
                    usize::from(input.byte()?)
                };
                if count > MAX_IDS - items.len() {
                    return Err(LIMIT.into());
                }
                items.resize(items.len() + count, None);
            }
            0x30..=0x32 => extension(&mut input, tag)?,
            _ => return Err(format!("Unsupported HII string block 0x{tag:02X}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn package(body: &[u8]) -> Vec<u8> {
        let mut pkg = vec![0u8; 49];
        pkg[0..4].copy_from_slice(&((49 + body.len()) as u32).to_le_bytes());
        pkg[3] = 4;
        pkg[4] = 49;
        pkg[8] = 49;
        pkg[44] = 1;
        pkg[46..].copy_from_slice(b"en\0");
        pkg.extend_from_slice(body);
        pkg
    }

    #[test]
    fn quoted_characters_and_unicode_mode() {
        let pkg = package(&[
            0x10, b'A', 0xe9, 2, 0x21, 3, 0xb0, 0x0e, 0x4e, 0x2d, 0x0f, 0x65, 0x87, 0, 0x41, 0xf0,
            0xe1, 0, 0xe0, b'!', 0, 0,
        ]);
        assert_eq!(strings(&pkg).unwrap(), ["", "Aé¡а中文A\u{e100}!"]);
    }

    #[test]
    fn language_windows_reset_for_each_string() {
        let mut pkg = package(&[
            0x12, 2, 0, 2, 0x2d, 0x80, 0x18, 0xfd, 0x82, 0, 0x81, 0, 0x11, 7, 0x0f, 0xe9, 0xfe,
            0x82, 0x10, 0x82, 0, 0,
        ]);
        pkg[14..16].copy_from_slice(&0x4e00u16.to_le_bytes());
        pkg[28..30].copy_from_slice(&0x410u16.to_le_bytes());
        assert_eq!(strings(&pkg).unwrap(), ["", "中Аあ", "Б", "アВ"]);
        assert_eq!(window_offset(0x67).unwrap(), 0x3380);
        assert_eq!(window_offset(0x68).unwrap(), 0xe000);
        assert_eq!(window_offset(0xa7).unwrap(), 0xff80);
        assert_eq!(window_offset(0xff).unwrap(), 0xff60);
    }

    #[test]
    fn extended_windows_and_surrogate_pairs() {
        let pkg = package(&[
            0x13, 3, 2, 0, 0x0b, 0x41, 0xec, 0x80, 0x0f, 0xf1, 0x61, 0xec, 0x81, 0, 0x0e, 0xd8,
            0x3d, 0x0f, 0xde, 2, 0, 0, 0x14, 0x3d, 0xd8, 3, 0xde, 0, 0, 0,
        ]);
        assert_eq!(strings(&pkg).unwrap(), ["", "😀😁", "😂", "😃"]);
    }

    #[test]
    fn font_metadata_extensions_and_sparse_ids() {
        let pkg = package(&[
            0x30, 0x80, 4, 5, 0x31, 0x40, 15, 0, 9, 12, 0, 0, 0, 0, 0, b'X', 0, 0, 0, 0x10, 0x7f,
            0, 9, 0x7f, 1, 12, 0x7f, 0x20, b'A', 0x7f, 0x21, 1, 0x7f, 0, 0x32, 0x80, 7, 0, 0, 0,
            0x22, 0x15, 9, 0x20, 0xf6, b'B', 0, 0x21, 0xf6, 0, 0, 0x22, 1, 0x20, 2, 0, 0x21, 2, 0,
            0x16, 2, 0, b'C', 0, 0, 0, b'D', 0, 0, 0, 0x17, 9, 2, 0, b'E', 0, 0, 0, b'F', 0, 0, 0,
            0,
        ]);
        assert_eq!(
            strings(&pkg).unwrap(),
            [
                "",
                "A\u{7f}",
                "B",
                "String #3",
                "B",
                "String #5",
                "String #6",
                "C",
                "D",
                "E",
                "F"
            ]
        );
    }

    #[test]
    fn missing_and_empty_strings_are_distinct() {
        let pkg = package(&[0x22, 1, 0x14, 0, 0, 0]);
        assert_eq!(strings(&pkg).unwrap(), ["", "String #1", ""]);
    }

    #[test]
    fn invalid_control_data_and_truncated_strings() {
        let valid = package(&[0x13, 2, 2, 0, 0x0e, 0, 0x41, 0, 0x0f, 0x4e, 0x2d, 0, 0, 0]);
        assert_eq!(strings(&valid).unwrap(), ["", "A", "中"]);
        for n in 0..valid.len() {
            assert!(strings(&valid[..n]).is_err(), "prefix of {n} bytes");
        }
        for bytes in [
            &[0x10, 0x18, 0, 0, 0][..],
            &[0x10, 0x18, 0xa8, 0, 0],
            &[0x10, 0x0c, 0, 0],
            &[0x10, 0x0f, 0xf2, 0, 0, 0],
            &[0x10, 0x0e, 0xd8, 0, 0, 0],
            &[0x10, 0x0b, 2],
            &[0x14, 0, 0xf0, 0, 0, 0],
            &[0x14, 0, 0xdc, 0, 0, 0],
            &[0x14, 0x41, 0, 0],
            &[0x20, 0, 0, 0],
            &[0x20, 1, 0, 0],
            &[0x22, 1, 0x20, 1, 0, 0],
            &[0x21, 0xff, 0xff, 0x10, 0, 0],
            &[0x30, 0x80, 2, 0],
            &[0x31, 0x80, 3, 0, 0],
            &[0x31, 0x40, 4, 0, 0],
            &[0x32, 0x80, 0xff, 0xff, 0xff, 0xff, 0],
            &[0x99, 0],
        ] {
            assert!(strings(&package(bytes)).is_err(), "{bytes:02x?}");
        }
    }

    #[test]
    fn expansion_limits_apply_to_each_string_and_its_copies() {
        let mut body = vec![0x10];
        body.resize(MAX_TEXT + 1, b'x');
        body.extend_from_slice(&[0, 0]);
        assert!(strings(&package(&body)).is_ok());
        body.insert(1, b'x');
        assert!(strings(&package(&body)).is_err());
        body.remove(1);
        body.pop();
        for _ in 0..MAX_INPUT / MAX_TEXT {
            body.extend_from_slice(&[0x20, 1, 0]);
        }
        body.push(0);
        assert!(strings(&package(&body)).is_err());
    }
}
