//! Writing the knowledge graph of an analysis (G27 §4–§6, D-60): `plan` decides before the
//! analysis whether anything is written (a fresh graph is left alone, and the analysis then runs
//! without a capture); `finish` builds the files from the analysis and publishes them. A failed
//! analysis writes a minimal graph: the marker, `manifest.json` with `complete: false`, and
//! `diag.jsonl`.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use super::KgModel;
use super::input::{digest, hex, source_hash, stamp};
use super::manifest::{Freshness, Manifest, ModuleEntry, SCHEMA, compiler, inspect};
use super::settings::KgSettings;
use super::store::KgData;
use super::write::{Files, MANIFEST, marker_stamp, not_ours, read_marker};
use crate::check::CheckedModule;
use crate::check::kg_capture::Capture;
use crate::diagnostic::{Diagnostic, DiagnosticKind, DiagnosticSet, Span, json_string};
use crate::driver::{AnalysisKind, Project};

/// Where a graph is written and what it is written for.
#[derive(Clone, Debug)]
pub struct Target {
    pub dir: PathBuf,
    pub hash: String,
    pub stamp: String,
    pub(crate) force: bool,
}

#[derive(Clone, Debug)]
pub enum Plan {
    /// The command does not write a graph.
    Off,
    /// The graph is up to date (complete or for sources with errors): nothing is written.
    Fresh,
    Build(Target),
}

/// The declaration view of a checked analysis: what the checker captured, the graph that was
/// built of it already (`analyze`), or pre-spliced root-incremental graph files (PB56).
pub(crate) enum View {
    Capture(Box<Capture>),
    Model(Box<KgModel>),
    Spliced(Box<SplicedGraph>),
}

pub(crate) struct SplicedGraph {
    files: Files,
    model_modules: Vec<super::ModuleInfo>,
    fact_keys: Vec<String>,
    known_digests: BTreeMap<String, String>,
}

/// The analysis that `finish` writes the graph of.
pub(crate) enum Analysis<'a> {
    Checked {
        module: &'a CheckedModule,
        view: View,
        warnings: &'a DiagnosticSet,
    },
    Failed {
        errors: &'a DiagnosticSet,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Written { files: usize },
    Incomplete { files: usize },
}

/// The one-line notice of a graph that could not be written: `kg not updated: ...`.
pub fn notice(error: &Diagnostic) -> String {
    format!("kg not updated: {}", error.message)
}

/// Resolves `dir` once for ancestor checks (PB38): returns `None` when `dir` does not exist and
/// has at least one non-existent normal component (so no existing source file can reside inside
/// it), or `Some(canonical_dir)` when `dir` exists or collapses onto an existing directory via `..`.
fn resolve_target_dir(dir: &Path) -> Option<PathBuf> {
    if let Ok(real) = crate::cache::real_path(dir) {
        return Some(real);
    }
    let mut tail = Vec::new();
    let mut cursor = dir;
    while std::fs::symlink_metadata(cursor).is_err() {
        let name = cursor.file_name()?;
        tail.push(name.to_os_string());
        match cursor.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => cursor = parent,
            _ => {
                cursor = Path::new(".");
                break;
            }
        }
    }
    let mut resolved = crate::cache::real_path(cursor).ok()?;
    let mut unresolved_normal = 0usize;
    for part in tail.into_iter().rev() {
        if part == "." {
            continue;
        }
        if part == ".." {
            if unresolved_normal > 0 {
                unresolved_normal -= 1;
                resolved.pop();
            } else {
                resolved.pop();
            }
        } else {
            unresolved_normal += 1;
            resolved.push(part);
        }
    }
    (unresolved_normal == 0).then_some(resolved)
}

fn source_under_dir(
    path: &Path,
    canonical_dir: &Path,
    canonical_parents: &mut HashMap<PathBuf, Option<PathBuf>>,
) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    if meta.file_type().is_symlink() {
        return crate::cache::real_path(path).is_ok_and(|real| real.starts_with(canonical_dir));
    }
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let canonical_parent = canonical_parents
        .entry(parent.to_path_buf())
        .or_insert_with(|| crate::cache::real_path(parent).ok());
    let Some(canonical_parent) = canonical_parent.as_deref() else {
        return false;
    };
    if canonical_parent.starts_with(canonical_dir) {
        return true;
    }
    path.file_name()
        .is_some_and(|name| canonical_parent.join(name).starts_with(canonical_dir))
}

/// Refuses a directory that is not a graph the compiler wrote, or that holds the project's sources.
pub fn protect(dir: &Path, project: &Project) -> Result<(), Diagnostic> {
    if std::fs::symlink_metadata(dir).is_ok() && !super::write::has_marker(dir) {
        return Err(not_ours(dir));
    }
    let Some(canonical_dir) = resolve_target_dir(dir) else {
        return Ok(());
    };
    let mut canonical_parents: HashMap<PathBuf, Option<PathBuf>> = HashMap::new();
    // E28: the file of a `.tzlib` package, not the paths of its sources, which need not exist.
    if project
        .input_files(|source| source.origin == crate::check::ModuleOrigin::User)
        .any(|file| source_under_dir(file, &canonical_dir, &mut canonical_parents))
    {
        return Err(Diagnostic::of(
            DiagnosticKind::KgNotOurs,
            format!(
                "'{}' holds the project's sources and cannot be a KG; choose another directory with --kg-dir",
                dir.display()
            ),
            Span::default(),
        ));
    }
    Ok(())
}

/// The stamp of the running compiler, or the error of a compiler that cannot be identified.
pub fn current_stamp() -> Result<String, Diagnostic> {
    stamp().map(|stamp| hex(&stamp)).ok_or_else(|| {
        Diagnostic::of(
            DiagnosticKind::IoFailure,
            "cannot identify the running compiler",
            Span::default(),
        )
    })
}

/// Decides, before the analysis, whether the command writes the graph of `project`. `force`
/// rewrites a fresh graph.
pub fn plan(settings: &KgSettings, project: &Project, force: bool) -> Result<Plan, Diagnostic> {
    if !settings.wants(project) {
        return Ok(Plan::Off);
    }
    target_for(&settings.directory(project), project, force)
}

pub fn target_for(dir: &Path, project: &Project, force: bool) -> Result<Plan, Diagnostic> {
    protect(dir, project)?;
    let hash = hex(&source_hash(project));
    let stamp = current_stamp()?;
    if !force
        && matches!(
            inspect(dir, &hash, &stamp),
            Freshness::Fresh | Freshness::Incomplete(_)
        )
    {
        return Ok(Plan::Fresh);
    }
    Ok(Plan::Build(Target {
        dir: dir.to_owned(),
        hash,
        stamp,
        force,
    }))
}

