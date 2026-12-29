//! The results of the last 8 tool calls (G29 step 19, D12): a call with the same tool, the same
//! arguments and the same project inputs gets the same output without analyzing again.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::path::PathBuf;
use std::time::SystemTime;

use super::backend::{ProjectBackend, ToolError, ToolOutput, ToolRequest};
use crate::cache::Sha256;
use crate::check::ModuleOrigin;
use crate::resident::{FileStamp, STAMP_SHOWS_WRITES};

const ENTRIES: usize = 8;
const MAX_WATCHED_DIRS: usize = 256;
const MAX_WATCHED_ENTRIES: usize = 4096;

/// `FileStamp`-verified snapshot of a project's watched directories and source/manifest files.
/// Only populated when `STAMP_SHOWS_WRITES` holds and no watched directory or file falls inside
/// the `RACY` window at the time the project load started.
pub(crate) struct TreeHashCache {
    entries: Vec<(PathBuf, Option<FileStamp>)>,
    hash: String,
}

impl TreeHashCache {
    fn verify(&self) -> Option<String> {
        if !STAMP_SHOWS_WRITES {
            return None;
        }
        self.entries
            .iter()
            .all(|(path, expected)| &FileStamp::of(path) == expected)
            .then(|| self.hash.clone())
    }
}

/// Records a `FileStamp`-verified `TreeHashCache` for `project` when every watched directory and
/// source/manifest file is non-racy relative to `started_at`.
pub(crate) fn record_tree_hash(
    backend: &ProjectBackend,
    project: &crate::driver::Project,
    hash: &str,
    started_at: SystemTime,
) {
    if !STAMP_SHOWS_WRITES {
        return;
    }
    let Some(entries) = collect_tree_stamps(backend, project, started_at) else {
        if let Ok(mut guard) = backend.tree_hash.lock() {
            *guard = None;
        }
        return;
    };
    if let Ok(mut guard) = backend.tree_hash.lock() {
        *guard = Some(TreeHashCache {
            entries,
            hash: hash.to_owned(),
        });
    }
}

fn collect_tree_stamps(
    backend: &ProjectBackend,
    project: &crate::driver::Project,
    started_at: SystemTime,
) -> Option<Vec<(PathBuf, Option<FileStamp>)>> {
    // Skip the stamp cache when the project uses external path dependencies or `[sources]` rules
    // so ancestor symlink checks and `[sources]` exclusions stay handled by the full loader.
    if project.manifests.len() > 1
        || !project.inactive.is_empty()
        || project.cache_target.is_some()
        || project.manifests.iter().any(|manifest| {
            let sources = crate::package::sources_of(&manifest.text);
            manifest
                .package
                .as_ref()
                .is_some_and(|package| package.root != backend.root)
                || !sources.excludes.is_empty()
                || !sources.targets.is_empty()
                || manifest.text.contains("[sources]")
        })
    {
        return None;
    }
    let mut watched: BTreeMap<PathBuf, Option<FileStamp>> = BTreeMap::new();
    let mut roots: BTreeSet<PathBuf> = BTreeSet::new();
    roots.insert(backend.root.clone());
    let mut stack: Vec<PathBuf> = roots.into_iter().collect();
    let mut seen_dirs: BTreeSet<PathBuf> = BTreeSet::new();
    while let Some(dir) = stack.pop() {
        if !seen_dirs.insert(dir.clone()) {
            continue;
        }
        if seen_dirs.len() > MAX_WATCHED_DIRS || watched.len() > MAX_WATCHED_ENTRIES {
            return None;
        }
        let meta = fs::symlink_metadata(&dir).ok()?;
        if !meta.is_dir() || meta.file_type().is_symlink() {
            return None;
        }
        let stamp = FileStamp::from_metadata(&meta);
        if stamp.is_racy(started_at) {
            return None;
        }
        watched.insert(dir.clone(), Some(stamp));
        let entries = fs::read_dir(&dir).ok()?;
        for entry in entries {
            let entry = entry.ok()?;
            let name = entry.file_name();
            if name.to_string_lossy().starts_with('.') {
                continue;
            }
            let file_type = entry.file_type().ok()?;
            if file_type.is_symlink() {
                return None;
            }
            if file_type.is_dir() {
                let subdir = entry.path();
                let marker = subdir.join(".tsuzuri-kg");
                if let Ok(marker_meta) = fs::symlink_metadata(&marker)
                    && marker_meta.is_file()
                    && !marker_meta.file_type().is_symlink()
                {
                    let marker_stamp = FileStamp::from_metadata(&marker_meta);
                    if marker_stamp.is_racy(started_at) {
                        return None;
                    }
                    watched.insert(marker, Some(marker_stamp));
                    continue;
                }
                stack.push(subdir);
            }
        }
    }
    for name in ["Tsuzuri.toml", "Tsuzuri.lock"] {
        let path = backend.root.join(name);
        let stamp = FileStamp::of(&path);
        if stamp.is_some_and(|s| !s.regular || s.is_racy(started_at)) {
            return None;
        }
        watched.insert(path, stamp);
    }
    for source in project
        .sources
        .iter()
        .chain(&project.inactive)
        .filter(|s| s.origin == ModuleOrigin::User)
        .chain(&project.manifests)
    {
        if watched.len() > MAX_WATCHED_ENTRIES {
            return None;
        }
        let stamp = FileStamp::of(&source.path)?;
        if !stamp.regular || stamp.is_racy(started_at) {
            return None;
        }
        watched.insert(source.path.clone(), Some(stamp));
    }
    Some(watched.into_iter().collect())
}

