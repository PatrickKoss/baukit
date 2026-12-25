use baukit_mcp::{
    CapabilityError, Permission, Principal, Resource, ResourceContents, ResourceService,
    ResourceTemplate, ScopedResource, ScopedResourceTemplate,
};
use serde_json::json;
use std::sync::Mutex;

const ITEMS_READ: Permission = Permission::new("items:read").on_by_default();
const PRIVATE_READ: Permission = Permission::new("private:read");

#[derive(Default)]
pub struct Catalog(pub Mutex<Vec<(String, String)>>);

impl ResourceService for Catalog {
    fn list(&self) -> Vec<ScopedResource> {
        vec![
            ScopedResource {
                resource: Resource::new("product://guide", "guide")
                    .with_title("Guide")
                    .with_description("Account guide")
                    .with_mime_type("application/json"),
                permissions: &[ITEMS_READ],
            },
            ScopedResource {
                resource: Resource::new("product://private", "private"),
                permissions: &[ITEMS_READ, PRIVATE_READ],
            },
        ]
    }
    fn templates(&self) -> Vec<ScopedResourceTemplate> {
        vec![
            ScopedResourceTemplate {
                template: ResourceTemplate::new("product://items/{id}", "item")
                    .with_title("Item")
                    .with_description("Owned item")
                    .with_mime_type("application/json"),
                permissions: &[ITEMS_READ],
            },
            ScopedResourceTemplate {
                template: ResourceTemplate::new("product://private/{id}", "private-item"),
                permissions: &[PRIVATE_READ],
            },
        ]
    }
    async fn read(
        &self,
        principal: &Principal,
        uri: &str,
        _cancellation: baukit_mcp::CancellationToken,
    ) -> Result<Vec<ResourceContents>, CapabilityError> {
        self.0
            .lock()
            .expect("reads")
            .push((principal.subject().into(), uri.into()));
        if uri.ends_with("/missing") {
            return Err(CapabilityError::InvalidParams {
                message: "Item not found".into(),
                data: Some(json!({"code":"not_found"})),
            });
        }
        if uri.ends_with("/unavailable") {
            return Err(CapabilityError::Internal {
                message: "Items unavailable".into(),
                data: None,
            });
        }
        Ok(vec![
            ResourceContents::text(
                json!({"subject":principal.subject(),"uri":uri}).to_string(),
                uri,
            )
            .with_mime_type("application/json"),
        ])
    }
}
