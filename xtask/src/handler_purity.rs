//! `cargo xtask check-handlers` — the handler-purity arch-check. The HTTP adapter is a thin ACL
//! (extract -> Command -> service -> response); it must never reference the domain
//! frontier/state-machine internals, the policy gate, or the hydration/render machinery — those
//! decisions live in `ScanService`/`PolicyGate`. This check makes the "handlers stay thin" rule a
//! build failure instead of a code-review convention.
//!
//! Scope: EVERY `.rs` file under `crates/adapters/inbound-api/src/` (recursively — new files and a
//! future `handlers/` directory are covered by default), except the explicit [`EXEMPT`] list. The
//! whole-adapter scan also closes the AppState-field bypass: machinery smuggled in as a state field
//! is caught at its type declaration in `state.rs`.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

/// The workspace-relative source directory the check scans (recursively).
pub const SCAN_DIR: &str = "crates/adapters/inbound-api/src";

/// Files exempt from the scan, with the reason. Keep this list SHORT and justified.
pub const EXEMPT: &[(&str, &str)] = &[(
    // The wire-mirror module intentionally shadows wire names (ScanStopReason, GraphContract …) to
    // generate the served JSON Schemas; it holds no handlers and no logic, and is locked to the
    // domain wire form by the schema_parity byte-parity tests instead.
    "schema.rs",
    "wire mirrors shadow domain type names by design",
)];

/// Identifiers the HTTP adapter must never reference. Value objects (ids, `Depth`, `PolicyProfile`,
/// `ScanBudget`) stay allowed — the ban is on state-machine/policy/hydration MACHINERY.
pub const FORBIDDEN: &[&str] = &[
    // the pure frontier state machine
    "ScanFrontier",
    "FrontierStep",
    "frontier",
    "record_expansion",
    "ready_nodes",
    "ScanOutcome",
    "StoppedReason",
    // expansion policy machinery (the rail is decided in the service)
    "ExpansionPolicy",
    "ExpansionMode",
    "StaticExpansionPolicy",
    "PolicyGate",
    "ProfileGate",
    // terminal mapping + graph hydration/rendering (service concerns)
    "map_stop_reason",
    "ScanStopReason",
    "render_graph_contract",
    "GraphView",
    // orchestration entry points that would let a handler bypass ScanService
    "run_scan",
    "EnrichmentPipeline",
    "project_datums",
    // repositories — handlers call services, never ports
    "PersonGraphRepo",
    "ScanRepo",
    "ReportRepo",
    "AccessLog",
];

