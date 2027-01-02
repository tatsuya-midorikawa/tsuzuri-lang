//! `tz_check` (G29 "`tz_check`") and `tz_fix_plan`: the compiler's diagnostics and fix plan, with
//! the paths relative to the project root and the root's absolute path scrubbed from prose fields.

use serde_json::{Map, Value, json};

use super::backend::{ProjectBackend, ToolError, ToolOutput, ToolRequest};
use super::path::{Wanted, load_error, relative_text, resolve_path, scrub, scrub_load};
use crate::check::ModuleOrigin;
use crate::diagnostic::{Diagnostic, DiagnosticSet, Severity};
use crate::driver::{Project, SourceFile};

/// Resolves `path` to a plain (non-verbatim) canonical path; for virtual paths inside a `.tzlib`
/// archive whose leaf does not exist on disk, resolves the deepest existing ancestor and appends
/// the remaining relative tail so Windows verbatim prefixes (`\\?\`) and 8.3 short names match
/// the canonicalized project root.
fn real_or_virtual_plain_path(path: &std::path::Path) -> std::path::PathBuf {
    if let Ok(resolved) = crate::cache::real_path(path) {
        return crate::cache::strip_verbatim_path(&resolved);
    }
    let plain = crate::cache::strip_verbatim_path(path);
    for ancestor in plain.ancestors().skip(1) {
        if ancestor.as_os_str().is_empty() {
            break;
        }
        if let Ok(resolved) = crate::cache::real_path(ancestor)
            && let Ok(tail) = plain.strip_prefix(ancestor)
        {
            return crate::cache::strip_verbatim_path(&resolved).join(tail);
        }
    }
    plain
}

/// The path a diagnostic shows for `source`: from the root, or the source's own relative path
/// for a dependency or std.
fn shown_path(root: &std::path::Path, source: &SourceFile) -> String {
    let root_plain = crate::cache::strip_verbatim_path(root);
    let real = real_or_virtual_plain_path(&source.path);
    if real.starts_with(&root_plain) {
        relative_text(&root_plain, &real)
    } else {
        crate::package::without_instance_path(
            &source.relative_path.to_string_lossy().replace('\\', "/"),
        )
        .to_owned()
    }
}

