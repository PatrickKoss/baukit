use std::{
    fs::{self, File},
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use anyhow::{Context, Result, ensure};

use super::{
    BUILDX_BUILDER_ENV, BuildKitCache, DockerResources, build_image, docker, image_product,
    resolve_builder_name, shared_builder,
};

const STAGE: &str = "api";
const PROGRAM: &str = "backend/crates/image-product-bin/src/bin/api.rs";
const CHECKOUT_AGE: Duration = Duration::from_secs(3600);

struct Checkout {
    root: PathBuf,
    prints: String,
    tag: String,
}

// BuildKit reuses the layers of an earlier build with the same files and then starts no cargo, so the
// source names its run: https://docs.docker.com/build/cache/invalidation/
fn checkout(parent: &Path, name: &str, run: &str) -> Result<Checkout> {
    let directory = parent.join(name);
    fs::create_dir(&directory)?;
    let root = image_product(&directory)?;
    let prints = format!("{name} checkout of run {run}");
    fs::write(
        root.join(PROGRAM),
        format!("fn main() {{ print!(\"{prints}\"); }}\n"),
    )?;
    Ok(Checkout {
        root,
        prints,
        tag: format!("baukit-image-test-{run}:{name}"),
    })
}

fn printed_by(tag: &str) -> Result<String> {
    Ok(String::from_utf8(docker(&["run", "--rm", tag])?.stdout)?)
}

#[test]
#[ignore = "requires Docker"]
fn two_checkouts_on_one_builder_cache_get_their_own_programs() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let run = parent
        .path()
        .file_name()
        .context("temporary directory name")?
        .to_string_lossy()
        .replace('.', "")
        .to_lowercase();
    let first = checkout(parent.path(), "first", &run)?;
    let second = checkout(parent.path(), "second", &run)?;
    File::options()
        .write(true)
        .open(second.root.join(PROGRAM))?
        .set_modified(SystemTime::now() - CHECKOUT_AGE)?;
    let [first_dockerfile, second_dockerfile] = [&first, &second]
        .map(|checkout| fs::read_to_string(checkout.root.join("backend/Dockerfile")));
    assert_eq!(
        first_dockerfile?, second_dockerfile?,
        "the checkouts must share the target cache"
    );

    let builder = resolve_builder_name(std::env::var(BUILDX_BUILDER_ENV).ok().as_deref());
    shared_builder(&builder)?;
    let no_layer_cache = BuildKitCache::from_values(None, None);
    let mut resources = DockerResources {
        images: Vec::new(),
        containers: Vec::new(),
    };
    for checkout in [&first, &second] {
        build_image(
            &checkout.root,
            &builder,
            STAGE,
            &checkout.tag,
            None,
            &no_layer_cache,
        )?;
        resources.images.push(checkout.tag.clone());
    }
    let wrong: Vec<String> = [&first, &second]
        .into_iter()
        .map(|checkout| Ok((checkout, printed_by(&checkout.tag)?)))
        .collect::<Result<Vec<_>>>()?
        .into_iter()
        .filter(|(checkout, printed)| *printed != checkout.prints)
        .map(|(checkout, printed)| {
            format!(
                "image {} prints {printed:?}, but {PROGRAM} in its checkout prints {:?}",
                checkout.tag, checkout.prints
            )
        })
        .collect();
    resources.cleanup()?;
    ensure!(
        wrong.is_empty(),
        "an image holds the program of another checkout (builder {builder}):\n{}",
        wrong.join("\n")
    );
    Ok(())
}