/// Strip line comments (`//`, `///`, `//!`), (nested) block comments and string/char literals so
/// prose mentioning a forbidden name (docs explaining the rule!) never trips the check. Handles
/// raw strings (`r"…"`, `r#"…"#`, `br"…"`) — raw strings have NO escapes, so a trailing backslash
/// must not eat the closing quote.
#[must_use]
pub fn strip_comments_and_strings(src: &str) -> String {
    let bytes: Vec<char> = src.chars().collect();
    let mut out = String::with_capacity(src.len());
    let mut i = 0;

    /// The `#` count of a raw-string opener at `i` (position of `r`/`b`), if one starts here.
    fn raw_open(bytes: &[char], i: usize) -> Option<(usize, usize)> {
        let mut j = i;
        if bytes.get(j) == Some(&'b') {
            j += 1;
        }
        if bytes.get(j) != Some(&'r') {
            return None;
        }
        j += 1;
        let mut hashes = 0;
        while bytes.get(j) == Some(&'#') {
            hashes += 1;
            j += 1;
        }
        (bytes.get(j) == Some(&'"')).then_some((j + 1, hashes))
    }

    while i < bytes.len() {
        let c = bytes[i];
        // Raw / byte-raw string: skip to the matching `"` + hashes (no escapes inside).
        // Only when `r`/`b` does not continue a previous identifier (e.g. `for r…` vs `var…`).
        let prev_ident = i > 0 && (bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == '_');
        if (c == 'r' || c == 'b')
            && !prev_ident
            && let Some((body_start, hashes)) = raw_open(&bytes, i)
        {
            let mut j = body_start;
            'raw: while j < bytes.len() {
                if bytes[j] == '"' {
                    let mut k = 0;
                    while k < hashes && bytes.get(j + 1 + k) == Some(&'#') {
                        k += 1;
                    }
                    if k == hashes {
                        j += 1 + hashes;
                        break 'raw;
                    }
                }
                j += 1;
            }
            out.push(' ');
            i = j;
            continue;
        }
        match c {
            '/' if bytes.get(i + 1) == Some(&'/') => {
                while i < bytes.len() && bytes[i] != '\n' {
                    i += 1;
                }
            }
            '/' if bytes.get(i + 1) == Some(&'*') => {
                // Rust block comments NEST — track depth.
                let mut depth = 1;
                i += 2;
                while i < bytes.len() && depth > 0 {
                    if bytes[i] == '/' && bytes.get(i + 1) == Some(&'*') {
                        depth += 1;
                        i += 2;
                    } else if bytes[i] == '*' && bytes.get(i + 1) == Some(&'/') {
                        depth -= 1;
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
            }
            '"' => {
                i += 1;
                while i < bytes.len() {
                    if bytes[i] == '\\' {
                        i += 2;
                    } else if bytes[i] == '"' {
                        i += 1;
                        break;
                    } else {
                        i += 1;
                    }
                }
                out.push(' ');
            }
            '\'' => {
                // Lifetimes ('static) vs char literals: a char literal closes within a few chars.
                let is_char_lit =
                    bytes.get(i + 1) == Some(&'\\') || bytes.get(i + 2) == Some(&'\'');
                if is_char_lit {
                    i += 1;
                    while i < bytes.len() {
                        if bytes[i] == '\\' {
                            i += 2;
                        } else if bytes[i] == '\'' {
                            i += 1;
                            break;
                        } else {
                            i += 1;
                        }
                    }
                    out.push(' ');
                } else {
                    out.push(c);
                    i += 1;
                }
                continue;
            }
            _ => {
                out.push(c);
                i += 1;
            }
        }
    }
    out
}

/// Whether `hay` contains `needle` as a whole identifier (not a substring of a longer ident).
fn contains_ident(hay: &str, needle: &str) -> bool {
    let is_ident = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let mut from = 0;
    while let Some(pos) = hay[from..].find(needle) {
        let start = from + pos;
        let end = start + needle.len();
        let before_ok = start == 0 || !hay[..start].chars().next_back().is_some_and(is_ident);
        let after_ok = end == hay.len() || !hay[end..].chars().next().is_some_and(is_ident);
        if before_ok && after_ok {
            return true;
        }
        from = end;
    }
    false
}

/// The forbidden identifiers referenced by `src` (comments/strings already ignored).
#[must_use]
pub fn violations(src: &str) -> Vec<String> {
    let code = strip_comments_and_strings(src);
    FORBIDDEN
        .iter()
        .filter(|tok| contains_ident(&code, tok))
        .map(|tok| (*tok).to_string())
        .collect()
}

/// A violation found in a specific file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileViolation {
    /// The file, workspace-relative.
    pub file: String,
    /// The forbidden identifier it references.
    pub token: String,
}

fn rs_files_under(dir: &Path, acc: &mut Vec<PathBuf>) -> Result<()> {
    for entry in std::fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))? {
        let path = entry?.path();
        if path.is_dir() {
            rs_files_under(&path, acc)?;
        } else if path.extension().is_some_and(|e| e == "rs") {
            acc.push(path);
        }
    }
    acc.sort();
    Ok(())
}

/// Run the check over every non-exempt `.rs` file under [`SCAN_DIR`].
pub fn check_dir(workspace_root: &Path) -> Result<Vec<FileViolation>> {
    let dir = workspace_root.join(SCAN_DIR);
    let mut files = Vec::new();
    rs_files_under(&dir, &mut files)?;
    let mut found = Vec::new();
    for path in files {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        if EXEMPT.iter().any(|(f, _)| *f == name) {
            continue;
        }
        let src = std::fs::read_to_string(&path)
            .with_context(|| format!("reading {}", path.display()))?;
        let rel = path
            .strip_prefix(workspace_root)
            .unwrap_or(&path)
            .display()
            .to_string();
        for token in violations(&src) {
            found.push(FileViolation {
                file: rel.clone(),
                token,
            });
        }
    }
    Ok(found)
}
