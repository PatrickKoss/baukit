use std::collections::BTreeSet;

use super::{changes, destinations_rule, drawing::Drawing, page::page};
use crate::platform::{
    edges::MapConfig,
    graph::{
        Answer, Direction, Edge, EdgeKind, Evidence, EvidenceType, ExternalCall, Graph, Node,
        NodeId, Source,
    },
};

fn id(text: &str) -> NodeId {
    text.parse().unwrap()
}

fn edge(from: &str, to: &str, evidence: EvidenceType) -> Edge {
    let mut edge = Edge::new(id(from), id(to), EdgeKind::Http, "http");
    edge.evidence.insert(Evidence {
        kind: evidence,
        object: Some("Deployment/apps/one".to_owned()),
        file: None,
        detail: None,
    });
    edge
}

fn external(from: &str, to: &str) -> Edge {
    let mut edge = edge(from, to, EvidenceType::DataInventory);
    edge.external = Some(ExternalCall {
        direction: Direction::Outbound,
        service: None,
        hosts: BTreeSet::new(),
        personal_data: Answer::Unknown,
        data: BTreeSet::new(),
        active: Answer::Unknown,
    });
    edge
}

fn graph(edges: impl IntoIterator<Item = Edge>) -> Graph {
    let mut graph = Graph::new(Source::Declared, "example");
    for edge in edges {
        graph.add_edge(edge).unwrap();
    }
    graph
}

fn text(graph: &Graph) -> String {
    page(graph, &MapConfig::built_in().unwrap()).text
}

/// Nine apps that call only the hub, and three with a call of their own.
fn twelve_apps() -> Vec<Edge> {
    let mut edges: Vec<Edge> = (1..=12)
        .map(|app| edge(&format!("app/a{app:02}"), "app/hub", EvidenceType::Address))
        .collect();
    for (from, to) in [("a10", "a11"), ("a11", "a12")] {
        edges.push(edge(
            &format!("app/{from}"),
            &format!("app/{to}"),
            EvidenceType::Address,
        ));
    }
    edges
}

#[test]
fn nine_equal_apps_of_twelve_share_one_box() {
    let edges = twelve_apps();
    let boxes = Drawing::of(&edges).boxes();
    let sizes: Vec<usize> = boxes.iter().map(BTreeSet::len).collect();
    assert_eq!(sizes, [9, 1, 1, 1, 1]);
    assert!(text(&graph(edges)).contains("12 apps call hub."));
}

#[test]
fn the_order_of_the_input_changes_no_byte() {
    let mut edges = twelve_apps();
    edges.push(external("app/a01", "external/mail"));
    edges.push(external("app/a02", "external/mail"));
    let first = graph(edges.clone());
    edges.reverse();
    let second = graph(edges);
    assert_eq!(text(&first), text(&second));
    assert_eq!(first.to_json().unwrap(), second.to_json().unwrap());
}

#[test]
fn the_line_of_an_arrow_says_what_is_known() {
    let line = |edges: &[Edge]| Drawing::of(edges).mermaid(&graph(edges.to_vec()));
    let of = |evidence| edge("app/one", "app/two", evidence);
    let declared = line(&[of(EvidenceType::Address)]);
    assert!(declared.contains("-.->"), "{declared}");
    let mut seen = of(EvidenceType::Address);
    seen.evidence.extend(of(EvidenceType::Metric).evidence);
    let seen = line(&[seen]);
    assert!(
        seen.contains(" --> ") && !seen.contains("linkStyle"),
        "{seen}"
    );
    let mut reported = of(EvidenceType::Address);
    reported
        .evidence
        .extend(of(EvidenceType::CallerReport).evidence);
    let reported = line(&[reported]);
    assert!(
        reported.contains("-.->") && reported.contains("reported by the caller"),
        "{reported}"
    );
    let invented = line(&[of(EvidenceType::CallerReport)]);
    assert!(
        invented.contains("linkStyle 0") && invented.contains("reported by the caller"),
        "{invented}"
    );
    let flow = line(&[of(EvidenceType::Flow)]);
    assert!(flow.contains("linkStyle 0"), "{flow}");
}

#[test]
fn the_page_says_when_nothing_was_observed() {
    let declared = graph([edge("app/one", "app/two", EvidenceType::Address)]);
    assert!(text(&declared).contains("Nothing was observed"));
    let observed = graph([edge("app/one", "app/two", EvidenceType::Trace)]);
    assert!(!text(&observed).contains("Nothing was observed"));
}

#[test]
fn the_external_picture_holds_shared_services_only() {
    let mut edges = vec![
        external("app/a1", "external/single"),
        external("app/a1", "external/shared"),
        external("app/a2", "external/shared"),
    ];
    edges.extend((1..=5).map(|app| external(&format!("app/a{app}"), "external/popular")));
    let page = page(&graph(edges), &MapConfig::built_in().unwrap());
    assert!(page.text.contains("5 apps use popular"));
    let picture = page
        .pictures
        .iter()
        .find(|picture| picture.name == "external")
        .unwrap();
    assert!(picture.mermaid.contains("shared"));
    assert!(!picture.mermaid.contains("popular") && !picture.mermaid.contains("single"));
}

#[test]
fn an_arrow_that_stays_is_named_only_when_none_moved() {
    let old = graph([edge("app/one", "app/two", EvidenceType::Address)]);
    let mut other_port = edge("app/one", "app/two", EvidenceType::Address);
    other_port.port = Some(8080);
    let same_ends = graph([other_port.clone()]);
    assert_eq!(
        changes::between(&old, &same_ends),
        ["arrow with other details: app/one -> app/two (http)"]
    );
    let more = graph([
        other_port,
        edge("app/two", "app/one", EvidenceType::Address),
    ]);
    assert_eq!(
        changes::between(&old, &more),
        [
            "new arrow: app/two -> app/one (http)",
            "arrows with other details: 1; the diff of the JSON file shows them"
        ]
    );
}

#[test]
fn the_rule_lists_every_declared_destination_of_every_namespace() {
    let declared = include_str!("../../../tests/fixtures/platform-map/edges/declared.json");
    let mut map = Graph::from_json(declared).unwrap();
    let mut node = Node::new(id("app/orders"));
    node.members.insert("ns/orders-production".to_owned());
    node.evidence.insert(Evidence {
        kind: EvidenceType::DataInventory,
        object: None,
        file: Some("orders/data-inventory.toml".to_owned()),
        detail: Some("[egress.without-an-arrow]".to_owned()),
    });
    map.add_node(node).unwrap();
    insta::assert_snapshot!(destinations_rule(&map).unwrap());
}

#[test]
fn the_path_of_the_rule_stays_in_the_repository() {
    let config = |path: &str| MapConfig::from_toml(&format!("destinations_rule = \"{path}\""));
    let inside = config("platform/declared-destinations.yaml").unwrap();
    assert_eq!(
        inside.destinations_rule.as_deref(),
        Some("platform/declared-destinations.yaml")
    );
    for outside in ["", "/etc/rule.yaml", "../rule.yaml"] {
        assert!(config(outside).is_err(), "{outside}");
    }
}

#[test]
fn write_replaces_the_target_without_leaving_temp_files() {
    let root = tempfile::tempdir().unwrap();
    super::write(root.path(), "docs/map.md", "first\n").unwrap();
    super::write(root.path(), "docs/map.md", "second\n").unwrap();
    assert_eq!(
        std::fs::read_to_string(root.path().join("docs/map.md")).unwrap(),
        "second\n"
    );
    let entries: Vec<_> = std::fs::read_dir(root.path().join("docs"))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(entries.len(), 1);
}
