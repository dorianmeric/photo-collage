//! Filename and path helpers for the desktop, the CLI and the API.
//!
//! The rules live here rather than in each front-end so that "which extension can be written",
//! "which name is suggested" and "how is a long path shown" cannot drift apart.

use std::path::{Path, PathBuf};

use crate::logging::utc_compact_timestamp;

/// Extensions this project can write (`.`-less, lowercase).
///
/// Kept in step with `collage_core::render::OutputFormat`; the GUI and CLI both normalise through
/// this list so a typed filename never produces JPEG bytes under a `.webp` name.
pub const WRITABLE_EXTENSIONS: [&str; 4] = ["jpg", "jpeg", "png", "avif"];

/// True when a path already ends in an extension the exporter can write.
pub fn has_writable_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| {
            WRITABLE_EXTENSIONS
                .iter()
                .any(|writable| extension.eq_ignore_ascii_case(writable))
        })
        .unwrap_or(false)
}

/// Normalise a path chosen in a save dialog to a format the writer supports.
///
/// # What it does
/// The native save dialog lets the user type anything, but the exporter only writes JPEG, PNG and
/// AVIF (it picks the encoder from the extension). Keeping, say, `collage.webp` would silently write
/// JPEG bytes under a misleading name, so anything unrecognised becomes `.jpg`. A missing extension
/// is filled in the same way.
///
/// # How to use
/// ```ignore
/// let path = ensure_output_path(chosen); // collage -> collage.jpg, collage.webp -> collage.jpg
/// ```
///
/// # Output
/// The original path when it already ends in a writable extension, otherwise the same path with its
/// extension replaced by `jpg`.
pub fn ensure_output_path(path: PathBuf) -> PathBuf {
    if has_writable_extension(&path) {
        return path;
    }
    let normalized = path.with_extension("jpg");
    log::warn!(
        "{} is not a JPEG, PNG or AVIF name; exporting as {}",
        path.display(),
        normalized.display()
    );
    normalized
}

