//! Spelling suggestions for text targets that match nothing.

/// Optimal string alignment distance: insertions, deletions, substitutions and swaps of two neighbors, so `Rwo` is one step from `Row`.
fn distance(a: &[char], b: &[char]) -> usize {
    let (a, b) = if a.len() >= b.len() { (a, b) } else { (b, a) };
    let mut older = vec![0; b.len() + 1];
    let mut previous: Vec<_> = (0..=b.len()).collect();
    let mut current = vec![0; b.len() + 1];
    for i in 1..=a.len() {
        current[0] = i;
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            current[j] = (previous[j] + 1)
                .min(current[j - 1] + 1)
                .min(previous[j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                current[j] = current[j].min(older[j - 2] + 1);
            }
        }
        std::mem::swap(&mut older, &mut previous);
        std::mem::swap(&mut previous, &mut current);
    }
    previous[b.len()]
}

/// The distance between two texts, ignoring case, as a share of the longer one: 0 is equal, 1 is nothing in common.
pub fn normalized_distance(a: &str, b: &str) -> f32 {
    distance_within(a, b, 1.0).unwrap()
}

/// Returns the normalized distance if it is at most `limit`.
pub fn distance_within(a: &str, b: &str, limit: f32) -> Option<f32> {
    let a: Vec<char> = a.to_lowercase().chars().collect();
    let b: Vec<char> = b.to_lowercase().chars().collect();
    let longest = a.len().max(b.len()).max(1) as f32;
    if a.len().abs_diff(b.len()) as f32 / longest > limit {
        return None;
    }
    let score = distance(&a, &b) as f32 / longest;
    (score <= limit).then_some(score)
}

/// Suggestions are texts at most this far from the query.
pub const SUGGEST_WITHIN: f32 = 0.3;
