//! Path-based exclusion rules (DESIGN §6.1, §17 decision 9). These are path
//! rules, never semantic judgements.

use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

/// Directory names skipped anywhere below a scan root (case-insensitive).
const DEFAULT_DIR_NAMES: &[&str] = &[
    ".trash", "node_modules", ".git", "target", "build", "dist", ".cache", "__pycache__", ".venv",
    "venv", "site-packages", "pytest-temp", "tmp", "temp", "logs",
];

/// Simple globs on a single component: `prefix*`, `*suffix`, or exact.
const DEFAULT_NAME_GLOBS: &[&str] = &["pytest-of-*", "*.app"];

/// Consecutive component sequences.
const DEFAULT_SEQUENCES: &[&[&str]] = &[&[".claude", "worktrees"]];

/// Absolute prefixes (unless the scan root itself lies inside one).
#[cfg(not(windows))]
const DEFAULT_ABS_PREFIXES: &[&str] =
    &["/private/tmp", "/tmp", "/private/var/folders", "/var/folders", "/Applications"];
#[cfg(windows)]
const DEFAULT_ABS_PREFIXES: &[&str] =
    &[r"C:\Windows", r"C:\Program Files", r"C:\Program Files (x86)", r"C:\ProgramData", r"C:\$Recycle.Bin"];

/// Folders below the home folder that hold application data, not the user's documents.
#[cfg(not(windows))]
const HOME_PREFIXES: &[&str] = &["Library", "Applications"];
#[cfg(windows)]
const HOME_PREFIXES: &[&str] = &["AppData"];

#[derive(Debug, Clone)]
pub struct ExcludeRules {
    dir_names: BTreeSet<String>,
    name_globs: BTreeSet<String>,
    sequences: Vec<Vec<String>>,
    prefixes: Vec<PathBuf>,
}

impl Default for ExcludeRules {
    fn default() -> Self {
        Self::with_home(dirs::home_dir().as_deref())
    }
}

impl ExcludeRules {
    /// Defaults, with `<home>/Library` (`<home>\AppData` on Windows) as an excluded prefix
    /// when `home` is known.
    pub fn with_home(home: Option<&Path>) -> Self {
        let mut prefixes: Vec<PathBuf> = DEFAULT_ABS_PREFIXES.iter().map(PathBuf::from).collect();
        if let Some(h) = home {
            prefixes.extend(HOME_PREFIXES.iter().map(|p| h.join(p)));
        }
        Self {
            dir_names: DEFAULT_DIR_NAMES.iter().map(|s| s.to_string()).collect(),
            name_globs: DEFAULT_NAME_GLOBS.iter().map(|s| s.to_string()).collect(),
            sequences: DEFAULT_SEQUENCES
                .iter()
                .map(|s| s.iter().map(|c| c.to_string()).collect())
                .collect(),
            prefixes,
        }
    }

    /// No rules at all.
    pub fn none() -> Self {
        Self {
            dir_names: BTreeSet::new(),
            name_globs: BTreeSet::new(),
            sequences: vec![],
            prefixes: vec![],
        }
    }

    pub fn add_dir_name(&mut self, name: &str) -> &mut Self {
        self.dir_names.insert(name.to_lowercase());
        self
    }
    /// Remove a default (or added) directory name or glob rule.
    pub fn remove_dir_name(&mut self, name: &str) -> &mut Self {
        let n = name.to_lowercase();
        self.dir_names.remove(&n);
        self.name_globs.remove(&n);
        self
    }
    pub fn add_name_glob(&mut self, glob: &str) -> &mut Self {
        self.name_globs.insert(glob.to_lowercase());
        self
    }
    pub fn add_prefix(&mut self, p: impl Into<PathBuf>) -> &mut Self {
        self.prefixes.push(p.into());
        self
    }
    pub fn remove_prefix(&mut self, p: &Path) -> &mut Self {
        self.prefixes.retain(|x| x != p);
        self
    }
    /// Exclude the app's own data directory (database, caches, parsed output).
    pub fn exclude_app_data_dir(&mut self, dir: impl Into<PathBuf>) -> &mut Self {
        self.add_prefix(dir)
    }

    fn name_matches(&self, comp: &str) -> bool {
        let c = comp.to_lowercase();
        if self.dir_names.contains(&c) {
            return true;
        }
        self.name_globs.iter().any(|g| {
            if let Some(p) = g.strip_suffix('*') {
                c.starts_with(p)
            } else if let Some(s) = g.strip_prefix('*') {
                c.ends_with(s)
            } else {
                &c == g
            }
        })
    }

