use std::{fs, path::Path};

use serde_json::{Value, json};

use super::*;

const SOURCES: [&str; 3] = ["declared.json", "custom-resource.json", "observed.json"];

fn fixture(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/platform-map/edges")
        .join(name);
    fs::read_to_string(path).unwrap()
}

fn id(text: &str) -> NodeId {
    text.parse().unwrap()
}

fn evidence(kind: EvidenceType) -> Evidence {
    Evidence {
        kind,
        object: Some("Deployment/orders-testing/orders-api".to_owned()),
        file: None,
        detail: None,
    }
}

fn call() -> Edge {
    let mut edge = Edge::new(id("app/orders"), id("app/billing"), EdgeKind::Http, "https");
    edge.evidence.insert(evidence(EvidenceType::Address));
    edge
}

fn outbound() -> ExternalCall {
    ExternalCall {
        direction: Direction::Outbound,
        service: None,
        hosts: BTreeSet::new(),
        personal_data: Answer::Unknown,
        data: BTreeSet::new(),
        active: Answer::Unknown,
    }
}

fn graph_of(edges: impl IntoIterator<Item = Edge>) -> Graph {
    let mut graph = Graph::new(Source::Declared, "example");
    for edge in edges {
        graph.add_edge(edge).unwrap();
    }
    graph
}

fn rejection(edge: Edge) -> String {
    let error = Graph::new(Source::Declared, "example")
        .add_edge(edge)
        .unwrap_err();
    format!("{error:#}")
}

fn reverse_lists(value: &mut Value) {
    match value {
        Value::Array(items) => {
            items.reverse();
            items.iter_mut().for_each(reverse_lists);
        }
        Value::Object(fields) => fields.values_mut().for_each(reverse_lists),
        _ => {}
    }
}

#[test]
fn the_fixture_merges_to_the_reviewed_map() {
    let graphs = SOURCES.map(|name| Graph::from_json(&fixture(name)).unwrap());
    let merged = Graph::merge(graphs).unwrap().to_json().unwrap();
    assert_eq!(merged, fixture("merged.json"));
}

#[test]
fn reversed_input_gives_the_same_bytes() {
    let graphs = SOURCES.iter().rev().map(|name| {
        let mut file: Value = serde_json::from_str(&fixture(name)).unwrap();
        reverse_lists(&mut file);
        Graph::from_json(&file.to_string()).unwrap()
    });
    let merged = Graph::merge(graphs).unwrap().to_json().unwrap();
    assert_eq!(merged, fixture("merged.json"));
}

#[test]
fn a_written_map_reads_back_unchanged() {
    let merged = Graph::from_json(&fixture("merged.json")).unwrap();
    assert_eq!(merged.to_json().unwrap(), fixture("merged.json"));
}

#[test]
fn a_joined_edge_keeps_all_evidence_and_the_strongest_level() {
    let mut allowed = call();
    allowed.evidence = BTreeSet::from([evidence(EvidenceType::NetworkPolicy)]);
    let mut observed = call();
    observed.evidence = BTreeSet::from([evidence(EvidenceType::Trace)]);
    let graph = graph_of([observed, allowed]);
    let edges: Vec<&Edge> = graph.edges().collect();
    assert_eq!(edges.len(), 1);
    assert_eq!(edges[0].level(), Level::Observed);
    assert!(edges[0].has_level(Level::Allowed));
    assert!(!edges[0].has_level(Level::Configured));
}

#[test]
fn a_proxy_only_one_source_knows_does_not_split_the_edge() {
    let mut proxied = call();
    proxied.via.insert("platform/edge-proxy".to_owned());
    assert_eq!(graph_of([call(), proxied]).edges().count(), 1);
}

#[test]
fn two_custom_resource_kinds_stay_two_edges() {
    let request = |kind: &str| {
        let mut edge = call();
        edge.kind = EdgeKind::CustomResource;
        edge.via.insert(kind.to_owned());
        edge
    };
    let graph = graph_of([
        request("example.dev/Order"),
        request("example.dev/Refund"),
        request("example.dev/Order"),
    ]);
    assert_eq!(graph.edges().count(), 2);
}