/// The relative path of a source with `/` separators.
pub fn relative(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// `diag.jsonl`: each diagnostic as `check --json` writes it, with paths relative to the root, and
/// the note of the omitted ones.
pub fn diagnostics_jsonl(set: &DiagnosticSet, project: &Project) -> Vec<u8> {
    let files: Vec<(String, &str)> = project
        .sources
        .iter()
        .chain(&project.manifests)
        .map(|file| {
            (
                crate::package::without_instance_path(&relative(&file.relative_path)).to_owned(),
                file.text.as_str(),
            )
        })
        .collect();
    let lookup = |index: usize| files.get(index).map(|(path, text)| (path.as_str(), *text));
    let mut out = String::new();
    for diagnostic in &set.diagnostics {
        let source = project.source_for(diagnostic);
        out.push_str(&diagnostic.json_with(
            diagnostic.severity.as_str(),
            crate::package::without_instance_path(&relative(&source.relative_path)),
            &source.text,
            &lookup,
        ));
        out.push('\n');
    }
    if let Some(note) = set.omission_note() {
        out.push_str(&format!(
            "{{\"severity\":\"note\",\"message\":{}}}\n",
            json_string(&note)
        ));
    }
    out.into_bytes()
}

/// The name, version and edition of the project for the manifest: the root package's, else those of
/// the directory and the root source.
pub fn project_identity(project: &Project) -> (String, Option<String>, String) {
    // Every package's manifest is a `Tsuzuri.toml`: the root package's is the project's.
    let manifest = project.root_package.as_ref().and_then(|root| {
        project
            .manifests
            .iter()
            .find(|manifest| {
                manifest.relative_path == Path::new("Tsuzuri.toml")
                    && manifest.package.as_ref() == Some(root)
            })
            .and_then(|manifest| crate::package::parse_manifest(&manifest.text, 0).ok())
    });
    let name = match &manifest {
        Some(manifest) => manifest.name.clone(),
        None => project
            .project_directory()
            .and_then(|root| std::fs::canonicalize(root).ok())
            .and_then(|root| {
                root.file_name()
                    .map(|name| name.to_string_lossy().into_owned())
            })
            .unwrap_or_else(|| "project".to_owned()),
    };
    let edition = crate::syntax::Edition::LATEST.to_string();
    (name, manifest.map(|manifest| manifest.version), edition)
}

fn count_lines(bytes: Option<&[u8]>) -> u64 {
    bytes.map_or(0, |bytes| {
        bytes.iter().filter(|byte| **byte == b'\n').count() as u64
    })
}

fn count_matching(bytes: Option<&[u8]>, needle: &str) -> u64 {
    bytes.map_or(0, |bytes| {
        String::from_utf8_lossy(bytes)
            .lines()
            .filter(|line| line.contains(needle))
            .count() as u64
    })
}

/// The severities of `diag.jsonl`: (errors, warnings).
fn severities(set: &DiagnosticSet) -> (u64, u64) {
    let errors = set
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.severity.as_str() == "error")
        .count() as u64;
    let warnings = set
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.severity.as_str() == "warning")
        .count() as u64;
    (errors, warnings)
}

fn diff_lines(old_bytes: &[u8], new_bytes: &[u8], mut on_diff: impl FnMut(&str)) -> bool {
    let (Ok(old_text), Ok(new_text)) = (
        std::str::from_utf8(old_bytes),
        std::str::from_utf8(new_bytes),
    ) else {
        return false;
    };
    let old_set: HashSet<&str> = old_text.lines().filter(|l| !l.is_empty()).collect();
    let new_set: HashSet<&str> = new_text.lines().filter(|l| !l.is_empty()).collect();
    for &line in &old_set {
        if !new_set.contains(line) {
            on_diff(line);
        }
    }
    for &line in &new_set {
        if !old_set.contains(line) {
            on_diff(line);
        }
    }
    true
}

fn parallel_digests(
    entries: &[(&String, &Vec<u8>)],
    known: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    let workers = crate::parallel::Parallelism::command_line().workers(entries.len(), 32);
    let mut result = BTreeMap::new();
    if workers < 2 {
        for &(path, bytes) in entries {
            let sha = known
                .get(path.as_str())
                .cloned()
                .unwrap_or_else(|| digest(bytes));
            result.insert(path.clone(), sha);
        }
        return result;
    }
    crate::parallel::ordered_for_each(
        entries.len(),
        workers,
        16,
        None,
        |index| {
            let (path, bytes) = entries[index];
            let sha = known
                .get(path.as_str())
                .cloned()
                .unwrap_or_else(|| digest(bytes));
            (path.clone(), sha)
        },
        |_, item| {
            let (path, sha) = item.get();
            result.insert(path, sha);
            std::ops::ControlFlow::Continue(())
        },
    );
    result
}

