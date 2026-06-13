use alloc::string::String;
use alloc::vec::Vec;

#[derive(Debug, PartialEq)]
pub struct Entry {
    pub name: String,
    pub data: Vec<u8>,
}

/// Read a little-endian u16 from `buf` at byte offset `off`.
/// Caller must ensure `off + 2 <= buf.len()`.
#[inline]
fn rd_u16(buf: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([buf[off], buf[off + 1]])
}

/// Read a little-endian u32 from `buf` at byte offset `off`.
/// Caller must ensure `off + 4 <= buf.len()`.
#[inline]
fn rd_u32(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

/// Parse a ZIP archive that contains only STORE (method 0) entries.
///
/// Locates the End-of-Central-Directory record, walks the central directory,
/// rejects any non-STORE entry, then follows each local file header to copy
/// out the raw bytes.
pub fn read_store_zip(buf: &[u8]) -> Result<Vec<Entry>, &'static str> {
    // EOCD is at minimum 22 bytes; the whole buffer must be at least that.
    if buf.len() < 22 {
        return Err("zip: buffer too small");
    }

    // Scan backwards for the EOCD signature (0x06054b50, LE → 50 4B 05 06).
    // The EOCD must leave room for its own 22-byte fixed block.
    let scan_max = buf.len() - 22;
    let eocd = (0..=scan_max)
        .rev()
        .find(|&i| buf[i..i + 4] == [0x50, 0x4b, 0x05, 0x06])
        .ok_or("zip: no EOCD")?;

    // Safe: eocd + 22 <= buf.len() is guaranteed by scan_max.
    let entry_count = rd_u16(buf, eocd + 10) as usize; // total entries in CD
    let cd_off = rd_u32(buf, eocd + 16) as usize;      // offset of CD start

    let mut entries = Vec::new();
    let mut pos = cd_off;

    for _ in 0..entry_count {
        // Central directory entry fixed block is 46 bytes.
        if pos + 46 > buf.len() {
            return Err("zip: truncated data");
        }

        // Central directory entry signature: 0x02014b50.
        if buf[pos..pos + 4] != [0x50, 0x4b, 0x01, 0x02] {
            return Err("zip: bad central-dir signature");
        }

        // Compression method at CD offset +10; only STORE (0) is allowed.
        let method = rd_u16(buf, pos + 10);
        if method != 0 {
            return Err("zip: only STORE supported");
        }

        let comp_size = rd_u32(buf, pos + 20) as usize; // compressed size
        let name_len = rd_u16(buf, pos + 28) as usize;
        let extra_len = rd_u16(buf, pos + 30) as usize;
        let comment_len = rd_u16(buf, pos + 32) as usize;
        let lh_off = rd_u32(buf, pos + 42) as usize; // local-header offset

        // Validate and decode the filename (CD copy).
        let name_end = pos + 46 + name_len;
        if name_end > buf.len() {
            return Err("zip: truncated data");
        }
        let name = alloc::string::String::from(
            core::str::from_utf8(&buf[pos + 46..name_end])
                .map_err(|_| "zip: non-UTF8 filename")?,
        );

        // Advance past this CD entry (fixed block + variable fields).
        pos = name_end
            .saturating_add(extra_len)
            .saturating_add(comment_len);

        // ── Local file header ────────────────────────────────────────────────

        // Need at least 30 bytes for the fixed local-header block.
        if lh_off + 30 > buf.len() {
            return Err("zip: truncated data");
        }

        // Local file header signature: 0x04034b50.
        if buf[lh_off..lh_off + 4] != [0x50, 0x4b, 0x03, 0x04] {
            return Err("zip: bad local-header signature");
        }

        // Local header carries its own name-length and extra-length fields.
        let lh_name_len = rd_u16(buf, lh_off + 26) as usize;
        let lh_extra_len = rd_u16(buf, lh_off + 28) as usize;

        // Data follows immediately after the local header variable fields.
        let data_start = lh_off
            .saturating_add(30)
            .saturating_add(lh_name_len)
            .saturating_add(lh_extra_len);
        let data_end = data_start.saturating_add(comp_size);

        if data_end > buf.len() {
            return Err("zip: truncated data");
        }

        entries.push(Entry {
            name,
            data: buf[data_start..data_end].to_vec(),
        });
    }

    Ok(entries)
}

