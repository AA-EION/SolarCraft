// SPDX-License-Identifier: GPL-3.0-or-later
//! Binary DXF to ASCII group/value pairs (INT-004). The layout follows the public DXF reference
//! ("Binary DXF Files"): a 22-byte sentinel, then group codes of one byte (R12 and older, 255
//! escapes a two-byte code) or two bytes little-endian (R13 and newer), each followed by a value
//! whose type the group code range fixes: 16, 32 or 64-bit integers, doubles, one-byte booleans,
//! length-prefixed binary chunks and zero-terminated strings.

pub(super) const SENTINEL: &[u8; 22] = b"AutoCAD Binary DXF\r\n\x1a\0";

enum Ty { Str, I16, I32, I64, F64, Bool, Chunk }

fn ty(code: u16) -> Ty {
    match code {
        310..=319 | 1004 => Ty::Chunk,
        290..=299 => Ty::Bool,
        60..=79 | 170..=179 | 270..=289 | 370..=389 | 400..=409 | 1060..=1070 => Ty::I16,
        90..=99 | 420..=429 | 440..=459 | 1071 => Ty::I32,
        160..=169 => Ty::I64,
        10..=59 | 110..=149 | 210..=239 | 460..=469 | 1010..=1059 => Ty::F64,
        _ => Ty::Str,
    }
}

/// Text of a string value: UTF-8 when valid (R2007 and newer), otherwise Windows-1252 read as Latin-1.
fn text(bytes: &[u8]) -> String {
    std::str::from_utf8(bytes).map_or_else(|_| bytes.iter().map(|&b| b as char).collect(), str::to_string)
}

/// Convert a binary DXF file to the ASCII tag layout the reader parses.
pub(super) fn to_ascii(bytes: &[u8]) -> Result<String, String> {
    let data = bytes.strip_prefix(SENTINEL.as_slice()).ok_or("not a binary DXF file")?;
    // The first tag is always (0, "SECTION"): a zero byte followed by 'S' means one-byte codes.
    let short = data.get(1) == Some(&b'S');
    let mut out = String::with_capacity(data.len() * 2);
    let mut i = 0usize;
    fn take<'d>(data: &'d [u8], i: &mut usize, n: usize) -> Result<&'d [u8], String> {
        let s = data.get(*i..*i + n).ok_or_else(|| format!("binary DXF ends inside a value at byte {}", *i + 22))?;
        *i += n;
        Ok(s)
    }
    let take = |i: &mut usize, n: usize| take(data, i, n);
    while i < data.len() {
        let code = if short {
            let c = take(&mut i, 1)?[0];
            if c == 255 { let b = take(&mut i, 2)?; u16::from_le_bytes([b[0], b[1]]) } else { u16::from(c) }
        } else {
            let b = take(&mut i, 2)?;
            u16::from_le_bytes([b[0], b[1]])
        };
        let value = match ty(code) {
            Ty::I16 => { let b = take(&mut i, 2)?; i16::from_le_bytes([b[0], b[1]]).to_string() }
            Ty::I32 => { let b = take(&mut i, 4)?; i32::from_le_bytes(b.try_into().unwrap()).to_string() }
            Ty::I64 => { let b = take(&mut i, 8)?; i64::from_le_bytes(b.try_into().unwrap()).to_string() }
            Ty::F64 => {
                let v = f64::from_le_bytes(take(&mut i, 8)?.try_into().unwrap());
                if !v.is_finite() { return Err(format!("binary DXF has a non-finite number for group {code}")); }
                format!("{v:?}")
            }
            Ty::Bool => take(&mut i, 1)?[0].to_string(),
            Ty::Chunk => { let n = take(&mut i, 1)?[0] as usize; take(&mut i, n)?.iter().map(|b| format!("{b:02X}")).collect() }
            Ty::Str => {
                let end = data[i..].iter().position(|&b| b == 0).ok_or("binary DXF ends inside a string")?;
                let s = text(&data[i..i + end]);
                i += end + 1;
                s.replace(['\r', '\n'], " ")
            }
        };
        out.push_str(&format!("{code:>3}\n{value}\n"));
        if code == 0 && value == "EOF" { break; }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Encode ASCII tags as binary DXF with the same type table (two-byte or one-byte codes).
    pub(crate) fn encode(ascii: &str, short: bool) -> Vec<u8> {
        let mut out = SENTINEL.to_vec();
        let lines: Vec<&str> = ascii.lines().collect();
        for pair in lines.chunks(2) {
            let code: u16 = pair[0].trim().parse().unwrap();
            let v = pair[1].trim();
            if short { if code < 255 { out.push(code as u8); } else { out.push(255); out.extend(code.to_le_bytes()); } } else { out.extend(code.to_le_bytes()); }
            match ty(code) {
                Ty::I16 => out.extend(v.parse::<i16>().unwrap().to_le_bytes()),
                Ty::I32 => out.extend(v.parse::<i32>().unwrap().to_le_bytes()),
                Ty::I64 => out.extend(v.parse::<i64>().unwrap().to_le_bytes()),
                Ty::F64 => out.extend(v.parse::<f64>().unwrap().to_le_bytes()),
                Ty::Bool => out.push(v.parse::<u8>().unwrap()),
                Ty::Chunk => { let b: Vec<u8> = (0..v.len()).step_by(2).map(|k| u8::from_str_radix(&v[k..k + 2], 16).unwrap()).collect(); out.push(b.len() as u8); out.extend(b); }
                Ty::Str => { out.extend(v.as_bytes()); out.push(0); }
            }
        }
        out
    }

    #[test]
    fn round_trips_every_value_type_with_both_code_widths() {
        let ascii = "  0\nSECTION\n  2\nENTITIES\n  0\nLINE\n  8\nWände\n 10\n1.5\n 20\n-2.25\n 70\n-3\n 90\n70000\n160\n123456789012\n290\n1\n310\n00FF10\n1071\n-5\n  0\nENDSEC\n  0\nEOF\n";
        for short in [false, true] {
            let back = to_ascii(&encode(ascii, short)).unwrap();
            fn norm(s: &str) -> Vec<&str> { s.lines().map(str::trim).collect() }
            assert_eq!(norm(&back), norm(ascii), "short codes: {short}");
        }
        assert!(to_ascii(b"AutoCAD Binary DXF\r\n\x1a\0\0\0SECT").is_err(), "truncated string");
        assert!(to_ascii(b"not binary").is_err());
    }
}
