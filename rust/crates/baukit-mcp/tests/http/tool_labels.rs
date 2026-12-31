use super::*;
use baukit_mcp::{McpConfigError, ToolLabel, ToolLabels, service_schema};

struct ItemTools;

impl ToolService for ItemTools {
    fn tools(&self) -> Vec<ScopedTool> {
        vec![
            tool("list_items", &json!({})),
            tool(
                "move_item",
                &json!({"id": {"type": "string"}, "target": {"type": "object", "properties": {"shelf": {"type": "string"}}}}),
            ),
        ]
    }

    async fn call(
        &self,
        _principal: &Principal,
        name: &str,
        _arguments: Value,
        _cancellation: baukit_mcp::CancellationToken,
    ) -> Result<Value, ToolError> {
        Ok(json!({"called": name}))
    }
}

fn tool(name: &str, properties: &Value) -> ScopedTool {
    ScopedTool {
        name: name.into(),
        description: name.into(),
        input_schema: json!({"type": "object", "properties": properties}),
        output_schema: None,
        permissions: &[ITEMS_READ],
        asks_first: false,
        selects: false,
        annotations: ToolAnnotations::default(),
    }
}

const TITLE: [(&str, &str); 2] = [("de", "Eintrag verschieben"), ("en", "Move item")];
const ID: [(&str, &str); 2] = [("de", "Eintrag"), ("en", "Item")];
const TARGET: [(&str, &str); 2] = [("de", "Ziel"), ("en", "Target")];

fn labels() -> ToolLabels {
    german_and_english(
        ToolLabel::new(TITLE)
            .field("id", ID)
            .field("target", TARGET),
    )
}

fn german_and_english(label: ToolLabel) -> ToolLabels {
    ToolLabels::new(["de", "en"]).tool("move_item", label)
}

fn expected_meta() -> Value {
    json!({"baukit/labels": {
        "title": {"de": "Eintrag verschieben", "en": "Move item"},
        "fields": {
            "id": {"de": "Eintrag", "en": "Item"},
            "target": {"de": "Ziel", "en": "Target"},
        },
    }})
}

fn assert_labelled(tools: &Value) {
    assert_eq!(tools[0]["name"], "list_items");
    assert_eq!(tools[0].get("_meta"), None);
    assert_eq!(tools[1]["name"], "move_item");
    assert_eq!(tools[1]["_meta"], expected_meta());
}

async fn listed<R: baukit_mcp::ResourceService, P: baukit_mcp::PromptService>(
    services: McpServices<ItemTools, R, P>,
) -> Result<Value, Box<dyn Error>> {
    let issuer = MockOidcServer::start().await?;
    let config = config(&issuer);
    let claims = issuer.claims("alice", &config.resource_url, Duration::from_secs(300))?;
    let token = issuer.mint(&claims.claim("scope", "items:read"))?;
    let app = router(
        config.clone(),
        verifier(&config).await?,
        services,
        InMemoryRateLimitStore::default(),
        JwtOnlyPolicy,
    )
    .await?;
    let (status, _, body) = send(&app, Some(&token), list()).await?;
    assert_eq!(status, StatusCode::OK);
    Ok(body["result"]["tools"].clone())
}

#[tokio::test]
async fn labels_reach_the_tool_list_and_the_schema_export() -> Result<(), Box<dyn Error>> {
    let services = McpServices::new(ItemTools).with_tool_labels(labels());
    assert_labelled(&service_schema(&services)?["tools"]["tools"]);
    assert_labelled(&listed(services).await?);
    Ok(())
}

#[tokio::test]
async fn labels_stay_when_resources_and_prompts_follow() -> Result<(), Box<dyn Error>> {
    let services = McpServices::new(ItemTools)
        .with_tool_labels(labels())
        .with_resources(support::Catalog::default())
        .with_prompts(support::Recommendations::default());
    assert_labelled(&service_schema(&services)?["tools"]["tools"]);
    assert_labelled(&listed(services).await?);
    Ok(())
}

#[cfg(feature = "suite")]
#[test]
fn a_label_can_name_the_suite_tool_that_is_added_later() -> Result<(), Box<dyn Error>> {
    let labels = labels().tool(
        "list_suite_links",
        ToolLabel::new([("de", "Verbindungen"), ("en", "Connections")]),
    );
    let services = McpServices::new(ItemTools)
        .with_tool_labels(labels)
        .with_suite_links(suite::reader(Vec::new()), suite::owners(&[]));
    let tools = &service_schema(&services)?["tools"]["tools"];
    assert_labelled(tools);
    assert_eq!(
        tools[2]["_meta"]["baukit/labels"],
        json!({"title": {"de": "Verbindungen", "en": "Connections"}, "fields": {}})
    );
    Ok(())
}

