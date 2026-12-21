//! Minimal read-only ZIP reader (stored and deflate entries), enough for
//! Sweet Home 3D projects, zipped IFC and USDZ detection.

#[derive(Clone, Debug)]
pub struct Entry {
    pub name: String,
    method: u16,
    comp_size: usize,
    local_offset: usize,
}

fn u16le(b: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_le_bytes([*b.get(i)?, *b.get(i + 1)?]))
}
fn u32le(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_le_bytes([*b.get(i)?, *b.get(i + 1)?, *b.get(i + 2)?, *b.get(i + 3)?]))
}

/// Lists entries from the central directory, falling back to scanning local headers.
pub fn entries(b: &[u8]) -> Option<Vec<Entry>> {
    // End of central directory: last 22..65557 bytes.
    let start = b.len().saturating_sub(22 + 65535);
    let eocd = (start..b.len().saturating_sub(21)).rev().find(|&i| b[i..].starts_with(b"PK\x05\x06"));
    let mut out = Vec::new();
    if let Some(e) = eocd {
        let count = u16le(b, e + 10)? as usize;
        let mut p = u32le(b, e + 16)? as usize;
        for _ in 0..count {
            if !b.get(p..)?.starts_with(b"PK\x01\x02") {
                break;
            }
            let method = u16le(b, p + 10)?;
            let comp_size = u32le(b, p + 20)? as usize;
            let nlen = u16le(b, p + 28)? as usize;
            let xlen = u16le(b, p + 30)? as usize;
            let clen = u16le(b, p + 32)? as usize;
            let local_offset = u32le(b, p + 42)? as usize;
            let name = String::from_utf8_lossy(b.get(p + 46..p + 46 + nlen)?).into_owned();
            out.push(Entry { name, method, comp_size, local_offset });
            p += 46 + nlen + xlen + clen;
        }
        if !out.is_empty() {
            return Some(out);
        }
    }
    // Scan local headers (truncated archives).
    let mut p = 0;
    while p + 30 <= b.len() && b[p..].starts_with(b"PK\x03\x04") {
        let method = u16le(b, p + 8)?;
        let flags = u16le(b, p + 6)?;
        let comp_size = u32le(b, p + 18)? as usize;
        let nlen = u16le(b, p + 26)? as usize;
        let xlen = u16le(b, p + 28)? as usize;
        let name = String::from_utf8_lossy(b.get(p + 30..p + 30 + nlen)?).into_owned();
        out.push(Entry { name, method, comp_size, local_offset: p });
        if flags & 8 != 0 && comp_size == 0 {
            break; // sizes in a data descriptor; cannot walk further
        }
        p += 30 + nlen + xlen + comp_size;
    }
    Some(out)
}

pub fn entry_names(b: &[u8]) -> Option<Vec<String>> {
    Some(entries(b)?.into_iter().map(|e| e.name).collect())
}

/// Decompresses one entry (stored or deflate). Limit: 512 MB.
pub fn read(b: &[u8], e: &Entry) -> Result<Vec<u8>, String> {
    let p = e.local_offset;
    if !b.get(p..).is_some_and(|s| s.starts_with(b"PK\x03\x04")) {
        return Err(format!("the entry {} is damaged", e.name));
    }
    let nlen = u16le(b, p + 26).ok_or("truncated archive")? as usize;
    let xlen = u16le(b, p + 28).ok_or("truncated archive")? as usize;
    let data_start = p + 30 + nlen + xlen;
    let data = b.get(data_start..data_start + e.comp_size).or_else(|| b.get(data_start..)).ok_or("truncated archive")?;
    match e.method {
        0 => Ok(data.to_vec()),
        8 => miniz_oxide::inflate::decompress_to_vec_with_limit(data, 512 * 1024 * 1024)
            .map_err(|_| format!("could not decompress {}", e.name)),
        m => Err(format!("{} uses unsupported compression method {m}", e.name)),
    }
}

/// Finds an entry by predicate on its lowercase name and reads it.
pub fn find_read(b: &[u8], pred: impl Fn(&str) -> bool) -> Option<Result<(String, Vec<u8>), String>> {
    let es = entries(b)?;
    let e = es.iter().find(|e| pred(&e.name.to_ascii_lowercase()))?;
    Some(read(b, e).map(|d| (e.name.clone(), d)))
}
