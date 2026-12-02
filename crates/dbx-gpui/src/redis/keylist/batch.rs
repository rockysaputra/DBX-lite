//! Bounded key mutations (`lib/redis/redisKeyBatch.ts`).

use super::RawKey;

/// Keeps desktop IPC and Redis command payloads bounded for large key mutations.
pub const KEY_MUTATION_BATCH_SIZE: usize = 1_000;

/// `chunkRedisKeyRaws`: consecutive slices of `size` keys (the last may be shorter). A zero size would
/// never advance, so it is treated as one.
pub fn chunk_key_raws(keys: &[RawKey], size: usize) -> impl Iterator<Item = &[RawKey]> {
    keys.chunks(size.max(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(n: usize) -> Vec<RawKey> {
        (0..n).map(|i| RawKey::from(format!("k{i}"))).collect()
    }

    #[test]
    fn chunk_sizes() {
        for (n, expected) in [
            (0, vec![]),
            (1, vec![1]),
            (999, vec![999]),
            (1000, vec![1000]),
            (1001, vec![1000, 1]),
            (2500, vec![1000, 1000, 500]),
        ] {
            let k = keys(n);
            let got: Vec<usize> = chunk_key_raws(&k, KEY_MUTATION_BATCH_SIZE).map(<[RawKey]>::len).collect();
            assert_eq!(got, expected, "n = {n}");
        }
    }
}
