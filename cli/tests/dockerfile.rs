#![cfg(test)]
use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

use anyhow::{Context, Result, ensure};
use baukit_cli::{Component, Components, NewOptions, QualityProfile, generate_new, read_manifest};

#[path = "support/image_shared_cache.rs"]
mod image_shared_cache;

fn product(parent: &Path) -> Result<PathBuf> {
    product_with(parent, Components::from([Component::Backend]))
}

fn product_with(parent: &Path, components: Components) -> Result<PathBuf> {
    generate_new(&NewOptions {
        name: "image-product".to_owned(),
        directory: parent.to_owned(),
        components,
        auth: None,
        force: false,
        into_existing: false,
        resolve_lockfiles: false,
        baukit_path: None,
        port_offset: 0,
        quality: QualityProfile::Standard,
        issued_on: None,
    })
}

fn cli(root: &Path, args: &[&str]) -> Result<Output> {
    Ok(Command::new(env!("CARGO_BIN_EXE_baukit"))
        .current_dir(root)
        .args(args)
        .output()?)
}

#[test]
fn generate_check_and_doctor_cover_clean_stale_and_missing_files() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let root = product(parent.path())?;
    let path = root.join("backend/Dockerfile");
    let initial = fs::read(&path)?;
    for args in [vec!["generate", "dockerfile", "--check"], vec!["doctor"]] {
        let output = cli(&root, &args)?;
        ensure!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    fs::write(&path, b"# stale\n")?;
    let output = cli(&root, &["generate", "dockerfile", "--check"])?;
    assert!(!output.status.success());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains("near line 1"));
    assert!(error.contains("git diff -- backend/Dockerfile"));
    assert_eq!(fs::read(&path)?, b"# stale\n");
    let output = cli(&root, &["doctor"])?;
    assert!(!output.status.success());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains("backend Dockerfile `backend/Dockerfile` differs"));
    assert!(error.contains("run `baukit generate dockerfile`"));
    ensure!(cli(&root, &["generate", "dockerfile"])?.status.success());
    assert_eq!(fs::read(&path)?, initial);
    fs::remove_file(&path)?;
    let output = cli(&root, &["doctor"])?;
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("missing expected backend file `backend/Dockerfile`")
    );
    assert!(
        !cli(&root, &["generate", "dockerfile", "--check"])?
            .status
            .success()
    );
    ensure!(cli(&root, &["generate", "dockerfile"])?.status.success());
    ensure!(cli(&root, &["doctor"])?.status.success());
    Ok(())
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn web_image_files_are_generated_and_checked_for_drift() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let root = product_with(
        parent.path(),
        Components::from([Component::Backend, Component::Web]),
    )?;
    let dockerfile = root.join("web/Dockerfile");
    let dockerignore = root.join("web/Dockerfile.dockerignore");
    let initial = fs::read_to_string(&dockerfile)?;
    let output = cli(&root, &["generate", "dockerfile", "--check"])?;
    ensure!(output.status.success(), "{}", stderr(&output));
    let checked = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(checked.contains("backend/Dockerfile"), "{checked}");
    assert!(checked.contains("web/Dockerfile.dockerignore"), "{checked}");

    fs::write(
        &dockerfile,
        initial.replacen("EXPOSE 8080", "EXPOSE 9090", 1),
    )?;
    let output = cli(&root, &["generate", "dockerfile", "--check"])?;
    assert!(!output.status.success());
    let error = stderr(&output);
    let line = initial
        .lines()
        .position(|line| line == "EXPOSE 8080")
        .context("EXPOSE line")?
        + 1;
    assert!(
        error.contains(&format!(
            "`web/Dockerfile` differs from the render near line {line}"
        )),
        "{error}"
    );
    assert!(error.contains("git diff -- web/Dockerfile"), "{error}");
    let output = cli(&root, &["doctor"])?;
    assert!(!output.status.success());
    assert!(
        stderr(&output).contains("web image file `web/Dockerfile` differs from the render"),
        "{}",
        stderr(&output)
    );

    ensure!(cli(&root, &["generate", "dockerfile"])?.status.success());
    assert_eq!(fs::read_to_string(&dockerfile)?, initial);
    let output = cli(&root, &["generate", "dockerfile", "--check"])?;
    ensure!(output.status.success(), "{}", stderr(&output));

    fs::remove_file(&dockerignore)?;
    let output = cli(&root, &["generate", "dockerfile", "--check"])?;
    assert!(!output.status.success());
    assert!(
        stderr(&output).contains("missing or unreadable `web/Dockerfile.dockerignore`"),
        "{}",
        stderr(&output)
    );
    let output = cli(&root, &["doctor"])?;
    assert!(
        stderr(&output).contains("missing web image file `web/Dockerfile.dockerignore`"),
        "{}",
        stderr(&output)
    );
    ensure!(cli(&root, &["generate", "dockerfile"])?.status.success());
    assert!(dockerignore.is_file());
    Ok(())
}

