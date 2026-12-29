//! What to change in a long text to make it equal to another one, in bounded time.
//!
//! Automerge's own `update_text` compares character by character without a limit: replacing
//! 50,000 characters takes half a minute. Here lines are compared first, then the words of
//! changed lines, then the characters of changed words. Small changes stay small, so concurrent
//! edits on two devices merge. Where two texts have too little in common, that part is replaced
//! as a whole.
//!
//! The limits count steps, never time: the same two texts give the same change on every device.

use std::collections::HashMap;

use unicode_segmentation::UnicodeSegmentation;

/// Most steps of all comparisons of one text together, however long it is. The step that
/// reaches it is finished, so up to the length of the text may be added.
const MAX_STEPS: usize = 4_000_000;

/// Replace `delete` characters (Unicode scalar values) at `at` of the old text by `insert`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Piece<'a> {
    pub at: usize,
    pub delete: usize,
    pub insert: &'a str,
}

/// The pieces that turn `old` into `new`, ascending and without overlap. All positions are
/// those of the old text: apply them from the last to the first.
pub(super) fn pieces<'a>(old: &'a str, new: &'a str) -> Vec<Piece<'a>> {
    let mut diff = Diff::default();
    diff.compare(old, new, 0, Some(Level::Lines));
    diff.pieces
}

/// What is compared as one unit.
#[derive(Clone, Copy)]
enum Level {
    Lines,
    Words,
    Characters,
}

impl Level {
    /// Most removed and added units found one by one; the memory for it grows with the square.
    fn max_edits(self) -> usize {
        match self {
            Self::Lines | Self::Words => 1000,
            // More than this in one changed word is another word.
            Self::Characters => 64,
        }
    }

    fn split(self, text: &str) -> Vec<&str> {
        match self {
            Self::Lines => text.split_inclusive('\n').collect(),
            Self::Words => text.split_word_bounds().collect(),
            // Grapheme clusters: an emoji of several characters is never torn apart.
            Self::Characters => text.graphemes(true).collect(),
        }
    }

    /// How to look into units that changed.
    fn finer(self) -> Option<Self> {
        match self {
            Self::Lines => Some(Self::Words),
            Self::Words => Some(Self::Characters),
            Self::Characters => None,
        }
    }

    /// How to go on with a part that has too many changes for this level. Its lines may still
    /// have words in common; below that, the rest would be single letters that match by chance.
    fn after_too_many(self) -> Option<Self> {
        match self {
            Self::Lines => Some(Self::Words),
            Self::Words | Self::Characters => None,
        }
    }
}

#[derive(Default)]
struct Diff<'a> {
    pieces: Vec<Piece<'a>>,
    steps: usize,
}

impl<'a> Diff<'a> {
    /// Add the pieces for `old` → `new`, where `old` starts at character `at` of the whole text.
    fn compare(&mut self, old: &'a str, new: &'a str, at: usize, level: Option<Level>) {
        if old == new {
            return;
        }
        let Some(level) = level.filter(|_| !old.is_empty() && !new.is_empty()) else {
            self.pieces.push(Piece {
                at,
                delete: old.chars().count(),
                insert: new,
            });
            return;
        };
        let (old_units, new_units) = (level.split(old), level.split(new));
        let start = common(old_units.iter(), new_units.iter());
        let end = common(
            old_units[start..].iter().rev(),
            new_units[start..].iter().rev(),
        );
        let (mut old, mut new) = (old, new);
        let mut at = at + take(&mut old, &old_units[..start]).chars().count();
        take(&mut new, &new_units[..start]);
        let old_units = &old_units[start..old_units.len() - end];
        let new_units = &new_units[start..new_units.len() - end];

        let Some(mut kept) = self.kept(old_units, new_units, level.max_edits()) else {
            let (removed, added) = (take(&mut old, old_units), take(&mut new, new_units));
            self.compare(removed, added, at, level.after_too_many());
            return;
        };
        // What follows the last kept unit is a change as well.
        kept.push((old_units.len(), new_units.len()));
        let (mut o, mut n) = (0, 0);
        for (kept_o, kept_n) in kept {
            let removed = take(&mut old, &old_units[o..kept_o]);
            let added = take(&mut new, &new_units[n..kept_n]);
            self.compare(removed, added, at, level.finer());
            at += removed.chars().count();
            (o, n) = (kept_o, kept_n);
            if let Some(unit) = old_units.get(o..=o) {
                at += take(&mut old, unit).chars().count();
                take(&mut new, unit);
                (o, n) = (o + 1, n + 1);
            }
        }
    }