#[test]
fn limits_count_characters_and_not_bytes() -> Result<(), Box<dyn Error>> {
    let title = "ä".repeat(60);
    let field = "日".repeat(40);
    let label = ToolLabel::new([("de", title.as_str()), ("en", title.as_str())])
        .field("id", [("de", field.as_str()), ("en", field.as_str())]);
    service_schema(&McpServices::new(ItemTools).with_tool_labels(german_and_english(label)))?;
    Ok(())
}

/// The first and the last character of each refused range.
const INVISIBLE: [[char; 2]; 17] = [
    ['\u{ad}', '\u{ad}'],
    ['\u{34f}', '\u{34f}'],
    ['\u{61c}', '\u{61c}'],
    ['\u{115f}', '\u{1160}'],
    ['\u{17b4}', '\u{17b5}'],
    ['\u{180b}', '\u{180f}'],
    ['\u{200b}', '\u{200f}'],
    ['\u{2028}', '\u{202e}'],
    ['\u{2060}', '\u{206f}'],
    ['\u{2800}', '\u{2800}'],
    ['\u{3164}', '\u{3164}'],
    ['\u{fe00}', '\u{fe0f}'],
    ['\u{feff}', '\u{feff}'],
    ['\u{ffa0}', '\u{ffa0}'],
    ['\u{fff0}', '\u{fffb}'],
    ['\u{1d173}', '\u{1d17a}'],
    ['\u{e0000}', '\u{e0fff}'],
];
/// The characters before and after each refused range.
const NEXT_TO_INVISIBLE: [[char; 2]; 17] = [
    ['\u{ac}', '\u{ae}'],
    ['\u{34e}', '\u{350}'],
    ['\u{61b}', '\u{61d}'],
    ['\u{115e}', '\u{1161}'],
    ['\u{17b3}', '\u{17b6}'],
    ['\u{180a}', '\u{1810}'],
    ['\u{200a}', '\u{2010}'],
    ['\u{2027}', '\u{202f}'],
    ['\u{205f}', '\u{2070}'],
    ['\u{27ff}', '\u{2801}'],
    ['\u{3163}', '\u{3165}'],
    ['\u{fdff}', '\u{fe10}'],
    ['\u{fefe}', '\u{ff00}'],
    ['\u{ff9f}', '\u{ffa1}'],
    ['\u{ffef}', '\u{fffc}'],
    ['\u{1d172}', '\u{1d17b}'],
    ['\u{dffff}', '\u{e1000}'],
];

