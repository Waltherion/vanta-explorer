//! How names are ordered ("file2" before "file10", capitals beside small letters), and sorting a
//! folder by it. A name is made into bytes once (`NameKeys`) whose plain order is the order
//! wanted, instead of being taken apart again at every comparison, and the entries themselves are
//! moved once, when the order is known.

use crate::model::Entry;
use std::cmp::Ordering;

/// A run of digits from the front of `s`, as a number, and what follows it.
fn number(s: &[u8]) -> (u64, &[u8]) {
    let len = s.iter().take_while(|b| b.is_ascii_digit()).count();
    let n = s[..len].iter().fold(0u64, |n, d| n.saturating_mul(10).saturating_add((d - b'0') as u64));
    (n, &s[len..])
}

/// Case-insensitive compare with numeric runs compared as numbers, so "file2" < "file10".
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    if !a.is_ascii() || !b.is_ascii() {
        let (mut ka, mut kb) = (Vec::new(), Vec::new());
        write_key(a, &mut ka);
        write_key(b, &mut kb);
        return ka.cmp(&kb);
    }
    let (mut a, mut b) = (a.as_bytes(), b.as_bytes());
    loop {
        match (a.first(), b.first()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let ((x, after_a), (y, after_b)) = (number(a), number(b));
                if x != y {
                    return x.cmp(&y);
                }
                (a, b) = (after_a, after_b);
            }
            (Some(x), Some(y)) => {
                let (x, y) = (x.to_ascii_lowercase(), y.to_ascii_lowercase());
                if x != y {
                    return x.cmp(&y);
                }
                (a, b) = (&a[1..], &b[1..]);
            }
        }
    }
}

/// `name` as bytes that sort as `natural_cmp` does: small letters in UTF-8, which sorts as the
/// characters do, and each number as a '0' (where a digit belongs among other characters), how
/// many bytes it takes and those bytes, highest first.
fn write_key(name: &str, out: &mut Vec<u8>) {
    let put = |n: u64, out: &mut Vec<u8>| {
        let bytes = n.to_be_bytes();
        let skip = n.leading_zeros() as usize / 8;
        out.extend([b'0', 8 - skip as u8]);
        out.extend(&bytes[skip..]);
    };
    let mut rest = name;
    while let Some(b) = rest.as_bytes().first() {
        if b.is_ascii_digit() {
            let (n, after) = number(rest.as_bytes());
            put(n, out);
            rest = &rest[rest.len() - after.len()..];
        } else if b.is_ascii() {
            out.push(b.to_ascii_lowercase());
            rest = &rest[1..];
        } else {
            let c = rest.chars().next().unwrap_or_default();
            for l in c.to_lowercase() {
                out.extend(l.encode_utf8(&mut [0; 4]).as_bytes());
            }
            rest = &rest[c.len_utf8()..];
        }
    }
}

/// The keys of many names, one after another in one piece of memory.
struct NameKeys {
    bytes: Vec<u8>,
    /// Each one's first eight bytes, which settle most comparisons, and where it ends.
    at: Vec<(u64, usize)>,
}

impl NameKeys {
    fn of<'a>(names: impl Iterator<Item = &'a str>) -> Self {
        let mut keys = NameKeys { bytes: Vec::new(), at: Vec::with_capacity(names.size_hint().0) };
        for name in names {
            let from = keys.bytes.len();
            write_key(name, &mut keys.bytes);
            let mut first = [0u8; 8];
            let some = &keys.bytes[from..];
            let n = some.len().min(8);
            first[..n].copy_from_slice(&some[..n]);
            keys.at.push((u64::from_be_bytes(first), keys.bytes.len()));
        }
        keys
    }

    fn get(&self, i: usize) -> &[u8] {
        &self.bytes[if i == 0 { 0 } else { self.at[i - 1].1 }..self.at[i].1]
    }

    fn cmp(&self, a: usize, b: usize) -> Ordering {
        self.at[a].0.cmp(&self.at[b].0).then_with(|| self.get(a).cmp(self.get(b)))
    }
}

