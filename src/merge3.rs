//! Three-way merge of text, line by line, for the merge screen.
//!
//! Both sides are compared with the common version (the base). Where only
//! one side changed something, that change is taken. Where both changed the
//! same lines, or lines right next to each other (as git does), the result
//! has a [`Part::Clash`] for the user to settle with [`Pick`].

use std::time::{Duration, Instant};

use similar::{Algorithm, DiffTag, capture_diff_slices_deadline};

/// How a clash is settled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pick {
    Mine,
    Theirs,
    /// Mine, then theirs.
    Both,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Part {
    /// Text both sides agree on (or that only one side changed).
    Same(String),
    /// Lines both sides changed differently.
    Clash {
        mine: String,
        theirs: String,
        pick: Option<Pick>,
    },
}

/// A run of base lines `b0..b1` that one side replaced with its lines
/// `s0..s1`.
#[derive(Clone, Copy, Debug)]
struct Hunk {
    b0: usize,
    b1: usize,
    s0: usize,
    s1: usize,
}

/// Lines with their line endings, so text is rebuilt exactly.
fn lines(s: &str) -> Vec<&str> {
    s.split_inclusive('\n').collect()
}

/// Where `side` differs from `base`, as non-touching hunks.
fn hunks(base: &[&str], side: &[&str]) -> Vec<Hunk> {
    let deadline = Some(Instant::now() + Duration::from_secs(5));
    let mut out: Vec<Hunk> = Vec::new();
    let mut prev_changed = false;
    for op in capture_diff_slices_deadline(Algorithm::Myers, base, side, deadline) {
        let (tag, b, s) = op.as_tag_tuple();
        if tag == DiffTag::Equal {
            prev_changed = false;
            continue;
        }
        match out.last_mut() {
            // A delete right after an insert (and so on) is one change.
            Some(h) if prev_changed && h.b1 == b.start && h.s1 == s.start => {
                h.b1 = b.end;
                h.s1 = s.end;
            }
            _ => out.push(Hunk {
                b0: b.start,
                b1: b.end,
                s0: s.start,
                s1: s.end,
            }),
        }
        prev_changed = true;
    }
    out
}

/// One side's lines for base lines `lo..hi`, given its hunks there.
fn side_text(base: &[&str], side: &[&str], hs: &[Hunk], lo: usize, hi: usize) -> String {
    match (hs.first(), hs.last()) {
        (Some(f), Some(l)) => {
            // Outside its hunks the side matches the base line for line.
            let s0 = f.s0 - (f.b0 - lo);
            let s1 = l.s1 + (hi - l.b1);
            side[s0..s1].concat()
        }
        _ => base[lo..hi].concat(),
    }
}

/// Merge `mine` and `theirs`, which both started from `base`.
pub fn merge(base: &str, mine: &str, theirs: &str) -> Vec<Part> {
    let (b, m, t) = (lines(base), lines(mine), lines(theirs));
    let hm = hunks(&b, &m);
    let ht = hunks(&b, &t);
    // All hunks in base order; `true` marks mine.
    let mut all: Vec<(Hunk, bool)> = hm
        .iter()
        .map(|h| (*h, true))
        .chain(ht.iter().map(|h| (*h, false)))
        .collect();
    all.sort_by_key(|(h, mine)| (h.b0, h.b1, !*mine));

    let mut parts = Vec::new();
    let mut pos = 0;
    let mut i = 0;
    while i < all.len() {
        // A group: hunks that overlap or touch, from either side.
        let lo = all[i].0.b0;
        let mut hi = all[i].0.b1;
        let mut j = i + 1;
        while j < all.len() && all[j].0.b0 <= hi {
            hi = hi.max(all[j].0.b1);
            j += 1;
        }
        let group = &all[i..j];
        let gm: Vec<Hunk> = group.iter().filter(|(_, m)| *m).map(|(h, _)| *h).collect();
        let gt: Vec<Hunk> = group.iter().filter(|(_, m)| !*m).map(|(h, _)| *h).collect();
        push_same(&mut parts, b[pos..lo].concat());
        let mine_text = side_text(&b, &m, &gm, lo, hi);
        let theirs_text = side_text(&b, &t, &gt, lo, hi);
        if gt.is_empty() || mine_text == theirs_text {
            push_same(&mut parts, mine_text);
        } else if gm.is_empty() {
            push_same(&mut parts, theirs_text);
        } else {
            push_clash(&mut parts, &mine_text, &theirs_text);
        }
        pos = hi;
        i = j;
    }
    push_same(&mut parts, b[pos..].concat());
    parts
}

fn push_same(parts: &mut Vec<Part>, text: String) {
    if text.is_empty() {
        return;
    }
    if let Some(Part::Same(prev)) = parts.last_mut() {
        prev.push_str(&text);
    } else {
        parts.push(Part::Same(text));
    }
}

