// SPDX-License-Identifier: AGPL-3.0-only

//! The files users upload, the deleting half of
//! `ferrofolio/infrastructure/file_storage/local_file_storage.py`: they live in
//! `static` in the data directory and are named by URLs under `/static`.

use std::path::{Component, Path, PathBuf};

use core_app::ports::{FileStorage, PortError};

/// The prefix of the URLs of uploaded files.
const STATIC_URL_PREFIX: &str = "/static";

/// `LocalFileStorage(upload_dir=data_dir / "static", static_url_prefix="/static")`.
#[derive(Debug, Clone)]
pub struct LocalFileStorage {
    upload_dir: PathBuf,
}

impl LocalFileStorage {
    pub fn new(data_dir: &Path) -> Self {
        LocalFileStorage {
            upload_dir: data_dir.join("static"),
        }
    }

    /// The file a URL names, as `upload_dir / Path(url.replace("/static/", ""))`
    /// resolves it, for URLs of the form `/static/<relative path>` only: Python
    /// replaces every `/static/` and joins an absolute path or `..` as it is,
    /// which Rust leaves to it.
    fn path_of(&self, url: &str) -> Option<PathBuf> {
        let marker = format!("{STATIC_URL_PREFIX}/");
        let relative = url.strip_prefix(&marker)?;
        if relative.contains(&marker) || relative.is_empty() {
            return None;
        }
        let path = Path::new(relative);
        let plain = path
            .components()
            .all(|component| matches!(component, Component::Normal(_)));
        let exact = relative
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..");
        (plain && exact).then(|| self.upload_dir.join(path))
    }
}

impl FileStorage for LocalFileStorage {
    fn delete_by_url(&self, url: &str) -> Result<(), PortError> {
        let path = self
            .path_of(url)
            .ok_or_else(|| PortError("a file URL Python resolves itself".to_owned()))?;
        // `delete` ignores a missing file and every error, as Python does.
        if path.exists()
            && let Err(error) = std::fs::remove_file(&path)
        {
            tracing::warn!(%error, "could not delete an uploaded file");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_only_plain_paths_under_static() {
        let storage = LocalFileStorage::new(Path::new("/data"));
        assert_eq!(
            storage.path_of("/static/real_estate/a.jpg"),
            Some(PathBuf::from("/data/static/real_estate/a.jpg"))
        );
        for url in [
            "/static/../profiles.json",
            "/static/real_estate/../../x",
            "/static//etc/passwd",
            "/static/a/./b",
            "/static/",
            "static/a.jpg",
            "https://example.com/a.jpg",
            "/static/a/static/b",
        ] {
            assert_eq!(storage.path_of(url), None, "{url}");
        }
    }

    #[test]
    fn deletes_the_file_and_ignores_a_missing_one() {
        let directory =
            std::env::temp_dir().join(format!("ferrofolio-files-{}", std::process::id()));
        let folder = directory.join("static").join("real_estate");
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("photo.jpg");
        std::fs::write(&file, b"x").unwrap();
        let storage = LocalFileStorage::new(&directory);
        storage
            .delete_by_url("/static/real_estate/photo.jpg")
            .unwrap();
        assert!(!file.exists());
        storage
            .delete_by_url("/static/real_estate/photo.jpg")
            .unwrap();
        assert!(storage.delete_by_url("/static/../x").is_err());
        std::fs::remove_dir_all(&directory).unwrap();
    }
}