#[test]
fn web_only_products_generate_the_web_image_and_honour_extra_inputs() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let root = product_with(parent.path(), Components::from([Component::Web]))?;
    assert!(!root.join("backend/Dockerfile").exists());
    let output = cli(&root, &["generate", "dockerfile", "--check"])?;
    ensure!(output.status.success(), "{}", stderr(&output));

    let mut manifest = read_manifest(&root)?;
    manifest.web.image.extra_inputs = vec!["generated/".to_owned()];
    fs::write(root.join("baukit.toml"), toml::to_string(&manifest)?)?;
    let output = cli(&root, &["generate", "dockerfile", "--check"])?;
    assert!(!output.status.success());
    assert!(
        stderr(&output).contains("`web/Dockerfile` differs"),
        "{}",
        stderr(&output)
    );
    ensure!(cli(&root, &["generate", "dockerfile"])?.status.success());
    assert!(
        fs::read_to_string(root.join("web/Dockerfile"))?
            .contains("COPY [\"generated\", \"generated\"]")
    );
    assert!(
        fs::read_to_string(root.join("web/Dockerfile.dockerignore"))?.contains("\n!generated\n")
    );

    manifest.web.image.extra_inputs = vec!["../outside".to_owned()];
    fs::write(root.join("baukit.toml"), toml::to_string(&manifest)?)?;
    let output = cli(&root, &["generate", "dockerfile"])?;
    assert!(!output.status.success());
    assert!(
        stderr(&output).contains("without `..`"),
        "{}",
        stderr(&output)
    );
    Ok(())
}

#[test]
fn generated_web_image_entrypoint_suite_passes() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let root = product_with(parent.path(), Components::from([Component::Web]))?;
    let output = Command::new("python3")
        .arg("scripts/web-image-entrypoint.test.py")
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .current_dir(&root)
        .output()?;
    ensure!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        stderr(&output)
    );
    assert!(stderr(&output).contains("OK"), "{}", stderr(&output));
    Ok(())
}

#[test]
fn doctor_ignores_additional_hand_written_dockerfiles() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let root = product(parent.path())?;
    fs::create_dir_all(root.join("deploy/images"))?;
    fs::write(
        root.join("deploy/images/executor-fixture.Dockerfile"),
        "FROM scratch\nENTRYPOINT [\"/fixture\"]\n",
    )?;
    let output = cli(&root, &["doctor"])?;
    ensure!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("doctor: product is healthy"));
    ensure!(
        cli(&root, &["generate", "dockerfile", "--check"])?
            .status
            .success()
    );
    Ok(())
}

#[test]
fn generation_respects_output_override_and_manifest_options() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let root = product(parent.path())?;
    let mut manifest = read_manifest(&root)?;
    manifest.doctor.backend_dockerfile = Some("build/backend.Dockerfile".to_owned());
    manifest.backend.image.cargo_build_jobs = Some(6);
    fs::write(root.join("baukit.toml"), toml::to_string(&manifest)?)?;
    ensure!(cli(&root, &["generate", "dockerfile"])?.status.success());
    assert!(
        fs::read_to_string(root.join("build/backend.Dockerfile"))?
            .contains("ARG CARGO_BUILD_JOBS=6")
    );
    assert!(
        !fs::read_to_string(root.join("backend/Dockerfile"))?.contains("ARG CARGO_BUILD_JOBS=6")
    );
    fs::remove_file(root.join("backend/Dockerfile"))?;
    ensure!(cli(&root, &["doctor"])?.status.success());
    ensure!(
        cli(&root, &["generate", "dockerfile", "--check"])?
            .status
            .success()
    );
    Ok(())
}

