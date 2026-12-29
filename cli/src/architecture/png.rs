//! Draws Mermaid blocks as PNG files with the pinned merman-cli and one pinned font, so a picture
//! doesn't depend on the fonts of the computer.

use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};

use crate::{
    policy::Tools,
    tools::{Fetch, INTER, MERMAN_CLI, ToolPin, host_platform, install},
};

const FENCE: &str = "```";
const FONT_FAMILY: &str = "Inter";
const SCALE: &str = "2";
const BACKGROUND: &str = "#ffffff";
/// merman-cli shrinks a larger picture to this width or height, and its text gets too small to read.
const LARGEST_SIDE: u32 = 4096;
/// The signature, then the length and the type of the IHDR chunk.
const PNG_START: &[u8; 16] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR";

/// The installed programs and files that draw a picture.
pub(crate) struct Painter<'a, T> {
    tools: &'a T,
    program: PathBuf,
    fonts: PathBuf,
}

impl<'a, T: Tools> Painter<'a, T> {
    /// Installs merman-cli and the font below `folder` unless they are there.
    pub(crate) fn new(folder: &Path, tools: &'a T, fetch: &impl Fetch) -> Result<Self> {
        let platform = host_platform()?;
        let merman = install(&ToolPin::embedded(MERMAN_CLI)?, &platform, folder, fetch)?;
        Ok(Self {
            tools,
            program: merman.join(MERMAN_CLI),
            fonts: install(&ToolPin::embedded(INTER)?, &platform, folder, fetch)?,
        })
    }

    /// Draws a Mermaid block, with or without its fence, into the file `out`.
    pub(crate) fn draw(&self, mermaid: &str, out: &Path) -> Result<()> {
        let source = tempfile::Builder::new()
            .suffix(".mmd")
            .tempfile()
            .context("creating a file for a picture")?;
        fs::write(source.path(), without_fence(mermaid)).context("writing a picture as text")?;
        let path = |path: &Path| path.display().to_string();
        let arguments = [
            "render",
            &path(source.path()),
            "--format",
            "png",
            "--scale",
            SCALE,
            "--theme",
            "studio",
            "--font-dir",
            &path(&self.fonts),
            "--font-system",
            "off",
            "--font-family",
            FONT_FAMILY,
            "-b",
            BACKGROUND,
            "-o",
            &path(out),
        ]
        .map(str::to_owned);
        let output = self.tools.run(&path(&self.program), &arguments)?;
        ensure!(
            output.success,
            "merman-cli cannot draw {}: {}",
            out.display(),
            output.stderr.trim()
        );
        let bytes = fs::read(out).with_context(|| format!("reading {}", out.display()))?;
        let (width, height) =
            size(&bytes).with_context(|| format!("{} is no PNG file", out.display()))?;
        ensure!(
            width.max(height) < LARGEST_SIDE,
            "{} is {width} x {height} pixels, and a picture stays below {LARGEST_SIDE}",
            out.display()
        );
        Ok(())
    }
}

fn without_fence(mermaid: &str) -> String {
    mermaid
        .lines()
        .filter(|line| !line.starts_with(FENCE))
        .flat_map(|line| [line, "\n"])
        .collect()
}

fn size(png: &[u8]) -> Option<(u32, u32)> {
    let (width, rest) = png.strip_prefix(PNG_START)?.split_first_chunk()?;
    let (height, _) = rest.split_first_chunk()?;
    Some((u32::from_be_bytes(*width), u32::from_be_bytes(*height)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_size_out_of_the_header() {
        let mut png = PNG_START.to_vec();
        png.extend([0, 0, 1, 2, 0, 0, 0, 3, 8]);
        assert_eq!(size(&png), Some((258, 3)));
        assert_eq!(size(b"GIF89a"), None);
    }

    #[test]
    fn the_fence_is_no_part_of_a_picture() {
        assert_eq!(
            without_fence("```mermaid\nflowchart LR\n  a --> b\n```\n"),
            "flowchart LR\n  a --> b\n"
        );
    }
}