/// Computes which root and dependency modules and nodes have identical rows, facts, and incident
/// edges compared to a previous complete KG at `target`, so `add_cards_reusing` skips regenerating
/// their L1 and L2 brief cards (PB29 Phase 1, PB56).
#[allow(clippy::too_many_arguments)]
fn compute_reusable_briefs<'a>(
    project: &Project,
    target: &'a Target,
    prev_manifest: &'a Manifest,
    data: &KgData,
    model_modules: &[super::ModuleInfo],
    fact_keys: &[String],
    files: &Files,
    known_digests: &mut BTreeMap<String, String>,
) -> Option<super::brief::ReusableBriefs<'a>> {
    if model_modules.is_empty() {
        return None;
    }
    // GC82 / PB56: manifest edits can change project/package metadata or edition, so skip card reuse.
    let current_manifests = hex(&super::input::manifests_hash(project));
    if prev_manifest.manifests.as_deref() != Some(current_manifests.as_str()) {
        return None;
    }
    let marker_before = read_marker(&target.dir)?;
    let prev_nodes_sha = prev_manifest.files.get("nodes.jsonl")?;
    let prev_edges_sha = prev_manifest.files.get("edges.jsonl")?;
    let prev_nodes =
        super::store::read_verified_file(&target.dir, "nodes.jsonl", prev_nodes_sha).ok()?;
    let prev_edges =
        super::store::read_verified_file(&target.dir, "edges.jsonl", prev_edges_sha).ok()?;
    if read_marker(&target.dir).as_ref() != Some(&marker_before) {
        return None;
    }
    let mut dirty_modules: BTreeSet<String> = BTreeSet::new();
    let mut dirty_nodes: BTreeSet<String> = BTreeSet::new();
    let mut node_to_module: HashMap<String, String> = data
        .nodes
        .iter()
        .map(|node| (node.id.clone(), node.module.clone()))
        .collect();
    if !diff_lines(
        &prev_nodes,
        files.get("nodes.jsonl").unwrap_or_default(),
        |line| {
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(line) {
                let id = val
                    .get("id")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default();
                let module = val
                    .get("module")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default();
                if !id.is_empty() && !module.is_empty() {
                    node_to_module
                        .entry(id.to_owned())
                        .or_insert_with(|| module.to_owned());
                    dirty_nodes.insert(id.to_owned());
                    dirty_modules.insert(module.to_owned());
                }
            }
        },
    ) {
        return None;
    }
    // Check `facts/` digests per module key (both root and dependency modules).
    let fact_entries: Vec<(&String, &Vec<u8>)> = files
        .0
        .iter()
        .filter(|(path, _)| path.starts_with("facts/"))
        .collect();
    for (path, sha) in parallel_digests(&fact_entries, known_digests) {
        known_digests.insert(path, sha);
    }
    let fact_names = super::write::unique_names(fact_keys);
    let prev_fact_keys: Vec<String> = prev_manifest
        .modules
        .iter()
        .map(|m| super::write::module_file_key(&m.key, &m.name))
        .collect();
    let prev_fact_names = super::write::unique_names(&prev_fact_keys);
    for module in model_modules {
        let file_key = super::write::module_file_key(&module.key, &module.id);
        let new_name = fact_names.get(&file_key);
        let prev_name = prev_fact_names.get(&file_key);
        if new_name != prev_name {
            dirty_modules.insert(module.id.clone());
            continue;
        }
        let new_path = new_name.map(|name| format!("facts/{name}.jsonl"));
        let prev_path = prev_name.map(|name| format!("facts/{name}.jsonl"));
        let new_sha = new_path
            .as_deref()
            .and_then(|path| known_digests.get(path))
            .map(String::as_str);
        let prev_sha = prev_path
            .as_deref()
            .and_then(|path| prev_manifest.files.get(path))
            .map(String::as_str);
        if new_sha != prev_sha {
            dirty_modules.insert(module.id.clone());
        }
    }
    if !diff_lines(
        &prev_edges,
        files.get("edges.jsonl").unwrap_or_default(),
        |line| {
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(line) {
                for field in ["from", "to"] {
                    if let Some(endpoint) = val.get(field).and_then(serde_json::Value::as_str) {
                        dirty_nodes.insert(endpoint.to_owned());
                        if let Some(owner) = node_to_module.get(endpoint) {
                            dirty_modules.insert(owner.clone());
                        }
                    }
                }
            }
        },
    ) {
        return None;
    }
    // Guard against case-insensitive L2 filename renumbering if a colliding node was added/removed.
    let dirty_stems: BTreeSet<String> = dirty_nodes
        .iter()
        .map(|id| super::write::stem(id).to_lowercase())
        .collect();
    let clean_modules: BTreeSet<String> = model_modules
        .iter()
        .filter(|module| !dirty_modules.contains(&module.id))
        .map(|module| module.id.clone())
        .collect();
    let clean_nodes: BTreeSet<String> = data
        .nodes
        .iter()
        .filter(|node| {
            clean_modules.contains(&node.module)
                && !dirty_nodes.contains(&node.id)
                && !dirty_stems.contains(&super::write::stem(&node.id).to_lowercase())
        })
        .map(|node| node.id.clone())
        .collect();
    Some(super::brief::ReusableBriefs {
        dir: &target.dir,
        files: &prev_manifest.files,
        clean_modules,
        clean_nodes,
    })
}

/// The files and the counts of the graph of a checked analysis, without the manifest: the model's
/// files, `diag.jsonl`, the brief cards and the views.
pub fn checked_files(
    project: &Project,
    model: &KgModel,
    warnings: &DiagnosticSet,
) -> Result<(Files, Vec<(String, u64)>), Diagnostic> {
    let (files, model_modules, fact_keys) = emit_model_files(project, model, warnings)?;
    let (files, counts, _, _) = checked_files_from_emitted(
        project,
        files,
        &model_modules,
        &fact_keys,
        warnings,
        None,
        BTreeMap::new(),
    )?;
    Ok((files, counts))
}

type CheckedGraphFiles = (
    Files,
    Vec<(String, u64)>,
    BTreeMap<String, String>,
    Option<super::brief::DeferredBriefs>,
);

fn emit_model_files(
    project: &Project,
    model: &KgModel,
    warnings: &DiagnosticSet,
) -> Result<(Files, Vec<super::ModuleInfo>, Vec<String>), Diagnostic> {
    let rendering = |error: std::io::Error| {
        Diagnostic::of(
            DiagnosticKind::IoFailure,
            format!("cannot render the KG: {error}"),
            Span::default(),
        )
    };
    let write_time = crate::timings::Phase::start("kg-write");
    let mut files = super::emit::emit_rows(model).map_err(rendering)?;
    files.put("diag.jsonl", diagnostics_jsonl(warnings, project));
    drop(write_time);
    let facts_time = crate::timings::Phase::start("kg-facts");
    files
        .0
        .extend(super::emit::emit_facts(model).map_err(rendering)?.0);
    drop(facts_time);
    let model_modules = model.modules().to_vec();
    let fact_keys = model
        .fact_modules()
        .into_iter()
        .map(str::to_owned)
        .collect();
    Ok((files, model_modules, fact_keys))
}

fn checked_files_from_emitted(
    project: &Project,
    mut files: Files,
    model_modules: &[super::ModuleInfo],
    fact_keys: &[String],
    warnings: &DiagnosticSet,
    target: Option<&Target>,
    mut known_digests: BTreeMap<String, String>,
) -> Result<CheckedGraphFiles, Diagnostic> {
    let (errors, warning_count) = severities(warnings);
    let nodes = files.get("nodes.jsonl");
    let public_nodes = nodes.map_or(0, |bytes| {
        String::from_utf8_lossy(bytes)
            .lines()
            .filter(|line| {
                line.contains("\"public\":true") && !line.contains("\"kind\":\"module\"")
            })
            .count() as u64
    });
    let mut counts = vec![
        ("modules".to_owned(), model_modules.len() as u64),
        ("nodes".to_owned(), count_lines(nodes)),
        ("public_nodes".to_owned(), public_nodes),
        ("edges".to_owned(), count_lines(files.get("edges.jsonl"))),
        (
            "tests".to_owned(),
            count_matching(files.get("tests.jsonl"), "\"kind\":\"test\""),
        ),
        (
            "benches".to_owned(),
            count_matching(files.get("tests.jsonl"), "\"kind\":\"bench\""),
        ),
        ("errors".to_owned(), errors),
        ("warnings".to_owned(), warning_count),
    ];
    let prev_manifest = target
        .filter(|target| !target.force)
        .filter(|target| marker_stamp(&target.dir).as_deref() == Some(target.stamp.as_str()))
        .and_then(|target| super::manifest::read(&target.dir).ok())
        .filter(|manifest| manifest.complete && manifest.schema == SCHEMA);
    let brief_time = crate::timings::Phase::start("kg-brief");
    let data = interim_data(project, model_modules, &files, warning_count)?;
    let reusable = match (target, &prev_manifest) {
        (Some(target), Some(prev)) => compute_reusable_briefs(
            project,
            target,
            prev,
            &data,
            model_modules,
            fact_keys,
            &files,
            &mut known_digests,
        ),
        _ => None,
    };
    if let Some(facts) = &data.facts {
        facts.preload();
    }
    let modules: Vec<(String, String)> = model_modules
        .iter()
        .map(|module| (module.id.clone(), module.key.clone()))
        .collect();
    let mut deferred_cards = BTreeMap::new();
    let (l2_cards, l2_omitted) = super::brief::add_cards_reusing(
        &data,
        &modules,
        reusable.as_ref(),
        &mut files,
        &mut known_digests,
        &mut deferred_cards,
    );
    drop(brief_time);
    // The diagrams that need no ID (G30); one that cannot be drawn is left out.
    let views_time = crate::timings::Phase::start("kg-views");
    if let Ok(input) = crate::diagram::Input::from_kg_views(&data) {
        for (path, text) in crate::diagram::views(&input) {
            files.put(path, text.into_bytes());
        }
    }
    drop(views_time);
    counts.push(("l2_cards".to_owned(), l2_cards));
    counts.push(("l2_omitted".to_owned(), l2_omitted));
    let deferred = super::brief::DeferredBriefs::new(data, deferred_cards);
    Ok((files, counts, known_digests, deferred))
}

