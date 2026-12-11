/// A Mermaid node id: lowercase ASCII letters, digits and `_`, starting with a letter.
pub(super) fn id(prefix: &str, name: &str) -> String {
    let mut id = String::from(prefix);
    for character in name.chars() {
        if character.is_ascii_alphanumeric() {
            id.push(character.to_ascii_lowercase());
        } else if !id.ends_with('_') {
            id.push('_');
        }
    }
    id.trim_end_matches('_').to_owned()
}

/// A quoted label. Lines join with `<br/>`; characters Mermaid would read as syntax become
/// entity codes.
pub(super) fn label(lines: &[&str]) -> String {
    let escaped: Vec<String> = lines.iter().map(|line| escape(line)).collect();
    format!("\"{}\"", escaped.join("<br/>"))
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '"' => out.push_str("#quot;"),
            '<' => out.push_str("#lt;"),
            '>' => out.push_str("#gt;"),
            '#' => out.push_str("#35;"),
            '|' => out.push_str("#124;"),
            character if character.is_control() => out.push(' '),
            character => out.push(character),
        }
    }
    out
}

/// A `flowchart LR` built line by line.
#[derive(Default)]
pub(super) struct Flowchart {
    lines: Vec<String>,
    depth: usize,
}

impl Flowchart {
    pub(super) fn node(&mut self, id: &str, lines: &[&str]) {
        self.push(&format!("{id}[{}]", label(lines)));
    }

    pub(super) fn edge(&mut self, from: &str, to: &str, lines: &[&str]) {
        self.push(&format!("{from} -->|{}| {to}", label(lines)));
    }

    pub(super) fn open(&mut self, id: &str, title: &str) {
        self.push(&format!("subgraph {id}[{}]", label(&[title])));
        self.depth += 1;
    }

    pub(super) fn close(&mut self) {
        self.depth = self.depth.saturating_sub(1);
        self.push("end");
    }

    fn push(&mut self, line: &str) {
        self.lines
            .push(format!("{}{line}", "  ".repeat(self.depth + 1)));
    }

    pub(super) fn finish(&self) -> String {
        let mut out = String::from("```mermaid\nflowchart LR\n");
        for line in &self.lines {
            out.push_str(line);
            out.push('\n');
        }
        out.push_str("```\n");
        out
    }
}
