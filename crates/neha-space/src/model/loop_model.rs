//! The built-in loop's Model seam.
//!
//! This module translates the loop's provider-neutral vocabulary to the shared
//! Model vocabulary and owns no protocol or retry rules.

use super::{
    ChatImage, ChatMessage, ChatRequest, ChatRole, ChatTool, ChatToolCall, ModelClient,
    ProviderProtocol, Thinking,
};

/// The loop's Model seam, backed by this adapter.
pub struct SpaceModel<'a> {
    client: &'a ModelClient,
    base_url: &'a str,
    api_key: &'a str,
    model: &'a str,
    provider: &'a str,
    protocol: ProviderProtocol,
    thinking: Option<Thinking>,
    budget: Option<&'a (dyn Fn() -> Result<(), String> + Send + Sync + 'a)>,
}

impl<'a> SpaceModel<'a> {
    /// Builds the adapter for one Provider and Model.
    #[must_use]
    pub fn new(
        client: &'a ModelClient,
        base_url: &'a str,
        api_key: &'a str,
        model: &'a str,
        provider: &'a str,
        protocol: ProviderProtocol,
        thinking: Option<Thinking>,
    ) -> Self {
        Self {
            client,
            base_url,
            api_key,
            model,
            provider,
            protocol,
            thinking,
            budget: None,
        }
    }

    /// Checks the Run budget before every Provider attempt, including retries.
    #[must_use]
    pub fn with_budget_guard(
        mut self,
        guard: &'a (dyn Fn() -> Result<(), String> + Send + Sync + 'a),
    ) -> Self {
        self.budget = Some(guard);
        self
    }
}

impl neha_loop::Model for SpaceModel<'_> {
    // The trait promises a `Send` future; `async fn` would not state that.
    #[allow(clippy::manual_async_fn)]
    fn complete(
        &self,
        request: neha_loop::ModelRequest,
    ) -> impl std::future::Future<Output = Result<neha_loop::ModelReply, neha_loop::ModelFailure>> + Send
    {
        async move {
            let messages = request
                .messages
                .into_iter()
                .map(|message| {
                    let calls = message
                        .tool_calls
                        .into_iter()
                        .map(|call| ChatToolCall {
                            id: call.id,
                            name: call.name,
                            arguments: call.arguments,
                        })
                        .collect();
                    let role = match message.role {
                        neha_loop::Role::System => ChatRole::System,
                        neha_loop::Role::User => ChatRole::User,
                        neha_loop::Role::Assistant => ChatRole::Assistant,
                        neha_loop::Role::Tool => ChatRole::Tool,
                    };
                    ChatMessage {
                        role,
                        content: message.content,
                        tool_calls: calls,
                        tool_call_id: message.tool_call_id,
                        image: message.picture.map(|picture| ChatImage {
                            media_type: picture.media_type.to_owned(),
                            bytes: picture.bytes,
                        }),
                    }
                })
                .collect();
            let tools = request
                .tools
                .into_iter()
                .map(|tool| ChatTool {
                    name: tool.name,
                    description: tool.description,
                    parameters: tool.parameters,
                })
                .collect();
            let request = ChatRequest {
                base_url: self.base_url,
                api_key: self.api_key,
                model: self.model,
                provider: self.provider,
                messages,
                tools,
                max_output: request.max_output,
                protocol: self.protocol,
                thinking: request.thinking,
                thinking_map: self.thinking.as_ref(),
                continuation: request.continuation,
                allow_empty: request.allow_empty,
            };
            let reply = if let Some(guard) = self.budget {
                self.client.chat_with_guard(request, guard).await
            } else {
                self.client.chat(request).await
            }
            .map_err(|error| neha_loop::ModelFailure {
                code: error.code(),
                detail: error.to_string(),
                usage: error.usage().unwrap_or_default(),
                context_too_large: error.context_too_large(),
                budget_exceeded: error.is_budget_exceeded(),
            })?;

            Ok(neha_loop::ModelReply {
                content: if reply.text.is_empty() {
                    None
                } else {
                    Some(reply.text)
                },
                tool_calls: reply
                    .tool_calls
                    .into_iter()
                    .map(|call| neha_loop::ToolCall {
                        id: call.id,
                        name: call.name,
                        arguments: call.arguments,
                    })
                    .collect(),
                usage: reply.usage,
                continuation: reply.continuation,
            })
        }
    }
}
