use std::{fs, path::Path};

use anyhow::Result;
use baukit_cli::{
    AuthProvider, Component, Components, NewOptions, QualityProfile, doctor, generate_new, plan_new,
};

fn options(directory: &Path, name: &str, auth: Option<AuthProvider>) -> NewOptions {
    NewOptions {
        name: name.to_owned(),
        directory: directory.to_path_buf(),
        components: Components::from([Component::Mobile]),
        auth,
        force: false,
        into_existing: false,
        resolve_lockfiles: false,
        baukit_path: Some(Path::new(env!("CARGO_MANIFEST_DIR")).join("../rust")),
        port_offset: 0,
        quality: QualityProfile::Standard,
        issued_on: None,
    }
}

#[test]
fn a_mobile_app_named_like_clerks_callback_scheme_is_refused() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let clerk = options(parent.path(), "clerk", Some(AuthProvider::Clerk));

    let error = generate_new(&clerk).expect_err("the scheme `clerk` belongs to Clerk's callback");

    assert_eq!(
        error.to_string(),
        "a mobile app with Clerk sign-in cannot use the scheme `clerk`: Clerk returns from sign-in on Android through `clerk://`, so the app would take its own links for that return; the scheme is the product name, so choose another name, such as `clerk-app`"
    );
    assert!(plan_new(&clerk).is_err());
    assert!(!parent.path().join("clerk").exists());
    Ok(())
}

#[test]
fn names_without_a_collision_are_accepted() -> Result<()> {
    let clerk = Some(AuthProvider::Clerk);
    let backend = Components::from([Component::Backend]);
    let mobile = Components::from([Component::Mobile]);
    for (name, auth, components) in [
        ("clerk", None, mobile),
        ("clerk", Some(AuthProvider::Oidc), mobile),
        ("clerk", Some(AuthProvider::Workos), mobile),
        ("clerk", clerk, backend),
        ("clerk-app", clerk, mobile),
        ("workos", Some(AuthProvider::Workos), mobile),
    ] {
        let parent = tempfile::tempdir()?;
        let accepted = NewOptions {
            components,
            ..options(parent.path(), name, auth)
        };
        assert!(plan_new(&accepted).is_ok(), "{name} with {auth:?}");
    }
    Ok(())
}

fn doctor_reports_the_scheme(root: &Path) -> bool {
    doctor(root).is_err_and(|error| format!("{error:#}").contains("cannot use the scheme `clerk`"))
}

#[test]
fn doctor_reports_a_scheme_that_later_became_clerks() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let root = generate_new(&options(parent.path(), "demo", Some(AuthProvider::Clerk)))?;
    assert!(!doctor_reports_the_scheme(&root));

    let manifest_path = root.join("baukit.toml");
    let manifest = fs::read_to_string(&manifest_path)?;
    fs::write(
        &manifest_path,
        manifest.replace("name = \"demo\"", "name = \"clerk\""),
    )?;
    assert!(doctor_reports_the_scheme(&root));

    let config_path = root.join("mobile/app.config.ts");
    let config = fs::read_to_string(&config_path)?;
    fs::write(
        &config_path,
        config.replace("scheme: PRODUCT_NAME,", "scheme: 'demo',"),
    )?;
    assert!(!doctor_reports_the_scheme(&root));

    fs::write(&manifest_path, manifest)?;
    fs::write(
        &config_path,
        config.replace("scheme: PRODUCT_NAME,", "scheme: 'clerk',"),
    )?;
    assert!(doctor_reports_the_scheme(&root));
    Ok(())
}