// ── Tests ────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a valid STORE-only ZIP archive from a slice of (name, bytes) pairs.
    fn make_zip(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut buf: Vec<u8> = Vec::new();
        let mut central: Vec<u8> = Vec::new();
        let mut offsets: Vec<u32> = Vec::new();

        // Local file headers + data
        for (name, data) in files {
            offsets.push(buf.len() as u32);
            // sig(4) + ver(2) + flags(2) + method=0(2) + time(2) + date(2) = 14 bytes
            buf.extend_from_slice(&[0x50, 0x4b, 0x03, 0x04, 20, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            buf.extend_from_slice(&0u32.to_le_bytes()); // crc
            buf.extend_from_slice(&(data.len() as u32).to_le_bytes()); // comp size
            buf.extend_from_slice(&(data.len() as u32).to_le_bytes()); // uncomp size
            buf.extend_from_slice(&(name.len() as u16).to_le_bytes()); // name len
            buf.extend_from_slice(&[0, 0]); // extra len = 0
            buf.extend_from_slice(name.as_bytes());
            buf.extend_from_slice(data);
        }

        // Central directory entries
        for (i, (name, data)) in files.iter().enumerate() {
            // sig(4)+ver_by(2)+ver_need(2)+flags(2)+method=0(2)+time(2)+date(2) = 16 bytes
            central.extend_from_slice(&[
                0x50, 0x4b, 0x01, 0x02, 20, 0, 20, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            ]);
            central.extend_from_slice(&0u32.to_le_bytes()); // crc
            central.extend_from_slice(&(data.len() as u32).to_le_bytes()); // comp
            central.extend_from_slice(&(data.len() as u32).to_le_bytes()); // uncomp
            central.extend_from_slice(&(name.len() as u16).to_le_bytes()); // name len
            central.extend_from_slice(&[0, 0]); // extra len
            central.extend_from_slice(&[0, 0]); // comment len
            central.extend_from_slice(&[0, 0]); // disk start
            central.extend_from_slice(&[0, 0]); // internal attrs
            central.extend_from_slice(&0u32.to_le_bytes()); // external attrs
            central.extend_from_slice(&offsets[i].to_le_bytes()); // local header offset
            central.extend_from_slice(name.as_bytes());
        }

        let cd_off = buf.len() as u32;
        let cd_size = central.len() as u32;
        buf.extend_from_slice(&central);

        // End-of-Central-Directory record (22 bytes)
        buf.extend_from_slice(&[0x50, 0x4b, 0x05, 0x06, 0, 0, 0, 0]); // sig + disks
        buf.extend_from_slice(&(files.len() as u16).to_le_bytes()); // entries on disk
        buf.extend_from_slice(&(files.len() as u16).to_le_bytes()); // total entries
        buf.extend_from_slice(&cd_size.to_le_bytes());
        buf.extend_from_slice(&cd_off.to_le_bytes());
        buf.extend_from_slice(&[0, 0]); // comment len
        buf
    }

    // ── Happy-path tests ─────────────────────────────────────────────────────

    #[test]
    fn reads_two_stored_files() {
        let z = make_zip(&[("doom.nxe", b"BINARY"), ("doom1.wad", b"WADDATA")]);
        let e = read_store_zip(&z).unwrap();
        assert_eq!(e.len(), 2);
        assert_eq!(e[0].name, "doom.nxe");
        assert_eq!(e[0].data, b"BINARY");
        assert_eq!(e[1].name, "doom1.wad");
        assert_eq!(e[1].data, b"WADDATA");
    }

    #[test]
    fn reads_single_stored_file() {
        let z = make_zip(&[("hello.txt", b"world")]);
        let e = read_store_zip(&z).unwrap();
        assert_eq!(e.len(), 1);
        assert_eq!(e[0].name, "hello.txt");
        assert_eq!(e[0].data, b"world");
    }

    // ── Error-branch tests ───────────────────────────────────────────────────

    /// Buffer shorter than the minimum 22-byte EOCD.
    #[test]
    fn rejects_too_small() {
        assert_eq!(read_store_zip(&[0u8; 21]), Err("zip: buffer too small"));
    }

    /// 22+ byte buffer that contains no EOCD signature.
    #[test]
    fn rejects_no_eocd() {
        assert_eq!(read_store_zip(&[0u8; 22]), Err("zip: no EOCD"));
    }

    /// Central directory entry claims DEFLATE (method = 8).
    #[test]
    fn rejects_deflate() {
        let mut z = make_zip(&[("file.txt", b"data")]);
        // Locate the CD entry and flip method bytes to 8 (DEFLATE).
        let cd_pos = z.windows(4).position(|w| w == b"PK\x01\x02").unwrap();
        z[cd_pos + 10] = 8;
        z[cd_pos + 11] = 0;
        assert_eq!(read_store_zip(&z), Err("zip: only STORE supported"));
    }

    /// Central directory offset points to garbage (bad signature).
    #[test]
    fn rejects_bad_cd_signature() {
        let mut z = make_zip(&[("f", b"x")]);
        let cd_pos = z.windows(4).position(|w| w == b"PK\x01\x02").unwrap();
        z[cd_pos] = 0xFF; // corrupt first byte of CD signature
        assert_eq!(read_store_zip(&z), Err("zip: bad central-dir signature"));
    }

    /// Local file header has a bad signature.
    #[test]
    fn rejects_bad_lh_signature() {
        let mut z = make_zip(&[("f", b"x")]);
        let lh_pos = z.windows(4).position(|w| w == b"PK\x03\x04").unwrap();
        z[lh_pos] = 0xFF; // corrupt first byte of local-header signature
        assert_eq!(read_store_zip(&z), Err("zip: bad local-header signature"));
    }

    /// comp_size in the central directory exceeds the remaining buffer.
    #[test]
    fn rejects_truncated_data() {
        let mut z = make_zip(&[("f", b"x")]);
        let cd_pos = z.windows(4).position(|w| w == b"PK\x01\x02").unwrap();
        // Inflate comp_size (CD offset +20) to 1 000 000 bytes.
        let big: u32 = 1_000_000;
        z[cd_pos + 20..cd_pos + 24].copy_from_slice(&big.to_le_bytes());
        assert_eq!(read_store_zip(&z), Err("zip: truncated data"));
    }

    /// Name bytes in the central directory are not valid UTF-8.
    #[test]
    fn rejects_non_utf8_name() {
        let name_bytes: &[u8] = &[0xFF, 0xFE]; // not valid UTF-8
        let data: &[u8] = b"hi";
        let mut buf: Vec<u8> = Vec::new();

        // Local file header
        buf.extend_from_slice(&[0x50, 0x4b, 0x03, 0x04, 20, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&(data.len() as u32).to_le_bytes());
        buf.extend_from_slice(&(data.len() as u32).to_le_bytes());
        buf.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        buf.extend_from_slice(&[0, 0]); // extra len
        buf.extend_from_slice(name_bytes);
        buf.extend_from_slice(data);

        // Central directory entry
        let lh_off = 0u32;
        let mut cd: Vec<u8> = Vec::new();
        cd.extend_from_slice(&[0x50, 0x4b, 0x01, 0x02, 20, 0, 20, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        cd.extend_from_slice(&0u32.to_le_bytes());
        cd.extend_from_slice(&(data.len() as u32).to_le_bytes());
        cd.extend_from_slice(&(data.len() as u32).to_le_bytes());
        cd.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        cd.extend_from_slice(&[0, 0]); // extra len
        cd.extend_from_slice(&[0, 0]); // comment len
        cd.extend_from_slice(&[0, 0]); // disk start
        cd.extend_from_slice(&[0, 0]); // int attrs
        cd.extend_from_slice(&0u32.to_le_bytes());
        cd.extend_from_slice(&lh_off.to_le_bytes());
        cd.extend_from_slice(name_bytes);

        let cd_off = buf.len() as u32;
        let cd_size = cd.len() as u32;
        buf.extend_from_slice(&cd);

        // EOCD
        buf.extend_from_slice(&[0x50, 0x4b, 0x05, 0x06, 0, 0, 0, 0]);
        buf.extend_from_slice(&1u16.to_le_bytes());
        buf.extend_from_slice(&1u16.to_le_bytes());
        buf.extend_from_slice(&cd_size.to_le_bytes());
        buf.extend_from_slice(&cd_off.to_le_bytes());
        buf.extend_from_slice(&[0, 0]);

        assert_eq!(read_store_zip(&buf), Err("zip: non-UTF8 filename"));
    }

    /// Central directory offset points to a region with fewer than 46 bytes
    /// remaining — triggers the first truncation check inside the loop (branch A).
    #[test]
    fn rejects_cd_entry_too_small_for_fixed_block() {
        // 10 junk bytes serve as the "CD area", then an EOCD that points back
        // to offset 0 with entry_count = 1.  0 + 46 > 32 → truncated.
        let mut buf = vec![0u8; 10];
        buf.extend_from_slice(&[0x50, 0x4b, 0x05, 0x06, 0, 0, 0, 0]);
        buf.extend_from_slice(&1u16.to_le_bytes()); // entries on disk
        buf.extend_from_slice(&1u16.to_le_bytes()); // total entries
        buf.extend_from_slice(&10u32.to_le_bytes()); // cd_size
        buf.extend_from_slice(&0u32.to_le_bytes()); // cd_off = 0
        buf.extend_from_slice(&[0, 0]); // comment len
        // buf.len() = 32; 0 + 46 = 46 > 32 → branch A
        assert_eq!(read_store_zip(&buf), Err("zip: truncated data"));
    }

    /// CD entry's name_len field causes name_end to exceed the buffer length
    /// (branch B: name truncation check).
    #[test]
    fn rejects_cd_name_extends_past_buffer() {
        // Build a syntactically valid 46-byte CD header with name_len = 200,
        // then an EOCD immediately after (no name bytes added).
        // name_end = 46 + 200 = 246 > buf.len() (68) → branch B.
        let mut buf: Vec<u8> = Vec::new();

        // 46-byte CD fixed block with name_len = 200, method = 0
        buf.extend_from_slice(&[0x50, 0x4b, 0x01, 0x02]); // sig
        buf.extend_from_slice(&[20, 0, 20, 0]); // versions
        buf.extend_from_slice(&[0, 0]); // flags
        buf.extend_from_slice(&[0, 0]); // method = 0
        buf.extend_from_slice(&[0, 0, 0, 0]); // time + date
        buf.extend_from_slice(&0u32.to_le_bytes()); // crc
        buf.extend_from_slice(&0u32.to_le_bytes()); // comp_size
        buf.extend_from_slice(&0u32.to_le_bytes()); // uncomp_size
        buf.extend_from_slice(&200u16.to_le_bytes()); // name_len = 200
        buf.extend_from_slice(&[0, 0]); // extra_len
        buf.extend_from_slice(&[0, 0]); // comment_len
        buf.extend_from_slice(&[0, 0]); // disk_start
        buf.extend_from_slice(&[0, 0]); // int_attrs
        buf.extend_from_slice(&0u32.to_le_bytes()); // ext_attrs
        buf.extend_from_slice(&0u32.to_le_bytes()); // lh_off
        // No name bytes — buf is exactly 46 bytes here.

        // EOCD pointing cd_off = 0, entry_count = 1
        buf.extend_from_slice(&[0x50, 0x4b, 0x05, 0x06, 0, 0, 0, 0]);
        buf.extend_from_slice(&1u16.to_le_bytes());
        buf.extend_from_slice(&1u16.to_le_bytes());
        buf.extend_from_slice(&46u32.to_le_bytes()); // cd_size
        buf.extend_from_slice(&0u32.to_le_bytes()); // cd_off = 0
        buf.extend_from_slice(&[0, 0]);
        // buf.len() = 68; 0 + 46 = 46 ≤ 68 (passes A); name_end = 246 > 68 → B
        assert_eq!(read_store_zip(&buf), Err("zip: truncated data"));
    }

    /// lh_off points within 30 bytes of the buffer end — local header can't
    /// even fit its fixed block (branch C: LH truncation check).
    #[test]
    fn rejects_lh_offset_near_buffer_end() {
        let mut z = make_zip(&[("a", b"b")]);
        // Point lh_off (at CD entry offset +42) to 5 bytes before the buffer end.
        let cd_pos = z.windows(4).position(|w| w == b"PK\x01\x02").unwrap();
        let new_lh_off = (z.len() as u32) - 5; // only 5 bytes remain → < 30
        z[cd_pos + 42..cd_pos + 46].copy_from_slice(&new_lh_off.to_le_bytes());
        assert_eq!(read_store_zip(&z), Err("zip: truncated data"));
    }
}