/// A clash, with the lines both sides share at its start and end moved out
/// of it (git's "zealous" merge does the same).
fn push_clash(parts: &mut Vec<Part>, mine: &str, theirs: &str) {
    let (m, t) = (lines(mine), lines(theirs));
    let mut pre = 0;
    while pre < m.len() && pre < t.len() && m[pre] == t[pre] {
        pre += 1;
    }
    let mut post = 0;
    while post < m.len() - pre
        && post < t.len() - pre
        && m[m.len() - 1 - post] == t[t.len() - 1 - post]
    {
        post += 1;
    }
    push_same(parts, m[..pre].concat());
    parts.push(Part::Clash {
        mine: m[pre..m.len() - post].concat(),
        theirs: t[pre..t.len() - post].concat(),
        pick: None,
    });
    push_same(parts, m[m.len() - post..].concat());
}

/// How many clashes there are, and how many are settled.
pub fn count(parts: &[Part]) -> (usize, usize) {
    parts.iter().fold((0, 0), |(n, done), p| match p {
        Part::Clash { pick, .. } => (n + 1, done + usize::from(pick.is_some())),
        Part::Same(_) => (n, done),
    })
}

/// The merged text, once every clash is settled.
pub fn resolve(parts: &[Part]) -> Option<String> {
    let mut out = String::new();
    for p in parts {
        match p {
            Part::Same(s) => out.push_str(s),
            Part::Clash { mine, theirs, pick } => match (*pick)? {
                Pick::Mine => out.push_str(mine),
                Pick::Theirs => out.push_str(theirs),
                Pick::Both => {
                    out.push_str(mine);
                    // Keep their first line on a line of its own.
                    if !mine.is_empty() && !mine.ends_with('\n') && !theirs.is_empty() {
                        out.push('\n');
                    }
                    out.push_str(theirs);
                }
            },
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pick_all(parts: &mut [Part], with: Pick) {
        for p in parts {
            if let Part::Clash { pick, .. } = p {
                *pick = Some(with);
            }
        }
    }

    fn clean(parts: &[Part]) -> String {
        assert_eq!(count(parts).0, 0, "{parts:?}");
        resolve(parts).unwrap()
    }

    #[test]
    fn changes_far_apart_both_land() {
        let base = "a\nb\nc\nd\ne\nf\n";
        let mine = "A\nb\nc\nd\ne\nf\n";
        let theirs = "a\nb\nc\nd\ne\nF\n";
        assert_eq!(clean(&merge(base, mine, theirs)), "A\nb\nc\nd\ne\nF\n");
    }

    #[test]
    fn one_side_only_or_the_same_change_is_clean() {
        let base = "a\nb\nc\n";
        assert_eq!(clean(&merge(base, "a\nX\nc\n", base)), "a\nX\nc\n");
        assert_eq!(clean(&merge(base, base, "a\nX\nc\n")), "a\nX\nc\n");
        assert_eq!(clean(&merge(base, "a\nX\nc\n", "a\nX\nc\n")), "a\nX\nc\n");
        assert_eq!(clean(&merge(base, base, base)), base);
        assert_eq!(clean(&merge("", "", "")), "");
        assert_eq!(clean(&merge("", "new\n", "")), "new\n");
    }

    #[test]
    fn the_same_line_changed_twice_clashes() {
        let base = "a\nb\nc\n";
        let mut parts = merge(base, "a\nmine\nc\n", "a\ntheirs\nc\n");
        assert_eq!(
            parts,
            vec![
                Part::Same("a\n".into()),
                Part::Clash {
                    mine: "mine\n".into(),
                    theirs: "theirs\n".into(),
                    pick: None
                },
                Part::Same("c\n".into()),
            ]
        );
        assert_eq!(count(&parts), (1, 0));
        assert_eq!(resolve(&parts), None);
        pick_all(&mut parts, Pick::Mine);
        assert_eq!(resolve(&parts).unwrap(), "a\nmine\nc\n");
        pick_all(&mut parts, Pick::Theirs);
        assert_eq!(resolve(&parts).unwrap(), "a\ntheirs\nc\n");
        pick_all(&mut parts, Pick::Both);
        assert_eq!(count(&parts), (1, 1));
        assert_eq!(resolve(&parts).unwrap(), "a\nmine\ntheirs\nc\n");
    }

    #[test]
    fn neighbouring_lines_and_inserts_at_one_place_clash() {
        // As in git: changes to lines next to each other clash.
        let base = "a\nb\nc\nd\n";
        let parts = merge(base, "a\nB\nc\nd\n", "a\nb\nC\nd\n");
        assert_eq!(count(&parts), (1, 0));
        let mut parts = merge(base, "a\nb\nmine\nc\nd\n", "a\nb\ntheirs\nc\nd\n");
        assert_eq!(count(&parts), (1, 0));
        pick_all(&mut parts, Pick::Both);
        assert_eq!(resolve(&parts).unwrap(), "a\nb\nmine\ntheirs\nc\nd\n");
    }

    #[test]
    fn shared_lines_are_moved_out_of_a_clash() {
        // Files both sides added (no base): only the differing middle clashes.
        let parts = merge("", "same\nmine\nend\n", "same\ntheirs\nend\n");
        assert_eq!(
            parts,
            vec![
                Part::Same("same\n".into()),
                Part::Clash {
                    mine: "mine\n".into(),
                    theirs: "theirs\n".into(),
                    pick: None
                },
                Part::Same("end\n".into()),
            ]
        );
    }

    #[test]
    fn a_missing_last_newline_is_kept() {
        let base = "a\nb";
        assert_eq!(clean(&merge(base, "A\nb", base)), "A\nb");
        assert_eq!(clean(&merge(base, "a\nb\n", base)), "a\nb\n");
        let mut parts = merge(base, "a\nmine", "a\ntheirs");
        pick_all(&mut parts, Pick::Both);
        assert_eq!(resolve(&parts).unwrap(), "a\nmine\ntheirs");
        pick_all(&mut parts, Pick::Mine);
        assert_eq!(resolve(&parts).unwrap(), "a\nmine");
    }

    #[test]
    fn deletions_merge() {
        let base = "a\nb\nc\nd\ne\nf\n";
        assert_eq!(
            clean(&merge(base, "b\nc\nd\ne\nf\n", "a\nb\nc\nd\ne\n")),
            "b\nc\nd\ne\n"
        );
        // Both deleted the same line.
        assert_eq!(
            clean(&merge(base, "a\nb\nd\ne\nf\n", "a\nb\nd\ne\nf\n")),
            "a\nb\nd\ne\nf\n"
        );
        // One deleted a line the other changed.
        assert_eq!(
            count(&merge(base, "a\nb\nd\ne\nf\n", "a\nb\nX\nd\ne\nf\n")).0,
            1
        );
    }

    /// A small deterministic random number generator for the tests below.
    struct Rng(u64);
    impl Rng {
        fn next(&mut self, n: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % n as u64) as usize
        }
    }

    /// Change `base`'s lines at `at`: each is deleted, replaced, or kept
    /// with a line added after it. Returns what each base line became.
    fn edit(base: &[String], at: &[usize], tag: &str, rng: &mut Rng) -> Vec<Vec<String>> {
        base.iter()
            .enumerate()
            .map(|(i, l)| {
                if !at.contains(&i) {
                    return vec![l.clone()];
                }
                match rng.next(3) {
                    0 => vec![],
                    1 => vec![format!("{tag}{i}\n")],
                    _ => vec![l.clone(), format!("{tag}+{i}\n")],
                }
            })
            .collect()
    }

    #[test]
    fn random_merges_keep_both_sides_edits() {
        let mut rng = Rng(0x9e3779b97f4a7c15);
        for round in 0..500 {
            let n = 4 + rng.next(30);
            let base: Vec<String> = (0..n).map(|i| format!("line {i}\n")).collect();
            // Edits at least two unchanged lines apart never clash.
            let (mut mine_at, mut theirs_at) = (Vec::new(), Vec::new());
            let mut i = rng.next(3);
            while i < n {
                if rng.next(2) == 0 {
                    mine_at.push(i);
                } else {
                    theirs_at.push(i);
                }
                i += 3 + rng.next(3);
            }
            let mine = edit(&base, &mine_at, "m", &mut rng);
            let theirs = edit(&base, &theirs_at, "t", &mut rng);
            let want: String = (0..n)
                .map(|k| {
                    if theirs_at.contains(&k) {
                        theirs[k].concat()
                    } else {
                        mine[k].concat()
                    }
                })
                .collect();
            let parts = merge(
                &base.concat(),
                &mine.concat().concat(),
                &theirs.concat().concat(),
            );
            assert_eq!(clean(&parts), want, "round {round}");
        }
    }

    #[test]
    fn random_clashes_resolve_to_either_side_when_the_other_is_untouched() {
        let mut rng = Rng(12345);
        for _ in 0..300 {
            let n = 1 + rng.next(20);
            let base: Vec<String> = (0..n).map(|i| format!("l{i}\n")).collect();
            let at: Vec<usize> = (0..n).filter(|_| rng.next(3) == 0).collect();
            let side = edit(&base, &at, "x", &mut rng).concat().concat();
            let base = base.concat();
            assert_eq!(clean(&merge(&base, &side, &base)), side);
            assert_eq!(clean(&merge(&base, &base, &side)), side);
            assert_eq!(clean(&merge(&base, &side, &side)), side);
        }
    }
}
