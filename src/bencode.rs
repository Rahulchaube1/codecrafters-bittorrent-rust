use std::collections::BTreeMap;

/// A binary-safe Bencode value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BValue {
    Int(i64),
    Bytes(Vec<u8>),
    List(Vec<BValue>),
    Dict(BTreeMap<Vec<u8>, BValue>),
}

impl BValue {
    pub fn as_int(&self) -> Option<i64> {
        match self {
            BValue::Int(n) => Some(*n),
            _ => None,
        }
    }

    pub fn as_bytes(&self) -> Option<&[u8]> {
        match self {
            BValue::Bytes(b) => Some(b.as_slice()),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        self.as_bytes().and_then(|b| std::str::from_utf8(b).ok())
    }

    pub fn as_dict(&self) -> Option<&BTreeMap<Vec<u8>, BValue>> {
        match self {
            BValue::Dict(d) => Some(d),
            _ => None,
        }
    }

    pub fn get(&self, key: &str) -> Option<&BValue> {
        self.as_dict()?.get(key.as_bytes())
    }

    /// Canonical Bencode encoding (dictionary keys sorted lexicographically by `BTreeMap`).
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        self.encode_into(&mut out);
        out
    }

    fn encode_into(&self, out: &mut Vec<u8>) {
        match self {
            BValue::Int(n) => {
                out.push(b'i');
                out.extend_from_slice(n.to_string().as_bytes());
                out.push(b'e');
            }
            BValue::Bytes(b) => {
                out.extend_from_slice(b.len().to_string().as_bytes());
                out.push(b':');
                out.extend_from_slice(b);
            }
            BValue::List(items) => {
                out.push(b'l');
                for item in items {
                    item.encode_into(out);
                }
                out.push(b'e');
            }
            BValue::Dict(map) => {
                out.push(b'd');
                for (k, v) in map {
                    out.extend_from_slice(k.len().to_string().as_bytes());
                    out.push(b':');
                    out.extend_from_slice(k);
                    v.encode_into(out);
                }
                out.push(b'e');
            }
        }
    }

    /// Format this Bencode value as compact JSON (matches CodeCrafters `decode` output).
    pub fn to_json(&self) -> String {
        let mut out = String::new();
        self.write_json(&mut out);
        out
    }

    fn write_json(&self, out: &mut String) {
        match self {
            BValue::Int(n) => out.push_str(&n.to_string()),
            BValue::Bytes(b) => {
                let s = String::from_utf8_lossy(b);
                write_json_string(&s, out);
            }
            BValue::List(items) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    item.write_json(out);
                }
                out.push(']');
            }
            BValue::Dict(map) => {
                out.push('{');
                for (i, (k, v)) in map.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    let ks = String::from_utf8_lossy(k);
                    write_json_string(&ks, out);
                    out.push(':');
                    v.write_json(out);
                }
                out.push('}');
            }
        }
    }
}

fn write_json_string(s: &str, out: &mut String) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                use std::fmt::Write;
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Decode one Bencode value from `input`, returning `(value, bytes_consumed)`.
pub fn decode_prefix(input: &[u8]) -> Result<(BValue, usize), String> {
    if input.is_empty() {
        return Err("empty bencode input".to_string());
    }
    match input[0] {
        b'i' => {
            let end = input
                .iter()
                .position(|&b| b == b'e')
                .ok_or_else(|| "unterminated bencode integer".to_string())?;
            let s = std::str::from_utf8(&input[1..end]).map_err(|e| e.to_string())?;
            let n = s
                .parse::<i64>()
                .map_err(|_| format!("invalid bencode integer: {s}"))?;
            Ok((BValue::Int(n), end + 1))
        }
        b'l' => {
            let mut pos = 1;
            let mut items = Vec::new();
            while pos < input.len() && input[pos] != b'e' {
                let (val, n) = decode_prefix(&input[pos..])?;
                items.push(val);
                pos += n;
            }
            if pos >= input.len() {
                return Err("unterminated bencode list".to_string());
            }
            Ok((BValue::List(items), pos + 1))
        }
        b'd' => {
            let mut pos = 1;
            let mut map = BTreeMap::new();
            while pos < input.len() && input[pos] != b'e' {
                let (key_val, kn) = decode_prefix(&input[pos..])?;
                pos += kn;
                let BValue::Bytes(key) = key_val else {
                    return Err("bencode dictionary key must be byte string".to_string());
                };
                let (val, vn) = decode_prefix(&input[pos..])?;
                pos += vn;
                map.insert(key, val);
            }
            if pos >= input.len() {
                return Err("unterminated bencode dict".to_string());
            }
            Ok((BValue::Dict(map), pos + 1))
        }
        b'0'..=b'9' => {
            let colon = input
                .iter()
                .position(|&b| b == b':')
                .ok_or_else(|| "missing ':' in bencode string".to_string())?;
            let len_str = std::str::from_utf8(&input[..colon]).map_err(|e| e.to_string())?;
            let len = len_str
                .parse::<usize>()
                .map_err(|_| format!("invalid bencode string length: {len_str}"))?;
            let start = colon + 1;
            if start + len > input.len() {
                return Err("truncated bencode string".to_string());
            }
            Ok((BValue::Bytes(input[start..start + len].to_vec()), start + len))
        }
        other => Err(format!("unexpected bencode prefix byte: 0x{other:02x}")),
    }
}

pub fn decode(input: &[u8]) -> Result<BValue, String> {
    let (val, _) = decode_prefix(input)?;
    Ok(val)
}
