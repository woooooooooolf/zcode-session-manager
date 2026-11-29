use std::path::{Component, Path, PathBuf};

/// Deepest directory level `walk` descends to. It follows directory links, so
/// a junction cycle inside a session folder would otherwise recurse until the
/// stack overflows - on every refresh, since listing sizes every session.
const MAX_DEPTH: u32 = 64;

/// A session id becomes a path component here. Real ids are `sess_…` tokens,
/// but an id is data read from the database (or, for a ghost, from the
/// index): anything that is not one plain name - empty, `..`, a separator, a
/// drive or device prefix, a control character - must never reach the
/// filesystem, or one corrupted row would make zsm delete outside the cli
/// directory.
fn is_path_component(id: &str) -> bool {
    !id.is_empty()
        && !id.chars().any(|c| c.is_control() || c == ':')
        && matches!(
            Path::new(id).components().collect::<Vec<_>>().as_slice(),
            [Component::Normal(_)]
        )
}

/// Per-session disk artifacts under the cli dir (verified layout). Empty for
/// an id that is not a plain path component, or that names one of the shared
/// folders living next to the per-session ones under `exec/` (`bash-startup`
/// holds every session's startup scripts, 168 of them on the machine this was
/// checked on): nothing on disk is touched for such a session.
pub fn targets(cli_dir: &Path, sid: &str) -> Vec<PathBuf> {
    if !is_path_component(sid) || matches!(sid, "bash-startup" | "shell-snapshots") {
        return Vec::new();
    }
    vec![
        cli_dir.join("agents").join(sid),
        cli_dir.join("artifacts").join(sid),
        cli_dir.join("exec").join(sid),
        cli_dir.join("exec").join("bash-startup").join(sid),
        cli_dir.join("image-cache").join(sid),
        cli_dir.join("rollout").join(format!("model-io-{sid}.jsonl")),
    ]
}

pub fn usage(cli_dir: &Path, sid: &str) -> u64 {
    targets(cli_dir, sid).iter().map(|p| size_of(p)).sum()
}

pub fn size_of(path: &Path) -> u64 {
    if path.is_dir() {
        walk(path, 0).0
    } else if path.is_file() {
        std::fs::metadata(path).map(|m| m.len()).unwrap_or(0)
    } else {
        0
    }
}

/// Returns (bytes, files). Descends at most `MAX_DEPTH` levels.
pub fn walk(path: &Path, depth: u32) -> (u64, u64) {
    let mut bytes = 0u64;
    let mut files = 0u64;
    if depth > MAX_DEPTH {
        return (bytes, files);
    }
    if let Ok(rd) = std::fs::read_dir(path) {
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_dir() {
                let (b, f) = walk(&p, depth + 1);
                bytes += b;
                files += f;
            } else if let Ok(md) = entry.metadata() {
                bytes += md.len();
                files += 1;
            }
        }
    }
    (bytes, files)
}

/// Delete the given paths. Returns (files_removed, bytes_freed, errors).
pub fn remove(targets: &[PathBuf]) -> (u64, u64, Vec<String>) {
    let mut files_removed = 0u64;
    let mut bytes = 0u64;
    let mut errors = Vec::new();
    for t in targets {
        if !t.exists() {
            continue;
        }
        let (b, f) = walk(t, 0);
        let res = if t.is_dir() {
            std::fs::remove_dir_all(t)
        } else {
            std::fs::remove_file(t)
        };
        match res {
            Ok(()) => {
                bytes += b;
                files_removed += f.max(1);
            }
            Err(e) => errors.push(format!("{}: {e}", t.display())),
        }
    }
    (files_removed, bytes, errors)
}

#[cfg(test)]
mod component_tests {
    use super::is_path_component;

    #[test]
    fn only_a_single_plain_name_is_a_path_component() {
        for good in ["sess_abc-123_x", "session_0000-0000-0000-000000000000", "a.b", "UPPER_lower-9"] {
            assert!(is_path_component(good), "{good:?}");
        }
        for bad in [
            "", ".", "..", "../..", r"..\..\Windows", "a/b", r"a\b", r"\rooted", r"C:\Windows", "C:", "a:b",
            "a\u{0}b", "a\nb", "//server/share",
        ] {
            assert!(!is_path_component(bad), "{bad:?} must not become a path");
        }
    }
}
