use std::{env, fs, io, path::Path};

#[path = "build/embedded_dirs.rs"]
mod embedded_dirs;

use embedded_dirs::{dir_expression, unignored_files};

const EMBEDDED_DIRS: [(&str, &str); 12] = [
    ("BACKEND_TEMPLATE", "templates/backend"),
    ("COMMON_TEMPLATE", "templates/common"),
    ("MOBILE_TEMPLATE", "templates/mobile"),
    ("MCP_REMOTE_TEMPLATE", "templates/mcp-remote"),
    ("WEB_TEMPLATE", "templates/web"),
    ("PLATFORM_TEMPLATE", "templates/platform"),
    ("WORKER_TEMPLATE", "templates/worker"),
    ("AGENT_SKILLS", "agent-skills/skills"),
    ("MODELS", "models"),
    ("AST_GREP_RULES", "lint/ast-grep"),
    (
        "CLUSTER_POLICIES",
        "deploy/platform/kyverno-policies/policies",
    ),
    ("BUNDLE_POLICIES", "deploy/platform/lint/ci-policies/bundle"),
];

fn main() -> io::Result<()> {
    let repository = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .canonicalize()?;
    let out = env::var_os("OUT_DIR").ok_or_else(|| io::Error::other("cargo sets OUT_DIR"))?;
    fs::write(
        Path::new(&out).join("embedded_dirs.rs"),
        embedded_dirs_source(&repository)?,
    )?;
    fs::write(
        Path::new(&out).join("baukit_package_manifests.rs"),
        package_manifests_source(&repository),
    )
}

fn embedded_dirs_source(repository: &Path) -> io::Result<String> {
    println!("cargo:rerun-if-changed=../.gitignore");
    let mut source = String::new();
    for (name, directory) in EMBEDDED_DIRS {
        println!("cargo:rerun-if-changed=../{directory}");
        let files = unignored_files(repository, directory)?;
        let expression = dir_expression(&repository.join(directory), &files)?;
        source.push_str(&format!(
            "pub(crate) static {name}: Dir<'static> = {expression};\n"
        ));
    }
    Ok(source)
}

fn package_manifests_source(repository: &Path) -> String {
    println!("cargo:rerun-if-changed=../typescript/pnpm-lock.yaml");
    let packages = repository.join("typescript/packages");
    let mut manifests = fs::read_dir(&packages)
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .map(|entry| entry.path().join("package.json"))
                .filter(|path| path.is_file())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    manifests.sort();
    let mut source = String::from("&[\n");
    for manifest in manifests {
        println!("cargo:rerun-if-changed={}", manifest.display());
        source.push_str(&format!(
            "    include_str!({:?}),\n",
            manifest.display().to_string()
        ));
    }
    source.push(']');
    source
}
