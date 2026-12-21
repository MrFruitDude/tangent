//! The small part of CBOR (RFC 8949) WebAuthn needs: definite-length integers, byte and text
//! strings, arrays, maps, tags (skipped) and the simple values. Enough for attestation objects
//! and COSE keys (`webauthn.rs`); nothing else uses it.

#[derive(Clone, Debug, PartialEq)]
pub enum Cbor {
    Int(i128),
    Bytes(Vec<u8>),
    Text(String),
    Array(Vec<Cbor>),
    Map(Vec<(Cbor, Cbor)>),
    Bool(bool),
    Null,
}

impl Cbor {
    pub fn get(&self, key: &Cbor) -> Option<&Cbor> {
        match self {
            Cbor::Map(m) => m.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
    pub fn get_int(&self, k: i128) -> Option<&Cbor> {
        self.get(&Cbor::Int(k))
    }
    pub fn get_text(&self, k: &str) -> Option<&Cbor> {
        self.get(&Cbor::Text(k.to_string()))
    }
    pub fn as_bytes(&self) -> Option<&[u8]> {
        match self {
            Cbor::Bytes(b) => Some(b),
            _ => None,
        }
    }
    pub fn as_int(&self) -> Option<i128> {
        match self {
            Cbor::Int(i) => Some(*i),
            _ => None,
        }
    }
    pub fn as_text(&self) -> Option<&str> {
        match self {
            Cbor::Text(t) => Some(t),
            _ => None,
        }
    }
}

const MAX_DEPTH: usize = 16;
const MAX_ITEMS: u64 = 4096;

/// Decode one item from the front of `data`: the item and how many bytes it used.
pub fn decode(data: &[u8]) -> Result<(Cbor, usize), &'static str> {
    let mut pos = 0;
    let v = item(data, &mut pos, 0)?;
    Ok((v, pos))
}

fn take<'a>(data: &'a [u8], pos: &mut usize, n: usize) -> Result<&'a [u8], &'static str> {
    let end = pos.checked_add(n).ok_or("CBOR length overflows")?;
    let s = data.get(*pos..end).ok_or("CBOR ends early")?;
    *pos = end;
    Ok(s)
}

fn arg(data: &[u8], pos: &mut usize, info: u8) -> Result<u64, &'static str> {
    Ok(match info {
        0..=23 => info as u64,
        24 => take(data, pos, 1)?[0] as u64,
        25 => u16::from_be_bytes(take(data, pos, 2)?.try_into().unwrap()) as u64,
        26 => u32::from_be_bytes(take(data, pos, 4)?.try_into().unwrap()) as u64,
        27 => u64::from_be_bytes(take(data, pos, 8)?.try_into().unwrap()),
        _ => return Err("indefinite or reserved CBOR length"),
    })
}

fn item(data: &[u8], pos: &mut usize, depth: usize) -> Result<Cbor, &'static str> {
    if depth > MAX_DEPTH {
        return Err("CBOR nests too deeply");
    }
    let head = take(data, pos, 1)?[0];
    let (major, info) = (head >> 5, head & 0x1f);
    if major == 7 {
        return match info {
            20 => Ok(Cbor::Bool(false)),
            21 => Ok(Cbor::Bool(true)),
            22 | 23 => Ok(Cbor::Null),
            _ => Err("unsupported CBOR simple value or float"),
        };
    }
    let n = arg(data, pos, info)?;
    Ok(match major {
        0 => Cbor::Int(n as i128),
        1 => Cbor::Int(-1 - n as i128),
        2 => Cbor::Bytes(take(data, pos, usize::try_from(n).map_err(|_| "CBOR too long")?)?.to_vec()),
        3 => Cbor::Text(String::from_utf8(take(data, pos, usize::try_from(n).map_err(|_| "CBOR too long")?)?.to_vec()).map_err(|_| "CBOR text is not UTF-8")?),
        4 => {
            if n > MAX_ITEMS {
                return Err("CBOR array too long");
            }
            Cbor::Array((0..n).map(|_| item(data, pos, depth + 1)).collect::<Result<_, _>>()?)
        }
        5 => {
            if n > MAX_ITEMS {
                return Err("CBOR map too long");
            }
            let mut m = Vec::with_capacity(n as usize);
            for _ in 0..n {
                let k = item(data, pos, depth + 1)?;
                let v = item(data, pos, depth + 1)?;
                m.push((k, v));
            }
            Cbor::Map(m)
        }
        6 => item(data, pos, depth + 1)?,
        _ => unreachable!(),
    })
}

/// Encode (tests and the software authenticator only need maps, ints, bytes and text).
pub fn encode(v: &Cbor) -> Vec<u8> {
    let mut out = Vec::new();
    write(&mut out, v);
    out
}

fn head(out: &mut Vec<u8>, major: u8, n: u64) {
    let m = major << 5;
    match n {
        0..=23 => out.push(m | n as u8),
        24..=0xff => out.extend([m | 24, n as u8]),
        0x100..=0xffff => {
            out.push(m | 25);
            out.extend((n as u16).to_be_bytes());
        }
        0x1_0000..=0xffff_ffff => {
            out.push(m | 26);
            out.extend((n as u32).to_be_bytes());
        }
        _ => {
            out.push(m | 27);
            out.extend(n.to_be_bytes());
        }
    }
}

fn write(out: &mut Vec<u8>, v: &Cbor) {
    match v {
        Cbor::Int(i) if *i >= 0 => head(out, 0, *i as u64),
        Cbor::Int(i) => head(out, 1, (-1 - *i) as u64),
        Cbor::Bytes(b) => {
            head(out, 2, b.len() as u64);
            out.extend(b);
        }
        Cbor::Text(t) => {
            head(out, 3, t.len() as u64);
            out.extend(t.as_bytes());
        }
        Cbor::Array(a) => {
            head(out, 4, a.len() as u64);
            a.iter().for_each(|x| write(out, x));
        }
        Cbor::Map(m) => {
            head(out, 5, m.len() as u64);
            for (k, x) in m {
                write(out, k);
                write(out, x);
            }
        }
        Cbor::Bool(b) => out.push(if *b { 0xf5 } else { 0xf4 }),
        Cbor::Null => out.push(0xf6),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips() {
        let v = Cbor::Map(vec![
            (Cbor::Int(1), Cbor::Int(2)),
            (Cbor::Int(-7), Cbor::Bytes(vec![1; 300])),
            (Cbor::Text("fmt".into()), Cbor::Text("none".into())),
            (Cbor::Text("a".into()), Cbor::Array(vec![Cbor::Bool(true), Cbor::Null])),
        ]);
        let bytes = encode(&v);
        assert_eq!(decode(&bytes).unwrap(), (v, bytes.len()));
        assert!(decode(&[0x5f]).is_err());
        assert!(decode(&[0x58, 10, 1]).is_err());
    }
}
