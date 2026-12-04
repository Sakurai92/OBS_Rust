//! CEA-608 captions carried in H.264 / HEVC SEI (CEA-708 cc_data), as
//! libobs' obs_output_output_caption_text2 does with libcaption:
//! a pop-on caption built from text, cleared again after its duration.

/// Odd parity in bit 7 (CEA-608 bytes).
fn parity(b: u8) -> u8 {
    let b = b & 0x7F;
    if b.count_ones() % 2 == 0 {
        b | 0x80
    } else {
        b
    }
}

fn pair(a: u8, b: u8) -> [u8; 2] {
    [parity(a), parity(b)]
}

/// Control codes are sent twice (redundancy), channel 1.
fn ctrl(out: &mut Vec<[u8; 2]>, a: u8, b: u8) {
    out.push(pair(a, b));
    out.push(pair(a, b));
}

/// Preamble address code: row 1..=15, column 0, white.
fn pac(row: u8) -> (u8, u8) {
    // (first byte, second byte base) for rows 1..15 (CEA-608 table 53)
    const ROWS: [(u8, u8); 15] = [
        (0x11, 0x40),
        (0x11, 0x60),
        (0x12, 0x40),
        (0x12, 0x60),
        (0x15, 0x40),
        (0x15, 0x60),
        (0x16, 0x40),
        (0x16, 0x60),
        (0x17, 0x40),
        (0x17, 0x60),
        (0x10, 0x60),
        (0x13, 0x40),
        (0x13, 0x60),
        (0x14, 0x40),
        (0x14, 0x60),
    ];
    ROWS[(row.clamp(1, 15) - 1) as usize]
}

/// Basic North American character set; anything else becomes a space
/// (libcaption maps a few more through the extended sets).
fn basic(c: char) -> u8 {
    match c {
        'á' => 0x2A,
        'é' => 0x5C,
        'í' => 0x5E,
        'ó' => 0x5F,
        'ú' => 0x60,
        'ç' => 0x7B,
        '÷' => 0x7C,
        'Ñ' => 0x7D,
        'ñ' => 0x7E,
        '*' | '\\' | '^' | '_' | '`' | '{' | '|' | '}' | '~' => 0x20,
        c if (' '..='\x7F').contains(&c) => c as u8,
        _ => 0x20,
    }
}

/// Wrap text to at most 4 rows of 32 columns.
pub fn wrap(text: &str) -> Vec<String> {
    let mut rows: Vec<String> = Vec::new();
    for para in text.lines() {
        let mut cur = String::new();
        for w in para.split_whitespace() {
            let w: String = w.chars().take(32).collect();
            if !cur.is_empty() && cur.chars().count() + 1 + w.chars().count() > 32 {
                rows.push(std::mem::take(&mut cur));
            }
            if !cur.is_empty() {
                cur.push(' ');
            }
            cur.push_str(&w);
        }
        rows.push(cur);
    }
    let n = rows.len();
    if n > 4 {
        rows.drain(..n - 4);
    }
    rows
}

/// cc byte pairs that load `text` off screen and flip it on (pop-on).
pub fn popon(text: &str) -> Vec<[u8; 2]> {
    let mut out = Vec::new();
    ctrl(&mut out, 0x14, 0x20); // RCL resume caption loading
    ctrl(&mut out, 0x14, 0x2E); // ENM erase non-displayed memory
    let rows = wrap(text);
    let first = 16 - rows.len() as u8;
    for (i, r) in rows.iter().enumerate() {
        let (a, b) = pac(first + i as u8);
        ctrl(&mut out, a, b);
        let bytes: Vec<u8> = r.chars().map(basic).collect();
        for c in bytes.chunks(2) {
            out.push(pair(c[0], *c.get(1).unwrap_or(&0)));
        }
    }
    ctrl(&mut out, 0x14, 0x2F); // EOC end of caption (flip memories)
    out
}

/// Erase displayed memory (clears the caption).
pub fn clear() -> Vec<[u8; 2]> {
    let mut out = Vec::new();
    ctrl(&mut out, 0x14, 0x2C);
    out
}

/// SEI payload: user_data_registered_itu_t_t35 with ATSC A/53 cc_data.
fn t35(pairs: &[[u8; 2]]) -> Vec<u8> {
    let mut p = vec![0xB5, 0x00, 0x31, b'G', b'A', b'9', b'4', 0x03];
    p.push(0x40 | pairs.len() as u8); // process_cc_data_flag | cc_count
    p.push(0xFF); // em_data
    for c in pairs {
        p.extend_from_slice(&[0xFC, c[0], c[1]]); // marker, cc_valid, NTSC field 1
    }
    p.push(0xFF); // marker_bits
    p
}

