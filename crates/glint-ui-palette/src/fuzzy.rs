use crate::PaletteItem;
use std::cmp::Reverse;

const PREFIX: i32 = 1_000_000;
const START: i32 = 60;
const WORD_START: i32 = 40;
const CONSECUTIVE: i32 = 32;
const GAP: i32 = 12;
const UNREACHABLE: i32 = i32::MIN / 2;

fn fold(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

fn position_bonus(prev: Option<char>, c: char) -> i32 {
    match prev {
        None => START,
        Some(p) if c.is_alphanumeric() && !p.is_alphanumeric() => WORD_START,
        Some(p) if p.is_lowercase() && c.is_uppercase() => WORD_START,
        _ => 0,
    }
}

/// Case-insensitive subsequence match: the score (higher is better) and the matched char indices in `candidate`.
///
/// Whitespace around `query` is ignored; an empty query matches everything with score 0.
pub fn fuzzy_score(query: &str, candidate: &str) -> Option<(i32, Vec<usize>)> {
    let query: Vec<char> = query.trim().chars().map(fold).collect();
    score_folded(&query, candidate)
}

fn score_folded(query: &[char], candidate: &str) -> Option<(i32, Vec<usize>)> {
    if query.is_empty() {
        return Some((0, Vec::new()));
    }
    let mut rest = candidate.chars().map(fold);
    if !query.iter().all(|q| rest.any(|c| c == *q)) {
        return None;
    }

    let mut chars = Vec::with_capacity(candidate.len());
    let mut prev = None;
    for c in candidate.chars() {
        chars.push((fold(c), position_bonus(prev, c)));
        prev = Some(c);
    }
    let n = chars.len();
    let length_penalty = n.min(PREFIX as usize / 4) as i32;

    if query.iter().zip(&chars).all(|(q, (c, _))| q == c) {
        return Some((PREFIX - length_penalty, (0..query.len()).collect()));
    }

    // scores[j]: best score with the current query char matched at candidate position j.
    let mut scores = vec![UNREACHABLE; n];
    let mut next = vec![UNREACHABLE; n];
    let mut parents = vec![0usize; query.len() * n];
    for (i, q) in query.iter().enumerate() {
        let mut best_gap = (UNREACHABLE, 0);
        for (j, &(c, bonus)) in chars.iter().enumerate() {
            if j >= 2 && scores[j - 2] > best_gap.0 {
                best_gap = (scores[j - 2], j - 2);
            }
            next[j] = UNREACHABLE;
            if c != *q {
                continue;
            }
            if i == 0 {
                next[j] = bonus;
                continue;
            }
            let mut from = (best_gap.0.saturating_sub(GAP), best_gap.1);
            if j >= 1 && scores[j - 1] + CONSECUTIVE >= from.0 {
                from = (scores[j - 1] + CONSECUTIVE, j - 1);
            }
            if from.0 > UNREACHABLE / 2 {
                next[j] = from.0 + bonus;
                parents[i * n + j] = from.1;
            }
        }
        std::mem::swap(&mut scores, &mut next);
    }

    let (mut j, score) = scores.iter().copied().enumerate().max_by_key(|&(j, s)| (s, Reverse(j)))?;
    let mut indices = vec![0; query.len()];
    for i in (0..query.len()).rev() {
        indices[i] = j;
        j = parents[i * n + j];
    }
    Some((score.min(PREFIX / 2) - length_penalty, indices))
}

/// Items matching `query`, best first, with matched label char indices. An empty query keeps the given order.
pub fn rank<'a>(query: &str, items: &'a [PaletteItem]) -> Vec<(&'a PaletteItem, Vec<usize>)> {
    let query: Vec<char> = query.trim().chars().map(fold).collect();
    let mut hits: Vec<_> =
        items.iter().filter_map(|item| score_folded(&query, &item.label).map(|(s, m)| (s, item, m))).collect();
    hits.sort_by_key(|hit| Reverse(hit.0));
    hits.into_iter().map(|(_, item, matched)| (item, matched)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use glint_core::Command;

    fn score(q: &str, c: &str) -> i32 {
        fuzzy_score(q, c).unwrap_or_else(|| panic!("{q:?} should match {c:?}")).0
    }

    fn indices(q: &str, c: &str) -> Vec<usize> {
        fuzzy_score(q, c).unwrap_or_else(|| panic!("{q:?} should match {c:?}")).1
    }

    fn items(labels: &[&str]) -> Vec<PaletteItem> {
        labels
            .iter()
            .map(|l| PaletteItem { label: l.to_string(), hint: String::new(), command: Command::Next })
            .collect()
    }

    fn ranked(q: &str, labels: &[&str]) -> Vec<String> {
        rank(q, &items(labels)).into_iter().map(|(i, _)| i.label.clone()).collect()
    }

    #[test]
    fn initials_win_over_scattered_letters() {
        assert_eq!(indices("zi", "Zoom in"), [0, 5]);
        assert_eq!(ranked("zi", &["Resize", "Horizontal flip", "Zoom in"])[0], "Zoom in");
        assert!(fuzzy_score("zi", "Resize").is_none());
    }

    #[test]
    fn prefix_beats_everything_and_shorter_prefix_wins() {
        assert!(score("fl", "Flip horizontally with a very long label") > score("fl", "F l"));
        assert!(score("open", "Open") > score("open", "Open with…"));
        let long = "ab ".repeat(300);
        assert!(score("a", "abc") > score(&"ab".repeat(300), &long));
    }

    #[test]
    fn bonuses_and_penalties() {
        assert!(score("in", "Show in x") > score("in", "Showin xx"), "word start");
        assert!(score("vi", "imageView") > score("vi", "imageview"), "camelCase hump");
        assert!(score("bc", "xbcx") > score("bc", "xbxc"), "consecutive");
        assert!(score("b", "xb") > score("b", "xbxxxx"), "length");
        assert!(score("ac", "a c") > score("ac", "xac"), "index 0");
    }

    #[test]
    fn picks_the_best_alignment_not_the_first() {
        assert_eq!(indices("in", "Pixel in"), [6, 7]);
        assert_eq!(indices("wind", "Follow Windows"), [7, 8, 9, 10]);
    }

    #[test]
    fn rejects_non_matches() {
        assert!(fuzzy_score("xyz", "Zoom in").is_none());
        assert!(fuzzy_score("ooom", "Zoom").is_none());
        assert!(fuzzy_score("a", "").is_none());
        assert!(fuzzy_score("mz", "Zoom").is_none());
    }

    #[test]
    fn empty_or_blank_query_matches_in_order() {
        assert_eq!(fuzzy_score("", "abc"), Some((0, vec![])));
        assert_eq!(fuzzy_score("  ", ""), Some((0, vec![])));
        assert_eq!(ranked(" ", &["b", "a", "c"]), ["b", "a", "c"]);
        assert_eq!(ranked("zoom ", &["Zoom"]), ["Zoom"]);
    }

    #[test]
    fn non_ascii_uses_char_indices() {
        assert_eq!(indices("ő", "Következő kép"), [8]);
        assert_eq!(indices("KÉP", "Következő kép"), [10, 11, 12]);
        assert_eq!(indices("в", "Следующий Вид"), [10]);
        assert_eq!(indices("x", "İ🦀 x"), [3]);
    }

    #[test]
    fn rank_is_stable_and_filters() {
        assert_eq!(ranked("a", &["xa1", "xa2", "nope", "xa3"]), ["xa1", "xa2", "xa3"]);
        assert!(ranked("q", &["a", "b"]).is_empty());
    }
}
