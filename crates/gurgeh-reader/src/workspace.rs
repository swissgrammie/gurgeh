//! Multi-repo workspace discovery (ITW-62).
//!
//! A session started in a workspace directory (a plain directory holding many
//! git clones) touches files across several repos. Repo roots are derived
//! from the changed files themselves — for each path, the nearest ancestor
//! directory containing `.jj` or `.git` — plus the root enclosing the session
//! cwd when one exists. Discovery-based, not config-based: nothing to
//! maintain, handles the agent `cd`-ing anywhere, and files outside any repo
//! simply contribute nothing (transcript-only fidelity, unchanged).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Discover the set of repo roots relevant to a session: the root enclosing
/// `cwd` (if any) plus the root enclosing each changed file. Relative file
/// paths are resolved against `cwd`. Returns sorted, deduplicated directory
/// paths; empty when neither cwd nor any file sits inside a repo.
#[allow(
    clippy::excessive_nesting,
    reason = "sequential guard chain over discovered roots"
)]
pub fn discover_repo_roots(cwd: &str, files: &[String]) -> Vec<String> {
    let cwd_path = Path::new(cwd);
    // Memoize per starting directory: many files share parents, and the walk
    // is pure filesystem stat.
    let mut memo: HashMap<PathBuf, Option<PathBuf>> = HashMap::new();
    let mut roots: Vec<String> = Vec::new();

    let mut add = |dir: &Path, memo: &mut HashMap<PathBuf, Option<PathBuf>>| {
        if let Some(root) = enclosing_repo_root(dir, memo) {
            if let Some(s) = root.to_str() {
                if !roots.iter().any(|r| r == s) {
                    roots.push(s.to_string());
                }
            }
        }
    };

    add(cwd_path, &mut memo);
    for file in files {
        let path = if Path::new(file).is_absolute() {
            PathBuf::from(file)
        } else {
            cwd_path.join(file)
        };
        // Walk from the file's parent: the file itself may no longer exist,
        // but its repo does.
        if let Some(parent) = path.parent() {
            add(parent, &mut memo);
        }
    }

    roots.sort();
    roots
}

/// Repo shown by directory name, not full path noise (dashboards, CLI
/// sections, error messages).
pub fn repo_display_name(root: &str) -> &str {
    Path::new(root)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(root)
}

/// Nearest ancestor of `dir` (including `dir` itself) containing `.jj` or
/// `.git`. Lexical walk — no canonicalization, so the returned root keeps the
/// same path form the session recorded.
fn enclosing_repo_root(
    dir: &Path,
    memo: &mut HashMap<PathBuf, Option<PathBuf>>,
) -> Option<PathBuf> {
    if let Some(cached) = memo.get(dir) {
        return cached.clone();
    }
    let mut walked: Vec<PathBuf> = Vec::new();
    let mut current = Some(dir.to_path_buf());
    let mut found: Option<PathBuf> = None;
    while let Some(d) = current {
        if let Some(cached) = memo.get(&d) {
            found.clone_from(cached);
            break;
        }
        // `.git` may be a FILE (linked worktree / submodule checkout — the
        // shape Claude Code's worktree isolation creates, ITW-68), so any
        // existing `.git` counts. `.jj` is always a directory.
        if d.join(".jj").is_dir() || d.join(".git").exists() {
            found = Some(d);
            break;
        }
        walked.push(d.clone());
        current = d.parent().map(Path::to_path_buf);
    }
    for d in walked {
        memo.insert(d, found.clone());
    }
    memo.insert(dir.to_path_buf(), found.clone());
    found
}