fn emulation_prevention(rbsp: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(rbsp.len() + 8);
    let mut zeros = 0;
    for &b in rbsp {
        if zeros >= 2 && b <= 3 {
            out.push(3);
            zeros = 0;
        }
        out.push(b);
        zeros = if b == 0 { zeros + 1 } else { 0 };
    }
    out
}

/// Annex-B SEI NAL units (start code included), 31 pairs per message.
pub fn sei_nals(pairs: &[[u8; 2]], hevc: bool) -> Vec<u8> {
    let mut out = Vec::new();
    for chunk in pairs.chunks(31) {
        let payload = t35(chunk);
        let mut rbsp = Vec::new();
        rbsp.push(4); // payloadType: user_data_registered_itu_t_t35
        let mut n = payload.len();
        while n >= 255 {
            rbsp.push(255);
            n -= 255;
        }
        rbsp.push(n as u8);
        rbsp.extend_from_slice(&payload);
        rbsp.push(0x80); // rbsp_trailing_bits
        out.extend_from_slice(&[0, 0, 0, 1]);
        if hevc {
            out.extend_from_slice(&[39 << 1, 1]); // PREFIX_SEI, layer 0, tid 1
        } else {
            out.push(0x06);
        }
        out.extend_from_slice(&emulation_prevention(&rbsp));
    }
    out
}

/// Put SEI NALs in front of the first slice of an Annex-B access unit
/// (after AUD / parameter sets, as the bitstream order requires).
pub fn insert_sei(annexb: &[u8], sei: &[u8], hevc: bool) -> Vec<u8> {
    let mut i = 0;
    let mut at = annexb.len();
    while i + 3 < annexb.len() {
        let sc = if annexb[i..].starts_with(&[0, 0, 0, 1]) {
            4
        } else if annexb[i..].starts_with(&[0, 0, 1]) {
            3
        } else {
            i += 1;
            continue;
        };
        let h = annexb[i + sc];
        let vcl = if hevc {
            (h >> 1) & 0x3F < 32
        } else {
            matches!(h & 0x1F, 1..=5)
        };
        if vcl {
            at = i;
            break;
        }
        i += sc;
    }
    let mut out = Vec::with_capacity(annexb.len() + sei.len());
    out.extend_from_slice(&annexb[..at]);
    out.extend_from_slice(sei);
    out.extend_from_slice(&annexb[at..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn popon_and_sei() {
        assert_eq!(parity(0x14), 0x94);
        assert_eq!(parity(0x20), 0x20);
        let p = popon("Hello world");
        assert_eq!(p[0], [0x94, 0x20]);
        assert_eq!(*p.last().unwrap(), [0x94, 0x2F]);
        // PAC row 15
        assert!(p.contains(&pair(0x14, 0x60)));
        assert!(p.contains(&pair(b'H', b'e')));
        let rows = wrap("aaaa bbbb cccc dddd eeee ffff gggg hhhh iiii");
        assert!(rows.iter().all(|r| r.chars().count() <= 32));
        assert_eq!(rows.len(), 2);
        let nal = sei_nals(&p, false);
        assert_eq!(&nal[..5], &[0, 0, 0, 1, 6]);
        assert_eq!(nal[5], 4);
        assert!(nal.windows(4).any(|w| w == b"GA94"));
        assert_eq!(*nal.last().unwrap(), 0x80);
        assert_eq!(
            emulation_prevention(&[0, 0, 1, 0, 0, 0]),
            vec![0, 0, 3, 1, 0, 0, 3, 0]
        );
        assert_eq!(&sei_nals(&clear(), true)[4..6], &[78, 1]);
        let au = [0, 0, 0, 1, 9, 0xF0, 0, 0, 0, 1, 0x67, 1, 0, 0, 1, 0x65, 2];
        let o = insert_sei(&au, &[0, 0, 0, 1, 6, 0x80], false);
        assert_eq!(
            o,
            [0, 0, 0, 1, 9, 0xF0, 0, 0, 0, 1, 0x67, 1, 0, 0, 0, 1, 6, 0x80, 0, 0, 1, 0x65, 2]
        );
    }
}
