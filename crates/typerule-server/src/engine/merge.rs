//! The changes of two versions of a project put together (a draft's pull, engine/draft.rs):
//! three ways, as git merges. Each file against the version both started from (the base): a
//! file changed on one side only takes that side; changed on both, the lines are merged, and
//! where both changed the same lines the file gets the two between conflict markers, for its
//! editor to choose (the release refuses a file with markers).

use std::collections::BTreeMap;
use std::path::Path;

/// What a merge did to the files of the draft.
#[derive(Default, Debug, serde::Serialize)]
pub(crate) struct Merged {
    /// taken from the other side (theirs changed, the draft had not)
    pub taken: Vec<String>,
    /// changed on both sides, merged line by line without a conflict
    pub merged: Vec<String>,
    /// changed on both sides in the same lines: markers in the file
    pub conflicts: Vec<String>,
    /// added or deleted by the other side
    pub added: Vec<String>,
    pub deleted: Vec<String>,
}

/// The line that starts a conflict in a file.
pub(crate) const MARK: &str = "<<<<<<< ";

/// The files of `root` (the draft) merged with `theirs`, both from `base`: `root` written.
pub(crate) fn merge_into(
    root: &Path,
    base: &BTreeMap<String, Vec<u8>>,
    mine: &BTreeMap<String, Vec<u8>>,
    theirs: &BTreeMap<String, Vec<u8>>,
    label: &str,
) -> Result<Merged, String> {
    let mut out = Merged::default();
    let mut paths: Vec<&String> = base
        .keys()
        .chain(mine.keys())
        .chain(theirs.keys())
        .collect();
    paths.sort();
    paths.dedup();
    let write = |p: &str, b: &[u8]| -> Result<(), String> {
        let f = root.join(p);
        if let Some(d) = f.parent() {
            std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
        }
        std::fs::write(f, b).map_err(|e| format!("{p}: {e}"))
    };
    for p in paths {
        let (b, m, t) = (base.get(p), mine.get(p), theirs.get(p));
        if t == b || m == t {
            continue; // nothing new on their side, or the same on both
        }
        if m == b {
            // only they changed it
            match t {
                Some(t) => {
                    write(p, t)?;
                    if b.is_none() {
                        out.added.push(p.clone());
                    } else {
                        out.taken.push(p.clone());
                    }
                }
                None => {
                    std::fs::remove_file(root.join(p)).map_err(|e| format!("{p}: {e}"))?;
                    out.deleted.push(p.clone());
                }
            }
            continue;
        }
        // both changed it
        match (m, t) {
            (Some(m), Some(t)) => {
                let empty = Vec::new();
                let b = b.unwrap_or(&empty);
                let (text, conflict) = merge3(
                    &String::from_utf8_lossy(b),
                    &String::from_utf8_lossy(m),
                    &String::from_utf8_lossy(t),
                    label,
                );
                write(p, text.as_bytes())?;
                if conflict {
                    out.conflicts.push(p.clone());
                } else {
                    out.merged.push(p.clone());
                }
            }
            // deleted on one side, changed on the other: the changed one is kept, said
            (None, Some(t)) => {
                write(p, t)?;
                out.conflicts.push(p.clone());
            }
            (Some(_), None) => out.conflicts.push(p.clone()),
            (None, None) => {}
        }
    }
    Ok(out)
}

/// The files with conflict markers left in them.
pub(crate) fn with_markers(files: &BTreeMap<String, Vec<u8>>) -> Vec<String> {
    files
        .iter()
        .filter(|(_, b)| {
            String::from_utf8_lossy(b)
                .lines()
                .any(|l| l.starts_with(MARK) || l == "=======" || l.starts_with(">>>>>>> "))
        })
        .map(|(p, _)| p.clone())
        .collect()
}

/// Which lines of `x` and `y` are the same, in order (their longest common subsequence):
/// `x`'s index → `y`'s. Past a size, none (the whole file is the change).
fn matches(x: &[&str], y: &[&str]) -> Vec<Option<usize>> {
    let (n, m) = (x.len(), y.len());
    let mut out = vec![None; n];
    if n.saturating_mul(m) > 4_000_000 {
        return out;
    }
    let mut t = vec![vec![0u32; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            t[i][j] = if x[i] == y[j] {
                t[i + 1][j + 1] + 1
            } else {
                t[i + 1][j].max(t[i][j + 1])
            };
        }
    }
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        if x[i] == y[j] {
            out[i] = Some(j);
            i += 1;
            j += 1;
        } else if t[i + 1][j] >= t[i][j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    out
}

/// Three texts merged line by line: the regions where neither side changed the base are kept,
/// a region changed on one side takes that side, the same change on both is taken once, and
/// different changes are both kept between markers. With whether there was a conflict.
pub(crate) fn merge3(base: &str, mine: &str, theirs: &str, label: &str) -> (String, bool) {
    let (o, a, b): (Vec<&str>, Vec<&str>, Vec<&str>) = (
        base.lines().collect(),
        mine.lines().collect(),
        theirs.lines().collect(),
    );
    let (ma, mb) = (matches(&o, &a), matches(&o, &b));
    let (mut io, mut ia, mut ib) = (0usize, 0usize, 0usize);
    let mut out: Vec<&str> = Vec::new();
    let mut conflict = false;
    loop {
        // the lines the three have the same, from here
        let mut k = 0;
        while io + k < o.len() && ma[io + k] == Some(ia + k) && mb[io + k] == Some(ib + k) {
            k += 1;
        }
        if k > 0 {
            out.extend_from_slice(&o[io..io + k]);
            (io, ia, ib) = (io + k, ia + k, ib + k);
            continue;
        }
        if io >= o.len() && ia >= a.len() && ib >= b.len() {
            break;
        }
        // the next line of the base the three have again
        let next = (io..o.len()).find_map(|x| match (ma[x], mb[x]) {
            (Some(ja), Some(jb)) if ja >= ia && jb >= ib => Some((x, ja, jb)),
            _ => None,
        });
        match next {
            Some((x, ja, jb)) => {
                conflict |= chunk(&o[io..x], &a[ia..ja], &b[ib..jb], &mut out);
                (io, ia, ib) = (x, ja, jb);
            }
            None => {
                conflict |= chunk(&o[io..], &a[ia..], &b[ib..], &mut out);
                break;
            }
        }
    }
    let end = format!(">>>>>>> {label}");
    let mut text = out
        .iter()
        .map(|l| if *l == ">>>>>>> " { end.as_str() } else { l })
        .collect::<Vec<_>>()
        .join("\n");
    if !text.is_empty() && (mine.ends_with('\n') || theirs.ends_with('\n')) {
        text.push('\n');
    }
    (text, conflict)
}

/// A region where the three differ: one side's change, or both between markers (`true`).
fn chunk<'a>(o: &[&'a str], a: &[&'a str], b: &[&'a str], out: &mut Vec<&'a str>) -> bool {
    if a == o {
        out.extend_from_slice(b);
    } else if b == o || a == b {
        out.extend_from_slice(a);
    } else {
        out.push("<<<<<<< this draft");
        out.extend_from_slice(a);
        out.push("=======");
        out.extend_from_slice(b);
        out.push(">>>>>>> ");
        return true;
    }
    false
}