/// Find a name next to `path` that does not exist yet (`collage.jpg` → `collage_2.jpg`).
///
/// # What it does
/// Increments a `_2`, `_3`, … suffix until the candidate is free. Used by the export dialog so
/// accepting the suggested name can never overwrite an earlier collage.
///
/// # How to use
/// ```ignore
/// let suggested = unique_sibling(Path::new("/photos/collage.jpg"));
/// ```
///
/// # Output
/// The first free sibling, or `path` itself after 999 unsuccessful attempts (the caller then lets
/// the native dialog do the overwrite confirmation).
pub fn unique_sibling(path: &Path) -> PathBuf {
    if !path.exists() {
        return path.to_path_buf();
    }
    let stem = path
        .file_stem()
        .map(|stem| stem.to_string_lossy().to_string())
        .unwrap_or_else(|| "collage".to_string());
    let extension = path
        .extension()
        .map(|extension| extension.to_string_lossy().to_string())
        .unwrap_or_else(|| "jpg".to_string());
    for suffix in 2..1000 {
        let candidate = path.with_file_name(format!("{stem}_{suffix}.{extension}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    path.to_path_buf()
}

/// The default export name for a fresh collage: `<prefix>-<UTC timestamp>.<extension>`.
///
/// # How to use
/// ```ignore
/// let name = default_export_name("collage", "jpg"); // collage-20260114-140312.jpg
/// ```
pub fn default_export_name(prefix: &str, extension: &str) -> String {
    format!("{prefix}-{}.{extension}", utc_compact_timestamp())
}

/// Shorten a path for display in a dialog: keep the tail, drop redundant middle folders.
///
/// # What it does
/// Uses the file name when the full path is long, so the dialog stays readable on 300-character
/// Windows paths while still identifying the file.
///
/// # Output
/// The full path when it is short, otherwise `…/<parent>/<file>`.
pub fn format_path(path: &Path) -> String {
    let full = path.display().to_string();
    if full.chars().count() <= 64 {
        return full;
    }
    let file = path
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_default();
    let parent = path
        .parent()
        .and_then(|parent| parent.file_name())
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_default();
    format!("…/{parent}/{file}")
}

/// Keep the last `max_chars` characters of `text`, prefixing an ellipsis when it was cut.
///
/// # How to use
/// ```ignore
/// assert_eq!(truncate_left("C:/Users/a/Pictures/rome.jpg", 12), "…/rome.jpg");
/// ```
pub fn truncate_left(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_string();
    }
    let start = count - max_chars;
    format!("…{}", text.chars().skip(start).collect::<String>())
}

/// List the image files directly inside `folder` (not recursive), sorted by name.
///
/// # What it does
/// Used when a folder is dropped onto the desktop editor or passed to the CLI: dropping a holiday
/// folder should load its photos, not fail because it is not a file.
///
/// # Output
/// The matching paths (`.jpg`, `.jpeg`, `.png`, `.webp`, `.tif`, `.tiff`), case-insensitive,
/// or the underlying I/O error.
pub fn images_in_folder(folder: &Path) -> std::io::Result<Vec<PathBuf>> {
    const INPUT_EXTENSIONS: [&str; 6] = ["jpg", "jpeg", "png", "webp", "tif", "tiff"];
    let mut photos = Vec::new();
    for entry in std::fs::read_dir(folder)? {
        let entry = entry?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let matches = path
            .extension()
            .and_then(|extension| extension.to_str())
            .map(|extension| {
                INPUT_EXTENSIONS
                    .iter()
                    .any(|known| extension.eq_ignore_ascii_case(known))
            })
            .unwrap_or(false);
        if matches {
            photos.push(path);
        }
    }
    photos.sort();
    Ok(photos)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Writable extensions are recognised case-insensitively; anything else becomes `.jpg`.
    #[test]
    fn extensions_are_normalised() {
        assert!(has_writable_extension(Path::new("a.JPG")));
        assert!(has_writable_extension(Path::new("a.avif")));
        assert!(!has_writable_extension(Path::new("a.webp")));
        assert_eq!(
            ensure_output_path(PathBuf::from("collage")),
            PathBuf::from("collage.jpg")
        );
        assert_eq!(
            ensure_output_path(PathBuf::from("collage.webp")),
            PathBuf::from("collage.jpg")
        );
        assert_eq!(
            ensure_output_path(PathBuf::from("collage.png")),
            PathBuf::from("collage.png")
        );
    }

    /// Suggestions never collide with an existing file.
    #[test]
    fn unique_sibling_counts_up() {
        let dir = std::env::temp_dir().join("pcs-unique-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let first = dir.join("collage.jpg");
        assert_eq!(unique_sibling(&first), first);
        std::fs::write(&first, b"x").unwrap();
        let second = unique_sibling(&first);
        assert_eq!(second, dir.join("collage_2.jpg"));
        std::fs::write(&second, b"x").unwrap();
        assert_eq!(unique_sibling(&first), dir.join("collage_3.jpg"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Long paths keep their tail, short ones are untouched.
    #[test]
    fn long_paths_are_truncated_on_the_left() {
        assert_eq!(truncate_left("short.jpg", 20), "short.jpg");
        let long = "C:/Users/someone/Pictures/holiday/2026/rome/day-two/very-long-name.jpg";
        let shortened = truncate_left(long, 12);
        assert!(shortened.starts_with('…'), "{shortened}");
        assert!(shortened.ends_with("name.jpg"), "{shortened}");
        assert_eq!(shortened.chars().count(), 13);

        let full = format_path(Path::new(long));
        assert!(full.starts_with('…'), "{full}");
        assert!(full.contains("very-long-name.jpg"), "{full}");
    }

    /// Folder drops load the images inside and ignore everything else.
    #[test]
    fn folders_are_scanned_for_images() {
        let dir = std::env::temp_dir().join("pcs-folder-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["b.JPG", "a.png", "notes.txt"] {
            std::fs::write(dir.join(name), b"x").unwrap();
        }
        let found = images_in_folder(&dir).unwrap();
        let names: Vec<String> = found
            .iter()
            .map(|path| path.file_name().unwrap().to_string_lossy().to_string())
            .collect();
        assert_eq!(names, ["a.png", "b.JPG"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Default names carry a filesystem-safe timestamp.
    #[test]
    fn default_names_are_filename_safe() {
        let name = default_export_name("collage", "jpg");
        assert!(name.starts_with("collage-"), "{name}");
        assert!(name.ends_with(".jpg"), "{name}");
        assert!(!name.contains(':'), "{name}");
    }
}
