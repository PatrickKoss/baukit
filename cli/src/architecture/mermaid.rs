/// A Mermaid node id: lowercase ASCII letters, digits and `_`, starting with a letter.
pub(crate) fn id(prefix: &str, name: &str) -> String {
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
pub(crate) fn label(lines: &[&str]) -> String {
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

/// How an arrow of [`Flowchart::arrow`] looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Line {
    Solid,
    Dotted,
    Dashed,
    DashedGrey,
}

impl Line {
    fn arrow(self) -> &'static str {
        match self {
            Self::Dotted => "-.->",
            Self::Solid | Self::Dashed | Self::DashedGrey => "-->",
        }
    }

    fn style(self) -> Option<&'static str> {
        match self {
            Self::Solid | Self::Dotted => None,
            Self::Dashed => Some("stroke-dasharray:9 5"),
            Self::DashedGrey => Some("stroke:#9aa0a6,stroke-dasharray:9 5"),
        }
    }
}

/// A `flowchart LR` built line by line.
#[derive(Default)]
pub(crate) struct Flowchart {
    lines: Vec<String>,
    depth: usize,
    arrows: usize,
}

impl Flowchart {
    pub(crate) fn node(&mut self, id: &str, lines: &[&str]) {
        self.push(&format!("{id}[{}]", label(lines)));
    }

    pub(crate) fn node_of_class(&mut self, id: &str, lines: &[&str], class: &str) {
        self.push(&format!("{id}[{}]:::{class}", label(lines)));
    }

    pub(crate) fn class(&mut self, name: &str, style: &str) {
        self.push(&format!("classDef {name} {style}"));
    }

    pub(crate) fn edge(&mut self, from: &str, to: &str, lines: &[&str]) {
        self.arrows += 1;
        self.push(&format!("{from} -->|{}| {to}", label(lines)));
    }

    /// An arrow in a style of its own, without a label when `lines` is empty.
    pub(crate) fn arrow(&mut self, from: &str, to: &str, lines: &[&str], line: Line) {
        let text = if lines.is_empty() {
            String::new()
        } else {
            format!("|{}|", label(lines))
        };
        self.push(&format!("{from} {}{text} {to}", line.arrow()));
        if let Some(style) = line.style() {
            self.push(&format!("linkStyle {} {style}", self.arrows));
        }
        self.arrows += 1;
    }

    pub(crate) fn open(&mut self, id: &str, title: &str) {
        self.push(&format!("subgraph {id}[{}]", label(&[title])));
        self.depth += 1;
    }

    pub(crate) fn close(&mut self) {
        self.depth = self.depth.saturating_sub(1);
        self.push("end");
    }

    fn push(&mut self, line: &str) {
        self.lines
            .push(format!("{}{line}", "  ".repeat(self.depth + 1)));
    }

    pub(crate) fn finish(&self) -> String {
        let mut out = String::from("```mermaid\nflowchart LR\n");
        for line in &self.lines {
            out.push_str(line);
            out.push('\n');
        }
        out.push_str("```\n");
        out
    }
}
