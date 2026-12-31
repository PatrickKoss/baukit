# Remote MCP

This product's MCP crate lives in the backend. The generated template starts
with MCP disabled, and the backend mounts `/mcp` when `mcp.enabled` is true.
Baukit's [MCP guide](https://github.com/PatrickKoss/baukit/blob/v{{ context.template_version }}/docs/guide/mcp.md) covers the configuration keys, the Helm `mcp` values,
the OAuth flow, client setup, personal access tokens and authentication
policies. This page covers the steps inside this product.

The generated `services` builder supplies the product name, package version and
instructions. Set an optional display title with `Implementation::with_title`.
Use `McpServices::with_success_text_prefix` when successful text needs an
untrusted-data marker. Include the separator in the prefix. Structured content
and tool errors keep their original values.

The product MCP crate's `authentication_policy` function supplies the policy
argument to `baukit_mcp::router`. It returns `JwtOnlyPolicy`. Replace that
function to select another policy, as the guide describes.

## Add a tool

Give each tool the `permissions` a caller needs, as constants in
`backend/crates/{{ context.app_name }}-api/src/access.rs` such as
`Permission::new("items:write")`. The name is `<resource>:<action>` with one of
the actions `read`, `write`, `delete`, `send`, `spend` and `fetch`, and it is also
the OAuth scope. The actions decide the hints a client reads. A tool that only
reads is read-only, `delete` is destructive, and `send` and `fetch` reach systems
outside the product.

Mark a read that is harmless for every user with `.on_by_default()`. A new AI
assistant asks for the marked permissions first. The server does not start when a
permission with another action has the mark.

Set `annotations` to `ToolAnnotations::default()`, or replace single hints. Use
`destructive(true)` on a write that overwrites state or makes an irreversible
transition. Set `idempotent(true)` on a write that has no further effect when
repeated with the same arguments. Use `ToolAnnotations::with_title` for a display
title. Review changes of hints and permissions in `mcp-tools.json`.

Add a service trait and implementation in the product's ports and services,
or beside the MCP adapter when only MCP consumes it. Tool logic takes domain
types and calls that service trait. The MCP adapter converts JSON arguments,
maps `Principal` to the product identity, and converts results to JSON.
The generated `ItemReadService` demonstrates this boundary. Its sample reads
the shared item catalog. Products with user-owned records must scope the
service query to the verified issuer and subject.

Add a `ScopedTool` to `tool_definitions` with its input and output schemas and
its permissions. Add its dispatch in `call`.
The HTTP layer requires all declared permissions before execution. The user grants them to each client under
`/agent-grants`, and a call without them answers `grant_required` with the address of the settings page.
The user can also limit the writes per day. A write above the limit answers `grant_limit_reached`, and only a
write method that calls the recheck of the `Caller` counts.
When the user wants to approve each use of a permission, a tool with `asks_first: false` answers
`must_ask_first` and does not run. Keep the `ClientGrantPolicy` in `compose.rs`: without
it, every tool answers `must_ask_first` to an API token that has to ask. A tool with `asks_first: true` stores the action and returns
`ApprovalRequired`. When the user said no to the same question in the last 24 hours, the tool returns
`action_rejected`, and the agent should stop.
A user can limit a client to chosen objects. A tool with `selects: false` is then closed and answers
`selection_unsupported`. Say `selects: true` only when each query of the tool filters with `Principal::selection`,
as `list_items` does.
Pass the `Caller` to every write method, which checks the grant again before it commits. Begin the write with
`baukit_erasure::begin_fenced_write`. `AccountTools` runs each call in the scope of its account, so a write
during an erasure stores nothing. Work that a tool spawns on another task has no such scope, and its
`begin_fenced_write` fails. `tools/list` omits tools the principal cannot call. Product authorization still belongs
in the service. Add the scope to Keycloak and test the service and HTTP call.

Name the tool and its arguments in `tool_labels`, in every language of the app. A client that asks a
person to approve a call can show these names next to the tool name and the arguments, but not in
their place. `ToolLabel::new` takes the title, up to 60 characters, and `field` the label of one
argument, up to 40. Only top-level properties of the input schema can have a label. The server does not start when a label names an
unknown tool or argument, or when a language is missing.

Export the contract and review its diff:

```sh
cargo run --manifest-path backend/Cargo.toml -p {{ context.app_name }}-mcp --bin mcp-tools > backend/mcp-tools.json
cargo test --manifest-path backend/Cargo.toml -p {{ context.app_name }}-mcp --test tool_drift
```

## Errors

Use `ToolError::new` for default errors or `with_structured_content` for a
product error envelope. Test structured errors against the product's output
schema. Use `text_only()` to preserve text-only `isError` results with the
existing output schema.

## Resources and prompts

The generated `services` function returns tools-only `McpServices` for the
router's third argument. Add optional resource and prompt services in
`describe`, which `services` and `exported_services` share, so `mcp-tools.json`
also records resources, prompts and tool labels, and the empty registries of
services you did not add. Export it again and review it when you add either service.

## Request cancellation

Tool calls receive a `baukit_mcp::CancellationToken` as their final argument.
The item adapter stops its pending service read when the client cancels or
disconnects. Use `run_until_cancelled()` or await `cancelled()` when adding
tools or resource reads. Cancellation notifications identify an active request
from the same issuer, subject and OAuth client.
