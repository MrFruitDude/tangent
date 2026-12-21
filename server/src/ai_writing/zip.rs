//! Reading the zip files other tools export (DOC-16): the central directory, stored and
//! deflated entries (RFC 1951, written here so the server keeps its few dependencies). Sizes
//! are capped so a small archive can't unpack into gigabytes.

/// One file in an archive (folders are left out).
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub name: String,
    pub data: Vec<u8>,
}

/// Most entries read from one archive.
pub const MAX_ENTRIES: usize = 4_000;
/// Most bytes all entries may unpack to.
pub const MAX_TOTAL: usize = 200 << 20;

fn u16le(b: &[u8], at: usize) -> Option<usize> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?) as usize)
}

fn u32le(b: &[u8], at: usize) -> Option<usize> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?) as usize)
}

/// Whether the bytes start like a zip archive.
pub fn is_zip(b: &[u8]) -> bool {
    b.starts_with(b"PK\x03\x04") || b.starts_with(b"PK\x05\x06")
}

/// Every file in the archive, in directory order.
pub fn read(b: &[u8]) -> Result<Vec<Entry>, String> {
    // End of central directory: the last "PK\x05\x06" within the final 64 KB + 22 bytes.
    let min = b.len().saturating_sub(22 + 0xFFFF);
    let eocd = (min..b.len().saturating_sub(21)).rev().find(|&i| b[i..].starts_with(b"PK\x05\x06")).ok_or("not a zip archive")?;
    let count = u16le(b, eocd + 10).ok_or("damaged zip")?;
    let mut at = u32le(b, eocd + 16).ok_or("damaged zip")?;
    if count > MAX_ENTRIES {
        return Err(format!("the archive has more than {MAX_ENTRIES} files"));
    }
    let mut out = vec![];
    let mut total = 0usize;
    for _ in 0..count {
        if b.get(at..at + 4) != Some(b"PK\x01\x02") {
            return Err("damaged zip directory".into());
        }
        let flags = u16le(b, at + 8).ok_or("damaged zip")?;
        let method = u16le(b, at + 10).ok_or("damaged zip")?;
        let csize = u32le(b, at + 20).ok_or("damaged zip")?;
        let usize_ = u32le(b, at + 24).ok_or("damaged zip")?;
        let nlen = u16le(b, at + 28).ok_or("damaged zip")?;
        let elen = u16le(b, at + 30).ok_or("damaged zip")?;
        let clen = u16le(b, at + 32).ok_or("damaged zip")?;
        let local = u32le(b, at + 42).ok_or("damaged zip")?;
        let raw = b.get(at + 46..at + 46 + nlen).ok_or("damaged zip")?;
        // Bit 11: UTF-8 names. Older tools write CP437; ASCII reads the same either way.
        let name = if flags & 0x800 != 0 { String::from_utf8_lossy(raw).into_owned() } else { raw.iter().map(|&c| c as char).collect() };
        at += 46 + nlen + elen + clen;
        if name.ends_with('/') || name.starts_with("__MACOSX/") || name.rsplit('/').next().is_some_and(|f| f == ".DS_Store") {
            continue;
        }
        if flags & 1 != 0 {
            return Err(format!("“{name}” is encrypted"));
        }
        let lnlen = u16le(b, local + 26).ok_or("damaged zip")?;
        let lelen = u16le(b, local + 28).ok_or("damaged zip")?;
        let start = local + 30 + lnlen + lelen;
        let comp = b.get(start..start + csize).ok_or("damaged zip entry")?;
        total = total.saturating_add(usize_);
        if total > MAX_TOTAL {
            return Err("the archive unpacks to more than 200 MB".into());
        }
        let data = match method {
            0 => comp.to_vec(),
            8 => inflate(comp, usize_.max(1).min(MAX_TOTAL))?,
            m => return Err(format!("“{name}” uses compression method {m}, which Tangent can't read")),
        };
        out.push(Entry { name, data });
    }
    Ok(out)
}

// ---- inflate (RFC 1951) ----------------------------------------------------------------------