/// The graph of `files` as a reader will see it, before the manifest exists: what the cards and
/// the views read.
fn interim_data(
    project: &Project,
    model_modules: &[super::ModuleInfo],
    files: &Files,
    warnings: u64,
) -> Result<KgData, Diagnostic> {
    let (project_name, version, edition) = project_identity(project);
    let manifest = Manifest {
        schema: SCHEMA.to_owned(),
        compiler: String::new(),
        edition,
        project: project_name,
        version,
        complete: true,
        source_hash: String::new(),
        manifests: None,
        target: None,
        counts: vec![("warnings".to_owned(), warnings)],
        modules: model_modules
            .iter()
            .map(|module| ModuleEntry {
                name: module.id.clone(),
                key: module.key.clone(),
                origin: module.origin.clone(),
                path: String::new(),
                source: String::new(),
                declarations: Some(module.declarations.clone()),
            })
            .collect(),
        files: files
            .0
            .keys()
            .map(|path| (path.clone(), String::new()))
            .collect(),
    };
    KgData::from_parts_lean(&manifest, files).map_err(|reason| {
        Diagnostic::of(
            DiagnosticKind::IoFailure,
            format!("cannot read the KG that was built: {reason}"),
            Span::default(),
        )
    })
}

/// The manifest of `files` for `project`.
pub fn manifest_for(
    project: &Project,
    target_hash: &str,
    model: Option<&KgModel>,
    files: &Files,
    counts: Vec<(String, u64)>,
    complete: bool,
) -> Manifest {
    manifest_for_modules(
        project,
        target_hash,
        model.map(KgModel::modules),
        files,
        counts,
        complete,
        &BTreeMap::new(),
    )
}

fn manifest_for_modules(
    project: &Project,
    target_hash: &str,
    model_modules: Option<&[super::ModuleInfo]>,
    files: &Files,
    counts: Vec<(String, u64)>,
    complete: bool,
    known_digests: &BTreeMap<String, String>,
) -> Manifest {
    let (name, version, edition) = project_identity(project);
    let inputs = project.inputs();
    let mut modules: Vec<ModuleEntry> = match model_modules {
        Some(list) => {
            let workers = crate::parallel::Parallelism::command_line().workers(list.len(), 32);
            if workers < 2 {
                list.iter()
                    .map(|module| ModuleEntry {
                        name: module.id.clone(),
                        key: module.key.clone(),
                        origin: module.origin.clone(),
                        path: inputs.get(module.source).map_or_else(String::new, |input| {
                            crate::package::without_instance_path(&input.path.replace('\\', "/"))
                                .to_owned()
                        }),
                        source: inputs
                            .get(module.source)
                            .map_or_else(String::new, |input| digest(input.text.as_bytes())),
                        declarations: Some(module.declarations.clone()),
                    })
                    .collect()
            } else {
                let mut built = Vec::with_capacity(list.len());
                crate::parallel::ordered_for_each(
                    list.len(),
                    workers,
                    16,
                    None,
                    |index| {
                        let module = &list[index];
                        ModuleEntry {
                            name: module.id.clone(),
                            key: module.key.clone(),
                            origin: module.origin.clone(),
                            path: inputs.get(module.source).map_or_else(String::new, |input| {
                                crate::package::without_instance_path(
                                    &input.path.replace('\\', "/"),
                                )
                                .to_owned()
                            }),
                            source: inputs
                                .get(module.source)
                                .map_or_else(String::new, |input| digest(input.text.as_bytes())),
                            declarations: Some(module.declarations.clone()),
                        }
                    },
                    |_, item| {
                        built.push(item.get());
                        std::ops::ControlFlow::Continue(())
                    },
                );
                built
            }
        }
        None => Vec::new(),
    };
    modules.sort_by(|a, b| a.name.cmp(&b.name));
    let entries: Vec<(&String, &Vec<u8>)> = files.0.iter().collect();
    Manifest {
        schema: SCHEMA.to_owned(),
        compiler: compiler(),
        edition,
        project: name,
        version,
        complete,
        source_hash: target_hash.to_owned(),
        manifests: Some(super::input::hex(&super::input::manifests_hash(project))),
        target: project
            .cache_target
            .map(|target| target.cache_key().to_owned()),
        counts,
        modules,
        files: parallel_digests(&entries, known_digests),
    }
}

/// The files of the graph of `analysis`, the manifest included, and whether it is complete.
pub(crate) fn files_of(
    target_hash: &str,
    project: &Project,
    analysis: Analysis<'_>,
) -> Result<(Files, bool), Diagnostic> {
    let (files, complete, _) = files_of_target(target_hash, None, project, analysis)?;
    Ok((files, complete))
}

type BuiltGraphFiles = (Files, bool, Option<super::brief::DeferredBriefs>);

