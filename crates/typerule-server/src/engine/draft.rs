//! A draft (docs/cloud/drafts.md): a copy of production, its data and its code, where the code
//! is edited from the browser without git. Who runs the server (the cloud's node) gives the
//! files production runs and where the versions of the draft go ([`Drafts`]). The changes are
//! the draft's files against production's; applying a version is the release of `dev.rs`
//! without the commit (check, tests, a dry run on the data, the database brought to the new
//! model), and the version is kept by the node; publishing sends the files to production.

use super::*;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::Path;

/// What drafts need from who runs the server: in production, a way to open one; in a draft,
/// production's files and where its versions go.
pub trait Drafts: Send + Sync {
    /// In a draft, the files production runs: what its changes are measured against. `None`
    /// in production.
    fn base(&self) -> Option<PathBuf>;
    /// In production: the draft of the user `login` (made if they have none), with a link that
    /// signs them in there. Called off the engines: making it copies production's data.
    fn open(&self, _login: &str) -> Result<J, String> {
        Err("drafts are opened from production".into())
    }
    /// A version of the draft has been applied: the node keeps `root`'s files as it.
    fn saved(&self, root: &Path, version: &str, message: &str, login: &str) -> Result<(), String>;
    /// The draft goes to production: committed to the repository production deploys from,
    /// or deployed. What happened, for the editor.
    fn publish(&self, root: &Path, message: &str, login: &str) -> Result<J, String>;
    /// What the editor shows of the draft: `production` (its address), `publishes_to`, and
    /// `versions` (`[{sha, author, at, message}]`, the newest first).
    fn info(&self) -> J;
    /// What the editor shows beside the code, asked while it is open (off the engines): the
    /// base, what production has past it (`behind`), how old the data is, how the last
    /// publish goes, the other drafts.
    fn status(&self) -> Result<J, String> {
        Err("not a draft".into())
    }
    /// The sources to merge into the draft: production's now (`from` none), or another
    /// draft's (its host).
    fn pull(&self, _from: Option<&str>) -> Result<Pulled, String> {
        Err("not a draft".into())
    }
    /// Production's sources merged: they are the draft's base now.
    fn pulled(&self, _p: &Pulled) -> Result<(), String> {
        Ok(())
    }
    /// The draft's data copied from production again (it restarts for it). Off the engines.
    fn refresh(&self) -> Result<J, String> {
        Err("not a draft".into())
    }
}

/// Sources to merge into a draft ([`Drafts::pull`]).
pub struct Pulled {
    /// their files, in a folder
    pub files: PathBuf,
    /// what they are, for the conflict markers and the editor
    pub label: String,
    /// from production: the base the draft has once merged (for who runs it)
    pub base: Option<J>,
}

/// `path → contents` of the project's files (the ones the editor lists).
pub(super) fn files_of(root: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut list = Vec::new();
    super::dev::collect_files(root, &mut list);
    list.into_iter()
        .filter_map(|p| std::fs::read(root.join(&p)).ok().map(|b| (p, b))) // fallback: a file gone meanwhile: not part of the version
        .collect()
}