#[test]
fn generation_defaults_to_the_declared_backend_manifest_directory() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let root = product(parent.path())?;
    fs::rename(root.join("backend"), root.join("server"))?;
    fs::remove_file(root.join("server/Dockerfile"))?;
    let mut manifest = read_manifest(&root)?;
    manifest.doctor.backend_manifest = Some("server/Cargo.toml".to_owned());
    fs::write(root.join("baukit.toml"), toml::to_string(&manifest)?)?;
    ensure!(cli(&root, &["generate", "dockerfile"])?.status.success());
    assert!(root.join("server/Dockerfile").is_file());
    assert!(!root.join("backend").exists());
    ensure!(
        cli(&root, &["generate", "dockerfile", "--check"])?
            .status
            .success()
    );
    Ok(())
}

#[test]
fn manifest_validation_precedes_generation_and_doctor() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let root = product(parent.path())?;
    let original = fs::read(root.join("backend/Dockerfile"))?;
    let source = fs::read_to_string(root.join("baukit.toml"))?;
    fs::write(
        root.join("baukit.toml"),
        source.replace(
            "[backend.image]\n",
            "[backend.image]\nbuild_inputs = [{ source = '../outside', destination = '/inputs' }]\n",
        ),
    )?;
    for args in [vec!["generate", "dockerfile"], vec!["doctor"]] {
        let output = cli(&root, &args)?;
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("without `..`"));
    }
    assert_eq!(fs::read(root.join("backend/Dockerfile"))?, original);
    Ok(())
}

struct DockerResources {
    images: Vec<String>,
    containers: Vec<String>,
}

impl DockerResources {
    fn cleanup(&mut self) -> Result<()> {
        while let Some(container) = self.containers.last() {
            docker(&["rm", "--force", "--volumes", container])?;
            self.containers.pop();
        }
        while let Some(image) = self.images.last() {
            docker(&["image", "rm", "-f", image])?;
            self.images.pop();
        }
        Ok(())
    }
}

impl Drop for DockerResources {
    fn drop(&mut self) {
        if let Err(error) = self.cleanup() {
            eprintln!("Docker fixture cleanup failed: {error:#}");
        }
    }
}

