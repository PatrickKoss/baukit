use std::path::{Component, Path, PathBuf};

/// Why a part of the platform is missing from the render.
#[derive(Debug)]
pub enum Stop {
    /// The map goes on without this part and says so.
    Gap(String),
    Failed(anyhow::Error),
}

impl Stop {
    /// Names the part of the platform that a gap belongs to.
    pub fn in_part(self, part: &str) -> Self {
        match self {
            Self::Gap(text) => Self::Gap(format!("{part}: {text}")),
            failed @ Self::Failed(_) => failed,
        }
    }
}

impl From<anyhow::Error> for Stop {
    fn from(error: anyhow::Error) -> Self {
        Self::Failed(error)
    }
}

pub type Step<T> = Result<T, Stop>;

pub fn gap<T>(text: impl Into<String>) -> Step<T> {
    Err(Stop::Gap(text.into()))
}

/// `path` below `base`, or `None` when it leads out of it.
pub fn below(base: &Path, path: &str) -> Option<PathBuf> {
    let mut found = base.to_path_buf();
    for part in Path::new(path).components() {
        match part {
            Component::Normal(name) => found.push(name),
            Component::CurDir => {}
            _ => return None,
        }
    }
    Some(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_cannot_leave_its_base() {
        let base = Path::new("/work");
        assert_eq!(below(base, "./deploy/a"), Some("/work/deploy/a".into()));
        for path in ["../a", "deploy/../../a", "/etc"] {
            assert_eq!(below(base, path), None, "{path}");
        }
    }
}
