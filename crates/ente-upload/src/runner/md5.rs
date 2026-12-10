//! Streaming MD5 (RFC 1321) for checksum-protected upload URLs: the server
//! retired the pooled upload-URL endpoint (`GET /files/upload-urls` answers
//! 410), so every URL fetch carries the ciphertext MD5
//! (`web/packages/gallery/services/upload/upload-service.ts:1360-1365,1382-1387`
//! at ref `82415edd`; digest base64 per `md5.ts` there).

use md5::{Digest, Md5};

/// Base64 MD5 of a buffered body (the transport's PUT path).
pub fn content_md5_base64(bytes: &[u8]) -> String {
    ente_core::b64::encode(&Md5::digest(bytes))
}

/// Base64 MD5 of everything a reader yields, plus the byte count read (the
/// runner's spool path; callers check the count against the declared
/// ciphertext size so a truncated spool fails closed as `Io`).
pub fn content_md5_base64_of_reader(reader: &mut dyn std::io::Read) -> std::io::Result<(String, u64)> {
    let mut hasher = Md5::new();
    let mut chunk = [0u8; 8192];
    let mut total: u64 = 0;
    loop {
        let read = reader.read(&mut chunk)?;
        if read == 0 {
            break;
        }
        total += read as u64;
        hasher.update(&chunk[..read]);
    }
    Ok((ente_core::b64::encode(&hasher.finalize()), total))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(digest: &[u8]) -> String {
        digest.iter().map(|b| format!("{b:02x}")).collect()
    }

    fn digest_of(data: &[u8]) -> String {
        hex(&Md5::digest(data))
    }

    #[test]
    fn rfc1321_vectors() {
        // RFC 1321 §A.5 test suite.
        assert_eq!(digest_of(b""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(digest_of(b"a"), "0cc175b9c0f1b6a831c399e269772661");
        assert_eq!(digest_of(b"abc"), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(digest_of(b"message digest"), "f96b697d7cb7938d525a2f31aaf161d0");
        assert_eq!(
            digest_of(b"abcdefghijklmnopqrstuvwxyz"),
            "c3fcd3d76192e4007dfb496cca67e13b"
        );
        assert_eq!(
            digest_of(b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789"),
            "d174ab98d277d9f5a5611c2c9f419d9f"
        );
        assert_eq!(
            digest_of(b"12345678901234567890123456789012345678901234567890123456789012345678901234567890"),
            "57edf4a22be3c955ac49da2e2107b67a"
        );
    }

    #[test]
    fn streaming_split_matches_one_shot() {
        let data: Vec<u8> = (0..1000u32).map(|i| (i % 251) as u8).collect();
        // Independent oracle (Python hashlib md5 of the same bytes), so a
        // length-dependent error cannot cancel out between the two sides.
        let expected = "a24f1e3ef66950e1327f210e3997ba2c";
        assert_eq!(digest_of(&data), expected, "one-shot 1000-byte digest");
        for split in [1usize, 55, 56, 63, 64, 65, 119, 120, 127, 128, 999] {
            let mut hasher = Md5::new();
            hasher.update(&data[..split]);
            hasher.update(&data[split..]);
            assert_eq!(hex(&hasher.finalize()), expected, "split at {split}");
        }
    }

    #[test]
    fn base64_digest_matches_official_shape() {
        // MD5("abc") = 900150983cd24fb0d6963f7d28e17f72, base64-encoded.
        assert_eq!(content_md5_base64(b"abc"), "kAFQmDzST7DWlj99KOF/cg==");
        let mut cursor = std::io::Cursor::new(b"abc".to_vec());
        assert_eq!(
            content_md5_base64_of_reader(&mut cursor).unwrap_or_else(|_| panic!("reader")),
            ("kAFQmDzST7DWlj99KOF/cg==".to_string(), 3)
        );
    }
}