struct Bits<'a> {
    b: &'a [u8],
    pos: usize,
    bit: u32,
    bits: u32,
}

impl Bits<'_> {
    fn need(&mut self, n: u32) -> Result<u32, String> {
        while self.bits < n {
            let byte = *self.b.get(self.pos).ok_or("truncated deflate data")?;
            self.pos += 1;
            self.bit |= (byte as u32) << self.bits;
            self.bits += 8;
        }
        let v = self.bit & ((1u32 << n) - 1);
        self.bit >>= n;
        self.bits -= n;
        Ok(v)
    }
}

/// A canonical Huffman code: counts per length and symbols in code order.
struct Huff {
    counts: [u16; 16],
    symbols: Vec<u16>,
}

impl Huff {
    fn new(lengths: &[u8]) -> Huff {
        let mut counts = [0u16; 16];
        for &l in lengths {
            counts[l as usize] += 1;
        }
        counts[0] = 0;
        let mut offs = [0u16; 16];
        for i in 1..16 {
            offs[i] = offs[i - 1] + counts[i - 1];
        }
        let mut symbols = vec![0u16; lengths.len()];
        for (s, &l) in lengths.iter().enumerate() {
            if l != 0 {
                symbols[offs[l as usize] as usize] = s as u16;
                offs[l as usize] += 1;
            }
        }
        Huff { counts, symbols }
    }

    fn decode(&self, r: &mut Bits<'_>) -> Result<u16, String> {
        let (mut code, mut first, mut index) = (0i32, 0i32, 0i32);
        for len in 1..16 {
            code |= r.need(1)? as i32;
            let count = self.counts[len] as i32;
            if code - count < first {
                return self.symbols.get((index + (code - first)) as usize).copied().ok_or_else(|| "bad deflate code".to_string());
            }
            index += count;
            first += count;
            first <<= 1;
            code <<= 1;
        }
        Err("bad deflate code".into())
    }
}

const LBASE: [u16; 29] = [3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258];
const LEXT: [u8; 29] = [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0];
const DBASE: [u16; 30] = [1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577];
const DEXT: [u8; 30] = [0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13];

/// Raw deflate data to bytes, refusing output past `limit`.
pub fn inflate(data: &[u8], limit: usize) -> Result<Vec<u8>, String> {
    let mut r = Bits { b: data, pos: 0, bit: 0, bits: 0 };
    let mut out: Vec<u8> = Vec::with_capacity(limit.min(1 << 20));
    loop {
        let last = r.need(1)?;
        match r.need(2)? {
            0 => {
                r.bit = 0;
                r.bits = 0;
                let len = u16le(data, r.pos).ok_or("truncated stored block")?;
                r.pos += 4;
                let chunk = data.get(r.pos..r.pos + len).ok_or("truncated stored block")?;
                out.extend_from_slice(chunk);
                r.pos += len;
            }
            1 => {
                let mut l = [0u8; 288];
                l[..144].fill(8);
                l[144..256].fill(9);
                l[256..280].fill(7);
                l[280..].fill(8);
                block(&mut r, &mut out, &Huff::new(&l), &Huff::new(&[5u8; 30]), limit)?;
            }
            2 => {
                let hlit = r.need(5)? as usize + 257;
                let hdist = r.need(5)? as usize + 1;
                let hclen = r.need(4)? as usize + 4;
                const ORDER: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];
                let mut cl = [0u8; 19];
                for &i in ORDER.iter().take(hclen) {
                    cl[i] = r.need(3)? as u8;
                }
                let ch = Huff::new(&cl);
                let mut lens = vec![0u8; hlit + hdist];
                let mut i = 0;
                while i < hlit + hdist {
                    let sym = ch.decode(&mut r)?;
                    let (val, rep) = match sym {
                        0..=15 => (sym as u8, 1),
                        16 => (*lens.get(i.wrapping_sub(1)).ok_or("bad code lengths")?, 3 + r.need(2)? as usize),
                        17 => (0, 3 + r.need(3)? as usize),
                        _ => (0, 11 + r.need(7)? as usize),
                    };
                    if i + rep > lens.len() {
                        return Err("bad code lengths".into());
                    }
                    lens[i..i + rep].fill(val);
                    i += rep;
                }
                block(&mut r, &mut out, &Huff::new(&lens[..hlit]), &Huff::new(&lens[hlit..]), limit)?;
            }
            _ => return Err("bad deflate block".into()),
        }
        if out.len() > limit {
            return Err("an entry unpacks to more than it says".into());
        }
        if last == 1 {
            return Ok(out);
        }
    }
}

