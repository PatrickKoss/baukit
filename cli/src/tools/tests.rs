use std::cell::RefCell;

use super::*;

const PLATFORM: &str = "linux-amd64";

struct FakeFetch {
    body: Vec<u8>,
    urls: RefCell<Vec<String>>,
}

impl FakeFetch {
    fn new(body: &[u8]) -> Self {
        Self {
            body: body.to_vec(),
            urls: RefCell::new(Vec::new()),
        }
    }
}

impl Fetch for FakeFetch {
    fn fetch(&self, url: &str, destination: &Path) -> Result<()> {
        self.urls.borrow_mut().push(url.to_owned());
        fs::write(destination, &self.body)?;
        Ok(())
    }
}

fn pin_for(body: &[u8]) -> ToolPin {
    ToolPin {
        name: "tla2tools".to_owned(),
        version: "9.9.9".to_owned(),
        url: "https://example.invalid/v{version}/tla2tools.jar".to_owned(),
        members: Vec::new(),
        platform_names: BTreeMap::new(),
        sha256: BTreeMap::from([(PLATFORM.to_owned(), sha256_hex(body))]),
    }
}

fn archive_pin(body: &[u8], extension: &str, members: &[&str]) -> ToolPin {
    ToolPin {
        name: "pen".to_owned(),
        url: format!("https://example.invalid/v{{version}}/pen-{{platform}}.{extension}"),
        members: members.iter().map(ToString::to_string).collect(),
        platform_names: BTreeMap::from([(PLATFORM.to_owned(), "x86_64-linux".to_owned())]),
        ..pin_for(body)
    }
}

/// An archive with `pen-x86_64-linux/pen` and `pen-x86_64-linux/doc/README`.
fn archive(name: &str, program: &str, arguments: &[&str]) -> Result<Vec<u8>> {
    let work = tempfile::tempdir()?;
    let folder = work.path().join("pen-x86_64-linux");
    fs::create_dir_all(folder.join("doc"))?;
    fs::write(folder.join("pen"), "draw")?;
    fs::write(folder.join("doc/README"), "read")?;
    let status = Command::new(program)
        .args(arguments)
        .args([name, "pen-x86_64-linux"])
        .current_dir(work.path())
        .status()?;
    assert!(status.success(), "{program}");
    Ok(fs::read(work.path().join(name))?)
}

fn tar_xz() -> Result<Vec<u8>> {
    archive("pen.tar.xz", "tar", &["-cJf"])
}

fn names_in(directory: &Path) -> Result<Vec<String>> {
    let mut names = Vec::new();
    for entry in fs::read_dir(directory)? {
        names.push(entry?.file_name().to_string_lossy().into_owned());
    }
    names.sort_unstable();
    Ok(names)
}

#[test]
fn the_embedded_pins_name_a_url_and_a_digest_per_platform() -> Result<()> {
    for name in [TLA2TOOLS, MERMAN_CLI, INTER] {
        let pin = ToolPin::embedded(name)?;
        assert_eq!(pin.name, name);
        for platform in ["linux-amd64", "linux-arm64", "darwin-arm64"] {
            assert_eq!(pin.digest_for(platform)?.len(), 64, "{name} {platform}");
            for template in pin.members.iter().chain([&pin.url]) {
                let filled = pin.fill(template, platform);
                assert!(!filled.contains(['{', '}']), "{name}: {filled}");
            }
            assert!(pin.fill(&pin.url, platform).contains(&pin.version));
        }
    }
    assert!(ToolPin::embedded("nope").is_err());
    Ok(())
}

#[test]
fn installs_a_download_whose_digest_matches_the_pin() -> Result<()> {
    let tools = tempfile::tempdir()?;
    let fetch = FakeFetch::new(b"jar");
    let jar = install(&pin_for(b"jar"), PLATFORM, tools.path(), &fetch)?;
    assert_eq!(jar, tools.path().join("bin/tla2tools"));
    assert_eq!(fs::read(&jar)?, b"jar");
    assert_eq!(fs::read_to_string(tools.path().join(".gitignore"))?, "*\n");
    assert_eq!(
        fetch.urls.borrow().as_slice(),
        ["https://example.invalid/v9.9.9/tla2tools.jar"]
    );
    Ok(())
}

