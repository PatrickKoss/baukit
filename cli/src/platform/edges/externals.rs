//! Finds the node of a service outside the platform.

use anyhow::Result;

use crate::{
    compliance::inventory::{
        Inventory,
        recipients::{KnownRecipient, known_recipients},
    },
    platform::graph::{Node, NodeId, NodeKind},
};

/// The catalog of recipients, and after it the recipients that only an inventory describes.
pub struct Externals {
    recipients: Vec<KnownRecipient>,
}

impl Externals {
    pub fn new<'a>(inventories: impl IntoIterator<Item = &'a Inventory>) -> Result<Self> {
        let mut recipients = known_recipients()?;
        let mut add = |name: &str, hosts: &[String]| {
            let id = slug(name);
            match recipients.iter_mut().find(|known| known.id == id) {
                Some(known) => known.hosts.extend_from_slice(hosts),
                None => recipients.push(KnownRecipient {
                    id,
                    name: name.to_owned(),
                    group: String::new(),
                    hosts: hosts.to_vec(),
                    packages: Vec::new(),
                }),
            }
        };
        for inventory in inventories {
            for destination in inventory.egress.values() {
                if destination.recipient_id.is_none() {
                    add(&destination.recipient, &destination.hosts);
                }
            }
            for webhook in inventory.ingress.values() {
                if webhook.recipient_id.is_none() {
                    add(&webhook.sender, &[]);
                }
            }
        }
        Ok(Self { recipients })
    }

    pub fn of_host(&self, host: &str) -> Result<Node> {
        let known = self.recipients.iter().find(|known| known.owns_host(host));
        let mut node = match known {
            Some(known) => node_of(known)?,
            None => Node::new(NodeId::unlisted_host(host)?),
        };
        node.hosts.insert(host.to_owned());
        Ok(node)
    }

    /// The node of a recipient that an inventory names, by its id or else by its name. `None` when
    /// the name has no letter or digit that an id may hold.
    pub fn of_recipient(&self, id: Option<&str>, name: &str) -> Result<Option<Node>> {
        let own = slug(name);
        let id = id.unwrap_or(&own);
        if id.is_empty() {
            return Ok(None);
        }
        match self.recipients.iter().find(|known| known.id == id) {
            Some(known) => node_of(known).map(Some),
            None => Ok(Some(Node::new(NodeId::new(NodeKind::External, id)?))),
        }
    }
}

fn node_of(known: &KnownRecipient) -> Result<Node> {
    Ok(Node {
        name: Some(known.name.clone()),
        group: (!known.group.is_empty()).then(|| known.group.clone()),
        hosts: known.hosts.iter().cloned().collect(),
        ..Node::new(NodeId::new(NodeKind::External, &known.id)?)
    })
}

fn slug(name: &str) -> String {
    let parts: Vec<String> = name
        .split(|character: char| !character.is_ascii_alphanumeric())
        .filter(|part| !part.is_empty())
        .map(str::to_ascii_lowercase)
        .collect();
    parts.join("-")
}
