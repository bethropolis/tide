//! A small Rust file for testing plain-source rendering.
//!
//! Expected: line numbers, syntax highlighting, read-only Normal mode.

use std::collections::HashMap;

/// Counts words in `text`.
fn word_counts(text: &str) -> HashMap<&str, usize> {
    let mut counts = HashMap::new();
    for word in text.split_whitespace() {
        *counts.entry(word).or_insert(0) += 1;
    }
    counts
}

fn main() {
    let counts = word_counts("the quick brown fox jumps over the lazy dog the fox");
    for (word, count) in counts {
        println!("{word:>5}: {count}");
    }
}
