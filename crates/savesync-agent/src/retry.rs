use std::collections::HashMap;
use std::hash::Hash;
use std::time::{Duration, Instant};

pub const FIRST_DELAY: Duration = Duration::from_secs(2 * 60);
pub const MAX_DELAY: Duration = Duration::from_secs(60 * 60);

pub fn delay_after(failures: u32) -> Duration {
    let doublings = failures.saturating_sub(1).min(16);
    FIRST_DELAY.saturating_mul(1 << doublings).min(MAX_DELAY)
}

/// Délai croissant par clé après des échecs répétés ; tout changement le remet à zéro.
#[derive(Debug)]
pub struct RetryBook<K> {
    entries: HashMap<K, (u32, Instant)>,
}

impl<K> Default for RetryBook<K> {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
        }
    }
}

impl<K: Eq + Hash + Clone> RetryBook<K> {
    pub fn is_due(&self, key: &K, now: Instant) -> bool {
        self.entries.get(key).is_none_or(|(_, at)| now >= *at)
    }

    pub fn failed(&mut self, key: &K, now: Instant) -> Duration {
        let failures = self.entries.get(key).map_or(0, |(n, _)| *n) + 1;
        let delay = delay_after(failures);
        self.entries.insert(key.clone(), (failures, now + delay));
        delay
    }

    pub fn reset(&mut self, key: &K) {
        self.entries.remove(key);
    }

    pub fn reset_all(&mut self) {
        self.entries.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delays_double_from_two_minutes_up_to_an_hour() {
        let minutes: Vec<u64> = (1..=8).map(|n| delay_after(n).as_secs() / 60).collect();
        assert_eq!(minutes, [2, 4, 8, 16, 32, 60, 60, 60]);
        assert_eq!(delay_after(u32::MAX), MAX_DELAY);

        let start = Instant::now();
        let mut book = RetryBook::default();
        assert!(book.is_due(&"hades", start));
        book.failed(&"hades", start);
        assert!(!book.is_due(&"hades", start + Duration::from_secs(60)));
        assert!(book.is_due(&"hades", start + FIRST_DELAY));
        assert!(book.is_due(&"celeste", start), "par jeu");
        book.failed(&"hades", start + FIRST_DELAY);
        assert!(!book.is_due(&"hades", start + FIRST_DELAY * 2));
        book.reset(&"hades");
        assert!(book.is_due(&"hades", start), "remis à zéro");
    }
}
