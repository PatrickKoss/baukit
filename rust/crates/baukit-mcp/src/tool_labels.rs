use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
};

use rmcp::model::{MetaObject, Tool};
use serde_json::json;

use crate::McpConfigError;

/// The `_meta` key of a tool that carries its [`ToolLabels`].
pub const TOOL_LABELS_META_KEY: &str = "baukit/labels";
/// The most characters a tool title may have.
pub const MAX_TOOL_TITLE_CHARS: usize = 60;
/// The most characters the label of an argument may have.
pub const MAX_FIELD_LABEL_CHARS: usize = 40;

const TITLE_LIMIT: Limit = Limit {
    chars: MAX_TOOL_TITLE_CHARS,
    refusal: "the title has more than 60 characters",
};
const FIELD_LIMIT: Limit = Limit {
    chars: MAX_FIELD_LABEL_CHARS,
    refusal: "the label has more than 40 characters",
};

struct Limit {
    chars: usize,
    refusal: &'static str,
}

type Texts = Vec<(String, String)>;

/// Names of tools and their arguments for people, in every language of the product.
///
/// A client that asks a person to approve a tool call can show them next to the tool name and the
/// arguments. It must not show them in their place, because they come from the server that asks for
/// the approval. They are untrusted text, so a client renders them as plain text.
/// [`McpServices::with_tool_labels`](crate::McpServices::with_tool_labels) registers them.
#[derive(Clone, Debug)]
pub struct ToolLabels {
    languages: Vec<String>,
    tools: Vec<(String, ToolLabel)>,
}

impl ToolLabels {
    /// Names the languages. Every title and every argument label needs a text in each of them and
    /// in no other.
    pub fn new(languages: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self {
            languages: languages.into_iter().map(Into::into).collect(),
            tools: Vec::new(),
        }
    }

    /// Labels the registered tool `name`.
    #[must_use]
    pub fn tool(mut self, name: impl Into<String>, label: ToolLabel) -> Self {
        self.tools.push((name.into(), label));
        self
    }

    /// Writes each label into the `_meta` of its tool, or refuses all of them.
    pub(crate) fn apply(&self, tools: &mut [Tool]) -> Result<(), McpConfigError> {
        self.check_languages()?;
        let mut labelled = BTreeSet::new();
        for (name, label) in &self.tools {
            let refuse = |reason| ToolLabelError::new(name, reason);
            let tool = tools
                .iter_mut()
                .find(|tool| tool.name == name.as_str())
                .ok_or_else(|| refuse("no registered tool has this name"))?;
            if !labelled.insert(name) {
                return Err(refuse("the tool has two labels").into());
            }
            label.check(name, tool, &self.languages)?;
            let mut meta = tool.meta.take().unwrap_or_else(MetaObject::default);
            meta.0
                .insert(TOOL_LABELS_META_KEY.to_owned(), label.to_json());
            tool.meta = Some(meta);
        }
        Ok(())
    }

    fn check_languages(&self) -> Result<(), McpConfigError> {
        let mut seen = BTreeSet::new();
        let valid = self.languages.iter().all(|language| {
            !language.is_empty()
                && language
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
                && seen.insert(language)
        });
        if self.languages.is_empty() || !valid {
            return Err(McpConfigError::Invalid(
                "tool labels need at least one language, each a distinct tag such as en or pt-BR",
            ));
        }
        Ok(())
    }
}

/// The title of one tool and the labels of its arguments.
#[derive(Clone, Debug)]
pub struct ToolLabel {
    title: Texts,
    fields: Vec<(String, Texts)>,
}

impl ToolLabel {
    /// Takes the title as pairs of language and text, at most [`MAX_TOOL_TITLE_CHARS`] characters
    /// each.
    pub fn new(title: impl IntoIterator<Item = (impl Into<String>, impl Into<String>)>) -> Self {
        Self {
            title: texts(title),
            fields: Vec::new(),
        }
    }

    /// Labels `argument`, a top-level property of the tool's input schema, at most
    /// [`MAX_FIELD_LABEL_CHARS`] characters in each language.
    #[must_use]
    pub fn field(
        mut self,
        argument: impl Into<String>,
        label: impl IntoIterator<Item = (impl Into<String>, impl Into<String>)>,
    ) -> Self {
        self.fields.push((argument.into(), texts(label)));
        self
    }

    fn check(&self, name: &str, tool: &Tool, languages: &[String]) -> Result<(), ToolLabelError> {
        check_texts(&self.title, languages, &TITLE_LIMIT)
            .map_err(|refusal| refusal.at(name, None))?;
        let properties = tool
            .input_schema
            .get("properties")
            .and_then(|properties| properties.as_object());
        let mut arguments = BTreeSet::new();
        let mut shown = BTreeSet::new();
        for (argument, label) in &self.fields {
            let refuse = |reason, language: Option<&str>| {
                Refusal::new(reason, language).at(name, Some(argument))
            };
            if !properties.is_some_and(|properties| properties.contains_key(argument)) {
                return Err(refuse("the input schema has no such property", None));
            }
            if !arguments.insert(argument) {
                return Err(refuse("the field has two labels", None));
            }
            check_texts(label, languages, &FIELD_LIMIT)
                .map_err(|refusal| refusal.at(name, Some(argument)))?;
            for (language, text) in label {
                if !shown.insert((language, text)) {
                    return Err(refuse(
                        "another field of the tool has the same label",
                        Some(language),
                    ));
                }
            }
        }
        Ok(())
    }

