use std::{error::Error, io::Write};

use {{ context.app_crate }}_mcp::tools_schema;

fn main() -> Result<(), Box<dyn Error>> {
    let schema = serde_json::to_string_pretty(&tools_schema()?)?;
    writeln!(std::io::stdout().lock(), "{schema}")?;
    Ok(())
}