#[test]
fn a_source_that_knows_less_does_not_weaken_an_answer() {
    let vendor = |personal_data, active| {
        let mut edge = call();
        edge.to = id("external/example-mail");
        edge.external = Some(ExternalCall {
            personal_data,
            active,
            ..outbound()
        });
        edge
    };
    let graph = graph_of([
        vendor(Answer::Unknown, Answer::Yes),
        vendor(Answer::No, Answer::No),
    ]);
    let joined = graph.edges().next().unwrap().external.as_ref().unwrap();
    assert_eq!(joined.personal_data, Answer::No);
    assert_eq!(joined.active, Answer::Yes);
}

#[test]
fn edges_that_break_the_format_are_rejected() {
    let mut no_evidence = call();
    no_evidence.evidence.clear();
    assert!(rejection(no_evidence).contains("needs evidence"));

    let mut itself = call();
    itself.to = itself.from.clone();
    assert!(rejection(itself).contains("no edge to itself"));

    let mut unnamed_resource = call();
    unnamed_resource.kind = EdgeKind::CustomResource;
    assert!(rejection(unnamed_resource).contains("names its one kind"));

    let mut plain_vendor = call();
    plain_vendor.to = id("external/example-mail");
    assert!(rejection(plain_vendor).contains("needs `external`"));

    let mut backwards = call();
    backwards.from = id("external/example-mail");
    backwards.external = Some(outbound());
    assert!(rejection(backwards).contains("direction does not fit"));

    let mut undeclared_data = call();
    undeclared_data.to = id("external/example-mail");
    undeclared_data.external = Some(ExternalCall {
        data: BTreeSet::from(["contact".to_owned()]),
        ..outbound()
    });
    assert!(rejection(undeclared_data).contains("carries personal data"));

    for path in ["/home/someone/values.yaml", "../values.yaml"] {
        let mut outside = call();
        outside.evidence.insert(Evidence {
            object: None,
            file: Some(path.to_owned()),
            ..evidence(EvidenceType::Address)
        });
        assert!(rejection(outside).contains("below the repository root"));
    }
}

#[test]
fn a_node_with_two_names_is_an_error_and_a_missing_name_is_not() {
    let named = |name: &str| {
        let mut node = Node::new(id("external/example-mail"));
        node.name = Some(name.to_owned());
        node
    };
    let mut graph = graph_of([]);
    graph
        .add_node(Node::new(id("external/example-mail")))
        .unwrap();
    graph.add_node(named("Example Mail")).unwrap();
    assert_eq!(graph.nodes().next().unwrap().label(), "Example Mail");
    let error = graph.add_node(named("Mail")).unwrap_err().to_string();
    assert!(error.contains("`Example Mail` and `Mail`"), "{error}");
}

#[test]
fn node_ids_have_a_kind_and_a_lower_case_name() {
    for text in [
        "app/orders",
        "actor/operator",
        "external/host:api.mail.example",
        "external/unknown:google_fit",
    ] {
        assert_eq!(id(text).to_string(), text);
    }
    assert_eq!(id("external/user-chosen"), NodeId::user_chosen());
    assert_eq!(
        id("external/unresolved-identity-provider"),
        NodeId::unresolved_identity_provider()
    );
    for text in ["orders", "app/", "app/Orders", "app/host:x", "team/orders"] {
        assert!(text.parse::<NodeId>().is_err(), "{text}");
    }
}

#[test]
fn files_of_two_scopes_do_not_merge() {
    let other = Graph::new(Source::Observed, "production");
    let error = Graph::merge([graph_of([]), other]).unwrap_err().to_string();
    assert!(error.contains("`example` and `production`"), "{error}");
}

#[test]
fn a_file_with_a_wrong_level_version_or_field_is_rejected() {
    let changed = |change: fn(&mut Value)| {
        let mut file: Value = serde_json::from_str(&fixture("declared.json")).unwrap();
        change(&mut file);
        format!("{:#}", Graph::from_json(&file.to_string()).unwrap_err())
    };
    assert!(
        changed(|file| file["edges"][0]["level"] = json!("observed")).contains("another level")
    );
    assert!(changed(|file| file["schema_version"] = json!(2)).contains("schema version 2"));
    let counted = changed(|file| file["edges"][0]["evidence"][0]["count"] = json!(7));
    assert!(counted.contains("unknown field `count`"), "{counted}");
}