type Refusals = Vec<(ToolLabels, &'static str)>;

fn unknown_or_repeated() -> Refusals {
    vec![
        (
            labels().tool("drop_item", ToolLabel::new(TITLE)),
            r#"tool "drop_item": no registered tool has this name"#,
        ),
        (
            labels().tool("move_item", ToolLabel::new(TITLE)),
            r#"tool "move_item": the tool has two labels"#,
        ),
        (
            german_and_english(ToolLabel::new(TITLE).field("shelf", ID)),
            r#"tool "move_item", field "shelf": the input schema has no such property"#,
        ),
        (
            german_and_english(ToolLabel::new(TITLE).field("id", ID).field("id", TARGET)),
            r#"tool "move_item", field "id": the field has two labels"#,
        ),
        (
            german_and_english(
                ToolLabel::new(TITLE)
                    .field("id", ID)
                    .field("target", [("de", "Ziel"), ("en", "Item")]),
            ),
            r#"tool "move_item", field "target", language "en": another field of the tool has the same label"#,
        ),
    ]
}

fn wrong_languages() -> Refusals {
    vec![
        (
            german_and_english(ToolLabel::new([("en", "Move item")])),
            r#"tool "move_item", language "de": the text is missing"#,
        ),
        (
            german_and_english(ToolLabel::new(TITLE).field("id", [("de", "Eintrag")])),
            r#"tool "move_item", field "id", language "en": the text is missing"#,
        ),
        (
            german_and_english(ToolLabel::new([("de", "A"), ("en", "B"), ("fr", "C")])),
            r#"tool "move_item", language "fr": the product does not name this language"#,
        ),
        (
            german_and_english(ToolLabel::new([("de", "A"), ("en", "B"), ("en", "C")])),
            r#"tool "move_item", language "en": the language has two texts"#,
        ),
    ]
}

fn unreadable_texts() -> Refusals {
    let titled =
        |german: &str| german_and_english(ToolLabel::new([("de", german), ("en", "Move")]));
    let field = |german: &str| {
        german_and_english(ToolLabel::new(TITLE).field("id", [("de", german), ("en", "Item")]))
    };
    let mut refused = vec![
        (
            titled(""),
            r#"tool "move_item", language "de": the text is empty"#,
        ),
        (
            field(" \u{a0} "),
            r#"tool "move_item", field "id", language "de": the text is empty"#,
        ),
        (
            titled(" Eintrag"),
            r#"tool "move_item", language "de": the text starts or ends with a space"#,
        ),
        (
            field("Eintrag\u{a0}"),
            r#"tool "move_item", field "id", language "de": the text starts or ends with a space"#,
        ),
        (
            titled(&"ä".repeat(61)),
            r#"tool "move_item", language "de": the title has more than 60 characters"#,
        ),
        (
            field(&"ä".repeat(41)),
            r#"tool "move_item", field "id", language "de": the label has more than 40 characters"#,
        ),
    ];
    for character in INVISIBLE
        .into_iter()
        .flatten()
        .chain(['\n', '\r', '\t', '\0', '\u{85}'])
    {
        refused.push((
            field(&format!("Ein{character}trag")),
            r#"tool "move_item", field "id", language "de": the text has a line break, or a control, bidi or invisible character"#,
        ));
    }
    refused
}

#[tokio::test]
async fn the_router_and_the_export_refuse_labels_a_person_cannot_trust()
-> Result<(), Box<dyn Error>> {
    let issuer = MockOidcServer::start().await?;
    let config = config(&issuer);
    let refused = [unknown_or_repeated(), wrong_languages(), unreadable_texts()].concat();
    for (labels, reason) in refused {
        let expected = format!("invalid label of MCP {reason}");
        let exported =
            service_schema(&McpServices::new(ItemTools).with_tool_labels(labels.clone()));
        assert_refused(exported.err(), &expected);
        let started = router(
            config.clone(),
            verifier(&config).await?,
            McpServices::new(ItemTools).with_tool_labels(labels),
            InMemoryRateLimitStore::default(),
            JwtOnlyPolicy,
        )
        .await;
        assert_refused(started.err(), &expected);
    }
    Ok(())
}

fn assert_refused(error: Option<McpConfigError>, expected: &str) {
    let Some(McpConfigError::ToolLabel(error)) = error else {
        panic!("{expected}: got {error:?}");
    };
    assert_eq!(error.to_string(), expected);
}

#[test]
fn characters_next_to_the_refused_ranges_stay_allowed() -> Result<(), Box<dyn Error>> {
    for character in NEXT_TO_INVISIBLE.into_iter().flatten() {
        let text = format!("Ein{character}trag");
        let label = ToolLabel::new([("de", text.as_str()), ("en", text.as_str())]);
        service_schema(&McpServices::new(ItemTools).with_tool_labels(german_and_english(label)))
            .map_err(|error| format!("{character:?}: {error}"))?;
    }
    Ok(())
}

#[test]
fn a_product_names_its_languages() {
    for languages in [vec![], vec![""], vec!["en", "en"], vec!["e n"]] {
        let labels = ToolLabels::new(languages.clone());
        let error = service_schema(&McpServices::new(ItemTools).with_tool_labels(labels))
            .expect_err("languages");
        assert!(
            matches!(error, McpConfigError::Invalid(reason) if reason.contains("language")),
            "{languages:?}: {error}"
        );
    }
}

#[test]
fn a_refusal_names_the_tool_the_field_and_the_language() {
    let labels = german_and_english(ToolLabel::new(TITLE).field("id", [("en", "Item")]));
    let error = service_schema(&McpServices::new(ItemTools).with_tool_labels(labels))
        .expect_err("missing language");
    let McpConfigError::ToolLabel(error) = error else {
        panic!("{error}");
    };
    assert_eq!(error.tool(), "move_item");
    assert_eq!(error.field(), Some("id"));
    assert_eq!(error.language(), Some("de"));
}