fn files_of_target(
    target_hash: &str,
    target: Option<&Target>,
    project: &Project,
    analysis: Analysis<'_>,
) -> Result<BuiltGraphFiles, Diagnostic> {
    match analysis {
        Analysis::Checked {
            module,
            view,
            warnings,
        } => {
            let (emitted, model_modules, fact_keys, initial_digests) = match view {
                View::Spliced(mut spliced) => {
                    spliced
                        .files
                        .put("diag.jsonl", diagnostics_jsonl(warnings, project));
                    (
                        spliced.files,
                        spliced.model_modules,
                        spliced.fact_keys,
                        spliced.known_digests,
                    )
                }
                other => {
                    let model = match other {
                        View::Capture(mut capture) => {
                            let record = capture.record.take();
                            let model_time = crate::timings::Phase::start("kg-model");
                            let (model, dep_graph) = KgModel::build_with_ticket(
                                &project.inputs(),
                                module,
                                *capture,
                                record.as_deref(),
                            );
                            drop(model_time);
                            if let (Some(ticket), Some(dep_graph)) = (record, dep_graph) {
                                record_dependencies(dep_graph, *ticket);
                            }
                            model
                        }
                        View::Model(model) => *model,
                        View::Spliced(_) => unreachable!(),
                    };
                    // Drop `KgModel` immediately after emitting JSONL files so it never overlaps with
                    // `interim_data`, brief card rendering, views, or manifest digests (PB35 Phase 2).
                    let (emitted, model_modules, fact_keys) =
                        emit_model_files(project, &model, warnings)?;
                    (emitted, model_modules, fact_keys, BTreeMap::new())
                }
            };
            let (mut files, counts, known_digests, deferred) = checked_files_from_emitted(
                project,
                emitted,
                &model_modules,
                &fact_keys,
                warnings,
                target,
                initial_digests,
            )?;
            let manifest = manifest_for_modules(
                project,
                target_hash,
                Some(&model_modules),
                &files,
                counts,
                true,
                &known_digests,
            );
            files.put(MANIFEST, manifest.render().into_bytes());
            Ok((files, true, deferred))
        }
        Analysis::Failed { errors } => {
            let mut files = Files::default();
            files.put("diag.jsonl", diagnostics_jsonl(errors, project));
            let (error_count, warning_count) = severities(errors);
            let counts = vec![
                ("errors".to_owned(), error_count),
                ("warnings".to_owned(), warning_count),
            ];
            let manifest = manifest_for(project, target_hash, None, &files, counts, false);
            files.put(MANIFEST, manifest.render().into_bytes());
            Ok((files, false, None))
        }
    }
}

/// Records the rows and `S_dep` specialization facts of a full analysis (PB27, PB29 Phase 2).
/// A graph whose traversals ran out of their budget is not recorded.
fn record_dependencies(
    graph: super::dependency::DependencyGraph,
    ticket: super::dependency::Ticket,
) {
    let _record_time = crate::timings::Phase::start("summary-record");
    let limit = crate::check::kg_capture::VIEW_NODES as u64;
    if graph.visited.iter().all(|visited| *visited < limit) {
        crate::frontend_cache::write_graph(
            &ticket.path,
            &graph.encode(
                &ticket.identity,
                &ticket.key,
                &ticket.root_world,
                ticket.contracts,
            ),
        );
    }
}

/// Why `memory` built no graph.
#[derive(Debug)]
pub enum Unbuilt {
    /// The project does not type-check.
    Errors(DiagnosticSet),
    Failure(Diagnostic),
}

/// The graph of an already-checked `project` built in memory and written nowhere.
pub(crate) fn memory_from_checked(
    project: &Project,
    hash: &str,
    module: &CheckedModule,
    capture: Capture,
) -> Result<KgData, Diagnostic> {
    let warnings = DiagnosticSet::from_diagnostics(module.warnings.iter().cloned(), 0);
    let (files, _) = files_of(
        hash,
        project,
        Analysis::Checked {
            module,
            view: View::Capture(Box::new(capture)),
            warnings: &warnings,
        },
    )?;
    let manifest = files
        .get(MANIFEST)
        .and_then(|bytes| std::str::from_utf8(bytes).ok())
        .and_then(|text| Manifest::parse(text).ok())
        .ok_or_else(|| {
            Diagnostic::of(
                DiagnosticKind::IoFailure,
                "cannot read the KG that was built in memory",
                Span::default(),
            )
        })?;
    KgData::from_parts(&manifest, &files).map_err(|reason| {
        Diagnostic::of(
            DiagnosticKind::IoFailure,
            format!("cannot read the KG that was built in memory: {reason}"),
            Span::default(),
        )
    })
}

/// The graph of `project` built in memory and written nowhere, without the frontend cache: for the
/// readers that must not write (`tsuzuri mcp`, G29 D6).
pub fn memory(project: &Project) -> Result<KgData, Unbuilt> {
    let hash = hex(&super::input::source_hash(project));
    let mut capture = Capture::default();
    let module = project
        .analyze_cached_captured(
            false,
            AnalysisKind::Tests,
            &mut capture,
            crate::check::contracts::ContractMode::Check,
        )
        .map_err(Unbuilt::Errors)?;
    memory_from_checked(project, &hash, &module, capture).map_err(Unbuilt::Failure)
}

/// Builds the files of the graph of `analysis` and publishes them at `target`.
pub(crate) fn finish(
    target: &Target,
    project: &Project,
    analysis: Analysis<'_>,
) -> Result<Outcome, Diagnostic> {
    let (files, complete, deferred) =
        files_of_target(&target.hash, Some(target), project, analysis)?;
    let _publish = crate::timings::Phase::start("kg-publish");
    let written = super::write::publish_with_deferred(
        &target.dir,
        &files,
        &target.stamp,
        !target.force,
        deferred.as_ref(),
    )?;
    Ok(if complete {
        Outcome::Written { files: written }
    } else {
        Outcome::Incomplete { files: written }
    })
}

/// A graph to write after the analysis: where, and the declaration view that the analysis filled.
pub struct Pending {
    target: Target,
    view: View,
}

/// Parses `(id, effects)` for every JSONL line in a `facts/<module>.jsonl` file.
fn parse_fact_effects(bytes: &[u8]) -> Option<BTreeMap<String, Vec<String>>> {
    let text = std::str::from_utf8(bytes).ok()?;
    let mut out = BTreeMap::new();
    for line in text.lines() {
        if line.is_empty() {
            continue;
        }
        let val: serde_json::Value = serde_json::from_str(line).ok()?;
        let id = val.get("id")?.as_str()?.to_owned();
        let effects = val
            .get("effects")?
            .as_array()?
            .iter()
            .map(|e| e.as_str().map(str::to_owned))
            .collect::<Option<Vec<_>>>()?;
        out.insert(id, effects);
    }
    Some(out)
}

/// Fast zero-allocation extractor for simple unescaped JSON string fields (`"key":"value"`),
/// falling back to `serde_json` if the value contains backslash escapes.
fn fast_json_str<'a>(line: &'a str, needle: &str) -> Option<std::borrow::Cow<'a, str>> {
    let start = line.find(needle)? + needle.len();
    let rest = &line[start..];
    let bytes = rest.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'\\' {
            let val: serde_json::Value = serde_json::from_str(line).ok()?;
            let key = needle.trim_start_matches('"').split('"').next()?;
            return Some(std::borrow::Cow::Owned(val.get(key)?.as_str()?.to_owned()));
        }
        if b == b'"' {
            return Some(std::borrow::Cow::Borrowed(&rest[..i]));
        }
    }
    None
}