#[test]
fn keeps_an_installed_file_that_matches_the_pin() -> Result<()> {
    let tools = tempfile::tempdir()?;
    fs::create_dir_all(tools.path().join("bin"))?;
    fs::write(tools.path().join("bin/tla2tools"), b"jar")?;
    let fetch = FakeFetch::new(b"other");
    install(&pin_for(b"jar"), PLATFORM, tools.path(), &fetch)?;
    assert!(fetch.urls.borrow().is_empty());
    Ok(())
}

#[test]
fn replaces_an_installed_file_from_another_pin() -> Result<()> {
    let tools = tempfile::tempdir()?;
    fs::create_dir_all(tools.path().join("bin"))?;
    fs::write(tools.path().join("bin/tla2tools"), b"old")?;
    let fetch = FakeFetch::new(b"new");
    let jar = install(&pin_for(b"new"), PLATFORM, tools.path(), &fetch)?;
    assert_eq!(fs::read(jar)?, b"new");
    Ok(())
}

#[test]
fn rejects_and_deletes_a_download_with_another_digest() -> Result<()> {
    let archive = tar_xz()?;
    let pins = [
        pin_for(b"jar"),
        archive_pin(b"jar", "tar.xz", &["pen-{platform}/pen"]),
    ];
    for pin in pins {
        let tools = tempfile::tempdir()?;
        let Err(error) = install(&pin, PLATFORM, tools.path(), &FakeFetch::new(&archive)) else {
            bail!("a download with another digest was installed");
        };
        assert!(error.to_string().contains("sha256"), "{error}");
        assert_eq!(names_in(&tools.path().join("bin"))?, Vec::<String>::new());
        assert_eq!(names_in(tools.path())?, [".gitignore", "bin"]);
    }
    Ok(())
}

#[test]
fn a_platform_without_a_digest_fails_before_downloading() -> Result<()> {
    let tools = tempfile::tempdir()?;
    let fetch = FakeFetch::new(b"jar");
    assert!(install(&pin_for(b"jar"), "windows-amd64", tools.path(), &fetch).is_err());
    assert!(fetch.urls.borrow().is_empty());
    Ok(())
}

#[test]
fn puts_the_members_of_an_archive_into_one_directory() -> Result<()> {
    let members = ["pen-{platform}/pen", "pen-{platform}/doc/README"];
    for (extension, body) in [
        ("tar.xz", tar_xz()?),
        (
            "zip",
            archive("pen.zip", "python3", &["-I", "-m", "zipfile", "-c"])?,
        ),
    ] {
        let tools = tempfile::tempdir()?;
        let pin = archive_pin(&body, extension, &members);
        let fetch = FakeFetch::new(&body);
        let directory = install(&pin, PLATFORM, tools.path(), &fetch)?;
        assert_eq!(names_in(&directory)?, ["README", "pen"], "{extension}");
        assert_eq!(fs::read(directory.join("pen"))?, b"draw");
        let parent = directory.parent().context("a parent")?;
        assert_eq!(names_in(parent)?, [sha256_hex(&body)]);
        assert_eq!(install(&pin, PLATFORM, tools.path(), &fetch)?, directory);
        assert_eq!(
            fetch.urls.borrow().as_slice(),
            [format!(
                "https://example.invalid/v9.9.9/pen-x86_64-linux.{extension}"
            )]
        );
    }
    Ok(())
}

#[test]
fn an_archive_without_the_member_installs_nothing() -> Result<()> {
    let body = tar_xz()?;
    let tools = tempfile::tempdir()?;
    let pin = archive_pin(&body, "tar.xz", &["pen-{platform}/pen", "ink"]);
    let Err(error) = install(&pin, PLATFORM, tools.path(), &FakeFetch::new(&body)) else {
        bail!("an archive without `ink` was installed");
    };
    let error = format!("{error:#}");
    assert!(
        error.contains("pen 9.9.9") && error.contains("ink"),
        "{error}"
    );
    assert_eq!(
        names_in(&tools.path().join("unpacked/pen"))?,
        Vec::<String>::new()
    );
    Ok(())
}

#[test]
fn maps_rust_platform_names_to_manifest_ids() -> Result<()> {
    assert_eq!(platform_id("linux", "x86_64")?, "linux-amd64");
    assert_eq!(platform_id("linux", "aarch64")?, "linux-arm64");
    assert_eq!(platform_id("macos", "aarch64")?, "darwin-arm64");
    assert!(platform_id("windows", "x86_64").is_err());
    assert!(platform_id("linux", "riscv64").is_err());
    Ok(())
}
