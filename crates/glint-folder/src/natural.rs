use std::cmp::Ordering;

/// Case-insensitive natural ordering ("img2" < "img10"): punctuation, then numbers, then letters, like Explorer.
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (mut a, mut b) = (a, b);
    let mut zeros = Ordering::Equal;
    loop {
        let (Some(ca), Some(cb)) = (a.chars().next(), b.chars().next()) else {
            return a.len().cmp(&b.len()).then(zeros);
        };
        if ca.is_ascii_digit() && cb.is_ascii_digit() {
            let (run_a, rest_a) = split_digits(a);
            let (run_b, rest_b) = split_digits(b);
            let (num_a, num_b) = (run_a.trim_start_matches('0'), run_b.trim_start_matches('0'));
            let ord = num_a.len().cmp(&num_b.len()).then_with(|| num_a.cmp(num_b));
            if ord.is_ne() {
                return ord;
            }
            // Equal values: more leading zeros first, but only if nothing later differs.
            zeros = zeros.then(run_b.len().cmp(&run_a.len()));
            (a, b) = (rest_a, rest_b);
        } else {
            if ca != cb {
                let ord = char_key(ca).cmp(&char_key(cb));
                if ord.is_ne() {
                    return ord;
                }
            }
            (a, b) = (&a[ca.len_utf8()..], &b[cb.len_utf8()..]);
        }
    }
}

fn split_digits(s: &str) -> (&str, &str) {
    s.split_at(s.bytes().take_while(u8::is_ascii_digit).count())
}

fn char_key(c: char) -> (u8, char) {
    let class = if c.is_ascii_digit() {
        1
    } else if c.is_alphanumeric() {
        2
    } else {
        0
    };
    (class, lower(c))
}

pub(crate) fn lower(c: char) -> char {
    if c.is_ascii() {
        c.to_ascii_lowercase()
    } else {
        c.to_lowercase().next().unwrap_or(c)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orders_like_explorer() {
        let sorted = [
            "", "_x", "img (1).png", "img.png", "img_3.png", "img01.png", "IMG1.png", "img2.png", "Img10.png",
            "img10a.png", "img99999999999999999999998.png", "img99999999999999999999999.png", "imgA.png", "Über.png",
        ];
        for (i, a) in sorted.iter().enumerate() {
            for (j, b) in sorted.iter().enumerate() {
                assert_eq!(natural_cmp(a, b), i.cmp(&j), "{a:?} vs {b:?}");
            }
        }
    }

    #[test]
    fn case_is_ignored() {
        assert_eq!(natural_cmp("Ünit A7.JPG", "üNIT a7.jpg"), Ordering::Equal);
    }

    #[test]
    fn leading_zeros_only_break_ties() {
        assert_eq!(natural_cmp("a01b", "a1a"), Ordering::Greater);
        assert_eq!(natural_cmp("a000", "a0"), Ordering::Less);
        assert_eq!(natural_cmp("a0", "a1"), Ordering::Less);
    }
}
