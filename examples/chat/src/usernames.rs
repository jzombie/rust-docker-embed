use std::sync::atomic::{AtomicU64, Ordering};

/// Word lists for the username generator service. Kept in the
/// binary (not the frontend) so generated names come from one
/// place and stay unique per process via the counter below.
const USERNAME_ADJECTIVES: &[&str] = &[
    "brave", "calm", "clever", "cozy", "curious", "daring", "eager", "gentle", "happy", "jolly",
    "kind", "lively", "lucky", "merry", "noble", "proud", "quick", "quiet", "silly", "swift",
    "tidy", "vivid", "witty", "zesty",
];
const USERNAME_NOUNS: &[&str] = &[
    "otter", "fox", "owl", "bear", "wolf", "lynx", "heron", "badger", "finch", "gecko", "harbor",
    "island", "juniper", "kestrel", "lagoon", "maple", "nectar", "onyx", "panda", "quartz",
    "raven", "saffron", "tundra", "walnut",
];

static USERNAME_COUNTER: AtomicU64 = AtomicU64::new(0);

/// One generated username: `{adjective}-{noun}-{n}`, where `n` is
/// a per-process sequence number, so names never repeat while
/// this binary runs. Word choice is mixed with a small xorshift
/// PRNG seeded by the clock and the counter (std has no RNG, and
/// this only needs variety, not cryptographic quality).
fn username_from_parts(counter: u64, seed: u64) -> String {
    let mut x = seed | 1;
    x ^= x >> 12;
    x ^= x << 25;
    x ^= x >> 27;
    let r = x.wrapping_mul(0x2545_F491_4F6C_DD1D);
    let adjective = USERNAME_ADJECTIVES[(r % USERNAME_ADJECTIVES.len() as u64) as usize];
    let noun_index = ((r >> 32) % USERNAME_NOUNS.len() as u64) as usize;
    let noun = USERNAME_NOUNS[noun_index];
    format!("{adjective}-{noun}-{}", counter + 1)
}

pub(crate) fn generate_username() -> String {
    let counter = USERNAME_COUNTER.fetch_add(1, Ordering::SeqCst);
    let seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0)
        ^ counter.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    username_from_parts(counter, seed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn generated_usernames_are_unique_and_well_formed() {
        let mut seen = HashSet::new();
        for counter in 0..500u64 {
            let name = username_from_parts(counter, 0x1234_5678_9abc_def0 ^ counter);
            assert!(seen.insert(name.clone()), "duplicate username: {name}");
            let mut parts = name.split('-');
            let adjective = parts.next().expect("adjective");
            let noun_index: &str = parts.next().expect("noun");
            let suffix: u64 = parts
                .next()
                .expect("counter")
                .parse()
                .expect("numeric suffix");
            assert!(!adjective.is_empty() && !noun_index.is_empty());
            assert_eq!(suffix, counter + 1);
            assert!(parts.next().is_none(), "unexpected extra segment in {name}");
        }
    }
}