fn docker(args: &[&str]) -> Result<Output> {
    let output = Command::new("docker").args(args).output()?;
    ensure!(
        output.status.success(),
        "docker {args:?}: {}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(output)
}

fn copied_file(container: &str, source: &str, destination: &Path) -> Result<Vec<u8>> {
    docker(&[
        "cp",
        &format!("{container}:{source}"),
        destination.to_str().context("UTF-8 path")?,
    ])?;
    Ok(fs::read(destination)?)
}

fn check_dockerfile(root: &Path, builder: &str) -> Result<()> {
    let output = Command::new("sh")
        .arg(root.join("scripts/docker.sh"))
        .args([
            "buildx",
            "build",
            "--builder",
            builder,
            "--check",
            "--build-arg",
            "BUILDKIT_DOCKERFILE_CHECK=error=true",
            "--progress",
            "plain",
            "--file",
        ])
        .arg(root.join("backend/Dockerfile"))
        .arg(root)
        .output()?;
    ensure!(
        output.status.success(),
        "BuildKit Dockerfile check: {}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

const DEFAULT_BUILDER: &str = "baukit-docker-test";
const BUILDX_BUILDER_ENV: &str = "BAUKIT_BUILDX_BUILDER";
const BUILDKIT_CACHE_FROM_ENV: &str = "BAUKIT_BUILDKIT_CACHE_FROM";
const BUILDKIT_CACHE_TO_ENV: &str = "BAUKIT_BUILDKIT_CACHE_TO";
const FULL_IMAGE_MATRIX: &str = "BAUKIT_FULL_IMAGE_MATRIX";

#[derive(Debug, Clone, PartialEq, Eq)]
struct BuildKitCache {
    from: Option<String>,
    to: Option<String>,
}

impl BuildKitCache {
    fn from_env() -> Self {
        Self::from_values(
            std::env::var(BUILDKIT_CACHE_FROM_ENV).ok().as_deref(),
            std::env::var(BUILDKIT_CACHE_TO_ENV).ok().as_deref(),
        )
    }

    fn from_values(from: Option<&str>, to: Option<&str>) -> Self {
        Self {
            from: non_empty_trimmed(from),
            to: non_empty_trimmed(to),
        }
    }
}

fn non_empty_trimmed(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

fn resolve_builder_name(override_value: Option<&str>) -> String {
    non_empty_trimmed(override_value).unwrap_or_else(|| DEFAULT_BUILDER.to_owned())
}

fn scoped_cache_spec(spec: &str, stage: &str) -> String {
    let mut parts: Vec<String> = spec
        .split(',')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(str::to_owned)
        .collect();
    match parts.iter().find_map(|part| part.strip_prefix("type=")) {
        Some("gha") => {
            if let Some(scope) = parts.iter_mut().find(|part| part.starts_with("scope=")) {
                *scope = format!("{scope}-{stage}");
            } else {
                parts.push(format!("scope=dockerfile-{stage}"));
            }
            parts.join(",")
        }
        Some("local") => {
            let mut updated = false;
            for part in &mut parts {
                if let Some((prefix, val)) = part
                    .strip_prefix("src=")
                    .map(|v| ("src=", v))
                    .or_else(|| part.strip_prefix("dest=").map(|v| ("dest=", v)))
                {
                    *part = format!("{prefix}{}/{stage}", val.trim_end_matches('/'));
                    updated = true;
                }
            }
            if updated {
                parts.join(",")
            } else {
                spec.to_owned()
            }
        }
        Some("registry") => {
            if let Some(reference) = parts.iter_mut().find(|part| part.starts_with("ref=")) {
                *reference = format!("{reference}-{stage}");
                return parts.join(",");
            }
            spec.to_owned()
        }
        _ => spec.to_owned(),
    }
}

fn buildx_build_args(
    root: &Path,
    builder: &str,
    stage: &str,
    tag: &str,
    cache: &BuildKitCache,
) -> Vec<OsString> {
    let mut args: Vec<OsString> = [
        "buildx",
        "build",
        "--builder",
        builder,
        "--load",
        "--target",
        stage,
        "--tag",
        tag,
    ]
    .into_iter()
    .map(OsString::from)
    .collect();
    for (flag, value) in [("--cache-from", &cache.from), ("--cache-to", &cache.to)] {
        if let Some(spec) = value {
            args.extend([
                OsString::from(flag),
                OsString::from(scoped_cache_spec(spec, stage)),
            ]);
        }
    }
    args.extend([
        OsString::from("--file"),
        root.join("backend/Dockerfile").into_os_string(),
        root.as_os_str().to_owned(),
    ]);
    args
}

fn build_image(
    root: &Path,
    builder: &str,
    stage: &str,
    tag: &str,
    cache_prefix: Option<&str>,
    cache: &BuildKitCache,
) -> Result<()> {
    let mut command = if let Some(prefix) = cache_prefix {
        let mut command = Command::new("sh");
        command
            .arg(root.join("scripts/docker.sh"))
            .env("CARGO_TARGET_CACHE_PREFIX", prefix);
        command
    } else {
        Command::new("docker")
    };
    let output = command
        .args(buildx_build_args(root, builder, stage, tag, cache))
        .output()?;
    ensure!(
        output.status.success(),
        "BuildKit stage {stage}, cache prefix {cache_prefix:?}: {}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

struct ImageBuild {
    binary: &'static str,
    variant: Option<&'static str>,
    cache_prefix: Option<&'static str>,
}

impl ImageBuild {
    fn stage(&self) -> String {
        self.variant.map_or_else(
            || self.binary.to_owned(),
            |variant| format!("{}-{variant}", self.binary),
        )
    }

    fn tag(&self) -> String {
        self.cache_prefix.map_or_else(
            || self.stage(),
            |prefix| format!("{}-{prefix}", self.stage()),
        )
    }
}

/// The gate builds `worker` and `api-smoke`, which between them reach every Dockerfile path the
/// other stages use: a base and a variant stage, direct `buildx` and `scripts/docker.sh` with its
/// own cache prefix, runtime files from the build context and from `pre_build` outputs, base and
/// variant runtime packages, and the nonroot user. The nightly workflow builds all twelve.
fn image_matrix(full: bool) -> Vec<ImageBuild> {
    if !full {
        return vec![
            ImageBuild {
                binary: "worker",
                variant: None,
                cache_prefix: None,
            },
            ImageBuild {
                binary: "api",
                variant: Some("smoke"),
                cache_prefix: Some("other"),
            },
        ];
    }
    let mut images = Vec::new();
    for variant in [None, Some("smoke")] {
        for binary in ["api", "migrate", "worker", "seed", "extra-proxy"] {
            images.push(ImageBuild {
                binary,
                variant,
                cache_prefix: None,
            });
        }
        images.push(ImageBuild {
            binary: "api",
            variant,
            cache_prefix: Some("other"),
        });
    }
    images
}

/// Every run shares one named builder so its BuildKit cache mounts survive between runs.
fn ensure_shared_builder_with(
    builder: &str,
    mut run: impl FnMut(&[&str]) -> Result<()>,
) -> Result<()> {
    if run(&["buildx", "inspect", builder]).is_ok() {
        return Ok(());
    }
    if run(&[
        "buildx",
        "create",
        "--name",
        builder,
        "--driver",
        "docker-container",
    ])
    .is_err()
    {
        run(&["buildx", "inspect", builder])?;
    }
    Ok(())
}

fn shared_builder(builder: &str) -> Result<()> {
    ensure_shared_builder_with(builder, |args| docker(args).map(|_| ()))
}

#[test]
fn buildx_builder_resolution_and_reuse_create_only_when_missing() -> Result<()> {
    assert_eq!(resolve_builder_name(None), DEFAULT_BUILDER);
    assert_eq!(resolve_builder_name(Some("   ")), DEFAULT_BUILDER);
    assert_eq!(resolve_builder_name(Some(" custom ")), "custom");

    let mut existing = Vec::new();
    ensure_shared_builder_with(DEFAULT_BUILDER, |args| {
        existing.push(args.join(" "));
        Ok(())
    })?;
    assert_eq!(existing, vec!["buildx inspect baukit-docker-test"]);

    let mut missing = Vec::new();
    ensure_shared_builder_with(DEFAULT_BUILDER, |args| {
        missing.push(args.join(" "));
        ensure!(args.get(1) != Some(&"inspect"), "missing");
        Ok(())
    })?;
    assert_eq!(
        missing,
        vec![
            "buildx inspect baukit-docker-test",
            "buildx create --name baukit-docker-test --driver docker-container",
        ]
    );

    let (mut race_calls, mut inspects) = (0u8, 0u8);
    ensure_shared_builder_with(DEFAULT_BUILDER, |args| {
        race_calls += 1;
        if args.get(1) == Some(&"inspect") {
            inspects += 1;
            ensure!(inspects > 1, "not yet created");
            return Ok(());
        }
        anyhow::bail!("already exists");
    })?;
    assert_eq!(race_calls, 3);
    Ok(())
}

#[test]
fn buildx_build_args_wire_optional_buildkit_cache_flags() {
    let root = Path::new("/tmp/product");
    let to_strings = |args: Vec<OsString>| -> Vec<String> {
        args.into_iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect()
    };

    let uncached = to_strings(buildx_build_args(
        root,
        DEFAULT_BUILDER,
        "worker",
        "repo:worker",
        &BuildKitCache::from_values(None, Some("  ")),
    ));
    assert_eq!(
        uncached.join(" "),
        "buildx build --builder baukit-docker-test --load --target worker --tag repo:worker --file /tmp/product/backend/Dockerfile /tmp/product"
    );

    let gha = to_strings(buildx_build_args(
        root,
        "custom-builder",
        "api-smoke",
        "repo:api-smoke",
        &BuildKitCache::from_values(
            Some("type=gha,scope=cli-docker"),
            Some("type=gha,mode=max,scope=cli-docker"),
        ),
    ));
    assert!(gha.contains(&"type=gha,scope=cli-docker-api-smoke".to_owned()));
    assert!(gha.contains(&"type=gha,mode=max,scope=cli-docker-api-smoke".to_owned()));
    assert_eq!(
        scoped_cache_spec("type=local,src=/tmp/bk/", "worker"),
        "type=local,src=/tmp/bk/worker"
    );
    assert_eq!(
        scoped_cache_spec("type=registry,ref=ghcr.io/org/cache:main", "worker"),
        "type=registry,ref=ghcr.io/org/cache:main-worker"
    );
}

#[test]
fn image_context_leaves_out_every_path_git_ignores() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let root = product_with(
        parent.path(),
        Components::from([Component::Backend, Component::Web, Component::Mobile]),
    )?;
    let dockerignore = fs::read_to_string(root.join(".dockerignore"))?;
    let excluded: Vec<&str> = dockerignore.lines().collect();
    let mut missing = Vec::new();
    for gitignore in gitignore_files(&root)? {
        let directory = gitignore
            .parent()
            .context("a .gitignore has a parent")?
            .strip_prefix(&root)?
            .to_string_lossy()
            .into_owned();
        for entry in fs::read_to_string(&gitignore)?
            .lines()
            .filter(|line| !line.is_empty())
        {
            let pattern = dockerignore_line_for(&directory, entry);
            if !excluded.contains(&pattern.as_str()) {
                missing.push(pattern);
            }
        }
    }
    assert!(
        missing.is_empty(),
        "the image build context (.dockerignore) takes paths git ignores: {missing:?}"
    );
    Ok(())
}

fn gitignore_files(directory: &Path) -> Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(directory)? {
        let path = entry?.path();
        if path.is_dir() {
            found.extend(gitignore_files(&path)?);
        } else if path.file_name().is_some_and(|name| name == ".gitignore") {
            found.push(path);
        }
    }
    Ok(found)
}

fn dockerignore_line_for(gitignore_directory: &str, entry: &str) -> String {
    let (negation, entry) = entry
        .strip_prefix('!')
        .map_or(("", entry), |rest| ("!", rest));
    let anchored = entry.starts_with('/');
    let name = entry.trim_start_matches('/').trim_end_matches('/');
    let prefix = if gitignore_directory.is_empty() {
        String::new()
    } else {
        format!("{gitignore_directory}/")
    };
    let any_depth = if anchored { "" } else { "**/" };
    format!("{negation}{prefix}{any_depth}{name}")
}

#[test]
#[ignore = "requires Docker"]
fn buildkit_checks_and_builds_every_binary_with_stage_specific_files() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let root = image_product(parent.path())?;
    let suffix = root
        .parent()
        .context("fixture parent")?
        .file_name()
        .context("fixture name")?
        .to_string_lossy()
        .replace('.', "");
    let repository = format!("baukit-image-test-{suffix}").to_lowercase();
    let mut resources = DockerResources {
        images: Vec::new(),
        containers: Vec::new(),
    };
    let builder = resolve_builder_name(std::env::var(BUILDX_BUILDER_ENV).ok().as_deref());
    let cache = BuildKitCache::from_env();
    shared_builder(&builder)?;
    let result = (|| -> Result<()> {
        check_dockerfile(&root, &builder)?;
        for image in image_matrix(std::env::var_os(FULL_IMAGE_MATRIX).is_some()) {
            let tag = format!("{repository}:{}", image.tag());
            build_image(
                &root,
                &builder,
                &image.stage(),
                &tag,
                image.cache_prefix,
                &cache,
            )?;
            resources.images.push(tag.clone());
            verify_runtime_commands(&tag, image.binary, image.variant.is_some())?;
            let container = String::from_utf8(docker(&["create", &tag])?.stdout)?
                .trim()
                .to_owned();
            resources.containers.push(container.clone());
            let output = parent.path().join(image.tag());
            fs::create_dir(&output)?;
            verify_runtime_stage(&container, image.binary, &output)?;
        }
        Ok(())
    })();
    let cleanup = resources.cleanup();
    result?;
    cleanup?;
    Ok(())
}

fn image_product(parent: &Path) -> Result<PathBuf> {
    let generated = cli(
        parent,
        &[
            "new",
            "image-product",
            "--backend",
            "--worker",
            "--skip-lockfiles",
        ],
    )?;
    ensure!(
        generated.status.success(),
        "{}",
        String::from_utf8_lossy(&generated.stderr)
    );
    let root = parent.join("image-product");
    configure_build_fixture(&root)?;
    Ok(root)
}

fn configure_build_fixture(root: &Path) -> Result<()> {
    let mut manifest = read_manifest(root)?;
    manifest.backend.image = toml::from_str(
        r#"
binaries = ["api", "migrate", "worker", "seed", "extra-proxy"]
cargo_build_jobs = 6
backend_context = "backend"
build_inputs = [{source = "inputs/build.txt", destination = "/inputs/build.txt"}]
pre_build = [{command = ["sh", "-ec", 'if [ -f target/cache-prefix ]; then test "$(cat target/cache-prefix)" = "$CARGO_TARGET_CACHE_PREFIX"; fi; printf %s "$CARGO_TARGET_CACHE_PREFIX" > target/cache-prefix; mkdir -p /generated && cp /inputs/build.txt /generated/output.txt'], outputs = ["/generated"]}]
runtime_files = [{stage = "api", source = "/generated/output.txt", destination = "/app/prebuilt.txt"}, {stage = "worker", source = "assets/worker.txt", destination = "/app/worker.txt"}]
runtime_binaries = [{stage = "migrate", binary = "seed"}]
runtime_packages = [{stage = "worker", packages = ["git"]}, {stage = "extra-proxy", packages = []}]
variants = [{name = "smoke", features = ["stack-fixtures"], runtime_packages = [{stage = "api", packages = ["socat"]}]}]
writable_directories = [{stage = "api", path = "/app/var/artifacts"}, {stage = "worker", path = "/tmp/reports"}]
"#,
    )?;
    fs::write(root.join("baukit.toml"), toml::to_string(&manifest)?)?;
    let generated = cli(root, &["generate", "dockerfile"])?;
    ensure!(
        generated.status.success(),
        "{}",
        String::from_utf8_lossy(&generated.stderr)
    );
    fs::create_dir(root.join("inputs"))?;
    fs::write(root.join("inputs/build.txt"), "compiled input\n")?;
    fs::create_dir(root.join("backend/assets"))?;
    fs::write(root.join("backend/assets/worker.txt"), "worker input\n")?;
    // A dependency-free fixture keeps this test focused on Dockerfile behavior.
    fs::write(
        root.join("backend/Cargo.toml"),
        "[workspace]\nmembers = [\"crates/image-product-bin\"]\nresolver = \"3\"\n",
    )?;
    let crate_root = root.join("backend/crates/image-product-bin");
    fs::write(
        crate_root.join("Cargo.toml"),
        "[package]\nname = \"image-product-bin\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[features]\nstack-fixtures = []\n",
    )?;
    fs::remove_dir_all(crate_root.join("src"))?;
    fs::create_dir_all(crate_root.join("src/bin"))?;
    for binary in ["api", "migrate", "worker", "seed", "extra-proxy"] {
        fs::write(
            crate_root.join(format!("src/bin/{binary}.rs")),
            "fn main() { if cfg!(feature = \"stack-fixtures\") { println!(\"smoke\"); } print!(\"{}\", include_str!(\"/generated/output.txt\")); }\n",
        )?;
    }
    fs::write(
        root.join("backend/Cargo.lock"),
        "version = 4\n[[package]]\nname = \"image-product-bin\"\nversion = \"0.1.0\"\n",
    )?;
    Ok(())
}

fn verify_runtime_commands(image: &str, binary: &str, variant: bool) -> Result<()> {
    let output = docker(&["run", "--rm", image])?;
    let expected = if variant {
        "smoke\ncompiled input\n"
    } else {
        "compiled input\n"
    };
    assert_eq!(output.stdout, expected.as_bytes());
    if binary == "worker" {
        let git = docker(&["run", "--rm", "--entrypoint", "git", image, "--version"])?;
        assert!(String::from_utf8_lossy(&git.stdout).starts_with("git version "));
    } else {
        assert_missing_command(image, "git")?;
    }
    if binary == "api" && variant {
        let socat = docker(&["run", "--rm", "--entrypoint", "socat", image, "-V"])?;
        assert!(String::from_utf8_lossy(&socat.stdout).starts_with("socat by "));
    } else {
        assert_missing_command(image, "socat")?;
    }
    if binary == "worker" || binary == "extra-proxy" || (binary == "api" && variant) {
        let user = docker(&["image", "inspect", "--format", "{{.Config.User}}", image])?;
        assert_eq!(String::from_utf8_lossy(&user.stdout).trim(), "65532:65532");
        let uid = docker(&["run", "--rm", "--entrypoint", "id", image, "-u"])?;
        assert_eq!(String::from_utf8_lossy(&uid.stdout).trim(), "65532");
    }
    Ok(())
}

fn assert_missing_command(image: &str, command: &str) -> Result<()> {
    let output = Command::new("docker")
        .args(["run", "--rm", "--entrypoint", command, image])
        .output()?;
    assert!(!output.status.success());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains("executable file not found"), "{error}");
    Ok(())
}

fn verify_runtime_stage(container: &str, binary: &str, output: &Path) -> Result<()> {
    let executable = copied_file(
        container,
        &format!("/app/{binary}"),
        &output.join(format!("{binary}-executable")),
    )?;
    assert!(executable.starts_with(b"\x7fELF"));
    if binary == "api" {
        assert_eq!(
            copied_file(container, "/app/prebuilt.txt", &output.join("prebuilt.txt"))?,
            b"compiled input\n"
        );
    } else {
        assert!(
            !Command::new("docker")
                .args(["cp", &format!("{container}:/app/prebuilt.txt"), "-"])
                .output()?
                .status
                .success()
        );
    }
    if binary == "migrate" {
        assert!(
            copied_file(container, "/app/seed", &output.join("companion-seed"))?
                .starts_with(b"\x7fELF")
        );
        assert!(
            String::from_utf8(copied_file(
                container,
                "/workspace/crates/image-product-bin/Cargo.toml",
                &output.join("runtime-manifest.toml")
            )?)?
            .contains("image-product-bin")
        );
        docker(&[
            "cp",
            &format!("{container}:/workspace/migrations"),
            output
                .join("runtime-migrations")
                .to_str()
                .context("migrations path")?,
        ])?;
        assert!(
            output
                .join("runtime-migrations")
                .read_dir()?
                .next()
                .is_some()
        );
    }
    if binary == "worker" {
        assert_eq!(
            copied_file(container, "/app/worker.txt", &output.join("worker.txt"))?,
            b"worker input\n"
        );
    }
    if let Some(directory) = match binary {
        "api" => Some("/app/var/artifacts"),
        "worker" => Some("/tmp/reports"),
        _ => None,
    } {
        let archive = docker(&["cp", &format!("{container}:{directory}"), "-"])?;
        let archive_path = output.join(format!("{binary}-directory.tar"));
        fs::write(&archive_path, archive.stdout)?;
        let listing = Command::new("tar")
            .args(["--numeric-owner", "-tvf"])
            .arg(archive_path)
            .output()?;
        ensure!(listing.status.success());
        assert!(String::from_utf8_lossy(&listing.stdout).contains("65532/65532"));
        assert!(String::from_utf8_lossy(&listing.stdout).starts_with("drwxr-xr-x"));
    }
    Ok(())
}
