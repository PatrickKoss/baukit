//! The rules for the outside parties in `[egress.*]` and `[ingress.*]`.

use super::{
    INVENTORY_PATH, Problem,
    model::{Destination, Inventory, RecipientRole, Side, Webhook},
    product::Product,
    recipients::KnownRecipient,
};

/// Path segments that mark a route for calls from outside.
const INBOUND_SEGMENTS: [&str; 2] = ["webhooks", "inbound"];

pub(super) fn problems(
    inventory: &Inventory,
    product: &Product,
    catalog: &[KnownRecipient],
) -> Vec<Problem> {
    let mut messages = Vec::new();
    for (name, entry) in &inventory.egress {
        let name = format!("[egress.{name}]");
        messages.extend(unknown_id(&name, entry.recipient_id.as_deref(), catalog));
        messages.extend(destination_problems(&name, entry));
    }
    for (name, webhook) in &inventory.ingress {
        let name = format!("[ingress.{name}]");
        messages.extend(unknown_id(&name, webhook.recipient_id.as_deref(), catalog));
        messages.extend(webhook_problems(&name, webhook, product));
    }
    messages.extend(undeclared_webhooks(inventory, product, catalog));
    messages
        .into_iter()
        .map(|message| Problem::new(INVENTORY_PATH, message))
        .collect()
}

fn unknown_id(name: &str, id: Option<&str>, catalog: &[KnownRecipient]) -> Option<String> {
    let id = id?;
    if catalog.iter().any(|known| known.id == id) {
        return None;
    }
    let ids: Vec<&str> = catalog.iter().map(|known| known.id.as_str()).collect();
    Some(format!(
        "{name} has recipient_id `{id}`, which the catalog does not know; leave it out or use one of: {}",
        ids.join(", ")
    ))
}

fn destination_problems(name: &str, entry: &Destination) -> Vec<String> {
    let mut problems = Vec::new();
    if entry.side == Side::Client && !entry.callers.is_empty() {
        problems.push(format!(
            "{name} has `side = \"client\"`, so the app opens the connection; remove `callers`, which names backend processes"
        ));
    }
    if entry
        .config
        .as_ref()
        .is_some_and(|key| key.is_empty() || key.contains(char::is_whitespace))
    {
        problems.push(format!(
            "{name} has a `config` that is not the name of a config key"
        ));
    }
    if !entry.apps.is_empty() && entry.role != RecipientRole::OwnInfrastructure {
        problems.push(format!(
            "{name} lists `apps`, which names products of the same operator, so its role must be `own-infrastructure`"
        ));
    }
    for app in &entry.apps {
        if !is_app_name(app) {
            problems.push(format!(
                "{name} lists the app `{app}`; use the `[app] name` from the baukit.toml of that product"
            ));
        }
    }
    for host in &entry.hosts {
        if !is_host_name(host) {
            problems.push(format!(
                "{name} lists the host `{host}`; write a host name without scheme, port or path"
            ));
        }
    }
    problems
}

fn is_app_name(name: &str) -> bool {
    name.starts_with(|first: char| first.is_ascii_lowercase())
        && name.chars().all(|character| {
            character.is_ascii_lowercase() || character.is_ascii_digit() || character == '-'
        })
}

fn is_host_name(host: &str) -> bool {
    let name = host.strip_prefix("*.").unwrap_or(host);
    name.contains('.')
        && name.split('.').all(|label| {
            !label.is_empty()
                && label.chars().all(|character| {
                    character.is_ascii_lowercase() || character.is_ascii_digit() || character == '-'
                })
        })
}

fn webhook_problems(name: &str, webhook: &Webhook, product: &Product) -> Vec<String> {
    let mut problems = Vec::new();
    if [&webhook.sender, &webhook.purpose, &webhook.location]
        .iter()
        .any(|value| value.trim().is_empty())
    {
        problems.push(format!("{name} needs a sender, a purpose and a location"));
    }
    if !product.serves(&webhook.route) {
        problems.push(format!(
            "{name} names the route `{}`, which is neither in the OpenAPI schema nor in the backend source; write it as `POST /path`",
            webhook.route
        ));
    }
    problems
}

/// Routes under `webhooks` or `inbound` that end in a catalog id and that no entry names.
fn undeclared_webhooks(
    inventory: &Inventory,
    product: &Product,
    catalog: &[KnownRecipient],
) -> Vec<String> {
    let mut problems = Vec::new();
    for route in &product.routes {
        let Some(path) = route.strip_prefix("POST ") else {
            continue;
        };
        let Some((parents, last)) = path.rsplit_once('/') else {
            continue;
        };
        let sender = catalog.iter().find(|known| known.id == last);
        let inbound = parents
            .split('/')
            .any(|segment| INBOUND_SEGMENTS.contains(&segment));
        let declared = inventory
            .ingress
            .values()
            .any(|webhook| webhook.route == *route);
        if let (Some(known), true, false) = (sender, inbound, declared) {
            problems.push(format!(
                "`{route}` takes calls from {}; declare it in an [ingress.<name>] entry with `recipient_id = \"{}\"`",
                known.name, known.id
            ));
        }
    }
    problems
}