/// Sorts `entries`: folders before files when `folders_first`, then by `key` as `by_key` orders
/// it, then by name, backwards when `names_down`. Names that come to the same ("a" and "A") go
/// by their letters, so the order is the same every time.
pub fn arrange<K>(entries: &mut Vec<Entry>, folders_first: bool, names_down: bool, key: impl Fn(&Entry) -> K, by_key: impl Fn((&K, &Entry), (&K, &Entry)) -> Ordering) {
    let names = NameKeys::of(entries.iter().map(|e| e.name.as_str()));
    let mut order: Vec<(bool, K, usize)> = entries.iter().enumerate().map(|(i, e)| (folders_first && !e.is_dir, key(e), i)).collect();
    order.sort_unstable_by(|(fa, ka, a), (fb, kb, b)| {
        fa.cmp(fb).then_with(|| by_key((ka, &entries[*a]), (kb, &entries[*b]))).then_with(|| {
            let ord = names.cmp(*a, *b).then_with(|| entries[*a].name.cmp(&entries[*b].name));
            if names_down { ord.reverse() } else { ord }
        })
    });
    let mut from: Vec<Option<Entry>> = std::mem::take(entries).into_iter().map(Some).collect();
    entries.extend(order.iter().filter_map(|(_, _, i)| from[*i].take()));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Listing, Meta, SortKey, SortSpec};
    use std::time::{Duration, Instant, SystemTime};

    /// The rule as it was first written, a character at a time: what the keys are held to.
    fn plain_cmp(a: &str, b: &str) -> Ordering {
        let mut ai = a.chars().flat_map(|c| c.to_lowercase()).peekable();
        let mut bi = b.chars().flat_map(|c| c.to_lowercase()).peekable();
        loop {
            match (ai.peek().copied(), bi.peek().copied()) {
                (None, None) => return Ordering::Equal,
                (None, Some(_)) => return Ordering::Less,
                (Some(_), None) => return Ordering::Greater,
                (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                    let (mut xn, mut yn) = (0u64, 0u64);
                    while let Some(d) = ai.peek().and_then(|c| c.to_digit(10)) {
                        xn = xn.saturating_mul(10).saturating_add(d as u64);
                        ai.next();
                    }
                    while let Some(d) = bi.peek().and_then(|c| c.to_digit(10)) {
                        yn = yn.saturating_mul(10).saturating_add(d as u64);
                        bi.next();
                    }
                    if xn != yn {
                        return xn.cmp(&yn);
                    }
                }
                (Some(x), Some(y)) if x != y => return x.cmp(&y),
                _ => {
                    ai.next();
                    bi.next();
                }
            }
        }
    }

    const NAMES: &[&str] = &[
        "", " ", ".bashrc", "0", "00", "007", "7", "a", "A", "a1", "a01", "a1b", "a10", "a2", "a2 (1)", "a2.txt", "a2-b", "a/b", "a:b", "ab", "aB", "Æble", "æble", "å", "Å", "øl 2", "øl 10", "z", "Zebra", "İstanbul", "istanbul", "ß", "ss", "日本 2", "日本 10", "📷 1", "_x", "~x",
        "file", "file 2", "file 10", "file10", "file2", "file2a", "file002", "99999999999999999999", "99999999999999999998", "18446744073709551615", "256", "255", "65536", "1\u{0}", "1", "1a", "x\u{7f}", "٣", "3",
    ];

    fn entry(name: &str, n: u64) -> Entry {
        let modified = Some(SystemTime::UNIX_EPOCH + Duration::from_secs(n % 5));
        Entry { name: name.into(), path: format!("/x/{name}").into(), is_dir: n.is_multiple_of(3), is_symlink: false, size: n % 4, modified, hidden: false, meta: Meta::default() }
    }

    #[test]
    fn names_are_ordered_as_before() {
        for a in NAMES {
            for b in NAMES {
                let (mut ka, mut kb) = (Vec::new(), Vec::new());
                write_key(a, &mut ka);
                write_key(b, &mut kb);
                let want = plain_cmp(a, b);
                assert_eq!(ka.cmp(&kb), want, "the keys of {a:?} and {b:?}");
                assert_eq!(natural_cmp(a, b), want, "{a:?} and {b:?}");
                let keys = NameKeys::of([*a, *b].into_iter());
                assert_eq!(keys.cmp(0, 1), want, "{a:?} and {b:?} among many");
            }
        }
    }

    /// Every way of sorting puts the entries where comparing them two and two did.
    #[test]
    fn folders_are_sorted_as_before() {
        let entries: Vec<Entry> = NAMES.iter().enumerate().map(|(i, n)| entry(n, (i as u64).wrapping_mul(7919) % 61)).collect();
        for key in [SortKey::Name, SortKey::Size, SortKey::Modified, SortKey::Extra(crate::columns::Column::Extension), SortKey::Extra(crate::columns::Column::Permissions)] {
            for ascending in [true, false] {
                let mut l = Listing::new("/x".into(), 1);
                l.entries = entries.clone();
                l.sort = SortSpec { key, ascending };
                l.apply_sort();
                assert_eq!(l.entries.len(), entries.len());
                for w in l.entries.windows(2) {
                    let (a, b) = (&w[0], &w[1]);
                    let ord = match key {
                        SortKey::Name => Ordering::Equal,
                        SortKey::Size => a.size.cmp(&b.size),
                        SortKey::Modified => a.modified.cmp(&b.modified),
                        SortKey::Extra(c) if c.sorts_by_text() => c.text(a, "").cmp(&c.text(b, "")),
                        SortKey::Extra(c) => c.compare(a, b),
                    }
                    .then_with(|| plain_cmp(&a.name, &b.name));
                    let ord = b.is_dir.cmp(&a.is_dir).then(if ascending { ord } else { ord.reverse() });
                    assert_ne!(ord, Ordering::Greater, "{:?} before {:?}, by {key:?}, {ascending}", a.name, b.name);
                }
            }
        }
    }

    #[test]
    #[ignore = "measures"]
    fn measure_sorting() {
        let names: Vec<String> = (0..100_000u64).map(|i| format!("IMG_{}_{:05} holiday.{}", 20200101 + i % 900, i.wrapping_mul(2654435761) % 100_000, ["jpg", "CR3", "mp4"][i as usize % 3])).collect();
        let entries: Vec<Entry> = names.iter().enumerate().map(|(i, n)| entry(n, i as u64)).collect();
        for key in [SortKey::Name, SortKey::Size, SortKey::Modified] {
            let ord = |a: &Entry, b: &Entry| match key {
                SortKey::Size => a.size.cmp(&b.size),
                SortKey::Modified => a.modified.cmp(&b.modified),
                _ => Ordering::Equal,
            };
            let mut before: Vec<Entry> = entries.clone();
            let t = Instant::now();
            before.sort_unstable_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| ord(a, b)).then_with(|| plain_cmp(&a.name, &b.name)));
            let was = t.elapsed();
            let mut l = Listing::new("/x".into(), 1);
            l.entries = entries.clone();
            l.sort = SortSpec { key, ascending: true };
            let t = Instant::now();
            l.apply_sort();
            println!("{} entries by {key:?}: {was:?} before, {:?} now", entries.len(), t.elapsed());
        }
    }
}
