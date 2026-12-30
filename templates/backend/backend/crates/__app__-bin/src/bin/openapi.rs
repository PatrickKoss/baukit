use std::{env, error::Error, io::Write as _, path::PathBuf};

use {{ context.app_crate }}_api::openapi_document;

fn main() -> Result<(), Box<dyn Error>> {
    let path = env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("backend/openapi.json"));
    baukit_openapi::write_schema(&openapi_document(), &path)?;
{% if context.auth_enabled %}    let permissions = {{ context.app_crate }}_bin::permission_list()?;
    std::fs::write(
        path.with_file_name("permissions.json"),
        format!("{permissions:#}\n"),
    )?;
    let actions = {{ context.app_crate }}_bin::activity_action_list();
    std::fs::write(
        path.with_file_name("activity-actions.json"),
        format!("{actions:#}\n"),
    )?;
{% endif %}    writeln!(std::io::stdout().lock(), "wrote {}", path.display())?;
    Ok(())
}