fn plural(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

/// Scrubs the root out of a diagnostic's prose fields before rendering so paths, source lines,
/// and edit replacement text stay untouched.
fn scrub_diagnostic(diagnostic: &Diagnostic, root: &std::path::Path, parents: bool) -> Diagnostic {
    let mut copy = diagnostic.clone();
    let clean = |text: &str| {
        if parents {
            scrub_load(text, root)
        } else {
            scrub(text, root)
        }
    };
    copy.message = clean(&copy.message);
    copy.help = copy.help.as_deref().map(clean);
    for related in &mut copy.related {
        related.message = clean(&related.message);
    }
    for fix in &mut copy.fixes {
        fix.title = clean(&fix.title);
    }
    copy
}

/// Loads `input` with the same check-mode selection as `tsuzuri check`, so library packages with
/// `Tsuzuri.toml` and no `Main.tz` load cleanly without requiring an entry point.
pub(crate) fn load_for_check(
    input: &std::path::Path,
) -> Result<Project, crate::driver::SourceError> {
    Project::load_for_target(
        input,
        Project::analysis_kind_for_check(input, false),
        crate::target::TargetProfile::host(),
        crate::parallel::Parallelism::library(),
    )
}

pub(crate) fn run(
    backend: &ProjectBackend,
    request: &ToolRequest<'_>,
) -> Result<ToolOutput, ToolError> {
    let root = &backend.root;
    let arguments = request.arguments;
    let path = arguments.get("path").and_then(Value::as_str).unwrap_or("");
    let show_warnings = arguments
        .get("warnings")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let implicit_copy = arguments
        .get("implicit_copy")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let perf = arguments
        .get("perf")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let stack_escape = arguments
        .get("stack_escape")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let input = resolve_path(root, path, Wanted::Source)?;
    let (project, hash) = match load_for_check(&input) {
        Ok(project) => {
            let hash = crate::kg::input::hex(&crate::kg::input::source_hash(&project));
            backend.note_inputs(hash.clone());
            (project, hash)
        }
        Err(error) => {
            let shown = relative_text(root, &error.path);
            let located = error.located_text();
            let scrubbed = scrub_diagnostic(&error.diagnostic, root, true);
            let diagnostic: Value = serde_json::from_str(&scrubbed.json_with(
                scrubbed.severity.as_str(),
                &shown,
                &located,
                &|_| None,
            ))
            .unwrap_or(Value::Null);
            let text =
                scrubbed.render_with(scrubbed.severity.as_str(), &shown, &located, &|_| None);
            return Ok(ToolOutput {
                text: format!("{text}\n\nFAILED: 1 error, 0 warnings in 0 files"),
                structured: json!({
                    "ok": false,
                    "files": 0,
                    "errors": 1,
                    "warnings": 0,
                    "omitted": 0,
                    "diagnostics": [diagnostic],
                }),
            });
        }
    };
    let capture_kg = path.is_empty()
        && !super::knowledge::has_cached(backend, &hash)
        && crate::kg::build::current_stamp().ok().is_none_or(|stamp| {
            !matches!(
                crate::kg::manifest::inspect(&backend.kg_dir, &hash, &stamp),
                crate::kg::manifest::Freshness::Fresh
            )
        });
    backend.count_analysis();
    let mut capture = capture_kg.then(crate::check::kg_capture::Capture::default);
    let analysis = match capture.as_mut() {
        Some(capture) => crate::analyze_inputs_captured(
            &project.inputs(),
            capture,
            crate::parallel::Parallelism::library(),
        ),
        None => project.analyze_all(),
    };
    let (set, ok, pending_kg) = match analysis {
        Ok(module) => {
            // E15: an enforced `[capabilities]` policy fails `tz_check` just like `check`.
            let denied = match project.check_capabilities(&module) {
                Ok(denied) => denied,
                Err(error) => vec![error],
            };
            if denied.is_empty() {
                let mut warnings = module.warnings.clone();
                warnings.sort_by_key(|warning| (warning.span.source, warning.span.start));
                warnings.extend(crate::copies::collect_opt_in_warnings(
                    &module,
                    &project.sources,
                    implicit_copy,
                    perf,
                    stack_escape,
                ));
                let pending = capture.map(|capture| (module, capture));
                (DiagnosticSet::from_diagnostics(warnings, 0), true, pending)
            } else {
                (DiagnosticSet::from_diagnostics(denied, 0), false, None)
            }
        }
        Err(set) => (set, false, None),
    };
    let diagnostics: Vec<&Diagnostic> = set
        .diagnostics
        .iter()
        .filter(|diagnostic| show_warnings || diagnostic.severity == Severity::Error)
        .collect();
    let files: Vec<(String, &str)> = project
        .sources
        .iter()
        .chain(&project.manifests)
        .map(|file| (shown_path(root, file), file.text.as_str()))
        .collect();
    let lookup = |index: usize| files.get(index).map(|(path, text)| (path.as_str(), *text));
    let mut rendered = Vec::new();
    let mut json = Vec::new();
    for diagnostic in &diagnostics {
        let source = project.source_for(diagnostic);
        let shown = shown_path(root, source);
        let scrubbed = scrub_diagnostic(diagnostic, root, false);
        let severity = scrubbed.severity.as_str();
        rendered.push(scrubbed.render_with(severity, &shown, &source.text, &lookup));
        let value: Value =
            serde_json::from_str(&scrubbed.json_with(severity, &shown, &source.text, &lookup))
                .unwrap_or(Value::Null);
        json.push(value);
    }
    let errors = diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.severity == Severity::Error)
        .count();
    let warnings = diagnostics.len() - errors;
    let source_files = project
        .sources
        .iter()
        .filter(|source| source.origin == ModuleOrigin::User)
        .count();
    let mut text = rendered.join("\n\n");
    if let Some(note) = set.omission_note() {
        if !text.is_empty() {
            text.push_str("\n\n");
        }
        text.push_str(&note);
    }
    if !text.is_empty() {
        text.push_str("\n\n");
    }
    text.push_str(&format!(
        "{}: {}, {} in {}",
        if ok { "OK" } else { "FAILED" },
        plural(errors, "error", "errors"),
        plural(warnings, "warning", "warnings"),
        plural(source_files, "file", "files")
    ));
    if let Some((module, capture)) = pending_kg {
        super::knowledge::store_pending(backend, hash, project, module, capture);
    }
    Ok(ToolOutput {
        text,
        structured: json!({
            "ok": ok,
            "files": source_files,
            "errors": errors,
            "warnings": warnings,
            "omitted": set.omitted,
            "diagnostics": json,
        }),
    })
}