#[derive(Default)]
pub struct ResultCache {
    entries: VecDeque<(String, ToolOutput)>,
}

impl ResultCache {
    fn get(&mut self, key: &str) -> Option<ToolOutput> {
        let at = self.entries.iter().position(|(entry, _)| entry == key)?;
        let entry = self.entries.remove(at)?;
        let output = entry.1.clone();
        self.entries.push_front(entry);
        Some(output)
    }

    fn put(&mut self, key: String, output: ToolOutput) {
        self.entries.retain(|(entry, _)| *entry != key);
        self.entries.push_front((key, output));
        self.entries.truncate(ENTRIES);
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.entries.len()
    }
}

/// The inputs a tool reads: the sources and manifests of the project it analyzes (by the hash of
/// the KG's inputs; for `tz_check` and `tz_fix_plan`, the project at their `path`), the edition of
/// the root's manifest for the guide, nothing for `explain`, `None` for a tool whose inputs are
/// other directories (`tz_impact`) and for a path that does not load, which are not cached.
fn inputs(backend: &ProjectBackend, request: &ToolRequest<'_>) -> Option<String> {
    let hash = |project: &crate::driver::Project| {
        crate::kg::input::hex(&crate::kg::input::source_hash(project))
    };
    match request.name {
        "tz_guide" | "tz_explain" => Some(String::new()),
        "tz_impact" => None,
        "tz_check" | "tz_fix_plan" => {
            let path = request
                .arguments
                .get("path")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            let input =
                super::path::resolve_path(&backend.root, path, super::path::Wanted::Source).ok()?;
            super::check::load_for_check(&input)
                .ok()
                .map(|project| hash(&project))
        }
        _ => {
            if let Some(verified) = backend
                .tree_hash
                .lock()
                .ok()
                .and_then(|guard| guard.as_ref().and_then(TreeHashCache::verify))
                && super::knowledge::has_cached(backend, &verified)
            {
                if let Ok(mut slot) = backend.verified_hash.lock() {
                    *slot = Some(verified.clone());
                }
                return Some(verified);
            }
            let started_at = SystemTime::now();
            crate::driver::Project::load_for_tests(&backend.root)
                .ok()
                .map(|project| {
                    let h = hash(&project);
                    record_tree_hash(backend, &project, &h, started_at);
                    if let Ok(mut preloaded) = backend.preloaded.lock() {
                        *preloaded = Some((project, h.clone()));
                    }
                    h
                })
        }
    }
}