/// The version of a set of files: the same files, the same version.
pub(super) fn version_of(files: &BTreeMap<String, Vec<u8>>) -> String {
    let mut h = Sha256::new();
    for (p, b) in files {
        h.update(p.as_bytes());
        h.update([0]);
        h.update((b.len() as u64).to_le_bytes());
        h.update(b);
    }
    h.finalize()
        .iter()
        .take(20)
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// `path → status` of the files that differ from production, as git says it: M, ?? (new), D.
pub(super) fn changes(root: &Path, base: &Path) -> HashMap<String, String> {
    let (now, before) = (files_of(root), files_of(base));
    let mut out = HashMap::new();
    for (p, b) in &now {
        match before.get(p) {
            None => {
                out.insert(p.clone(), "??".into());
            }
            Some(o) if o != b => {
                out.insert(p.clone(), "M".into());
            }
            _ => {}
        }
    }
    for p in before.keys().filter(|p| !now.contains_key(*p)) {
        out.insert(p.clone(), "D".into());
    }
    out
}

/// The draft's changes against production as a unified diff, as `git diff` writes it.
pub(super) fn diff(root: &Path, base: &Path) -> String {
    let (now, before) = (files_of(root), files_of(base));
    let mut paths: Vec<&String> = now.keys().chain(before.keys()).collect();
    paths.sort();
    paths.dedup();
    let mut out = String::new();
    for p in paths {
        let (a, b) = (before.get(p), now.get(p));
        if a == b {
            continue;
        }
        let text = |x: Option<&Vec<u8>>| x.map(|b| String::from_utf8_lossy(b).to_string());
        let (a, b) = (text(a), text(b));
        out.push_str(&format!("diff --git a/{p} b/{p}\n"));
        out.push_str(&match &a {
            Some(_) => format!("--- a/{p}\n"),
            None => "--- /dev/null\n".into(),
        });
        out.push_str(&match &b {
            Some(_) => format!("+++ b/{p}\n"),
            None => "+++ /dev/null\n".into(),
        });
        out.push_str(&hunks(
            a.as_deref().unwrap_or(""), // fallback: a new file was empty before
            b.as_deref().unwrap_or(""), // fallback: a deleted file is empty after
        ));
    }
    out
}

/// The lines that changed between two texts, with three lines around them.
fn hunks(a: &str, b: &str) -> String {
    let (x, y): (Vec<&str>, Vec<&str>) = (a.lines().collect(), b.lines().collect());
    // the longest common subsequence of lines; past a size, the whole file is the change
    let ops: Vec<(char, &str)> = if x.len().saturating_mul(y.len()) > 4_000_000 {
        x.iter()
            .map(|l| ('-', *l))
            .chain(y.iter().map(|l| ('+', *l)))
            .collect()
    } else {
        let (n, m) = (x.len(), y.len());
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
        let (mut i, mut j, mut ops) = (0, 0, Vec::new());
        while i < n || j < m {
            if i < n && j < m && x[i] == y[j] {
                ops.push((' ', x[i]));
                i += 1;
                j += 1;
            } else if j < m && (i == n || t[i][j + 1] >= t[i + 1][j]) {
                ops.push(('+', y[j]));
                j += 1;
            } else {
                ops.push(('-', x[i]));
                i += 1;
            }
        }
        ops
    };
    const CONTEXT: usize = 3;
    let changed: Vec<usize> = (0..ops.len()).filter(|k| ops[*k].0 != ' ').collect();
    let mut out = String::new();
    let mut k = 0;
    while k < changed.len() {
        // a hunk: the changes closer than twice the context, with the context around them
        let start = changed[k].saturating_sub(CONTEXT);
        let mut last = changed[k];
        while k + 1 < changed.len() && changed[k + 1] <= last + 2 * CONTEXT + 1 {
            k += 1;
            last = changed[k];
        }
        let end = (last + CONTEXT + 1).min(ops.len());
        // the line numbers where the hunk starts, in the old text and the new one
        let (mut la, mut lb) = (1, 1);
        for (c, _) in &ops[..start] {
            if *c != '+' {
                la += 1;
            }
            if *c != '-' {
                lb += 1;
            }
        }
        let part = &ops[start..end];
        let na = part.iter().filter(|(c, _)| *c != '+').count();
        let nb = part.iter().filter(|(c, _)| *c != '-').count();
        let la = if na == 0 { la - 1 } else { la };
        let lb = if nb == 0 { lb - 1 } else { lb };
        out.push_str(&format!("@@ -{la},{na} +{lb},{nb} @@\n"));
        for (c, l) in part {
            out.push_str(&format!("{c}{l}\n"));
        }
        k += 1;
    }
    out
}

impl Engine {
    /// `POST /v1/dev/publish`: the draft, as it runs, to production.
    pub(super) fn dev_publish(&mut self, who: &Principal, message: &str) -> Result<Reply, Fail> {
        let login = self.editor_login(who)?;
        let Some((draft, base)) = self.draft_of() else {
            return Err((
                409,
                "this is not a draft: production is published with a commit".into(),
            ));
        };
        let message = message.trim();
        if message.is_empty() || message.len() > 2000 {
            return Err((400, "a message is required: what changes, and why".into()));
        }
        let files = files_of(&self.root);
        if files == files_of(&base) {
            return Err((409, "the draft is the same as production".into()));
        }
        let marked = super::merge::with_markers(&files);
        if !marked.is_empty() {
            return Err((
                409,
                format!("conflicts to resolve in {}", marked.join(", ")),
            ));
        }
        // what goes to production is what the draft has run on its data
        let version = version_of(&files);
        if self.running_version()?.as_deref() != Some(version.as_str()) {
            return Err((
                409,
                "the draft has changes not applied yet: apply them first, so that they run on the data before production"
                    .into(),
            ));
        }
        let done = draft
            .publish(&self.root, message, &login)
            .map_err(|e| (502, format!("publishing: {e}")))?;
        crate::ops!(
            "info",
            "code",
            "the draft {version} published by {login}: {message}"
        );
        Ok(reply(200, json!({ "version": version, "published": done })))
    }

    /// Apply a version of the draft, checked, tested and tried on the data by `dev_commit`:
    /// the database brought to it, the node told to keep it, the server on it.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn draft_apply(
        &mut self,
        draft: std::sync::Arc<dyn Drafts>,
        version: String,
        project: Project,
        checked: Checked,
        mut steps: Vec<J>,
        message: &str,
        login: &str,
    ) -> Result<Reply, Fail> {
        let failed = |mut steps: Vec<J>, step: &str, e: String| {
            steps.push(json!({ "step": step, "ok": false, "detail": e }));
            Ok(reply(
                422,
                json!({ "error": format!("{step}: {e}"), "steps": steps, "diagnostics": null }),
            ))
        };
        let Some(model) = checked.model.as_ref() else {
            return failed(steps, "apply", "the code has no model".into());
        };
        let label = format!("draft {}: {message} ({login})", &version[..10]);
        let applied = typerule_store::ops::deploy(
            &self.url,
            model,
            &checked.report,
            &self.root,
            now(),
            false,
            &label,
        )
        .inspect(|_| self.sequencer_reload())
        .and_then(|_| {
            Database::open(&self.url, model, &checked.report)
                .and_then(|mut db| db.set_meta("code_commit", &version))
        });
        if let Err(e) = applied {
            return failed(steps, "apply", e);
        }
        steps.push(json!({ "step": "apply", "ok": true, "detail": "the draft's database and server on the new version" }));
        // the version is applied whatever happens to keeping it: the files are still here
        steps.push(match draft.saved(&self.root, &version, message, login) {
            Ok(()) => json!({ "step": "save", "ok": true, "detail": version }),
            Err(e) => json!({ "step": "save", "ok": false, "detail": format!("the version runs, but was not kept: {e}") }),
        });
        self.reload(project, checked).map_err(|e| (500, e))?;
        Ok(reply(
            200,
            json!({ "sha": version, "steps": steps, "deployed": true }),
        ))
    }

    /// This server is a draft: who runs it, and production's files.
    pub(super) fn draft_of(&self) -> Option<(std::sync::Arc<dyn Drafts>, PathBuf)> {
        let d = self.draft.clone()?;
        let base = d.base()?;
        Some((d, base))
    }

    /// `/v1/dev/draft`: who may open a draft of production (a person who may edit `User.roles`,
    /// signed in; an agent or a token does not), and with which login.
    pub(super) fn draft_who(&mut self, who: &Principal) -> Result<Reply, Fail> {
        let admin = self.who(who)?.admin && who.kind == "session";
        let checked = self.checked.clone();
        let login = match checked.model.as_ref() {
            Some(m) => self.login_of(m, who.user_id),
            None => String::new(),
        };
        Ok(reply(200, json!({ "admin": admin, "login": login })))
    }

    /// `POST /v1/dev/pull {from?}`: production's changes since the draft's base (or another
    /// draft's) merged into its files, three ways. What changed, and the conflicts left.
    pub(super) fn dev_pull(&mut self, who: &Principal, from: Option<&str>) -> Result<Reply, Fail> {
        let _login = self.editor_login(who)?;
        let Some((draft, base)) = self.draft_of() else {
            return Err((409, "this is not a draft".into()));
        };
        let theirs = draft
            .pull(from)
            .map_err(|e| (502, format!("pulling: {e}")))?;
        let mine = files_of(&self.root);
        let merged = super::merge::merge_into(
            &self.root,
            &files_of(&base),
            &mine,
            &files_of(&theirs.files),
            &theirs.label,
        )
        .map_err(|e| (500, e))?;
        self.dev_generation += 1;
        if theirs.base.is_some() {
            draft
                .pulled(&theirs)
                .map_err(|e| (502, format!("pulled, but: {e}")))?;
        }
        crate::ops!(
            "info",
            "code",
            "the draft pulled {}: {} taken, {} merged, {} conflicts",
            theirs.label,
            merged.taken.len() + merged.added.len() + merged.deleted.len(),
            merged.merged.len(),
            merged.conflicts.len()
        );
        Ok(reply(
            200,
            json!({ "from": theirs.label, "result": merged, "changes": self.changes() }),
        ))
    }

    /// The editor's gate to the calls made off the engines (`/v1/dev/draft/status`, `/refresh`):
    /// who may edit the code of this draft.
    pub(super) fn draft_gate(&mut self, who: &Principal) -> Result<Reply, Fail> {
        let login = self.editor_login(who)?;
        if self.draft_of().is_none() {
            return Err((409, "this is not a draft".into()));
        }
        Ok(reply(200, json!({ "login": login })))
    }

    /// The version of the code the database runs (`code_commit`): a commit, or a draft's version.
    /// A draft runs what it applied last, as who runs it keeps it (its data copied again is
    /// migrated to it when it wakes).
    pub(super) fn running_version(&mut self) -> Result<Option<String>, Fail> {
        if let Some((d, _)) = self.draft_of() {
            if let Some(v) = d.info()["versions"][0]["sha"].as_str() {
                return Ok(Some(v.to_string()));
            }
        }
        let checked = self.checked.clone();
        let Some(model) = checked.model.as_ref() else {
            return Ok(None);
        };
        let mut db = Database::open(&self.url, model, &checked.report).map_err(|e| (500, e))?;
        db.meta("code_commit").map_err(|e| (500, e))
    }
}
