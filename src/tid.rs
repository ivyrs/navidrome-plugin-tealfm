//! AT Protocol TIDs, used as record keys.
//!
//! The `fm.teal.feed.play` lexicon declares `key: tid`. Deriving the TID from
//! the play itself, rather than from the wall clock, makes a retried scrobble
//! land on the same record instead of creating a duplicate.

const ALPHABET: &[u8; 32] = b"234567abcdefghijklmnopqrstuvwxyz";

/// 53 bits of microseconds since the epoch, then a 10 bit clock id.
pub fn encode(micros: u64, clock_id: u16) -> String {
    let value = ((micros & ((1 << 53) - 1)) << 10) | (clock_id as u64 & 0x3ff);
    (0..13)
        .map(|i| ALPHABET[((value >> (5 * (12 - i))) & 0x1f) as usize] as char)
        .collect()
}

/// A stable 10 bit id for a string (FNV-1a), so two different tracks that
/// start in the same second still get different record keys.
pub fn clock_id(seed: &str) -> u16 {
    let mut h: u32 = 0x811c9dc5;
    for b in seed.bytes() {
        h ^= b as u32;
        h = h.wrapping_mul(0x01000193);
    }
    (h & 0x3ff) as u16
}

#[cfg(test)]
mod tests {
    use super::*;

    fn is_valid_tid(s: &str) -> bool {
        // https://atproto.com/specs/tid
        let b = s.as_bytes();
        b.len() == 13
            && b"234567abcdefghij".contains(&b[0])
            && b[1..].iter().all(|c| ALPHABET.contains(c))
    }

    fn decode(s: &str) -> u64 {
        s.bytes()
            .fold(0, |acc, c| (acc << 5) | ALPHABET.iter().position(|a| *a == c).unwrap() as u64)
    }

    #[test]
    fn zero_is_all_first_symbol() {
        assert_eq!(encode(0, 0), "2222222222222");
    }

    #[test]
    fn round_trips_and_is_valid() {
        let micros = 1_703_270_400_000_000;
        let tid = encode(micros, 513);
        assert!(is_valid_tid(&tid), "{tid}");
        let v = decode(&tid);
        assert_eq!(v >> 10, micros);
        assert_eq!(v & 0x3ff, 513);
    }

    #[test]
    fn sorts_by_time() {
        let a = encode(1_700_000_000_000_000, 1023);
        let b = encode(1_700_000_001_000_000, 0);
        assert!(a < b);
    }

    #[test]
    fn top_bit_is_always_clear() {
        assert!(is_valid_tid(&encode(u64::MAX, u16::MAX)));
    }

    #[test]
    fn same_seed_same_clock_id_and_in_range() {
        assert_eq!(clock_id("track-1"), clock_id("track-1"));
        assert!(clock_id("anything at all") < 1024);
        assert_ne!(clock_id("track-1"), clock_id("track-2"));
    }
}