/// `tz_fix_plan`: `tsuzuri fix --dry-run` in memory. No file is written.
pub(crate) fn fix_plan(
    backend: &ProjectBackend,
    request: &ToolRequest<'_>,
) -> Result<ToolOutput, ToolError> {
    use crate::fix::{Options, Scope, Threshold};
    let root = &backend.root;
    let path = request
        .arguments
        .get("path")
        .and_then(Value::as_str)
        .unwrap_or("");
    let threshold = match request
        .arguments
        .get("applicability")
        .and_then(Value::as_str)
    {
        Some("likely") => Threshold::Likely,
        Some("maybe") => Threshold::Maybe,
        _ => Threshold::Certain,
    };
    let input = resolve_path(root, path, Wanted::Source)?;
    let mut project = load_for_check(&input).map_err(|error| load_error(root, &error))?;
    backend.note_project(&project);
    let scope = if input.is_dir() {
        Scope::Project
    } else {
        Scope::File(project.root)
    };
    let options = Options {
        threshold,
        scope,
        only_codes: None,
    };
    backend.count_analysis();
    let report = crate::fix::run(
        &mut project,
        &options,
        &mut crate::fix::analyze_project,
        &|| false,
    )
    .map_err(|error| load_error(root, &error))?;
    // The analysis is done: the plan's paths are relative to the root, as `tz_check`'s are (a
    // project at `path` below the root names its files from its own directory).
    let mut rebased: std::collections::BTreeMap<String, String> = Default::default();
    for source in &mut project.sources {
        if source.origin != ModuleOrigin::User {
            continue;
        }
        let shown = shown_path(root, source);
        let own = source.relative_path.to_string_lossy().replace('\\', "/");
        if shown != own {
            source.relative_path = std::path::PathBuf::from(&shown);
            rebased.insert(own, shown);
        }
    }
    // The text is the diffs, whose paths are now relative, and the summary: nothing to scrub, and
    // a source line that holds the root's path must stay as it is for the patch to apply.
    let text = crate::fix::render_text(&report, &project, true, threshold);
    let mut fixes = Vec::new();
    let mut dropped = Vec::new();
    let mut diff = String::new();
    let mut summary = Value::Null;
    for line in crate::fix::render_json(&report, &project, true, threshold).lines() {
        let Ok(mut row) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        // Only prose messages are scrubbed; paths, diffs, and edit text stay as they are.
        if let Some(object) = row.as_object_mut() {
            for key in ["title", "reason"] {
                if let Some(Value::String(text)) = object.get_mut(key) {
                    *text = scrub(text, root);
                }
            }
        }
        if let Some(edits) = row.get_mut("edits").and_then(Value::as_array_mut) {
            for edit in edits {
                if let Some(path) = edit["path"].as_str()
                    && let Some(shown) = rebased.get(path)
                {
                    edit["path"] = Value::String(shown.clone());
                }
            }
        }
        match row["event"].as_str() {
            Some("fix") if row["status"] == "applied" => {
                let mut fix = Map::new();
                for key in ["code", "kind", "applicability", "title", "round", "edits"] {
                    if let Some(value) = row.get(key) {
                        fix.insert(key.into(), value.clone());
                    }
                }
                fixes.push(Value::Object(fix));
            }
            Some("fix") => dropped.push(json!({
                "code": row["code"],
                "applicability": row["applicability"],
                "title": row["title"],
                "reason": row["reason"],
            })),
            Some("file") => {
                if let Some(text) = row["diff"].as_str() {
                    diff.push_str(text);
                }
            }
            Some("summary") => summary = row,
            _ => {}
        }
    }
    Ok(ToolOutput {
        text,
        structured: json!({
            "applicability": threshold.name(),
            "rounds": summary["rounds"],
            "stop": summary["stop"],
            "fixes": fixes,
            "dropped": dropped,
            "diff": diff,
            "remaining_errors": summary["remaining_errors"],
            "remaining_warnings": summary["remaining_warnings"],
        }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shown_path_strips_instance_segment_for_dependencies() {
        let root = std::path::Path::new("/work/app");
        let source = SourceFile {
            path: std::path::PathBuf::from("/cache/packages/tzlib/abc/Value.tz"),
            relative_path: std::path::PathBuf::from("1_2_0_common/Common/Value.tz"),
            name: "Value".to_owned(),
            text: String::new(),
            origin: ModuleOrigin::User,
            package: None,
            namespace: "Common".to_owned(),
            edition: crate::syntax::Edition::LATEST,
        };
        assert_eq!(shown_path(root, &source), "Common/Value.tz");
    }

    #[test]
    fn shown_path_handles_virtual_tzlib_paths_with_verbatim_prefix() {
        #[cfg(windows)]
        {
            let root = std::path::Path::new(r"C:\work\app");
            let source = SourceFile {
                path: std::path::PathBuf::from(r"\\?\C:\work\app\geometry.tzlib\Shapes.tz"),
                relative_path: std::path::PathBuf::from("Geometry/Shapes.tz"),
                name: "Shapes".to_owned(),
                text: String::new(),
                origin: ModuleOrigin::User,
                package: None,
                namespace: "Geometry".to_owned(),
                edition: crate::syntax::Edition::LATEST,
            };
            assert_eq!(shown_path(root, &source), "geometry.tzlib/Shapes.tz");
        }
        #[cfg(not(windows))]
        {
            let root = std::path::Path::new("/work/app");
            let source = SourceFile {
                path: std::path::PathBuf::from("/work/app/geometry.tzlib/Shapes.tz"),
                relative_path: std::path::PathBuf::from("Geometry/Shapes.tz"),
                name: "Shapes".to_owned(),
                text: String::new(),
                origin: ModuleOrigin::User,
                package: None,
                namespace: "Geometry".to_owned(),
                edition: crate::syntax::Edition::LATEST,
            };
            assert_eq!(shown_path(root, &source), "geometry.tzlib/Shapes.tz");
        }
    }
}