/// The output of `request` from the cache, or from `compute` (then cached; errors are not).
pub fn cached(
    backend: &ProjectBackend,
    request: &ToolRequest<'_>,
    compute: impl FnOnce(&ToolRequest<'_>) -> Result<ToolOutput, ToolError>,
) -> Result<ToolOutput, ToolError> {
    let Some(inputs) = inputs(backend, request) else {
        return compute(request);
    };
    let arguments = serde_json::to_string(request.arguments).unwrap_or_default();
    let key_of = |inputs: &str| {
        let mut hash = Sha256::new();
        hash.field("tool", request.name.as_bytes());
        hash.field("arguments", arguments.as_bytes());
        hash.field("inputs", inputs.as_bytes());
        hash.hex()
    };
    let key = key_of(&inputs);
    if let Some(output) = backend
        .results
        .lock()
        .ok()
        .and_then(|mut cache| cache.get(&key))
    {
        if let Ok(mut preloaded) = backend.preloaded.lock() {
            *preloaded = None;
        }
        if let Ok(mut verified) = backend.verified_hash.lock() {
            *verified = None;
        }
        return Ok(output);
    }
    if let Ok(mut analyzed) = backend.analyzed.lock() {
        *analyzed = None;
    }
    let result = compute(request);
    if let Ok(mut preloaded) = backend.preloaded.lock() {
        *preloaded = None;
    }
    if let Ok(mut verified) = backend.verified_hash.lock() {
        *verified = None;
    }
    let output = result?;
    // The answer is filed under the inputs that the tool read, which a save between the two loads
    // makes other than `inputs`; a tool that reads none (`tz_explain`) answers for no inputs, and
    // one that did not say what it read is not kept.
    let analyzed = backend
        .analyzed
        .lock()
        .ok()
        .and_then(|mut analyzed| analyzed.take());
    let key = match analyzed {
        Some(read) => Some(key_of(&read)),
        None if inputs.is_empty() => Some(key),
        None => None,
    };
    if let Some(key) = key
        && let Ok(mut cache) = backend.results.lock()
    {
        cache.put(key, output.clone());
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A save between the hash of the inputs and the tool's own load: the answer is filed under
    /// what the tool read, so going back to the first version analyzes it again.
    #[test]
    fn an_answer_is_filed_under_what_the_tool_read() {
        let directory = crate::driver::TemporaryDirectory::new(&std::env::temp_dir()).unwrap();
        let root = crate::mcp::project_root(&directory.path).unwrap();
        let main = root.join("Main.tz");
        let first = "def scale :: i64 -> i64 = \\n -> n * 2\n\nscale 21\n";
        let second = "def scale :: i64 -> i64 = \\n ->\n    let spare = 1\n    n * 2\n\nscale 21\n";
        std::fs::write(&main, first).unwrap();
        let backend = ProjectBackend::new(&crate::mcp::Options {
            root: root.clone(),
            kg_dir: None,
        });
        let arguments = json!({});
        let cancel = super::super::backend::Cancel::new();
        let request = ToolRequest {
            name: "tz_check",
            arguments: &arguments,
            cancel: &cancel,
        };
        let saved = cached(&backend, &request, |request| {
            std::fs::write(&main, second).unwrap();
            super::super::check::run(&backend, request)
        })
        .unwrap();
        assert_eq!(saved.structured["warnings"], 1);
        std::fs::write(&main, first).unwrap();
        let own = cached(&backend, &request, |request| {
            super::super::check::run(&backend, request)
        })
        .unwrap();
        assert_eq!(own.structured["warnings"], 0);
        std::fs::write(&main, second).unwrap();
        let again = cached(&backend, &request, |_| {
            panic!("the second version's answer is kept")
        })
        .unwrap();
        assert_eq!(again, saved);
    }

    #[test]
    fn keeps_the_last_eight() {
        let mut cache = ResultCache::default();
        let output = |n: i64| ToolOutput {
            text: n.to_string(),
            structured: json!({"n": n}),
        };
        for n in 0..10 {
            cache.put(n.to_string(), output(n));
        }
        assert_eq!(cache.len(), 8);
        assert!(cache.get("0").is_none() && cache.get("1").is_none());
        assert_eq!(cache.get("2"), Some(output(2)));
        cache.put("10".into(), output(10));
        // 2 was used last, so 3 went.
        assert!(cache.get("3").is_none());
        assert!(cache.get("2").is_some());
    }

    #[cfg(unix)]
    #[test]
    fn tree_hash_reuses_snapshot_and_invalidates_on_source_add_or_remove() {
        use std::time::Duration;
        let directory = crate::driver::TemporaryDirectory::new(&std::env::temp_dir()).unwrap();
        let root = crate::mcp::project_root(&directory.path).unwrap();
        std::fs::write(
            root.join("Main.tz"),
            "def main :: unit -> i32 = \\() -> 0\n",
        )
        .unwrap();
        let backend = ProjectBackend::new(&crate::mcp::Options {
            root: root.clone(),
            kg_dir: None,
        });
        let project = crate::driver::Project::load_for_tests(&root).unwrap();
        let hash = crate::kg::input::hex(&crate::kg::input::source_hash(&project));
        // Deterministic future `started_at` past the 2-second FAT RACY window (no sleep).
        let after_racy = SystemTime::now() + crate::resident::RACY + Duration::from_secs(2);
        record_tree_hash(&backend, &project, &hash, after_racy);
        let hit = backend
            .tree_hash
            .lock()
            .unwrap()
            .as_ref()
            .and_then(TreeHashCache::verify);
        assert_eq!(hit.as_deref(), Some(hash.as_str()));

        // Adding a new source updates the directory stamp and invalidates the snapshot.
        let extra = root.join("Extra.tz");
        std::fs::write(&extra, "def helper :: i64 = 1\n").unwrap();
        let after_add = backend
            .tree_hash
            .lock()
            .unwrap()
            .as_ref()
            .and_then(TreeHashCache::verify);
        assert_eq!(after_add, None);

        // Recording after add hits again, then removing the source invalidates it.
        let project2 = crate::driver::Project::load_for_tests(&root).unwrap();
        let hash2 = crate::kg::input::hex(&crate::kg::input::source_hash(&project2));
        let after_racy2 = SystemTime::now() + crate::resident::RACY + Duration::from_secs(2);
        record_tree_hash(&backend, &project2, &hash2, after_racy2);
        assert_eq!(
            backend
                .tree_hash
                .lock()
                .unwrap()
                .as_ref()
                .and_then(TreeHashCache::verify)
                .as_deref(),
            Some(hash2.as_str())
        );
        std::fs::remove_file(&extra).unwrap();
        assert_eq!(
            backend
                .tree_hash
                .lock()
                .unwrap()
                .as_ref()
                .and_then(TreeHashCache::verify),
            None
        );
    }
}
