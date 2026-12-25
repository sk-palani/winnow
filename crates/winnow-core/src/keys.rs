//! Stable keys for catalog rows: UUID version 5 (RFC 9562), made from a name.
//!
//! The same file on the same disk always gets the same 16-byte key, on any
//! machine, so rows can be written, found and merged without looking anything
//! up first. A key stands for the *path*: a moved file is a new row.
//!
//! The namespace and the name formats below are frozen. Changing either would
//! change every key in every catalog.

/// `uuid5(NAMESPACE_DNS, "io.github.sk_palani.Winnow")`.
pub const NAMESPACE: [u8; 16] = [
    0x76, 0xcd, 0x12, 0xd1, 0xb7, 0x1a, 0x5e, 0xab, 0xb9, 0x13, 0xd8, 0x07, 0xe1, 0x38, 0xac, 0x4d,
];

/// A key as stored: 16 bytes, no text form needed.
pub type Key = [u8; 16];

/// The key of a file: its disk's key plus its path relative to the disk root.
pub fn file_key(disk: &str, path: &str) -> Key {
    named(&["file", disk, path])
}

/// The key of a folder (`""` is the top of the disk).
pub fn dir_key(disk: &str, path: &str) -> Key {
    named(&["dir", disk, path])
}

/// The key a new disk is given, from its filesystem UUID or, failing that, its name.
/// It is stored once and never recomputed, so renaming a disk keeps its rows.
pub fn disk_key(identity: &str) -> String {
    text(&named(&["disk", identity]))
}

/// Parent folder of a path relative to the disk root.
pub fn parent_of(rel: &str) -> &str {
    rel.rsplit_once('/').map(|(p, _)| p).unwrap_or("")
}

/// Both keys of a file row, computed from the one path.
pub fn file_and_dir(disk: &str, path: &str) -> (Key, Key) {
    (file_key(disk, path), dir_key(disk, parent_of(path)))
}

fn named(parts: &[&str]) -> Key {
    let mut data =
        Vec::with_capacity(NAMESPACE.len() + parts.iter().map(|p| p.len() + 1).sum::<usize>());
    data.extend_from_slice(&NAMESPACE);
    for (i, part) in parts.iter().enumerate() {
        if i > 0 {
            data.push(0);
        }
        data.extend_from_slice(part.as_bytes());
    }
    let digest = sha1(&data);
    let mut key = [0u8; 16];
    key.copy_from_slice(&digest[..16]);
    key[6] = (key[6] & 0x0f) | 0x50; // version 5
    key[8] = (key[8] & 0x3f) | 0x80; // RFC variant
    key
}

/// The usual 8-4-4-4-12 text form.
pub fn text(key: &Key) -> String {
    let h: String = key.iter().map(|b| format!("{b:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &h[0..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..32]
    )
}

/// SHA-1, written out here so the catalog needs no extra crate. It is used only
/// to derive names, never for security, which is what UUID v5 specifies.
fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [
        0x6745_2301,
        0xefcd_ab89,
        0x98ba_dcfe,
        0x1032_5476,
        0xc3d2_e1f0,
    ];
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&((data.len() as u64) * 8).to_be_bytes());
    for block in msg.chunks_exact(64) {
        let mut w = [0u32; 80];
        for (i, word) in block.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | (!b & d), 0x5a82_7999),
                20..=39 => (b ^ c ^ d, 0x6ed9_eba1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8f1b_bcdc),
                _ => (b ^ c ^ d, 0xca62_c1d6),
            };
            let t = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(*wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = t;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }
    let mut out = [0u8; 20];
    for (i, v) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&v.to_be_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    #[test]
    fn sha1_matches_the_published_test_vectors() {
        assert_eq!(
            hex(&sha1(b"abc")),
            "a9993e364706816aba3e25717850c26c9cd0d89d"
        );
        assert_eq!(hex(&sha1(b"")), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
        assert_eq!(
            hex(&sha1(
                b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"
            )),
            "84983e441c3bd26ebaae4aa1f95129e5e54670f1"
        );
    }

    #[test]
    fn the_namespace_is_the_uuid_v5_of_the_app_id() {
        // DNS namespace 6ba7b810-9dad-11d1-80b4-00c04fd430c8 + the app id.
        let dns = [
            0x6b, 0xa7, 0xb8, 0x10, 0x9d, 0xad, 0x11, 0xd1, 0x80, 0xb4, 0x00, 0xc0, 0x4f, 0xd4,
            0x30, 0xc8,
        ];
        let mut data = dns.to_vec();
        data.extend_from_slice(b"io.github.sk_palani.Winnow");
        let mut key = [0u8; 16];
        key.copy_from_slice(&sha1(&data)[..16]);
        key[6] = (key[6] & 0x0f) | 0x50;
        key[8] = (key[8] & 0x3f) | 0x80;
        assert_eq!(key, NAMESPACE);
        assert_eq!(text(&NAMESPACE), "76cd12d1-b71a-5eab-b913-d807e138ac4d");
    }

    #[test]
    fn keys_match_python_uuid5_and_never_change() {
        // Computed with Python's uuid.uuid5 using the same namespace and names.
        // These are frozen on purpose: a change here would orphan every catalog.
        let disk = "11111111-2222-3333-4444-555555555555";
        assert_eq!(
            hex(&file_key(disk, "Photos/2024/a.jpg")),
            "167b13cea6a95f6e8ca054294c43c4e5"
        );
        assert_eq!(
            hex(&dir_key(disk, "Photos/2024")),
            "8f78ef54a7c956e289e96a407d6326ac"
        );
        assert_eq!(hex(&dir_key(disk, "")), "feb97149ad015f5dbe81fbbe48b0a024");
        assert_eq!(
            hex(&file_key(disk, "Ünï/日本語.txt")),
            "0c5e1769fc5156cdb419ef95862f6c39"
        );
        assert_eq!(disk_key("My Disk"), "f73a4d31-ed2d-5cff-b077-ab83ca0bbc7e");
    }

    #[test]
    fn a_file_and_a_folder_of_the_same_name_get_different_keys() {
        assert_ne!(file_key("d", "a/b"), dir_key("d", "a/b"));
        assert_ne!(file_key("d1", "a"), file_key("d2", "a"));
    }

    #[test]
    fn a_file_row_names_its_own_folder() {
        let (f, d) = file_and_dir("d", "x/y/z.txt");
        assert_eq!(f, file_key("d", "x/y/z.txt"));
        assert_eq!(d, dir_key("d", "x/y"));
        assert_eq!(file_and_dir("d", "top.txt").1, dir_key("d", ""));
    }
}
