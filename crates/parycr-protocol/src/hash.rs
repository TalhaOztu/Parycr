/// 64-bit FNV-1a offset basis shared between Rust host and Android server.
pub const FNV1A_64_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
/// 64-bit FNV-1a prime shared between Rust host and Android server.
pub const FNV1A_64_PRIME: u64 = 0x0000_0100_0000_01b3;

/// Computes the deterministic 64-bit FNV-1a hash of an arbitrary byte slice.
pub const fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash = FNV1A_64_OFFSET_BASIS;
    let mut i = 0;
    while i < bytes.len() {
        hash ^= bytes[i] as u64;
        hash = hash.wrapping_mul(FNV1A_64_PRIME);
        i += 1;
    }
    hash
}

/// Computes the 64-bit FNV-1a deduplication hash for UTF-8 clipboard text.
pub const fn clipboard_hash(text: &str) -> u64 {
    fnv1a_64(text.as_bytes())
}