    /// The units both sides keep, as ascending pairs of indices: a shortest edit script after
    /// Myers, from the start only. `None` above `max_edits` or when the steps are used up.
    fn kept<'t>(
        &mut self,
        old: &[&'t str],
        new: &[&'t str],
        max_edits: usize,
    ) -> Option<Vec<(usize, usize)>> {
        let mut ids: HashMap<&'t str, usize> = HashMap::new();
        let mut number = |units: &[&'t str]| -> Vec<usize> {
            units
                .iter()
                .map(|u| {
                    let next = ids.len();
                    *ids.entry(u).or_insert(next)
                })
                .collect()
        };
        let (old, new) = (number(old), number(new));
        let max_edits = max_edits.min(old.len() + new.len());
        // Diagonal `x - y` is stored at `zero + x - y`; `reach[d]` is the furthest `x` on it.
        let zero = max_edits + 1;
        let mut reach = vec![0_usize; 2 * zero + 1];
        // The part of `reach` each round started from, to walk back.
        let mut rounds: Vec<Vec<usize>> = Vec::new();
        for edits in 0..=max_edits {
            rounds.push(reach[zero - edits - 1..=zero + edits + 1].to_vec());
            for d in (zero - edits..=zero + edits).step_by(2) {
                let mut x = if from_above(d, zero, edits, |d| reach[d]) {
                    reach[d + 1]
                } else {
                    reach[d - 1] + 1
                };
                let mut y = x + zero - d;
                self.steps += 1;
                while x < old.len() && y < new.len() && old[x] == new[y] {
                    x += 1;
                    y += 1;
                    self.steps += 1;
                }
                reach[d] = x;
                if x == old.len() && y == new.len() {
                    return Some(walk_back(&rounds, zero, x, y));
                }
                if self.steps >= MAX_STEPS {
                    return None;
                }
            }
        }
        None
    }
}

/// How many units both start with.
fn common<'a>(a: impl Iterator<Item = &'a &'a str>, b: impl Iterator<Item = &'a &'a str>) -> usize {
    a.zip(b).take_while(|(a, b)| a == b).count()
}

/// Split the text of these units off the front of `rest`.
fn take<'a>(rest: &mut &'a str, units: &[&str]) -> &'a str {
    let (head, tail) = rest.split_at(units.iter().map(|u| u.len()).sum());
    *rest = tail;
    head
}

/// Whether the best way to diagonal `d` adds a unit (from `d + 1`) or removes one (from `d - 1`).
fn from_above(d: usize, zero: usize, edits: usize, reach: impl Fn(usize) -> usize) -> bool {
    d == zero - edits || (d != zero + edits && reach(d - 1) < reach(d + 1))
}

fn walk_back(
    rounds: &[Vec<usize>],
    zero: usize,
    mut x: usize,
    mut y: usize,
) -> Vec<(usize, usize)> {
    let mut kept = Vec::new();
    for (edits, round) in rounds.iter().enumerate().skip(1).rev() {
        let reach = |d: usize| round[d + edits + 1 - zero];
        let d = zero + x - y;
        let from = if from_above(d, zero, edits, reach) {
            d + 1
        } else {
            d - 1
        };
        let (from_x, from_y) = (reach(from), reach(from) + zero - from);
        while x > from_x && y > from_y {
            x -= 1;
            y -= 1;
            kept.push((x, y));
        }
        (x, y) = (from_x, from_y);
    }
    while x > 0 && y > 0 {
        x -= 1;
        y -= 1;
        kept.push((x, y));
    }
    kept.reverse();
    kept
}

#[cfg(test)]
mod tests {
    use super::{Diff, Level, Piece, pieces};

