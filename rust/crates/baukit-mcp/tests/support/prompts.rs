use baukit_mcp::{
    CapabilityError, Permission, Principal, Prompt, PromptArgument, PromptMessage, PromptResult,
    PromptService, Role, ScopedPrompt,
};
use serde_json::Value;
use std::sync::Mutex;

const LEARNING_READ: Permission = Permission::new("learning:read").on_by_default();
const PRIVATE_READ: Permission = Permission::new("private:read");

#[derive(Default)]
pub struct Recommendations(pub Mutex<Vec<(String, Value)>>);

impl PromptService for Recommendations {
    fn list(&self) -> Vec<ScopedPrompt> {
        vec![
            ScopedPrompt {
                prompt: Prompt::new(
                    "next-steps",
                    Some("Recommend practice"),
                    Some(vec![
                        PromptArgument::new("language")
                            .with_description("Output language")
                            .with_required(true),
                    ]),
                ),
                permissions: &[LEARNING_READ],
            },
            ScopedPrompt {
                prompt: Prompt::new("private-steps", Some("Private recommendation"), None),
                permissions: &[LEARNING_READ, PRIVATE_READ],
            },
            ScopedPrompt {
                prompt: Prompt::new(
                    "recommend-next-steps",
                    Some("Recommend practice without arguments"),
                    None,
                ),
                permissions: &[LEARNING_READ],
            },
        ]
    }
    async fn get(
        &self,
        principal: &Principal,
        _name: &str,
        arguments: Value,
    ) -> Result<PromptResult, CapabilityError> {
        self.0
            .lock()
            .expect("prompts")
            .push((principal.subject().into(), arguments.clone()));
        if arguments["language"] == "unavailable" {
            return Err(CapabilityError::Internal {
                message: "Recommendations unavailable".into(),
                data: None,
            });
        }
        Ok(PromptResult::new(vec![PromptMessage::new_text(
            Role::User,
            format!(
                "Recommend practice for {} in {}",
                principal.subject(),
                arguments["language"]
            ),
        )])
        .with_description("Practice recommendation"))
    }
}