fn block(r: &mut Bits<'_>, out: &mut Vec<u8>, lit: &Huff, dist: &Huff, limit: usize) -> Result<(), String> {
    loop {
        let sym = lit.decode(r)? as usize;
        match sym {
            0..=255 => out.push(sym as u8),
            256 => return Ok(()),
            _ => {
                let i = sym - 257;
                if i >= 29 {
                    return Err("bad length code".into());
                }
                let len = LBASE[i] as usize + r.need(LEXT[i] as u32)? as usize;
                let d = dist.decode(r)? as usize;
                if d >= 30 {
                    return Err("bad distance code".into());
                }
                let back = DBASE[d] as usize + r.need(DEXT[d] as u32)? as usize;
                if back > out.len() {
                    return Err("distance too far back".into());
                }
                let from = out.len() - back;
                for k in 0..len {
                    let c = out[from + k];
                    out.push(c);
                }
            }
        }
        if out.len() > limit {
            return Err("an entry unpacks to more than it says".into());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stored (method 0) archive, as a minimal writer makes it.
    pub fn stored(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = vec![];
        let mut dir = vec![];
        for (name, data) in files {
            let off = out.len() as u32;
            out.extend_from_slice(b"PK\x03\x04");
            out.extend_from_slice(&[20, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(name.len() as u16).to_le_bytes());
            out.extend_from_slice(&[0, 0]);
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(data);
            dir.extend_from_slice(b"PK\x01\x02");
            dir.extend_from_slice(&[20, 0, 20, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            dir.extend_from_slice(&(data.len() as u32).to_le_bytes());
            dir.extend_from_slice(&(data.len() as u32).to_le_bytes());
            dir.extend_from_slice(&(name.len() as u16).to_le_bytes());
            dir.extend_from_slice(&[0; 12]);
            dir.extend_from_slice(&off.to_le_bytes());
            dir.extend_from_slice(name.as_bytes());
        }
        let at = out.len() as u32;
        out.extend_from_slice(&dir);
        out.extend_from_slice(b"PK\x05\x06\0\0\0\0");
        out.extend_from_slice(&(files.len() as u16).to_le_bytes());
        out.extend_from_slice(&(files.len() as u16).to_le_bytes());
        out.extend_from_slice(&(dir.len() as u32).to_le_bytes());
        out.extend_from_slice(&at.to_le_bytes());
        out.extend_from_slice(&[0, 0]);
        out
    }

    #[test]
    fn stored_archives_read_and_folders_and_mac_junk_are_skipped() {
        let z = stored(&[("a/", b""), ("a/One.md", b"# One"), ("__MACOSX/a/._One.md", b"x"), ("a/.DS_Store", b"x")]);
        let e = read(&z).unwrap();
        assert_eq!(e, vec![Entry { name: "a/One.md".into(), data: b"# One".to_vec() }]);
        assert!(read(b"not a zip").is_err());
    }

    #[test]
    fn fixed_and_stored_deflate_blocks_inflate() {
        // "hello hello hello" with fixed Huffman codes (zlib level 9, raw), and a stored block.
        let fixed = [0xcb, 0x48, 0xcd, 0xc9, 0xc9, 0x57, 0xc8, 0x40, 0x90, 0x00];
        assert_eq!(inflate(&fixed, 100).unwrap(), b"hello hello hello");
        let stored = [0x01, 0x03, 0x00, 0xfc, 0xff, b'a', b'b', b'c'];
        assert_eq!(inflate(&stored, 100).unwrap(), b"abc");
        assert!(inflate(&fixed, 5).is_err(), "output past the limit is refused");
    }
}