    fn to_json(&self) -> serde_json::Value {
        let fields: BTreeMap<_, _> = self
            .fields
            .iter()
            .map(|(argument, label)| (argument, by_language(label)))
            .collect();
        json!({"title": by_language(&self.title), "fields": fields})
    }
}

/// The label of a tool that the router and [`service_schema`](crate::service_schema) refuse.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ToolLabelError {
    tool: String,
    field: Option<String>,
    language: Option<String>,
    reason: &'static str,
}

impl ToolLabelError {
    fn new(tool: &str, reason: &'static str) -> Self {
        Refusal::new(reason, None).at(tool, None)
    }

    /// The name of the tool, as given to [`ToolLabels::tool`].
    pub fn tool(&self) -> &str {
        &self.tool
    }

    /// The argument, or `None` when the tool or its title is at fault.
    pub fn field(&self) -> Option<&str> {
        self.field.as_deref()
    }

    /// The language of the refused text, or `None` when the fault is not in one text.
    pub fn language(&self) -> Option<&str> {
        self.language.as_deref()
    }
}

impl fmt::Display for ToolLabelError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "invalid label of MCP tool {:?}", self.tool)?;
        if let Some(field) = &self.field {
            write!(formatter, ", field {field:?}")?;
        }
        if let Some(language) = &self.language {
            write!(formatter, ", language {language:?}")?;
        }
        write!(formatter, ": {}", self.reason)
    }
}

impl std::error::Error for ToolLabelError {}

struct Refusal {
    reason: &'static str,
    language: Option<String>,
}

impl Refusal {
    fn new(reason: &'static str, language: Option<&str>) -> Self {
        Self {
            reason,
            language: language.map(str::to_owned),
        }
    }

    fn at(self, tool: &str, field: Option<&str>) -> ToolLabelError {
        ToolLabelError {
            tool: tool.to_owned(),
            field: field.map(str::to_owned),
            language: self.language,
            reason: self.reason,
        }
    }
}

fn texts(pairs: impl IntoIterator<Item = (impl Into<String>, impl Into<String>)>) -> Texts {
    pairs
        .into_iter()
        .map(|(language, text)| (language.into(), text.into()))
        .collect()
}

fn by_language(texts: &Texts) -> BTreeMap<&str, &str> {
    texts
        .iter()
        .map(|(language, text)| (language.as_str(), text.as_str()))
        .collect()
}

fn check_texts(texts: &Texts, languages: &[String], limit: &Limit) -> Result<(), Refusal> {
    let mut seen = BTreeSet::new();
    for (language, text) in texts {
        let refuse = |reason| Err(Refusal::new(reason, Some(language)));
        if !languages.contains(language) {
            return refuse("the product does not name this language");
        }
        if !seen.insert(language) {
            return refuse("the language has two texts");
        }
        if text.trim().is_empty() {
            return refuse("the text is empty");
        }
        if text.trim() != text {
            return refuse("the text starts or ends with a space");
        }
        if text.chars().count() > limit.chars {
            return refuse(limit.refusal);
        }
        if text.chars().any(is_deceptive) {
            return refuse("the text has a line break, or a control, bidi or invisible character");
        }
    }
    match languages.iter().find(|language| !seen.contains(language)) {
        Some(missing) => Err(Refusal::new("the text is missing", Some(missing))),
        None => Ok(()),
    }
}

/// Control characters and code points that are blank, have no width or change the direction of the
/// text around them. A client may refuse a label with an invisible character, so the server refuses
/// it at the start.
fn is_deceptive(character: char) -> bool {
    character.is_control()
        || matches!(
            character,
            '\u{00AD}'
                | '\u{034F}'
                | '\u{061C}'
                | '\u{115F}'..='\u{1160}'
                | '\u{17B4}'..='\u{17B5}'
                | '\u{180B}'..='\u{180F}'
                | '\u{200B}'..='\u{200F}'
                | '\u{2028}'..='\u{202E}'
                | '\u{2060}'..='\u{206F}'
                | '\u{2800}'
                | '\u{3164}'
                | '\u{FE00}'..='\u{FE0F}'
                | '\u{FEFF}'
                | '\u{FFA0}'
                | '\u{FFF0}'..='\u{FFFB}'
                | '\u{1D173}'..='\u{1D17A}'
                | '\u{E0000}'..='\u{E0FFF}'
        )
}
