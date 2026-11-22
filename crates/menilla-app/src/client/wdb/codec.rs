//! Source wdb.rs file container. Original server bodies are never re-encoded.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.

const BUILD: u32 = 0x16f3;
const FORMAT: u32 = 1;

pub(super) fn encode<'a>(
    tag: u32,
    locale: u32,
    realm: &str,
    entries: impl Iterator<Item = (u32, &'a [u8])>,
) -> Vec<u8> {
    let mut out = Vec::new();
    for word in [tag, BUILD, locale, FORMAT, realm.len() as u32] {
        out.extend_from_slice(&word.to_le_bytes());
    }
    out.extend_from_slice(realm.as_bytes());
    for (key, body) in entries {
        out.extend_from_slice(&key.to_le_bytes());
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(body);
    }
    out.extend_from_slice(&[0; 8]);
    out
}

fn take_u32(bytes: &mut &[u8]) -> Option<u32> {
    let (head, rest) = bytes.split_first_chunk::<4>()?;
    *bytes = rest;
    Some(u32::from_le_bytes(*head))
}

pub(super) fn decode(
    bytes: &[u8],
    tag: u32,
    locale: u32,
    realm: &str,
) -> Option<Vec<(u32, Vec<u8>)>> {
    let mut bytes = bytes;
    let header = [
        take_u32(&mut bytes)?,
        take_u32(&mut bytes)?,
        take_u32(&mut bytes)?,
        take_u32(&mut bytes)?,
    ];
    if header != [tag, BUILD, locale, FORMAT] {
        return None;
    }
    let len = take_u32(&mut bytes)? as usize;
    if bytes.get(..len)? != realm.as_bytes() {
        return None;
    }
    bytes = &bytes[len..];
    let mut entries = Vec::new();
    loop {
        let key = take_u32(&mut bytes)?;
        let size = take_u32(&mut bytes)? as usize;
        // Pinned631 accepts a zero key irrespective of size and ignores any
        // trailing bytes. Keep that acceptance law instead of tightening it.
        if key == 0 {
            return Some(entries);
        }
        entries.push((key, bytes.get(..size)?.to_vec()));
        bytes = &bytes[size..];
    }
}