    fn applied(old: &str, pieces: &[Piece<'_>]) -> String {
        let mut text: Vec<char> = old.chars().collect();
        for p in pieces.iter().rev() {
            text.splice(p.at..p.at + p.delete, p.insert.chars());
        }
        text.into_iter().collect()
    }

    fn steps(old: &str, new: &str) -> usize {
        let mut diff = Diff::default();
        diff.compare(old, new, 0, Some(Level::Lines));
        assert_eq!(applied(old, &diff.pieces), new);
        diff.steps
    }

    /// Always the same "random" numbers.
    struct Numbers(u64);

    impl Numbers {
        fn below(&mut self, n: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            usize::try_from(self.0 >> 33).unwrap() % n
        }

        /// Units of the list in any order, `chars` characters or a little more.
        fn text(&mut self, units: &[&str], chars: usize) -> String {
            let mut text = String::new();
            let mut len = 0;
            while len < chars {
                let unit = units[self.below(units.len())];
                text.push_str(unit);
                len += unit.chars().count();
            }
            text
        }
    }

    const PROSE: &[&str] = &[
        "the ", "meeting ", "invoice ", "and ", "please ", "report\n", "friday ", "budget ",
        "call ", "back.\n", "notes ", "about ", "office ", "paper ",
    ];

    #[test]
    fn the_pieces_always_give_the_new_text() {
        let units = &[
            "a",
            "b",
            " ",
            "\n",
            "\r\n",
            "word",
            "ä",
            "e\u{301}",
            "\u{301}",
            "🐝",
            "👩‍👩‍👧",
            "🇩🇪",
            "🇦",
            "漢",
            "字",
            "\u{200d}",
        ];
        let mut numbers = Numbers(7);
        for _ in 0..2000 {
            let (o, n) = (numbers.below(40), numbers.below(40));
            let (old, new) = (numbers.text(units, o), numbers.text(units, n));
            let pieces = pieces(&old, &new);
            assert_eq!(applied(&old, &pieces), new, "{old:?} -> {new:?}");
            assert_eq!(pieces.is_empty(), old == new);
            assert!(
                pieces.windows(2).all(|p| p[0].at + p[0].delete <= p[1].at),
                "{old:?} -> {new:?}: {pieces:?}"
            );
        }
    }

    /// Counts steps, not time, so a busy machine changes nothing.
    #[test]
    fn the_worst_texts_stay_within_the_steps_of_one_text() {
        // Every 700 words another line both texts share: many parts, each below the limits of
        // its level, so only the limit of the whole text holds them back.
        let parts = |numbers: &mut Numbers, chars: usize| -> String {
            (0..chars / 1400)
                .map(|i| numbers.text(&["a ", "b ", "c "], 1400) + &format!("\n== {i} ==\n"))
                .collect()
        };
        for chars in [10_000, 50_000, 200_000] {
            let mut numbers = Numbers(11);
            let mut two = |units: &[&str]| (numbers.text(units, chars), numbers.text(units, chars));
            let mut cases = vec![
                ("prose", two(PROSE)),
                ("words of one letter", two(&["a ", "b ", "c "])),
                ("two letters, no space", two(&["a", "b"])),
                ("few signs, each a word", two(&["漢", "字", "語"])),
                ("short lines", two(&["a\n", "b\n", "\n"])),
                (
                    "nothing in common",
                    ("a ".repeat(chars / 2), "b\n".repeat(chars / 2)),
                ),
            ];
            cases.push((
                "many parts",
                (parts(&mut numbers, chars), parts(&mut numbers, chars)),
            ));
            for (name, (old, new)) in &cases {
                let steps = steps(old, new);
                assert!(
                    steps <= 4_000_000 + chars,
                    "{name}, {chars} characters: {steps} steps"
                );
            }
        }
    }

    #[test]
    fn a_small_change_stays_small() {
        let old = Numbers(3).text(PROSE, 50_000);
        let middle = old[25_000..].find("office").unwrap() + 25_000;
        let mut word = old.clone();
        word.replace_range(middle..middle + 6, "offices");
        assert_eq!(
            pieces(&old, &word),
            [Piece {
                at: middle + 6,
                delete: 0,
                insert: "s"
            }]
        );
        let ends = format!("Hello {old}Bye");
        assert_eq!(
            pieces(&old, &ends),
            [
                Piece {
                    at: 0,
                    delete: 0,
                    insert: "Hello "
                },
                Piece {
                    at: old.len(),
                    delete: 0,
                    insert: "Bye"
                }
            ]
        );
    }
}