fn fast_json_usize(line: &str, needle: &str) -> Option<usize> {
    let start = line.find(needle)? + needle.len();
    let rest = &line[start..];
    let end = rest
        .bytes()
        .position(|b| !b.is_ascii_digit())
        .unwrap_or(rest.len());
    rest[..end].parse().ok()
}

/// Parses an edge row's sorting key `(rel, from, to, path, start, end)` matching `EdgeRow::key`.
fn parse_edge_sort_key(line: &str) -> Option<super::dependency::EdgeKey> {
    if !line.contains('\\')
        && let (Some(rel), Some(from), Some(to), Some(path), Some(start), Some(end)) = (
            fast_json_str(line, "\"rel\":\""),
            fast_json_str(line, "\"from\":\""),
            fast_json_str(line, "\"to\":\""),
            fast_json_str(line, "\"path\":\""),
            fast_json_usize(line, "\"start\":"),
            fast_json_usize(line, "\"end\":"),
        )
    {
        return Some((
            rel.into_owned(),
            from.into_owned(),
            to.into_owned(),
            path.into_owned(),
            start,
            end,
        ));
    }
    let val: serde_json::Value = serde_json::from_str(line).ok()?;
    let rel = val.get("rel")?.as_str()?.to_owned();
    let from = val.get("from")?.as_str()?.to_owned();
    let to = val.get("to")?.as_str()?.to_owned();
    let span = val.get("span")?;
    let path = span.get("path")?.as_str()?.to_owned();
    let start = span.get("start")?.as_u64()? as usize;
    let end = span.get("end")?.as_u64()? as usize;
    Some((rel, from, to, path, start, end))
}

