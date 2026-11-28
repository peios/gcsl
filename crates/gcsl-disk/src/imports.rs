//! Loading explicitly named files without walking their surrounding trees.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use gcsl::SourceFile;

use crate::{Host, ReadError, shown, with_host_prelude};

/// The physical path of a supplied source. Imported files and libraries
/// carry their real directory; ordinary workspace files are root-relative.
#[must_use]
pub fn source_path(root: &Path, source: &SourceFile) -> PathBuf {
    source.dir().map_or_else(
        || root.join(source.name()),
        |dir| Path::new(dir).join(source.name().rsplit('/').next().unwrap_or(source.name())),
    )
}

/// Loads the closure of explicit `./` and `../` filesystem imports and
/// library imports, updating sources and their diagnostic counterparts in
/// matching name order. Paths follow symlinks and may leave the workspace;
/// relative paths within an imported file start at its canonical directory.
/// Canonical file identity prevents aliases from loading a file twice.
/// The normal checker reports dependency cycles between loaded files.
///
/// # Errors
/// An explicitly named file that cannot be read, is not a supported source
/// file, or is too large to load.
pub fn resolve_imports(
    root: &Path,
    hosts: &[Host],
    sources: &mut Vec<SourceFile>,
    shown_sources: &mut Vec<SourceFile>,
) -> Result<(), ReadError> {
    let mut roots = crate::library_roots(root);
    let last = roots.len().saturating_sub(1);
    roots.splice(last..last, crate::hosts::host_roots(hosts));
    let mut known = HashMap::new();
    let mut visited = std::collections::HashSet::new();
    loop {
        crate::read_libraries(&roots, sources, shown_sources)?;
        for source in sources.iter() {
            if let Ok(path) = source_path(root, source).canonicalize() {
                known
                    .entry(path)
                    .or_insert_with(|| source.name().to_owned());
            }
        }
        let before = sources.len();
        let mut at = 0;
        while at < sources.len() {
            let name = sources[at].name().to_owned();
            if !visited.insert(name) {
                at += 1;
                continue;
            }
            let imports = gcsl::workspace::file_imports(&sources[at]);
            let mut resolved = Vec::new();
            if !imports.is_empty() {
                let own = source_path(root, &sources[at]);
                let own = own.canonicalize().unwrap_or(own);
                let dir = own.parent().unwrap_or(root);
                for literal in imports {
                    let requested = dir.join(&literal);
                    let unreadable = |error| ReadError::Unreadable {
                        path: shown(&requested),
                        error,
                    };
                    let path = requested.canonicalize().map_err(unreadable)?;
                    let target = if let Some(name) = known.get(&path) {
                        name.clone()
                    } else {
                        let extension = path.extension().and_then(|ext| ext.to_str());
                        if extension != Some("gcsl")
                            && !hosts
                                .iter()
                                .any(|host| Some(host.extension.as_str()) == extension)
                        {
                            return Err(unreadable(io::Error::new(
                                io::ErrorKind::InvalidInput,
                                "a filesystem import must name a GCSL file or an installed host's source file",
                            )));
                        }
                        let text = fs::read_to_string(&path).map_err(unreadable)?;
                        let name = path.to_string_lossy().into_owned();
                        let source = SourceFile::new(&name, &text).map_err(|error| {
                            ReadError::Unloadable {
                                name: name.clone(),
                                error,
                            }
                        })?;
                        let source = with_host_prelude(hosts, &path, source)
                            .with_dir(path.parent().unwrap_or(root).to_string_lossy());
                        let display = shown(&path).to_string_lossy().into_owned();
                        let diagnostic = SourceFile::new(&display, text).map_err(|error| {
                            ReadError::Unloadable {
                                name: display,
                                error,
                            }
                        })?;
                        known.insert(path, name.clone());
                        sources.push(source);
                        shown_sources.push(diagnostic);
                        name
                    };
                    resolved.push((literal, target));
                }
            }
            sources[at] = sources[at].clone().with_file_imports(resolved);
            at += 1;
        }
        if sources.len() == before {
            break;
        }
    }
    // read_libraries also sorts both lists together, including the last
    // imported files, without reloading libraries already supplied.
    crate::read_libraries(&roots, sources, shown_sources)
}