    /// Is a directory (`path`, found while scanning `root`) excluded? Component
    /// rules apply to the part below `root`; prefix rules to the absolute path
    /// unless `root` itself is inside that prefix (an explicit root wins).
    pub fn is_dir_excluded(&self, path: &Path, root: &Path) -> bool {
        for p in &self.prefixes {
            if path.starts_with(p) && !root.starts_with(p) {
                return true;
            }
        }
        let rel = path.strip_prefix(root).unwrap_or(path);
        let comps: Vec<String> = rel
            .components()
            .filter_map(|c| match c {
                Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
                _ => None,
            })
            .collect();
        if comps.iter().any(|c| self.name_matches(c)) {
            return true;
        }
        self.sequences.iter().any(|seq| {
            !seq.is_empty()
                && comps.windows(seq.len()).any(|w| {
                    w.iter().zip(seq).all(|(a, b)| a.eq_ignore_ascii_case(b))
                })
        })
    }

    /// Is a file excluded? Only its parent directories are considered.
    pub fn is_excluded(&self, file: &Path, root: &Path) -> bool {
        match file.parent() {
            Some(dir) => self.is_dir_excluded(dir, root),
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules() -> ExcludeRules {
        ExcludeRules::with_home(Some(Path::new("/Users/me")))
    }
    fn ex(r: &ExcludeRules, p: &str) -> bool {
        r.is_excluded(Path::new(p), Path::new("/Users/me"))
    }

    #[test]
    fn defaults_exclude() {
        let r = rules();
        for p in [
            "/Users/me/proj/node_modules/x/a.pdf",
            "/Users/me/proj/.git/a.pdf",
            "/Users/me/proj/target/doc/a.pdf",
            "/Users/me/proj/build/a.pdf",
            "/Users/me/proj/dist/a.pdf",
            "/Users/me/.cache/a.pdf",
            "/Users/me/x/__pycache__/a.pdf",
            "/Users/me/x/.venv/lib/a.pdf",
            "/Users/me/x/venv/a.pdf",
            "/Users/me/x/site-packages/p/a.pdf",
            "/Users/me/Foo.app/Contents/a.pdf",
            "/Users/me/.Trash/a.pdf",
            "/Users/me/x/pytest-of-me/pytest-1/a.pdf",
            "/Users/me/x/pytest-temp/a.pdf",
            "/Users/me/x/Tmp/a.pdf",
            "/Users/me/x/logs/a.pdf",
            "/Users/me/repo/.claude/worktrees/w1/docs/a.pdf",
            #[cfg(not(windows))]
            "/Users/me/Library/Mail/a.pdf",
            #[cfg(not(windows))]
            "/private/tmp/a.pdf",
            #[cfg(not(windows))]
            "/var/folders/ab/T/a.pdf",
            #[cfg(windows)]
            "/Users/me/AppData/Local/x/a.pdf",
            #[cfg(windows)]
            r"C:\Program Files\App\a.pdf",
        ] {
            assert!(ex(&r, p), "{p} should be excluded");
        }
    }

    #[test]
    fn normal_paths_kept() {
        let r = rules();
        for p in [
            "/Users/me/Downloads/a.pdf",
            "/Users/me/Documents/papers/a.pdf",
            "/Users/me/.claude/notes/a.pdf",
            "/Users/me/Libraryish/a.pdf",
            "/Users/me/application.apps/a.pdf",
        ] {
            assert!(!ex(&r, p), "{p} should be kept");
        }
    }

    #[test]
    fn filename_itself_is_not_a_component_rule() {
        assert!(!ex(&rules(), "/Users/me/Downloads/build"));
    }

    #[test]
    fn explicit_root_inside_excluded_area_is_allowed() {
        let r = rules();
        let area = if cfg!(windows) { r"C:\ProgramData\x\t1" } else { "/var/folders/x/T/t1" };
        let area = Path::new(area);
        assert!(r.is_excluded(&area.join("a.pdf"), Path::new("/Users/me")));
        assert!(!r.is_excluded(&area.join("a.pdf"), area));
        // ...but component rules still apply below the root
        assert!(r.is_excluded(&area.join("node_modules").join("a.pdf"), area));
        // and a parent dir named like a rule above the root does not matter
        assert!(!r.is_excluded(Path::new("/Users/me/build/papers/a.pdf"), Path::new("/Users/me/build/papers")));
    }

    #[test]
    fn configurable() {
        let mut r = rules();
        r.remove_dir_name("build").remove_dir_name("*.app");
        assert!(!ex(&r, "/Users/me/proj/build/a.pdf"));
        assert!(!ex(&r, "/Users/me/Foo.app/a.pdf"));
        r.add_dir_name("Scratch").exclude_app_data_dir("/Users/me/Documents/paperca-data");
        assert!(ex(&r, "/Users/me/x/scratch/a.pdf"));
        assert!(ex(&r, "/Users/me/Documents/paperca-data/parsed/a.pdf"));
        assert!(!ExcludeRules::none().is_excluded(Path::new("/Users/me/Library/a.pdf"), Path::new("/Users/me")));
    }
}
