use crate::edit::Document;
use anyhow::{Context, Result, bail, ensure};
use std::{
    fs::{self, File},
    io::{ErrorKind, Read, Write},
    path::{Component, Path, PathBuf, Prefix},
};
use windows::{
    Win32::{Storage::FileSystem::GetDriveTypeW, System::WindowsProgramming::DRIVE_REMOTE},
    core::HSTRING,
};

pub const PROJECT_LIMIT: usize = 64 * 1024 * 1024;
pub const CAPTIONS: &[&str] = &["srt", "vtt", "json"];
pub const MOVIES: &[&str] = &["mp4", "mov", "m4v", "wmv", "mkv", "avi", "webm"];

pub fn extension(path: &Path) -> String {
    path.extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase()
}

pub fn local(path: &Path) -> Result<()> {
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        bail!("Select an absolute local path");
    };
    let Prefix::Disk(drive) = prefix.kind() else {
        bail!("Select a local drive, not a network or device path");
    };
    let root = HSTRING::from(format!("{}:\\", drive as char));
    ensure!(
        path.is_absolute()
            && !path.to_string_lossy()[2..].contains(':')
            && unsafe { GetDriveTypeW(&root) } != DRIVE_REMOTE,
        "Choose a local folder or file"
    );
    Ok(())
}

pub fn load(path: &Path) -> Result<Document> {
    local(path)?;
    let ext = extension(path);
    ensure!(
        CAPTIONS.contains(&ext.as_str()),
        "Choose SRT, WebVTT or a .cut.json project"
    );
    let project = ext == "json";
    let limit = if project {
        PROJECT_LIMIT
    } else {
        8 * 1024 * 1024
    };
    let mut bytes = Vec::new();
    File::open(path)?
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= limit,
        "File exceeds the {} MiB limit",
        limit >> 20
    );
    let text = std::str::from_utf8(&bytes).context("Save the input as UTF-8 text")?;
    if project {
        Document::reopen(text)
    } else {
        Document::import(text)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Save {
    Project,
    Srt,
    Vtt,
}

impl Save {
    pub fn ext(self) -> &'static str {
        match self {
            Self::Project => "json",
            Self::Srt => "srt",
            Self::Vtt => "vtt",
        }
    }

    pub fn file(self) -> &'static str {
        match self {
            Self::Project => "edits.cut.json",
            Self::Srt => "video.srt",
            Self::Vtt => "video.vtt",
        }
    }

    pub fn write(self, path: &Path, doc: &Document) -> Result<()> {
        local(path)?;
        ensure!(
            extension(path) == self.ext(),
            "Use a .{} file name",
            self.ext()
        );
        let bytes = match self {
            Self::Project => doc.encode()?,
            Self::Srt | Self::Vtt => doc.captions(self == Self::Vtt).into_bytes(),
        };
        let mut file =
            File::create_new(path).context("Select a new name. Cut never replaces a file")?;
        let result = file.write_all(&bytes).and_then(|_| file.sync_all());
        if result.is_err() {
            drop(file);
            let _ = fs::remove_file(path);
        }
        result.context("Could not save file")
    }
}

pub struct Bundle {
    dir: PathBuf,
    created: Vec<PathBuf>,
}

impl Bundle {
    pub fn reserve(parent: &Path) -> Result<Self> {
        local(parent)?;
        for i in 1..=10_000 {
            let dir = parent.join(format!("Cut export {i:03}"));
            match fs::create_dir(&dir) {
                Ok(()) => {
                    return Ok(Self {
                        dir,
                        created: Vec::new(),
                    });
                }
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e).context("Could not create export folder"),
            }
        }
        bail!("Choose a different export folder")
    }

    pub fn reserve_movie(&mut self) -> Result<PathBuf> {
        let path = self.dir.join("video.mp4");
        File::create_new(&path)?;
        self.created.push(path.clone());
        Ok(path)
    }

    pub fn finish(mut self, doc: &Document) -> Result<PathBuf> {
        for save in [Save::Project, Save::Srt, Save::Vtt] {
            let path = self.dir.join(save.file());
            save.write(&path, doc)?;
            self.created.push(path);
        }
        self.created.clear();
        Ok(std::mem::take(&mut self.dir))
    }
}

impl Drop for Bundle {
    fn drop(&mut self) {
        if !self.dir.as_os_str().is_empty() {
            for path in &self.created {
                let _ = fs::remove_file(path);
            }
            let _ = fs::remove_dir(&self.dir);
        }
    }
}

#[cfg(test)]
pub struct TestDir(pub PathBuf);

#[cfg(test)]
impl TestDir {
    pub fn new(tag: &str) -> Self {
        let path = std::env::current_dir()
            .unwrap()
            .join(format!(".cut-{tag}-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

#[cfg(test)]
impl Drop for TestDir {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn never_overwrite_or_delete_preexisting_output() {
        let root = TestDir::new("exports");
        let doc = Document::import(include_str!(r"fixtures\scene.vtt")).unwrap();
        let path = root.0.join("edits.cut.json");
        Save::Project.write(&path, &doc).unwrap();
        let mut changed = load(&path).unwrap();
        changed.lines[1].removed = true;
        assert!(Save::Project.write(&path, &changed).is_err());
        assert_eq!(load(&path).unwrap().lines, doc.lines);
        let mut first = Bundle::reserve(&root.0).unwrap();
        let movie = first.reserve_movie().unwrap();
        fs::write(first.dir.join("video.srt"), "Somebody else's file").unwrap();
        assert!(first.finish(&changed).is_err());
        assert!(!movie.exists());
        let second = Bundle::reserve(&root.0).unwrap();
        assert_ne!(second.dir, movie.parent().unwrap());
        assert_eq!(
            fs::read_to_string(movie.with_extension("srt")).unwrap(),
            "Somebody else's file"
        );
        assert!(local(Path::new(r"\\server\unused\a.mp4")).is_err());
        assert!(local(Path::new(r"C:\path\file:stream.json")).is_err());
    }
}