#[cfg(test)]
#[allow(
    clippy::indexing_slicing,
    reason = "test fixtures with known shapes — positional assertion idiom"
)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn mkrepo(base: &Path, name: &str) -> PathBuf {
        let root = base.join(name);
        std::fs::create_dir_all(root.join(".git")).unwrap();
        root
    }

    fn s(p: &Path) -> String {
        p.to_str().unwrap().to_string()
    }

    #[test]
    fn cwd_inside_repo_is_discovered_with_no_files() {
        let ws = TempDir::new().unwrap();
        let repo = mkrepo(ws.path(), "solo");
        let roots = discover_repo_roots(repo.to_str().unwrap(), &[]);
        assert_eq!(roots, vec![s(&repo)]);
    }

    #[test]
    fn cwd_in_repo_subdirectory_resolves_to_the_repo_root() {
        let ws = TempDir::new().unwrap();
        let repo = mkrepo(ws.path(), "solo");
        let sub = repo.join("crates").join("deep");
        std::fs::create_dir_all(&sub).unwrap();
        let roots = discover_repo_roots(sub.to_str().unwrap(), &[]);
        assert_eq!(roots, vec![s(&repo)]);
    }

    #[test]
    fn files_across_multiple_repos_are_all_discovered() {
        // The heirloomx shape: cwd is a plain workspace dir, changes land in
        // two of its clones.
        let ws = TempDir::new().unwrap();
        let a = mkrepo(ws.path(), "repo-a");
        let b = mkrepo(ws.path(), "repo-b");
        std::fs::create_dir_all(a.join("src")).unwrap();
        let files = vec![
            s(&a.join("src").join("main.rs")),
            s(&b.join("README.md")),
            s(&ws.path().join("loose-notes.md")), // outside any repo
        ];
        let mut expected = vec![s(&a), s(&b)];
        expected.sort();
        let roots = discover_repo_roots(ws.path().to_str().unwrap(), &files);
        assert_eq!(roots, expected, "both repos found, loose file ignored");
    }

    #[test]
    fn nearest_root_wins_for_nested_repos() {
        let ws = TempDir::new().unwrap();
        let outer = mkrepo(ws.path(), "outer");
        let inner = mkrepo(&outer, "inner");
        let files = vec![s(&inner.join("file.rs"))];
        let roots = discover_repo_roots(ws.path().to_str().unwrap(), &files);
        assert_eq!(roots, vec![s(&inner)], "inner repo shadows outer");
    }

    #[test]
    fn jj_only_repo_is_discovered() {
        let ws = TempDir::new().unwrap();
        let root = ws.path().join("jj-native");
        std::fs::create_dir_all(root.join(".jj")).unwrap();
        let files = vec![s(&root.join("x.txt"))];
        let roots = discover_repo_roots(ws.path().to_str().unwrap(), &files);
        assert_eq!(roots, vec![s(&root)]);
    }

    #[test]
    fn relative_file_paths_resolve_against_cwd() {
        let ws = TempDir::new().unwrap();
        let repo = mkrepo(ws.path(), "rel");
        std::fs::create_dir_all(repo.join("src")).unwrap();
        let roots = discover_repo_roots(repo.to_str().unwrap(), &["src/lib.rs".to_string()]);
        assert_eq!(roots, vec![s(&repo)]);
    }

    #[test]
    fn duplicate_files_in_one_repo_yield_one_root() {
        let ws = TempDir::new().unwrap();
        let repo = mkrepo(ws.path(), "dedup");
        let files = vec![s(&repo.join("a.rs")), s(&repo.join("b.rs"))];
        let roots = discover_repo_roots(ws.path().to_str().unwrap(), &files);
        assert_eq!(roots, vec![s(&repo)]);
    }

    #[test]
    fn git_file_worktree_is_discovered_as_a_repo_root() {
        // A linked git worktree (or submodule checkout) has `.git` as a FILE
        // pointing at the main repo — Claude Code's worktree isolation
        // creates exactly this shape (ITW-68). It must count as a repo root.
        let ws = TempDir::new().unwrap();
        let wt = ws.path().join("feature-worktree");
        std::fs::create_dir_all(&wt).unwrap();
        std::fs::write(
            wt.join(".git"),
            "gitdir: /some/main/repo/.git/worktrees/feature-worktree\n",
        )
        .unwrap();
        let files = vec![s(&wt.join("src").join("lib.rs"))];
        let roots = discover_repo_roots(ws.path().to_str().unwrap(), &files);
        assert_eq!(roots, vec![s(&wt)]);
    }

    #[test]
    fn nested_git_file_worktree_shadows_enclosing_repo() {
        // Worktree checked out INSIDE a real repo dir: nearest marker wins,
        // same precedence rule as nested .git directories.
        let ws = TempDir::new().unwrap();
        let outer = mkrepo(ws.path(), "outer");
        let wt = outer.join("wt");
        std::fs::create_dir_all(&wt).unwrap();
        std::fs::write(wt.join(".git"), "gitdir: elsewhere\n").unwrap();
        let files = vec![s(&wt.join("file.rs"))];
        let roots = discover_repo_roots(ws.path().to_str().unwrap(), &files);
        assert_eq!(roots, vec![s(&wt)], "worktree shadows the outer repo");
    }

    #[test]
    fn nothing_in_any_repo_yields_empty() {
        let ws = TempDir::new().unwrap();
        let files = vec![s(&ws.path().join("stray.md"))];
        let roots = discover_repo_roots(ws.path().to_str().unwrap(), &files);
        assert!(roots.is_empty());
    }
}