/// Splices fresh KG rows and facts for `changed_sources` (captured during a disk-persisted root
/// incremental check, PB56) into a verified complete previous KG on disk. Returns `None` whenever
/// any locality invariant fails so `kg::build::analyze` falls back cleanly to a full analysis.
fn try_splice_root_kg(
    target: &Target,
    project: &Project,
    module: &CheckedModule,
    mut capture: Capture,
) -> Option<SplicedGraph> {
    let splice = capture.root_splice.take()?;
    if target.force {
        return None;
    }
    let marker_before = read_marker(&target.dir)?;
    if super::write::stamp_of(&marker_before) != target.stamp {
        return None;
    }
    let prev_manifest = super::manifest::read(&target.dir).ok()?;
    if !prev_manifest.complete
        || prev_manifest.schema != SCHEMA
        || prev_manifest.source_hash != splice.prev_kg_source_hash
    {
        return None;
    }
    let current_manifests = hex(&super::input::manifests_hash(project));
    if prev_manifest.manifests.as_deref() != Some(current_manifests.as_str()) {
        return None;
    }
    if prev_manifest.target
        != project
            .cache_target
            .map(|profile| profile.cache_key().to_owned())
    {
        return None;
    }

    let model_time = crate::timings::Phase::start("kg-model");
    let partial_model =
        KgModel::build_changed_subset(&project.inputs(), module, capture, &splice.changed_sources);
    drop(model_time);
    if partial_model.overflows() {
        return None;
    }

    let model_modules = partial_model.modules().to_vec();
    let fact_keys: Vec<String> = partial_model
        .fact_modules()
        .into_iter()
        .map(str::to_owned)
        .collect();
    let changed_module_ids: BTreeSet<String> = model_modules
        .iter()
        .filter(|m| splice.changed_sources.contains(&m.source))
        .map(|m| m.id.clone())
        .collect();
    let changed_module_keys: BTreeSet<String> = model_modules
        .iter()
        .filter(|m| splice.changed_sources.contains(&m.source))
        .map(|m| m.key.clone())
        .collect();
    let changed_file_keys: BTreeSet<String> = model_modules
        .iter()
        .filter(|m| splice.changed_sources.contains(&m.source))
        .map(|m| super::write::module_file_key(&m.key, &m.id))
        .collect();

    // If a changed function instantiated a generic function in an unchanged user module, fall
    // back so that unchanged module's `facts/<M>.jsonl` records the specialization accurately.
    if module.functions.iter().any(|f| {
        f.origin.module == crate::check::ModuleOrigin::User
            && f.name.contains(".$mono.")
            && !changed_module_keys.contains(&f.module)
    }) {
        return None;
    }

    let fact_names = super::write::unique_names(&fact_keys);
    let prev_fact_keys: Vec<String> = prev_manifest
        .modules
        .iter()
        .map(|m| super::write::module_file_key(&m.key, &m.name))
        .collect();
    let prev_fact_names = super::write::unique_names(&prev_fact_keys);
    if fact_names != prev_fact_names {
        return None;
    }

    // Check that no unchanged callee module called by `changed_sources` carries transitive effects.
    for callee_src in &splice.callee_sources {
        if splice.changed_sources.contains(callee_src) {
            continue;
        }
        let Some(callee_mod) = model_modules.iter().find(|m| m.source == *callee_src) else {
            continue;
        };
        let file_key = super::write::module_file_key(&callee_mod.key, &callee_mod.id);
        let name = fact_names.get(&file_key)?;
        let path = format!("facts/{name}.jsonl");
        let sha = prev_manifest.files.get(&path)?;
        let prev_bytes = super::store::read_verified_file(&target.dir, &path, sha).ok()?;
        let prev_effects = parse_fact_effects(&prev_bytes)?;
        if prev_effects.values().any(|effects| !effects.is_empty()) {
            return None;
        }
    }

    let fresh_rows = super::emit::emit_rows(&partial_model).ok()?;
    let fresh_facts = super::emit::emit_facts(&partial_model).ok()?;

    // Verify every changed module kept identical per-function `effects` lists so callers' facts
    // remain exact without re-propagating effects.
    for file_key in &changed_file_keys {
        let name = fact_names.get(file_key)?;
        let path = format!("facts/{name}.jsonl");
        let prev_sha = prev_manifest.files.get(&path)?;
        let prev_bytes = super::store::read_verified_file(&target.dir, &path, prev_sha).ok()?;
        let prev_effects = parse_fact_effects(&prev_bytes)?;
        let new_bytes = fresh_facts.get(&path).unwrap_or_default();
        let new_effects = parse_fact_effects(new_bytes)?;
        if prev_effects != new_effects {
            return None;
        }
    }

    let prev_nodes_sha = prev_manifest.files.get("nodes.jsonl")?;
    let prev_edges_sha = prev_manifest.files.get("edges.jsonl")?;
    let prev_tests_sha = prev_manifest.files.get("tests.jsonl")?;
    let prev_nodes =
        super::store::read_verified_file(&target.dir, "nodes.jsonl", prev_nodes_sha).ok()?;
    let prev_edges =
        super::store::read_verified_file(&target.dir, "edges.jsonl", prev_edges_sha).ok()?;
    let prev_tests =
        super::store::read_verified_file(&target.dir, "tests.jsonl", prev_tests_sha).ok()?;

    // Require unchanged `call_targets` in changed modules so inter-procedural facts (such as
    // mutual-recursion status in unchanged modules) and `tested_by` edges stay byte-identical
    // to a cold analysis.
    if !splice.call_targets_unchanged {
        return None;
    }
    let prev_tests_text = std::str::from_utf8(&prev_tests).ok()?;

    // Splice `tests.jsonl` and verify changed-module test rows did not shift spans.
    let mut prev_changed_tests = Vec::new();
    let mut kept_tests: Vec<(String, String)> = Vec::new();
    for line in prev_tests_text.lines() {
        if line.is_empty() {
            continue;
        }
        let val: serde_json::Value = serde_json::from_str(line).ok()?;
        let module_id = val.get("module")?.as_str()?;
        let id = val.get("id")?.as_str()?.to_owned();
        if changed_module_ids.contains(module_id) {
            prev_changed_tests.push(line.to_owned());
        } else {
            kept_tests.push((id, line.to_owned()));
        }
    }
    let mut new_changed_tests = Vec::new();
    let fresh_tests_text =
        std::str::from_utf8(fresh_rows.get("tests.jsonl").unwrap_or_default()).ok()?;
    for line in fresh_tests_text.lines() {
        if line.is_empty() {
            continue;
        }
        let val: serde_json::Value = serde_json::from_str(line).ok()?;
        let module_id = val.get("module")?.as_str()?;
        if changed_module_ids.contains(module_id) {
            let id = val.get("id")?.as_str()?.to_owned();
            new_changed_tests.push(line.to_owned());
            kept_tests.push((id, line.to_owned()));
        }
    }
    if prev_changed_tests != new_changed_tests {
        return None;
    }
    kept_tests.sort_by(|a, b| a.0.cmp(&b.0));
    let mut spliced_tests = Vec::with_capacity(prev_tests.len());
    for (_, line) in kept_tests {
        spliced_tests.extend_from_slice(line.as_bytes());
        spliced_tests.push(b'\n');
    }

    // Splice `nodes.jsonl` using zero-alloc field scanning (lines stay sorted by `id`).
    let mut changed_node_ids: BTreeSet<String> = BTreeSet::new();
    let mut kept_nodes: Vec<(&str, &str)> = Vec::new();
    let prev_nodes_text = std::str::from_utf8(&prev_nodes).ok()?;
    for line in prev_nodes_text.lines() {
        if line.is_empty() {
            continue;
        }
        let id = fast_json_str(line, "\"id\":\"")?;
        let module_id = fast_json_str(line, "\"module\":\"")?;
        if changed_module_ids.contains(module_id.as_ref()) {
            changed_node_ids.insert(id.into_owned());
        } else if let std::borrow::Cow::Borrowed(id_slice) = id {
            kept_nodes.push((id_slice, line));
        } else {
            return None;
        }
    }
    let fresh_nodes_text =
        std::str::from_utf8(fresh_rows.get("nodes.jsonl").unwrap_or_default()).ok()?;
    for line in fresh_nodes_text.lines() {
        if line.is_empty() {
            continue;
        }
        let id = fast_json_str(line, "\"id\":\"")?;
        let module_id = fast_json_str(line, "\"module\":\"")?;
        if changed_module_ids.contains(module_id.as_ref()) {
            changed_node_ids.insert(id.clone().into_owned());
            if let std::borrow::Cow::Borrowed(id_slice) = id {
                kept_nodes.push((id_slice, line));
            } else {
                return None;
            }
        }
    }
    kept_nodes.sort_unstable_by(|a, b| a.0.cmp(b.0).then_with(|| a.1.cmp(b.1)));
    kept_nodes.dedup();
    let mut spliced_nodes = Vec::with_capacity(prev_nodes.len());
    for (_, line) in kept_nodes {
        spliced_nodes.extend_from_slice(line.as_bytes());
        spliced_nodes.push(b'\n');
    }

    // Splice `edges.jsonl`: keep `tested_by` and all edges whose `from` is outside changed modules.
    let prev_edges_text = std::str::from_utf8(&prev_edges).ok()?;
    let fresh_edges_text =
        std::str::from_utf8(fresh_rows.get("edges.jsonl").unwrap_or_default()).ok()?;
    // `prev_edges_text` is already sorted; collect kept lines in order and merge-sort only if fresh
    // lines are inserted.
    let mut kept_prev_edges: Vec<&str> = Vec::new();
    for line in prev_edges_text.lines() {
        if line.is_empty() {
            continue;
        }
        let rel = fast_json_str(line, "\"rel\":\"")?;
        let from = fast_json_str(line, "\"from\":\"")?;
        if rel.as_ref() == "tested_by" || !changed_node_ids.contains(from.as_ref()) {
            kept_prev_edges.push(line);
        }
    }
    let mut fresh_edge_rows: Vec<(super::dependency::EdgeKey, &str)> = Vec::new();
    for line in fresh_edges_text.lines() {
        if line.is_empty() {
            continue;
        }
        let key = parse_edge_sort_key(line)?;
        if key.0 != "tested_by" && changed_node_ids.contains(&key.1) {
            fresh_edge_rows.push((key, line));
        }
    }
    fresh_edge_rows.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(b.1)));
    fresh_edge_rows.dedup();
    // Two-way merge of already-sorted `kept_prev_edges` and `fresh_edge_rows` (only parses edge
    // sort keys lazily for `kept_prev_edges` when merging, zero heap vec of keys!).
    let mut spliced_edges = Vec::with_capacity(prev_edges.len());
    let mut prev_idx = 0usize;
    let mut fresh_idx = 0usize;
    let mut last_written: Option<&str> = None;
    let mut prev_key_cache: Option<super::dependency::EdgeKey> = None;
    while prev_idx < kept_prev_edges.len() && fresh_idx < fresh_edge_rows.len() {
        let prev_line = kept_prev_edges[prev_idx];
        let prev_key = match &prev_key_cache {
            Some(k) => k,
            None => {
                prev_key_cache = Some(parse_edge_sort_key(prev_line)?);
                prev_key_cache.as_ref().unwrap()
            }
        };
        let (ref fresh_key, fresh_line) = fresh_edge_rows[fresh_idx];
        let take_prev = match prev_key.cmp(fresh_key) {
            std::cmp::Ordering::Less => true,
            std::cmp::Ordering::Greater => false,
            std::cmp::Ordering::Equal => prev_line <= fresh_line,
        };
        let chosen = if take_prev {
            prev_idx += 1;
            prev_key_cache = None;
            prev_line
        } else {
            fresh_idx += 1;
            fresh_line
        };
        if last_written != Some(chosen) {
            spliced_edges.extend_from_slice(chosen.as_bytes());
            spliced_edges.push(b'\n');
            last_written = Some(chosen);
        }
    }
    for &line in &kept_prev_edges[prev_idx..] {
        if last_written != Some(line) {
            spliced_edges.extend_from_slice(line.as_bytes());
            spliced_edges.push(b'\n');
            last_written = Some(line);
        }
    }
    for &(_, line) in &fresh_edge_rows[fresh_idx..] {
        if last_written != Some(line) {
            spliced_edges.extend_from_slice(line.as_bytes());
            spliced_edges.push(b'\n');
            last_written = Some(line);
        }
    }

    // Assemble `Files` and `known_digests`, reusing verified unchanged `facts/` and `layout/` files.
    let mut files = Files::default();
    let mut known_digests = BTreeMap::new();
    files.put("nodes.jsonl", spliced_nodes);
    files.put("edges.jsonl", spliced_edges);
    files.put("tests.jsonl", spliced_tests);
    let mut unchanged_paths: Vec<(String, String)> = Vec::new();
    for (file_key, name) in &fact_names {
        let path = format!("facts/{name}.jsonl");
        if changed_file_keys.contains(file_key) {
            if let Some(bytes) = fresh_facts.get(&path) {
                files.put(path, bytes.to_vec());
            }
        } else if let Some(prev_sha) = prev_manifest.files.get(&path) {
            unchanged_paths.push((path, prev_sha.clone()));
        }
    }
    for (path, prev_sha) in &prev_manifest.files {
        if path.starts_with("layout/") {
            unchanged_paths.push((path.clone(), prev_sha.clone()));
        }
    }
    let workers = crate::parallel::Parallelism::command_line().workers(unchanged_paths.len(), 8);
    if workers < 2 {
        for (path, prev_sha) in unchanged_paths {
            let bytes = super::store::read_verified_file(&target.dir, &path, &prev_sha).ok()?;
            known_digests.insert(path.clone(), prev_sha);
            files.put(path, bytes);
        }
    } else {
        let chunk = unchanged_paths.len().div_ceil(workers);
        let dir = &target.dir;
        let parts: Vec<_> = std::thread::scope(|scope| {
            let handles: Vec<_> = unchanged_paths
                .chunks(chunk)
                .map(|part| {
                    scope.spawn(move || {
                        let mut out = Vec::with_capacity(part.len());
                        for (path, prev_sha) in part {
                            let bytes =
                                super::store::read_verified_file(dir, path, prev_sha).ok()?;
                            out.push((path.clone(), prev_sha.clone(), bytes));
                        }
                        Some(out)
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|h| h.join().ok().flatten())
                .collect()
        });
        for part in parts {
            for (path, prev_sha, bytes) in part? {
                known_digests.insert(path.clone(), prev_sha);
                files.put(path, bytes);
            }
        }
    }
    if read_marker(&target.dir).as_ref() != Some(&marker_before) {
        return None;
    }
    Some(SplicedGraph {
        files,
        model_modules,
        fact_keys,
        known_digests,
    })
}

/// Runs the analysis of a command (`check`, `build`, `run`, `test`) once: with a capture when
/// `plan` writes the graph, and as `analyze_cached` otherwise. The project first gets the std
/// modules that `contracts` uses (`Project::prepare_contracts`).
///
/// `reduction` selects whether unreferenced functions of dependency packages may be omitted using
/// a verified project summary (PB20 / PB27 / PB28).
pub fn analyze(
    project: &mut Project,
    cache: bool,
    kind: crate::driver::AnalysisKind,
    plan: Plan,
    contracts: crate::check::contracts::ContractMode,
    reduction: crate::AnalysisReduction,
) -> (Result<CheckedModule, DiagnosticSet>, Option<Pending>) {
    project.prepare_contracts(contracts);
    match plan {
        Plan::Build(target) => {
            let prev_kg_source_hash = (!target.force
                && marker_stamp(&target.dir).as_deref() == Some(target.stamp.as_str()))
            .then(|| super::manifest::read(&target.dir).ok())
            .flatten()
            .filter(|manifest| {
                manifest.complete
                    && manifest.schema == SCHEMA
                    && manifest.manifests.as_deref()
                        == Some(hex(&super::input::manifests_hash(project)).as_str())
            })
            .map(|manifest| manifest.source_hash);
            let mut capture = Capture {
                reduction,
                prev_kg_source_hash,
                target_kg_source_hash: Some(target.hash.clone()),
                ..Capture::default()
            };
            let mut result = project.analyze_cached_captured(cache, kind, &mut capture, contracts);
            let view = match &result {
                // PB56: splice fresh rows/facts for edited root module(s) into verified previous KG,
                // falling back cleanly to full cold analysis if any locality invariant fails.
                Ok(module) if capture.root_splice.is_some() => {
                    if let Some(spliced) = try_splice_root_kg(&target, project, module, capture) {
                        View::Spliced(Box::new(spliced))
                    } else {
                        let mut fresh_capture = Capture {
                            reduction,
                            target_kg_source_hash: Some(target.hash.clone()),
                            disable_root_incremental: true,
                            ..Capture::default()
                        };
                        result = project.analyze_cached_captured(
                            cache,
                            kind,
                            &mut fresh_capture,
                            contracts,
                        );
                        View::Capture(Box::new(fresh_capture))
                    }
                }
                // The graph of an analysis that left functions out is built now: only the
                // traversals tell whether the recorded rows stand for those of this program.
                Ok(module) if capture.spliced.is_some() => {
                    let model_time = crate::timings::Phase::start("kg-model");
                    let model = KgModel::build(&project.inputs(), module, capture);
                    drop(model_time);
                    if model.overflows() {
                        let mut capture = Capture {
                            disable_root_incremental: true,
                            ..Capture::default()
                        };
                        result =
                            project.analyze_cached_captured(cache, kind, &mut capture, contracts);
                        View::Capture(Box::new(capture))
                    } else {
                        View::Model(Box::new(model))
                    }
                }
                _ => View::Capture(Box::new(capture)),
            };
            (result, Some(Pending { target, view }))
        }
        Plan::Off | Plan::Fresh => (
            project.analyze_cached_with_contracts_reduced(cache, kind, contracts, reduction),
            None,
        ),
    }
}

/// Writes the graph of the analysis that `pending` captured: `Ok` with the module's warnings
/// (without `W1006`, which only a flag adds), or `Err` with its errors. Returns the notice of a
/// graph that could not be written.
pub fn complete(
    pending: Pending,
    project: &Project,
    result: Result<&CheckedModule, &DiagnosticSet>,
) -> Option<String> {
    let outcome = match result {
        Ok(module) => {
            let warnings = DiagnosticSet::from_diagnostics(module.warnings.iter().cloned(), 0);
            finish(
                &pending.target,
                project,
                Analysis::Checked {
                    module,
                    view: pending.view,
                    warnings: &warnings,
                },
            )
        }
        Err(errors) => finish(&pending.target, project, Analysis::Failed { errors }),
    };
    outcome.err().map(|error| notice(&error))
}
