//! The MCP server: how AI agents read and change the board.
//!
//! It speaks JSON-RPC over `POST /mcp` (the Model Context Protocol's streamable HTTP
//! transport, without streaming). An agent signs in with a member's API token in the
//! `Authorization: Bearer` header and can do what that member can: it sees the boards of
//! the member's teams and no others. Every change goes through the store, so it lands in
//! history, marked as made by an agent, and open boards update at once.

use serde_json::{Value, json};
use topcoat::{
    Result,
    context::Cx,
    router::{
        OriginPolicy, StatusCode,
        content::Json,
        request::headers,
        response::{IntoResponse, Response},
        route,
    },
};

use crate::{
    app::t::origin,
    auth::store,
    format,
    model::{
        BLOCKED_DAYS, Change, Label, Lane, LaneKind, PALETTE, PARKED_DAYS, Priority, Project, QUIET_DOING_DAYS, QUIET_TODO_DAYS, Reason,
        Task, TaskKind, Template, Theme, User,
    },
    ui::data::{Selection, UNASSIGNED},
    store::{ActivityFilter, Actor, Relation, NewTask, Store, StoreError, TaskPatch, now},
};

/// The protocol versions this server speaks, newest first.
const PROTOCOL_VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];

const INSTRUCTIONS: &str = "Bitop Kanban holds the boards of the user's teams. A team has \
several boards, usually one per service plus one for the team. Each board has lanes \
(columns) and labels, and a short key: work items have ids like WEB-12. Call list_boards \
first to learn the teams, board keys, lane names, labels, and members. Move a work item by \
setting its lane with update_task. Use 'me' as an assignee to mean the user you act for. \
Descriptions and comments are Markdown; '@Name' in a comment tells that teammate, and \
check_item ticks one line of a description's checklist. link_tasks records that one \
work item blocks or relates to another, and follow_task makes the user follow one. \
list_tasks without a board looks across every board, for example status 'doing' for what \
is in progress or overdue true for what is late, and list_activity says what changed lately. \
list_attention lists the unfinished work most likely to be forgotten across the boards \
(overdue, nobody on it, gone quiet, blocked for long, pressing with no date, parked too long), \
each with why. Work that waits on something outside the team can be parked with update_task \
('parked', 'parked_until', 'waiting_for'): it then leaves that list until its day to look again, \
and list_attention gives it apart under 'parked'. Overdue work is the exception: it stays on the \
list as overdue even while it is parked. 'parked' true without 'parked_until' parks with \
no day, which counts as parked too long after 30 days. Finished work and archived work cannot be \
parked. \
Some work is each person's own to do, like a yearly training or a policy to sign: give \
create_task or update_task 'people' (member names, or 'everyone' for the whole team) in place \
of an assignee. Each of them then has a part of the one work item. mark_part marks the \
user's own part done (an admin of the team may mark someone else's), the work item's \
'people' says who has done theirs and who has not, and the work item moves to Done by itself \
when the last part is done and a Done lane is available. To reopen it, undo a part or add a person. my_tasks, and list_tasks with 'assignee', count such work as a \
person's until their part is done. \
Not all work is software: a work item's type is one of task, bug, feature, improvement, request, \
incident, decision, purchase, document, event. \
A lane may have a limit on how many work items it should hold; list_boards says which lanes \
are over theirs, and update_lane sets one. A board may have saved views (named filters, \
usable as 'view' in list_tasks, made with save_view) and templates to start work items \
from (create_task with 'template', save_template). \
A long list comes in pages: when a result carries 'next_cursor', call again with it as \
'cursor'. No tool here deletes a work \
item for good, on purpose; that is left to people in the web interface. archive_task takes \
one off its board and restore_task brings it back. Every change you \
make is recorded in the item's history as made by an agent on the user's behalf.";

/// Who is calling, from the bearer token.
fn caller(cx: &Cx) -> Option<User> {
    let header = headers(cx).get("authorization")?.to_str().ok()?;
    let secret = header.strip_prefix("Bearer ").or_else(|| header.strip_prefix("bearer "))?;
    store(cx).api_token_user(secret.trim()).ok().flatten()
}

fn rpc_error(id: Value, code: i64, message: impl Into<String>) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message.into() } })
}

// The token in the header is the credential, and browsers do not attach it on their own,
// so the cookie-oriented origin check has nothing to protect here. The route still turns
// away a page on another site, as the MCP specification asks of HTTP servers.
#[route(POST "/mcp", with(OriginPolicy::dangerous_disable()))]
async fn mcp(cx: &Cx, body: String) -> Result<Response> {
    let header = |name: &str| headers(cx).get(name).and_then(|value| value.to_str().ok());
    let base = origin(cx);
    let host_of = |address: &str| address.split_once("://").map_or(address, |(_, host)| host).to_ascii_lowercase();
    if let Some(from) = header("origin")
        && host_of(from) != host_of(&base)
    {
        return (
            StatusCode::FORBIDDEN,
            Json(rpc_error(
                Value::Null,
                -32600,
                "This MCP server does not answer pages on other sites. Call it without an Origin header, or from its own address.",
            )),
        )
            .into_response(cx);
    }
    let version = header("mcp-protocol-version").map(str::trim);
    if let Some(version) = version
        && !PROTOCOL_VERSIONS.contains(&version)
    {
        return (
            StatusCode::BAD_REQUEST,
            Json(rpc_error(
                Value::Null,
                -32600,
                format!(
                    "Unsupported MCP-Protocol-Version '{version}'. This server speaks: {}.",
                    PROTOCOL_VERSIONS.join(", ")
                ),
            )),
        )
            .into_response(cx);
    }
    let Some(user) = caller(cx) else {
        return (
            StatusCode::UNAUTHORIZED,
            [("www-authenticate", "Bearer realm=\"bitop-kanban\"")],
            Json(rpc_error(
                Value::Null,
                -32001,
                "Send a valid API token as 'Authorization: Bearer <token>'. Create one in Settings.",
            )),
        )
            .into_response(cx);
    };
    let Ok(message) = serde_json::from_str::<Value>(&body) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(rpc_error(Value::Null, -32700, "The request body is not valid JSON.")),
        )
            .into_response(cx);
    };
    let store = store(cx);

    let reply = match &message {
        Value::Array(batch) if batch.is_empty() => {
            Some(rpc_error(Value::Null, -32600, "An empty batch is not a request."))
        }
        // Batches were taken out of the protocol in 2025-06-18.
        Value::Array(_) if version == Some(PROTOCOL_VERSIONS[0]) => Some(rpc_error(
            Value::Null,
            -32600,
            "MCP 2025-06-18 has no batches. Send one request per POST.",
        )),
        Value::Array(batch) => {
            let replies: Vec<Value> =
                batch.iter().filter_map(|message| handle(store, &user, &base, message)).collect();
            (!replies.is_empty()).then_some(Value::Array(replies))
        }
        message => handle(store, &user, &base, message),
    };
    match reply {
        Some(reply) => Json(reply).into_response(cx),
        // Notifications get no answer.
        None => StatusCode::ACCEPTED.into_response(cx),
    }
}

/// This server answers each request in full and never opens a stream of its own.
#[route([GET, PUT, PATCH, DELETE] "/mcp")]
async fn mcp_stream(cx: &Cx) -> Result<Response> {
    (
        StatusCode::METHOD_NOT_ALLOWED,
        [("allow", "POST")],
        "This MCP server answers POST requests only. It offers no event stream.",
    )
        .into_response(cx)
}

/// Answers one JSON-RPC message. A notification, which has no id, gets `None`.
fn handle(store: &Store, user: &User, base: &str, message: &Value) -> Option<Value> {
    if !message.is_object() {
        return Some(rpc_error(Value::Null, -32600, "A request is a JSON object."));
    }
    // An id is a string or a number. Anything else cannot be echoed back safely.
    // A message without one is a notification; one with a null id is a mistake, not that.
    let id = match message.get("id") {
        None => None,
        Some(id) if id.is_string() || id.is_number() => Some(id.clone()),
        Some(_) => {
            return Some(rpc_error(
                Value::Null,
                -32600,
                "'id' must be a string or a number. Leave it out only for a notification.",
            ));
        }
    };
    if message.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return Some(rpc_error(
            id.unwrap_or(Value::Null),
            -32600,
            "This server speaks JSON-RPC 2.0: send \"jsonrpc\": \"2.0\".",
        ));
    }
    if message.get("method").is_some_and(|method| !method.is_string()) {
        return Some(rpc_error(id.unwrap_or(Value::Null), -32600, "'method' must be a string."));
    }
    let Some(method) = message.get("method").and_then(Value::as_str) else {
        // A reply to something this server never asked needs no answer. Anything else
        // without a method is malformed.
        let is_reply = message.get("result").is_some() || message.get("error").is_some();
        return (!is_reply).then(|| rpc_error(id.unwrap_or(Value::Null), -32600, "The request has no method."));
    };
    let id = id?;
    let params = message.get("params").cloned().unwrap_or(Value::Null);
    if !(params.is_null() || params.is_object()) {
        return Some(rpc_error(id, -32602, "'params' must be an object."));
    }

    let result: std::result::Result<Value, (i64, String)> = match method {
        "initialize" => match params.get("protocolVersion").and_then(Value::as_str) {
            None => Err((
                -32602,
                format!(
                    "initialize needs 'protocolVersion' as a string, such as \"{}\".",
                    PROTOCOL_VERSIONS[0]
                ),
            )),
            Some(wanted) => {
                let version = PROTOCOL_VERSIONS
                    .iter()
                    .find(|version| **version == wanted)
                    .unwrap_or(&PROTOCOL_VERSIONS[0]);
                Ok(json!({
                "protocolVersion": version,
                "capabilities": { "tools": { "listChanged": false } },
                "serverInfo": {
                    "name": "bitop-kanban",
                    "title": "Bitop Kanban",
                    "version": env!("CARGO_PKG_VERSION"),
                },
                    "instructions": INSTRUCTIONS,
                }))
            }
        },
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": tools() })),
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let arguments = match params.get("arguments") {
                None | Some(Value::Null) => json!({}),
                Some(arguments) => arguments.clone(),
            };
            if !params.get("name").is_some_and(Value::is_string) {
                Err((-32602, "tools/call needs 'name' as a string.".to_owned()))
            } else if !arguments.is_object() {
                Err((-32602, "'arguments' must be an object.".to_owned()))
            } else if !known_tool(name) {
                Err((-32602, format!("Unknown tool: '{name}'. Call tools/list to see the tools.")))
            } else {
                // A tool that fails still answers: the agent reads the message and tries again.
                let outcome = check_arguments(name, &arguments)
                    .and_then(|()| call(store, user, base, name, &arguments));
                Ok(match outcome {
                    Ok(value) => json!({
                        "content": [{ "type": "text", "text": serde_json::to_string_pretty(&value).unwrap_or_default() }],
                        "structuredContent": value,
                        "isError": false,
                    }),
                    Err(message) => json!({
                        "content": [{ "type": "text", "text": message }],
                        "isError": true,
                    }),
                })
            }
        }
        other => Err((-32601, format!("Unknown method '{other}'."))),
    };

    Some(match result {
        Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
        Err((code, message)) => rpc_error(id, code, message),
    })
}

/// Names from before boards were called boards, still answered so older setups keep working.
const OLD_NAMES: [(&str, &str); 1] = [("list_projects", "list_boards")];

/// Checks a call's arguments against the tool's input schema, so that a wrong type or a
/// misspelled name is an error the agent can read instead of a change that quietly does
/// not happen.
/// What a change is called in results: the names the tools use for the same fields, so
/// that history reads like the arguments that would make the change.
fn said(change: &Change) -> &str {
    match change.field.as_str() {
        "kind" => "type",
        "notes" => "description",
        // The end of a parking is a change of its own to a reader.
        "parked" if change.to.as_deref().is_none_or(str::is_empty) => "unparked",
        // Whose part it was is in 'to' when it was done, in 'from' when that was taken back.
        "part" if change.to.is_some() => "part_done",
        "part" => "part_reopened",
        other => other,
    }
}

fn check_arguments(name: &str, arguments: &Value) -> ToolResult<()> {
    let name = OLD_NAMES.iter().find(|(old, _)| *old == name).map_or(name, |(_, new)| *new);
    let tools = tools();
    let Some(tool) = tools.as_array().and_then(|tools| tools.iter().find(|tool| tool["name"] == name)) else {
        return Ok(());
    };
    let schema = &tool["inputSchema"];
    let reading = tool["annotations"]["readOnlyHint"] == true;
    let empty = serde_json::Map::new();
    let properties = schema["properties"].as_object().unwrap_or(&empty);
    let given = arguments.as_object().unwrap_or(&empty);

    for (field, value) in given {
        // 'project' is what 'board' used to be called.
        let known = if field == "project" && properties.contains_key("board") { "board" } else { field.as_str() };
        let Some(expected) = properties.get(known) else {
            let names: Vec<&str> = properties.keys().map(String::as_str).collect();
            return Err(if names.is_empty() {
                format!("{name} takes no arguments, but got '{field}'.")
            } else {
                format!("{name} has no argument '{field}'. Its arguments are: {}.", names.join(", "))
            });
        };
        // A type is one name, or a list of names when null is also allowed.
        let types: Vec<&str> = match &expected["type"] {
            Value::Array(types) => types.iter().filter_map(Value::as_str).collect(),
            other => other.as_str().into_iter().collect(),
        };
        let nullable = types.contains(&"null");
        if value.is_null() {
            if nullable {
                continue;
            }
            return Err(if reading {
                format!("'{field}' must not be null. Leave it out when it is not wanted.")
            } else {
                format!("'{field}' must not be null. Leave it out to keep it as it is.")
            });
        }
        let kinds: Vec<&str> = types.iter().copied().filter(|kind| *kind != "null").collect();
        let fits = |kind: &str| match kind {
            "string" => value.is_string(),
            "boolean" => value.is_boolean(),
            "integer" => value.is_i64() || value.is_u64(),
            "array" => value.as_array().is_some_and(|items| items.iter().all(Value::is_string)),
            _ => true,
        };
        if !kinds.is_empty() && !kinds.iter().any(|kind| fits(kind)) {
            // Where only certain words are allowed, naming them says more than the type.
            if let Some(allowed) = expected["enum"].as_array() {
                let names: Vec<&str> = allowed.iter().filter_map(Value::as_str).collect();
                return Err(format!("'{field}' is one of: {}.", names.join(", ")));
            }
            let wanted: Vec<String> = kinds
                .iter()
                .map(|kind| match *kind {
                    "array" => "a list of strings".to_owned(),
                    "integer" => "a whole number".to_owned(),
                    "boolean" => "true or false".to_owned(),
                    other => format!("a {other}"),
                })
                .collect();
            return Err(format!("'{field}' must be {}.", wanted.join(" or ")));
        }
        // Reject invalid plural filters before attempting to resolve any board.
        if let (Some(allowed), Some(values)) = (expected["items"]["enum"].as_array(), value.as_array()) {
            for item in values.iter().filter_map(Value::as_str) {
                let folded = item.trim().to_ascii_lowercase();
                if !allowed.iter().any(|word| word.as_str() == Some(folded.as_str())) {
                    let names: Vec<&str> = allowed.iter().filter_map(Value::as_str).collect();
                    return Err(format!("Unknown value '{item}' in '{field}'. Choose from {}.", names.join(", ")));
                }
            }
        }
        if let (Some(allowed), Some(value)) = (expected["enum"].as_array(), value.as_str()) {
            let folded = value.trim().to_ascii_lowercase();
            if !allowed.iter().any(|allowed| allowed.as_str() == Some(folded.as_str())) {
                let names: Vec<&str> = allowed.iter().filter_map(Value::as_str).collect();
                return Err(format!("'{field}' is one of: {}.", names.join(", ")));
            }
        }
        if let (Some(min), Some(max), Some(number)) =
            (expected["minimum"].as_i64(), expected["maximum"].as_i64(), value.as_i64())
            && !(min..=max).contains(&number)
        {
            return Err(format!("'{field}' must be from {min} to {max}."));
        }
    }
    for required in schema["required"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        let alias = if required == "board" { "project" } else { required };
        let present = [required, alias].iter().any(|field| match given.get(*field) {
            None | Some(Value::Null) => false,
            Some(Value::String(text)) => !text.trim().is_empty(),
            Some(_) => true,
        });
        if !present {
            return Err(format!("'{required}' is required."));
        }
    }
    Ok(())
}

fn known_tool(name: &str) -> bool {
    OLD_NAMES.iter().any(|(old, _)| *old == name)
        || tools().as_array().is_some_and(|tools| tools.iter().any(|tool| tool["name"] == name))
}

fn tools() -> Value {
    let key = json!({ "type": "string", "description": "The work item's key, like WEB-12." });
    let board = json!({ "type": "string", "description": "The board's key, like WEB. list_boards has the keys." });
    let fields = json!({
        "title": { "type": "string" },
        "description": { "type": "string", "description": "Markdown." },
        "lane": { "type": "string", "description": "A lane name from list_boards, like 'In Progress', or a status: backlog, todo, doing, done." },
        "position": { "type": "string", "enum": ["top", "bottom"], "description": "Where in the lane to put it." },
        "priority": { "type": "string", "enum": ["none", "low", "medium", "high", "urgent"] },
        "type": { "type": "string", "enum": TaskKind::ALL.map(TaskKind::as_str), "description": "What sort of work it is. A new work item is a task unless you say otherwise. bug, feature and improvement are for software; request (someone asked for it), incident (something broke and needs handling now), decision (a choice to make), purchase (something to buy or renew), document (something to write) and event (a meeting, workshop or visit) are for the rest." },
        "due": { "type": ["string", "null"], "description": "A date as YYYY-MM-DD. An empty string or null clears it." },
        "assignee": { "type": ["string", "null"], "description": "A team member's name or email, or 'me'. A first name will do when only one member has it. An empty string or null unassigns." },
        "people": { "type": ["array", "null"], "items": { "type": "string" }, "description": "Makes this work each person's own to do, like a yearly training: everyone named gets a part of this one work item, marks it done with mark_part, and the work item moves to Done when the last part is done. Always a list: names or emails of team members, 'me', or 'everyone' for the whole team as it is now, for example [\"everyone\"] or [\"me\", \"Uma\"] (people who join later are not added). In update_task this replaces the list (adding a person reopens finished work, and those who stay keep what they have done), and an empty list or null makes it ordinary work again. Not together with 'assignee': such work has no single assignee." },
        "labels": { "type": "array", "items": { "type": "string" }, "description": "Label names from list_boards. This replaces the current labels. A name the board does not have is an error unless create_labels is true." },
        "create_labels": { "type": "boolean", "description": "Create labels the board does not have yet instead of failing. Defaults to false." },
    });
    let label_list = |what: &str| json!({ "type": "array", "items": { "type": "string" }, "description": what });
    let label = json!({ "type": "string", "description": "The label's name." });
    let lane = json!({ "type": "string", "description": "The lane's name, or a status when only one lane has it." });
    let statuses = json!(["backlog", "todo", "doing", "done"]);
    let comment_id = json!({ "type": "integer", "minimum": 1, "maximum": 9_007_199_254_740_991_i64, "description": "The comment's id, from get_task or add_comment." });
    let removes = json!({ "readOnlyHint": false, "destructiveHint": true, "idempotentHint": true, "openWorldHint": false });
    let with = |extra: Value| {
        let mut properties = extra.as_object().cloned().unwrap_or_default();
        for (name, schema) in fields.as_object().cloned().unwrap_or_default() {
            properties.insert(name, schema);
        }
        Value::Object(properties)
    };
    let reads = json!({ "readOnlyHint": true, "openWorldHint": false });
    let adds = json!({ "readOnlyHint": false, "destructiveHint": false, "idempotentHint": false, "openWorldHint": false });
    let changes = json!({ "readOnlyHint": false, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false });

    json!([
        {
            "name": "list_boards",
            "title": "List teams and boards",
            "description": "Lists the user's teams with their members, and each team's boards with key, address, lanes, labels, and how many work items are in each status and overdue. Start here.",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false },
            "annotations": reads,
        },
        {
            "name": "list_tasks",
            "title": "List work items",
            "description": "Lists work items without descriptions, in board order, lane by lane. With 'board' it lists that board; without, every board the user can open, which answers questions like what is in progress everywhere (status 'doing') or what one person has. Use labels, assignees, priorities or types to match any of several values in one filter. Different filters add up. The result says how many matched in 'total'. When there are more than fit, it carries 'next_cursor': call again with the same filters and that value as 'cursor' for the next page, until 'next_cursor' is null.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "board": { "type": "string", "description": "Only this board (its key). Left out, every board is listed." },
                    "view": { "type": "string", "description": "Only what one of the board's saved views shows (its name, from list_boards). Needs 'board'. Other filters narrow it further." },
                    "team": { "type": "string", "description": "Only the boards of this team (its name), when no board is given." },
                    "status": { "type": "string", "enum": statuses, "description": "Only work items in lanes with this meaning, whatever the lanes are called." },
                    "overdue": { "type": "boolean", "description": "Only unfinished work items whose due date has passed." },
                    "blocked": { "type": "boolean", "description": "True lists only work items that an unfinished work item blocks (their 'blocked' is true). False lists only those that are not blocked." },
                    "due_before": { "type": "string", "description": "Only work items due before this date (YYYY-MM-DD)." },
                    "lane": { "type": "string", "description": "Only this lane (a lane name or a status)." },
                    "assignee": { "type": "string", "description": "Only this member's work: a name (a first name will do when only one member has it), an email, or 'me'. 'unassigned' lists the work nobody has." },
                    "label": { "type": "string", "description": "Only work items with this label." },
                    "priority": { "type": "string", "enum": ["none", "low", "medium", "high", "urgent"] },
                    "type": { "type": "string", "enum": TaskKind::ALL.map(TaskKind::as_str), "description": "Only work items of this type." },
                    "labels": label_list("Label names of the board."),
                    "assignees": label_list("Members by name or email, 'me', or 'unassigned'."),
                    "priorities": { "type": "array", "items": fields["priority"] },
                    "types": { "type": "array", "items": { "type": "string", "enum": TaskKind::ALL.map(TaskKind::as_str) } },
                    "for_each_person": { "type": "boolean", "description": "True keeps only work that is each person's own to do (it has 'people'), false only ordinary work." },
                    "parked": { "type": "boolean", "description": "True keeps only parked work, false only work that is not parked." },
                    "archived": { "type": "boolean", "description": "List the archive instead of the board." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 500, "description": "At most this many in one page. Defaults to 200." },
                    "cursor": { "type": "string", "description": "The 'next_cursor' of the previous page, to continue after it. Keep the other arguments the same." },
                },
                "additionalProperties": false,
            },
            "annotations": reads,
        },
        {
            "name": "my_tasks",
            "title": "List my open work",
            "description": "Lists the open work items that are the user's on every board, soonest due first: those assigned to them, and those that are each person's own to do where the user's part is still open ('people' in each says so).",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false },
            "annotations": reads,
        },
        {
            "name": "overdue_tasks",
            "title": "List overdue work",
            "description": "Lists unfinished work items whose due date has passed, on every board the user can open or on one board, oldest first, at most 500. Useful for a status review. list_tasks with 'overdue' true lists the same in pages.",
            "inputSchema": {
                "type": "object",
                "properties": { "board": { "type": "string", "description": "Only this board (its key)." } },
                "additionalProperties": false,
            },
            "annotations": reads,
        },
        {
            "name": "list_attention",
            "title": "List work that needs attention",
            "description": format!("Lists unfinished work that is likely to be forgotten, on every board the user can open, on one team's boards, or on one board. A work item is listed when it is overdue; when it is in To Do or in progress with nobody assigned ('unowned'); when it has gone quiet ('quiet': in progress with no change for {QUIET_DOING_DAYS} days, or in To Do for {QUIET_TODO_DAYS}); when unfinished work has blocked it for {BLOCKED_DAYS} days or more ('blocked'); when it is high or urgent, in To Do or in progress, with no due date ('undated'); or when it was parked and its day to look again has come, or it was parked with no such day {PARKED_DAYS} days ago ('parked'). Work in a backlog lane is listed only when it is overdue or parked too long. Parked work that is not due a look yet is left out of 'tasks' and 'count' and comes under 'parked' instead, soonest day first, each with what it waits for. Parking hides every rule but one: parked work that is overdue stays in 'tasks' with the one reason 'overdue' (its 'parked' field says until when), and is not under 'parked'. Each item says why under 'reasons' (all of its reasons, also when 'reason' narrows the list, and 'by_reason' counts them all), with 'days_without_change', 'days_blocked', and 'blocked_by' (the key of the work that has blocked it longest, null when that is on another team's board). The same list is the Team work page on the web. Useful for a weekly review, at most 500."),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team": { "type": "string", "description": "Only this team's boards (the team's name, from list_boards)." },
                    "board": { "type": "string", "description": "Only this board (its key)." },
                    "reason": { "type": "string", "enum": Reason::ALL.map(Reason::as_str), "description": "Only work listed for this reason." },
                },
                "additionalProperties": false,
            },
            "annotations": reads,
        },
        {
            "name": "get_task",
            "title": "Read a work item",
            "description": "Returns one work item with its description, comments (each with an id), and history of changes. A key from before the item moved to another board still finds it.",
            "inputSchema": { "type": "object", "properties": { "key": key }, "required": ["key"], "additionalProperties": false },
            "annotations": reads,
        },
        {
            "name": "search_tasks",
            "title": "Search work items",
            "description": "Finds work items by words in the title, the description, or a comment, or by key, on every board the user can open or on one board. Archived items are left out unless 'archived' is true.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "board": { "type": "string", "description": "Only search this board (its key)." },
                    "archived": { "type": "boolean", "description": "Also find archived work items. They come last, with 'archived' true." },
                },
                "required": ["query"],
                "additionalProperties": false,
            },
            "annotations": reads,
        },
        {
            "name": "create_task",
            "title": "Create a work item",
            "description": "Creates a work item on a board. Without a lane it goes to the board's To Do lane. With 'template' it starts from one of the board's templates (list_boards has their names): the title, description, type, priority and labels you leave out come from the template.",
            "inputSchema": {
                "type": "object",
                "properties": with(json!({
                    "board": board,
                    "template": { "type": "string", "description": "The name of a template of the board to start from. Then 'title' may be left out." },
                })),
                "required": ["board"],
                "additionalProperties": false,
            },
            "annotations": adds,
        },
        {
            "name": "update_task",
            "title": "Change or move a work item",
            "description": "Changes a work item. Only the fields you send change. Set 'lane' to move it, for example to 'In Progress' when work starts and 'Done' when it is finished.",
            "inputSchema": {
                "type": "object",
                "properties": with(json!({
                    "key": key,
                    "add_labels": label_list("Label names to put on the work item, keeping the ones it has. Use this instead of 'labels' to add one label."),
                    "remove_labels": label_list("Label names to take off the work item, keeping the rest."),
                    "add_people": label_list("Members to add to the people this work is for, keeping the ones it has: names, emails, 'me', or 'everyone'. Use this instead of 'people' to add one person."),
                    "remove_people": label_list("Members to take off the people this work is for, keeping the rest. Taking off the last one makes it ordinary work again."),
                    "parked": { "type": "boolean", "description": "True parks the work item: it waits on something outside the team, and list_attention leaves it out until the day in 'parked_until', unless it is overdue, which always shows. Sent without 'parked_until' it parks with no day (the web's Park button picks the day two weeks ahead; here you choose). False unparks it. Moving it to a Done lane unparks it too. Finished work and archived work cannot be parked; work that was parked when it was archived stays parked, and while it is archived it can only be unparked." },
                    "parked_until": { "type": ["string", "null"], "description": format!("The day to look at the parked work again, as YYYY-MM-DD, today or later. Null or an empty string means no day: it then counts as parked too long after {PARKED_DAYS} days. Send it with 'parked' true, or alone to change the day of work that is parked.") },
                    "waiting_for": { "type": "string", "description": "What the parked work waits for, in a line of up to 200 characters, like 'the vendor's quote'. Send it with 'parked' true, or alone to change it." },
                })),
                "required": ["key"],
                "additionalProperties": false,
            },
            "annotations": changes,
        },
        {
            "name": "add_comment",
            "title": "Comment on a work item",
            "description": "Adds a Markdown comment to a work item and returns the comment. '@Name' tells that teammate: it shows up under My work for them.",
            "inputSchema": {
                "type": "object",
                "properties": { "key": key, "text": { "type": "string", "description": "Markdown." } },
                "required": ["key", "text"],
                "additionalProperties": false,
            },
            "annotations": adds,
        },
        {
            "name": "edit_comment",
            "title": "Change a comment",
            "description": "Replaces the text of a comment the user wrote, by hand or through an agent. The comment is then marked as edited.",
            "inputSchema": {
                "type": "object",
                "properties": { "id": comment_id, "text": { "type": "string", "description": "Markdown." } },
                "required": ["id", "text"],
                "additionalProperties": false,
            },
            "annotations": changes,
        },
        {
            "name": "delete_comment",
            "title": "Delete a comment",
            "description": "Deletes a comment the user wrote. A team admin can delete anyone's. History keeps a line saying a comment was deleted.",
            "inputSchema": { "type": "object", "properties": { "id": comment_id }, "required": ["id"], "additionalProperties": false },
            "annotations": removes,
        },
        {
            "name": "list_mentions",
            "title": "List comments for me",
            "description": "Lists recent comments by other people that name the user with @, or that are on work assigned to the user, newest first. Covers the last 30 days.",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false },
            "annotations": reads,
        },
        {
            "name": "list_activity",
            "title": "List recent changes",
            "description": "Lists what changed lately, newest first: who created, moved, assigned, edited, commented on, archived, or deleted which work item. On every board the user can open, or on one board or one team's boards, and by everyone or by one person. With 'followed' true, only what other people (and their agents) changed on work items the user follows. Use 'since' to ask what changed after a moment, for example 'yesterday'. A comment's words are in 'text'. An imported board shows here as its work items being created by the import; the comments that came with it keep their own dates and are on the work items (get_task). When there are more changes than fit, the result carries 'next_cursor': call again with the same arguments and that value as 'cursor' for the older ones, until 'next_cursor' is null.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "board": { "type": "string", "description": "Only this board (its key)." },
                    "team": { "type": "string", "description": "Only the boards of this team (its name)." },
                    "person": { "type": "string", "description": "Only changes this member made: a name (a first name will do when only one teammate has it), an email, or 'me'. Changes their agents made count as theirs." },
                    "followed": { "type": "boolean", "description": "Only changes to work items the user follows (see follow_task)." },
                    "since": { "type": "string", "description": "Only changes on or after this date (YYYY-MM-DD), 'today', 'yesterday', or a moment (like 2026-01-31T09:00:00Z)." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 500, "description": "At most this many in one page. Defaults to 100." },
                    "cursor": { "type": "string", "description": "The 'next_cursor' of the previous page, to continue with older changes. Keep the other arguments the same." },
                },
                "additionalProperties": false,
            },
            "annotations": reads,
        },
        {
            "name": "move_task_to_board",
            "title": "Move a work item to another board",
            "description": "Moves a work item to another board the user can open. It gets a new key there and keeps its history, comments, and labels (by name); the old key still finds it. Only members of the destination team keep assignments or parts. Removing outstanding people can automatically move the item to Done. Set preview=true first to see who would be removed and whether it would finish, without making a change.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "key": key,
                    "board": board,
                    "preview": { "type": "boolean", "description": "Report the effect on shared assignments without moving the item." },
                    "lane": { "type": "string", "description": "The lane to land in. Left out, the lane of the same name or meaning." },
                },
                "required": ["key", "board"],
                "additionalProperties": false,
            },
            "annotations": changes,
        },
        {
            "name": "follow_task",
            "title": "Follow a work item",
            "description": "Makes the user follow a work item, or with 'follow' false stop. Changes other people make to followed work show up under My work in the web interface and in list_activity with 'followed' true.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "key": key,
                    "follow": { "type": "boolean", "description": "False stops following. Left out, the user follows." },
                },
                "required": ["key"],
                "additionalProperties": false,
            },
            "annotations": changes,
        },
        {
            "name": "link_tasks",
            "title": "Link two work items",
            "description": "Ties a work item to another one, on the same board or another the user can open: it blocks the other, is blocked by it, or relates to it. Both items show the link, and get_task lists it under 'links'.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "key": key,
                    "to": { "type": "string", "description": "The other work item's key, like WEB-7." },
                    "relation": { "type": "string", "enum": ["blocks", "blocked_by", "relates_to"], "description": "How 'key' stands to 'to'. Left out, relates_to." },
                },
                "required": ["key", "to"],
                "additionalProperties": false,
            },
            "annotations": changes,
        },
        {
            "name": "unlink_tasks",
            "title": "Remove the link between two work items",
            "description": "Removes every link between two work items. The items themselves are not changed.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "key": key,
                    "to": { "type": "string", "description": "The other work item's key." },
                },
                "required": ["key", "to"],
                "additionalProperties": false,
            },
            "annotations": changes,
        },
        {
            "name": "check_item",
            "title": "Tick a checklist item",
            "description": "Ticks, or with 'done' false unticks, one item of the checklist in a work item's description (the '- [ ]' lines), without rewriting the description. get_task lists the items with their numbers.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "key": key,
                    "item": { "type": ["string", "integer"], "description": "The item's number, counted from 1 at the top, or its text (part of it will do when only one item has it)." },
                    "done": { "type": "boolean", "description": "False unticks the item. Left out, it is ticked." },
                },
                "required": ["key", "item"],
                "additionalProperties": false,
            },
            "annotations": changes,
        },
        {
            "name": "mark_part",
            "title": "Mark a person's part done",
            "description": "For work that is each person's own to do (it has 'people'): marks the user's part of it done, or with 'done' false as still to do. With 'person' it marks someone else's part, which only an admin of the team may do. When the last part is done the work item moves to the board's Done lane if it has one. Moving it to Done with parts outstanding is refused. Undoing a part in Done moves the work back to To Do or the first open lane. The answer is the work item, whose 'people' says who is still to do theirs. Archived work cannot be marked; work with one assignee has no parts, so finish it by moving it to Done.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "key": key,
                    "done": { "type": "boolean", "description": "False marks the part as still to do. Left out, it is marked done." },
                    "person": { "type": "string", "description": "Whose part: a member's name or email. Left out, or 'me', it is the user's own." },
                },
                "required": ["key"],
                "additionalProperties": false,
            },
            "annotations": changes,
        },
        {
            "name": "archive_task",
            "title": "Archive a work item",
            "description": "Takes a work item off the board. Its history is kept and restore_task brings it back.",
            "inputSchema": { "type": "object", "properties": { "key": key }, "required": ["key"], "additionalProperties": false },
            "annotations": changes,
        },
        {
            "name": "restore_task",
            "title": "Restore an archived work item",
            "description": "Puts an archived work item back on the board.",
            "inputSchema": { "type": "object", "properties": { "key": key }, "required": ["key"], "additionalProperties": false },
            "annotations": changes,
        },
        {
            "name": "create_board",
            "title": "Create a board",
            "description": "Creates a board on one of the user's teams, with the lanes Backlog, To Do, In Progress, and Done.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team": { "type": "string", "description": "The team's name, from list_boards." },
                    "name": { "type": "string", "description": "The board's name, like 'Navigator Chat'." },
                    "key": { "type": "string", "description": "Two to six letters that prefix work item ids, like NC. Left out, one is picked from the name." },
                },
                "required": ["team", "name"],
                "additionalProperties": false,
            },
            "annotations": adds,
        },
        {
            "name": "rename_board",
            "title": "Rename a board",
            "description": "Gives a board a new name. Its key and the keys of its work items stay as they are.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "board": board,
                    "name": { "type": "string", "description": "The new name, up to 60 characters. No other board of the team may have it." },
                },
                "required": ["board", "name"],
                "additionalProperties": false,
            },
            "annotations": changes,
        },
        {
            "name": "save_view",
            "title": "Save filters as a view of a board",
            "description": "Saves filters under a name on a board, for everyone on its team: the web shows it in the Filter menu, and list_tasks takes it as 'view'. Give at least one filter. Several values of one filter show work that has any of them; different filters add up. A view of the same name is replaced.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "board": board,
                    "name": { "type": "string", "description": "The view's name, up to 40 characters, like 'Open bugs'." },
                    "labels": label_list("Label names of the board."),
                    "assignees": label_list("Members by name or email, 'me', or 'unassigned'."),
                    "priorities": { "type": "array", "items": fields["priority"] },
                    "types": { "type": "array", "items": { "type": "string", "enum": TaskKind::ALL.map(TaskKind::as_str) } },
                    "due": { "type": "string", "enum": ["overdue", "week", "none"], "description": "Overdue work, work due this week, or work with no due date." },
                    "blocked": { "type": "boolean", "description": "True keeps only work that an unfinished work item blocks." },
                    "parked": { "type": "boolean", "description": "True keeps parked work, false excludes it." },
                    "for_each_person": { "type": "boolean", "description": "True keeps work with individual parts, false excludes it." },
                },
                "required": ["board", "name"],
                "additionalProperties": false,
            },
            "annotations": changes,
        },
        {
            "name": "delete_view",
            "title": "Delete a saved view",
            "description": "Deletes a saved view of a board, for everyone on its team. No work item changes.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "board": board,
                    "name": { "type": "string", "description": "The view's name, from list_boards." },
                },
                "required": ["board", "name"],
                "additionalProperties": false,
            },
            "annotations": removes,
        },
        {
            "name": "save_template",
            "title": "Keep a work item as a template",
            "description": "Keeps a work item as a template of its board: its title, description (with any checklist), type, priority and labels. create_task with 'template' starts new work items from it. A template of the same name is replaced.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "key": key,
                    "name": { "type": "string", "description": "The template's name, up to 60 characters. Left out, it is named after the work item's title." },
                },
                "required": ["key"],
                "additionalProperties": false,
            },
            "annotations": changes,
        },
        {
            "name": "delete_template",
            "title": "Delete a template",
            "description": "Deletes a template of a board. Work items made from it stay as they are.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "board": board,
                    "name": { "type": "string", "description": "The template's name, from list_boards." },
                },
                "required": ["board", "name"],
                "additionalProperties": false,
            },
            "annotations": removes,
        },
        {
            "name": "create_lane",
            "title": "Add a lane to a board",
            "description": "Adds a lane (column) at the end of a board.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "board": board,
                    "name": { "type": "string", "description": "The lane's name, like 'In Review'." },
                    "status": { "type": "string", "enum": ["backlog", "todo", "doing", "done"], "description": "What being in this lane means for a work item." },
                },
                "required": ["board", "name", "status"],
                "additionalProperties": false,
            },
            "annotations": adds,
        },
        {
            "name": "update_lane",
            "title": "Rename, re-purpose, limit, or move a lane",
            "description": "Changes a lane of a board: its name, what being in it means, its limit (the most work items it should hold), or its place among the lanes. Only the fields you send change.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "board": board,
                    "lane": lane,
                    "name": { "type": "string", "description": "The new name." },
                    "status": { "type": "string", "enum": statuses, "description": "What being in this lane means for a work item." },
                    "position": { "type": "integer", "minimum": 1, "maximum": 50, "description": "Where to put the lane, counted from 1 on the left." },
                    "limit": { "type": ["integer", "null"], "minimum": 1, "maximum": 999, "description": "The most work items the lane should hold. More are not refused: the lane shows that it is over its limit. Null takes the limit off." },
                },
                "required": ["board", "lane"],
                "additionalProperties": false,
            },
            "annotations": changes,
        },
        {
            "name": "delete_lane",
            "title": "Delete a lane",
            "description": "Deletes a lane. Its work items are kept: they move to the nearest lane with the same status, or to the lane next to it when no other lane has that status. The result says where they went. A board keeps at least one lane.",
            "inputSchema": {
                "type": "object",
                "properties": { "board": board, "lane": lane },
                "required": ["board", "lane"],
                "additionalProperties": false,
            },
            "annotations": removes,
        },
        {
            "name": "create_label",
            "title": "Add a label to a board",
            "description": "Adds a label that the board's work items can carry.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "board": board,
                    "name": { "type": "string", "description": "The label's name, like 'security'." },
                    "color": { "type": "string", "description": "A color as #RRGGBB. Left out, one is picked." },
                },
                "required": ["board", "name"],
                "additionalProperties": false,
            },
            "annotations": adds,
        },
        {
            "name": "update_label",
            "title": "Rename or recolor a label",
            "description": "Changes a label's name or color. Work items that carry it keep it.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "board": board,
                    "label": label,
                    "name": { "type": "string", "description": "The new name." },
                    "color": { "type": "string", "description": "The new color as #RRGGBB." },
                },
                "required": ["board", "label"],
                "additionalProperties": false,
            },
            "annotations": changes,
        },
        {
            "name": "delete_label",
            "title": "Delete a label",
            "description": "Deletes a label and takes it off every work item that carries it. The work items stay.",
            "inputSchema": {
                "type": "object",
                "properties": { "board": board, "label": label },
                "required": ["board", "label"],
                "additionalProperties": false,
            },
            "annotations": removes,
        },
    ])
}

type ToolResult<T = Value> = std::result::Result<T, String>;

fn say(error: StoreError) -> String {
    match error {
        StoreError::NotFound(what) => format!("{what} not found."),
        StoreError::Invalid(message) => message,
        StoreError::Db(error) => format!("The database failed: {error}"),
    }
}

fn text<'a>(arguments: &'a Value, name: &str) -> Option<&'a str> {
    arguments.get(name).and_then(Value::as_str)
}

/// A member of one of the user's teams, by name, email, or 'me'. Part of a name will do
/// when it can only mean one of them.
fn teammate(store: &Store, user: &User, teams: &[crate::model::Team], wanted: &str) -> ToolResult<i64> {
    if wanted.eq_ignore_ascii_case("me") {
        return Ok(user.id);
    }
    let mut people: Vec<User> = Vec::new();
    for team in teams {
        for member in store.team_members(team.id).map_err(say)? {
            if !people.iter().any(|known| known.id == member.user.id) {
                people.push(member.user);
            }
        }
    }
    if let Some(exact) =
        people.iter().find(|person| person.name.eq_ignore_ascii_case(wanted) || person.email.eq_ignore_ascii_case(wanted))
    {
        return Ok(exact.id);
    }
    let lower = wanted.to_lowercase();
    let close: Vec<&User> = people
        .iter()
        .filter(|person| {
            let name = person.name.to_lowercase();
            name.starts_with(&lower) || name.split_whitespace().any(|word| word.starts_with(&lower))
        })
        .collect();
    let names = |list: &[&User]| list.iter().map(|person| person.name.as_str()).collect::<Vec<_>>().join(", ");
    match close.as_slice() {
        [person] => Ok(person.id),
        [] => Err(format!(
            "Nobody on your teams is called '{wanted}'. Your teammates are: {}.",
            names(&people.iter().collect::<Vec<_>>())
        )),
        several => Err(format!("'{wanted}' could be any of: {}. Give the full name or the email.", names(several))),
    }
}

/// The work items a work item is linked to. One on a board the user cannot open is
/// named only as that, so that "blocked" always has its reason.
fn links_json(store: &Store, user: &User, base: &str, task_id: i64) -> ToolResult<Value> {
    let mut links = Vec::new();
    for link in store.links(task_id).map_err(say)? {
        if !store.can_access(user.id, link.task.project_id).map_err(say)? {
            links.push(json!({
                "relation": link.relation.as_str(),
                "key": null,
                "note": "A work item on a board of a team the user is not on.",
            }));
            continue;
        }
        let project = store.project(link.task.project_id).map_err(say)?;
        let lane = store.lane(link.task.lane_id).map_err(say)?;
        links.push(json!({
            "relation": link.relation.as_str(),
            "key": link.task.key(),
            "title": link.task.title,
            "status": lane.kind.as_str(),
            "archived": link.task.archived_at.is_some(),
            "url": format!("{base}{}?task={}", project.url(), link.task.key()),
        }));
    }
    Ok(Value::Array(links))
}

/// A description's checklist, numbered from 1 as check_item counts it.
fn checklist_json(notes: &str) -> Value {
    let items: Vec<Value> = crate::store::checklist_items(notes)
        .into_iter()
        .enumerate()
        .map(|(index, (done, text))| json!({ "item": index + 1, "done": done, "text": text }))
        .collect();
    Value::Array(items)
}

/// The place a listing continues from: the `next_cursor` an earlier page handed out.
fn cursor(arguments: &Value) -> ToolResult<Option<i64>> {
    let given = match arguments.get("cursor") {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::String(cursor)) if cursor.trim().is_empty() => return Ok(None),
        Some(Value::String(cursor)) => cursor.trim().parse::<i64>().ok(),
        Some(other) => other.as_i64(),
    };
    given
        .filter(|at| *at >= 0)
        .map(Some)
        .ok_or_else(|| "'cursor' must be the 'next_cursor' value of the previous page, unchanged.".to_owned())
}

fn required<'a>(arguments: &'a Value, name: &str) -> ToolResult<&'a str> {
    text(arguments, name)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| format!("'{name}' is required."))
}

/// A lane with how many work items it holds. One over its limit holds more than it should.
fn lane_json(lane: &Lane, held: &[Task]) -> Value {
    let count = held.iter().filter(|task| task.lane_id == lane.id).count();
    json!({
        "name": lane.name,
        "status": lane.kind.as_str(),
        "work_items": count,
        "limit": lane.limit,
        "over_limit": lane.limit.is_some_and(|limit| count as i64 > limit),
    })
}

/// What a tool needs to know about one board to translate names to ids and back.
struct Scope {
    project: Project,
    lanes: Vec<Lane>,
    labels: Vec<Label>,
    users: Vec<User>,
    /// People who left the team and still have a part they did on this board's work.
    gone: Vec<User>,
    /// The name of the team the board belongs to.
    team: String,
    /// The work items here that something unfinished blocks.
    blocked: Vec<i64>,
    /// The caller, whom "me" stands for.
    me: i64,
    /// The address of this server, to give each work item a link.
    base: String,
}

impl Scope {
    fn load(store: &Store, user: &User, base: &str, project: Project) -> ToolResult<Self> {
        Ok(Self {
            me: user.id,
            base: base.to_owned(),
            team: store.team(project.team_id).map_err(say)?.name,
            blocked: store.blocked_ids(project.id).map_err(say)?,
            lanes: store.lanes(project.id).map_err(say)?,
            labels: store.labels(project.id).map_err(say)?,
            gone: store.people_gone(project.id).map_err(say)?,
            users: store
                .team_members(project.team_id)
                .map_err(say)?
                .into_iter()
                .map(|member| member.user)
                .collect(),
            project,
        })
    }

    /// A board the user can open. One on another team reads as missing.
    fn by_key(store: &Store, user: &User, base: &str, key: &str) -> ToolResult<Self> {
        let missing = || format!("There is no board with the key '{key}'. Call list_boards to see the keys.");
        let project = store
            .project_by_key(&key.trim().to_ascii_uppercase())
            .map_err(|_| missing())?;
        if !store.can_access(user.id, project.id).map_err(say)? {
            return Err(missing());
        }
        Self::load(store, user, base, project)
    }

    fn for_task(store: &Store, user: &User, base: &str, key: &str) -> ToolResult<(Self, Task)> {
        let missing = || format!("There is no work item '{key}'. Keys look like WEB-12; search_tasks finds them by title.");
        let key = key.trim().to_ascii_uppercase();
        let task = if key.contains('-') {
            store.task_by_key(&key)
        } else {
            let compact: String = key.split_whitespace().collect();
            store.compact_task(user.id, &compact)
        }
        .map_err(|error| match error {
            StoreError::Invalid(message) => message,
            _ => missing(),
        })?;
        if !store.can_access(user.id, task.project_id).map_err(say)? {
            return Err(missing());
        }
        let project = store.project(task.project_id).map_err(say)?;
        Ok((Self::load(store, user, base, project)?, task))
    }

    /// The same board, loaded again after a change to its lanes, its labels or
    /// what blocks its work items.
    fn again(self, store: &Store) -> ToolResult<Self> {
        Ok(Self {
            lanes: store.lanes(self.project.id).map_err(say)?,
            labels: store.labels(self.project.id).map_err(say)?,
            blocked: store.blocked_ids(self.project.id).map_err(say)?,
            ..self
        })
    }

    fn lane(&self, name: &str) -> ToolResult<&Lane> {
        let wanted = name.trim();
        self.lanes
            .iter()
            .find(|lane| lane.name.eq_ignore_ascii_case(wanted))
            .or_else(|| {
                // Also accept the kind of lane, like "done".
                let kind = LaneKind::parse(&wanted.to_ascii_lowercase())?;
                self.lanes.iter().find(|lane| lane.kind == kind)
            })
            .ok_or_else(|| {
                let names: Vec<&str> = self.lanes.iter().map(|lane| lane.name.as_str()).collect();
                format!("There is no lane '{name}' in {}. Its lanes are: {}.", self.project.key, names.join(", "))
            })
    }

    fn member(&self, name: &str) -> ToolResult<&User> {
        let wanted = name.trim();
        let exact = self.users.iter().find(|user| {
            (wanted.eq_ignore_ascii_case("me") && user.id == self.me)
                || user.name.eq_ignore_ascii_case(wanted)
                || user.email.eq_ignore_ascii_case(wanted)
        });
        if let Some(user) = exact {
            return Ok(user);
        }
        // Part of a name will do when it can only mean one member: "Priya" for "Priya Nair".
        let lower = wanted.to_lowercase();
        let close: Vec<&User> = self
            .users
            .iter()
            .filter(|user| {
                let name = user.name.to_lowercase();
                !lower.is_empty()
                    && (name.split_whitespace().any(|word| word.starts_with(&lower))
                        || name.starts_with(&lower)
                        || user.email.to_lowercase().split('@').next().is_some_and(|local| local == lower))
            })
            .collect();
        match close.as_slice() {
            [user] => return Ok(user),
            [] => {}
            several => {
                let names: Vec<&str> = several.iter().map(|user| user.name.as_str()).collect();
                return Err(format!(
                    "'{name}' could be any of: {}. Give the full name or the email.",
                    names.join(", ")
                ));
            }
        }
        let names: Vec<&str> = self.users.iter().map(|user| user.name.as_str()).collect();
        Err(format!(
            "There is no member '{name}' on the team of {}. Its members are: {}.",
            self.project.key,
            names.join(", ")
        ))
    }

    fn label(&self, name: &str) -> ToolResult<&Label> {
        self.labels.iter().find(|label| label.name.eq_ignore_ascii_case(name.trim())).ok_or_else(|| {
            let names: Vec<&str> = self.labels.iter().map(|label| label.name.as_str()).collect();
            if names.is_empty() {
                format!("There is no label '{name}' in {}. It has no labels yet.", self.project.key)
            } else {
                format!("There is no label '{name}' in {}. Its labels are: {}.", self.project.key, names.join(", "))
            }
        })
    }

    /// The ids of the named labels. A name the board does not have is an error unless
    /// `create` says to add it.
    fn label_ids(&self, store: &Store, names: &Value, create: bool) -> ToolResult<Vec<i64>> {
        let names = names.as_array().ok_or("'labels' must be a list of label names.")?;
        names
            .iter()
            .filter_map(Value::as_str)
            .filter(|name| !name.trim().is_empty())
            .map(|name| match self.label(name) {
                Ok(label) => Ok(label.id),
                Err(_) if create => Ok(store.ensure_label(self.project.id, name).map_err(say)?.id),
                Err(message) => Err(format!(
                    "{message} Send create_labels: true to create it, or call create_label first."
                )),
            })
            .collect()
    }

    /// The lanes with how much each holds, as list_boards gives them.
    fn lanes_json(&self, store: &Store) -> ToolResult<Vec<Value>> {
        let held = store.tasks(self.project.id, false).map_err(say)?;
        Ok(self.lanes.iter().map(|lane| lane_json(lane, &held)).collect())
    }

    /// A template of this board by its name.
    fn template(&self, store: &Store, wanted: &str) -> ToolResult<Template> {
        let templates = store.templates(self.project.id).map_err(say)?;
        let names: Vec<String> = templates.iter().map(|template| format!("'{}'", template.name)).collect();
        templates.into_iter().find(|template| template.name.eq_ignore_ascii_case(wanted)).ok_or_else(|| {
            if names.is_empty() {
                format!("{} has no templates. save_template keeps a work item as one.", self.project.key)
            } else {
                format!("{} has no template named '{wanted}'. Its templates are: {}.", self.project.key, names.join(", "))
            }
        })
    }

    fn template_json(&self, template: &Template) -> Value {
        json!({
            "name": template.name,
            "title": template.title,
            "description": template.notes,
            "type": template.kind.as_str(),
            "priority": template.priority.as_str(),
            "labels": self
                .labels
                .iter()
                .filter(|label| template.label_ids.contains(&label.id))
                .map(|label| label.name.as_str())
                .collect::<Vec<_>>(),
        })
    }

    fn labels_json(&self) -> Vec<Value> {
        self.labels.iter().map(|label| json!({ "name": label.name, "color": label.color })).collect()
    }

    /// Shared filters for saved views and multi-value list requests.
    fn view_filters(&self, arguments: &Value, across: bool) -> ToolResult<Selection> {
        let list = |field: &str| -> Vec<&str> {
            arguments
                .get(field)
                .and_then(Value::as_array)
                .map(|items| items.iter().filter_map(Value::as_str).map(str::trim).filter(|item| !item.is_empty()).collect())
                .unwrap_or_default()
        };
        // Across boards a requested name may exist only on another team. Match any
        // local name, but never turn an entirely missing set into an unfiltered board.
        let resolve = |field: &str, lookup: &dyn Fn(&str) -> ToolResult<i64>| -> ToolResult<Vec<i64>> {
            let mut ids = Vec::new();
            let mut missing = None;
            for value in list(field) {
                match lookup(value) {
                    Ok(id) => ids.push(id),
                    Err(message) if across => missing = Some(message),
                    Err(message) => return Err(message),
                }
            }
            if ids.is_empty() && let Some(message) = missing {
                return Err(message);
            }
            ids.sort_unstable();
            ids.dedup();
            Ok(ids)
        };
        let mut selection = Selection {
            labels: resolve("labels", &|name| Ok(self.label(name)?.id))?,
            people: resolve("assignees", &|name| {
                let nobody = ["unassigned", "nobody", "none"].contains(&name.to_ascii_lowercase().as_str());
                Ok(if nobody { UNASSIGNED } else { self.member(name)?.id })
            })?,
            ..Selection::default()
        };
        let mut priorities = Vec::new();
        for word in list("priorities") {
            let priority = Priority::parse(&word.to_ascii_lowercase())
                .ok_or("'priorities' holds any of: none, low, medium, high, urgent.")?;
            priorities.push(priority.as_str());
        }
        selection.priority = priorities.join(",");
        let mut kinds = Vec::new();
        for word in list("types") {
            let kind = TaskKind::parse(&word.to_ascii_lowercase())
                .ok_or_else(|| format!("'types' holds any of: {}.", TaskKind::words()))?;
            kinds.push(kind.as_str());
        }
        selection.kind = kinds.join(",");
        selection.due = text(arguments, "due").map(|due| due.trim().to_ascii_lowercase()).unwrap_or_default();
        selection.parked = arguments.get("parked").and_then(Value::as_bool);
        selection.for_each_person = arguments.get("for_each_person").and_then(Value::as_bool);
        selection.blocked = arguments.get("blocked").and_then(Value::as_bool) == Some(true);
        Ok(selection)
    }

    /// The board's work items that pass the filters of `list_tasks`, in board order.
    fn filtered(&self, store: &Store, arguments: &Value, archived: bool, across: bool) -> ToolResult<Vec<Task>> {
        let selection = self.view_filters(arguments, across)?;
        let mut tasks = store.tasks(self.project.id, archived).map_err(say)?;
        tasks.retain(|task| selection.admits(task));
        let given = |name: &str| text(arguments, name).map(str::trim).filter(|value| !value.is_empty());
        if let Some(lane) = given("lane") {
            let lane_id = self.lane(lane)?.id;
            tasks.retain(|task| task.lane_id == lane_id);
        }
        // An empty name, or "unassigned", asks for the work nobody has.
        match text(arguments, "assignee").map(str::trim) {
            Some(name) if name.is_empty() || ["unassigned", "nobody", "none"].contains(&name.to_ascii_lowercase().as_str()) => {
                tasks.retain(Task::unowned);
            }
            Some(name) => {
                let user_id = self.member(name)?.id;
                tasks.retain(|task| task.is_for(user_id));
            }
            None => {}
        }
        if let Some(name) = given("label") {
            let label_id = self.label(name)?.id;
            tasks.retain(|task| task.label_ids.contains(&label_id));
        }
        let kind_of = |task: &Task| self.lanes.iter().find(|lane| lane.id == task.lane_id).map(|lane| lane.kind);
        if let Some(status) = given("status") {
            let kind = LaneKind::parse(&status.to_ascii_lowercase())
                .ok_or("'status' is one of: backlog, todo, doing, done.")?;
            tasks.retain(|task| kind_of(task) == Some(kind));
        }
        if let Some(priority) = given("priority") {
            let priority = Priority::parse(&priority.to_ascii_lowercase())
                .ok_or("'priority' is one of: none, low, medium, high, urgent.")?;
            tasks.retain(|task| task.priority == priority);
        }
        if let Some(kind) = given("type") {
            let kind = TaskKind::parse(&kind.to_ascii_lowercase())
                .ok_or_else(|| format!("'type' is one of: {}.", TaskKind::words()))?;
            tasks.retain(|task| task.kind == kind);
        }
        if let Some(wanted) = arguments.get("blocked").and_then(Value::as_bool) {
            tasks.retain(|task| {
                let blocked = self.blocked.contains(&task.id) && kind_of(task) != Some(LaneKind::Done);
                blocked == wanted
            });
        }
        if arguments.get("overdue").and_then(Value::as_bool) == Some(true) {
            let today = format::today().to_string();
            tasks.retain(|task| {
                kind_of(task) != Some(LaneKind::Done) && task.due.as_deref().is_some_and(|due| due < today.as_str())
            });
        }
        if let Some(before) = given("due_before") {
            if before.parse::<jiff::civil::Date>().is_err() {
                return Err("'due_before' is a date as YYYY-MM-DD.".to_owned());
            }
            tasks.retain(|task| task.due.as_deref().is_some_and(|due| due < before));
        }
        if !archived {
            // Board order: lane by lane, top to bottom.
            let lane_index = |task: &Task| self.lanes.iter().position(|lane| lane.id == task.lane_id);
            tasks.sort_by_key(lane_index);
        }
        Ok(tasks)
    }

    /// The ids of the members a list of names stands for. `everyone` is the whole team.
    fn people_ids(&self, names: &[Value], what: &str) -> ToolResult<Vec<i64>> {
        let mut ids = Vec::new();
        for name in names {
            let name = name.as_str().ok_or_else(|| format!("'{what}' is a list of member names."))?.trim();
            if name.is_empty() {
                return Err(format!("A name in '{what}' is empty. Send member names, 'me' or 'everyone'; an empty list means nobody."));
            }
            if ["everyone", "everybody", "all", "team"].contains(&name.to_ascii_lowercase().as_str()) {
                ids.extend(self.users.iter().map(|user| user.id));
            } else if what == "remove_people"
                && let Some(left) = self.gone.iter().find(|user| user.name.eq_ignore_ascii_case(name) || user.email.eq_ignore_ascii_case(name))
            {
                // Someone who left the team can still be taken off the list.
                ids.push(left.id);
            } else {
                ids.push(self.member(name)?.id);
            }
        }
        ids.sort_unstable();
        ids.dedup();
        Ok(ids)
    }

    /// Who work that is each person's own is for, and who has done their part: those
    /// still to do theirs first, then by name.
    fn people(&self, task: &Task) -> Value {
        let on_team = |id: i64| self.users.iter().any(|user| user.id == id);
        let name = |id: i64| self.users.iter().chain(&self.gone).find(|user| user.id == id).map(|user| user.name.as_str());
        let mut parts: Vec<_> = task.parts.iter().map(|part| (part, name(part.user_id).unwrap_or("A former member"))).collect();
        parts.sort_by_key(|(part, name)| (part.done_at.is_some(), name.to_lowercase()));
        let to_do: Vec<&str> = parts.iter().filter(|(part, _)| part.done_at.is_none()).map(|(_, name)| *name).collect();
        json!({
            "done": task.parts_done(),
            "of": task.parts.len(),
            "still_to_do": to_do,
            "mine": task.parts.iter().find(|part| part.user_id == self.me).map(|part| if part.done_at.is_some() { "done" } else { "to_do" }),
            "parts": parts.iter().map(|(part, name)| {
                let mut entry = json!({
                    "person": name,
                    "done": part.done_at.is_some(),
                    "done_at": part.done_at.map(format::iso),
                });
                // Someone who left the team keeps the part they did.
                if !on_team(part.user_id) {
                    entry["left_the_team"] = json!(true);
                }
                entry
            }).collect::<Vec<_>>(),
        })
    }

    fn task(&self, task: &Task) -> Value {
        let lane = self.lanes.iter().find(|lane| lane.id == task.lane_id);
        let assignee = task.assignee_id.and_then(|id| self.users.iter().find(|user| user.id == id));
        let labels: Vec<&str> = self
            .labels
            .iter()
            .filter(|label| task.label_ids.contains(&label.id))
            .map(|label| label.name.as_str())
            .collect();
        json!({
            "key": task.key(),
            "board": self.project.key,
            "team": self.team,
            "url": format!("{}{}?task={}", self.base, self.project.url(), task.key()),
            "title": task.title,
            "description": task.notes,
            "lane": lane.map(|lane| lane.name.as_str()),
            "status": lane.map(|lane| lane.kind.as_str()),
            "priority": task.priority.as_str(),
            "type": task.kind.as_str(),
            "due": task.due,
            "assignee": assignee.map(|user| user.name.as_str()),
            "people": task.shared().then(|| self.people(task)),
            "labels": labels,
            "comments": task.comment_count,
            "blocked": self.blocked.contains(&task.id) && lane.is_some_and(|lane| lane.kind != LaneKind::Done),
            "archived": task.archived_at.is_some(),
            "parked": task.parked.as_ref().map(|parked| json!({
                "since": format::iso(parked.at),
                "until": parked.until,
                "waiting_for": parked.note,
                "look_again": parked.over(&format::today().to_string(), now()),
            })),
            "created": format::iso(task.created_at),
            "updated": format::iso(task.updated_at),
        })
    }
}

/// Reads the fields `create_task` and `update_task` share into a patch.
fn patch(store: &Store, scope: &Scope, arguments: &Value) -> ToolResult<TaskPatch> {
    let mut patch = TaskPatch::default();
    if let Some(title) = text(arguments, "title") {
        patch.title = Some(title.to_owned());
    }
    if let Some(description) = text(arguments, "description") {
        patch.notes = Some(description.to_owned());
    }
    if let Some(lane) = text(arguments, "lane") {
        patch.lane_id = Some(scope.lane(lane)?.id);
    }
    if let Some(priority) = text(arguments, "priority") {
        patch.priority = Some(
            Priority::parse(&priority.to_ascii_lowercase())
                .ok_or("'priority' is one of: none, low, medium, high, urgent.")?,
        );
    }
    if let Some(kind) = text(arguments, "type") {
        patch.kind = Some(
            TaskKind::parse(&kind.to_ascii_lowercase())
                .ok_or_else(|| format!("'type' is one of: {}.", TaskKind::words()))?,
        );
    }
    match arguments.get("due") {
        Some(Value::Null) => patch.due = Some(None),
        Some(Value::String(due)) => patch.due = Some((!due.trim().is_empty()).then(|| due.trim().to_owned())),
        _ => {}
    }
    match arguments.get("assignee") {
        Some(Value::Null) => patch.assignee_id = Some(None),
        Some(Value::String(name)) if name.trim().is_empty() => patch.assignee_id = Some(None),
        Some(Value::String(name)) => patch.assignee_id = Some(Some(scope.member(name)?.id)),
        _ => {}
    }
    match arguments.get("people") {
        Some(Value::Null) => patch.people = Some(Vec::new()),
        Some(Value::Array(names)) => patch.people = Some(scope.people_ids(names, "people")?),
        _ => {}
    }
    if patch.people.as_ref().is_some_and(|people| !people.is_empty()) && patch.assignee_id.is_some_and(|assignee| assignee.is_some()) {
        return Err("Send either 'assignee' for one person's work or 'people' for each person's, not both.".to_owned());
    }
    if let Some(labels) = arguments.get("labels").filter(|labels| !labels.is_null()) {
        let create = arguments.get("create_labels").and_then(Value::as_bool).unwrap_or(false);
        patch.label_ids = Some(scope.label_ids(store, labels, create)?);
    }
    Ok(patch)
}

/// The board a tool was pointed at. `project` is what the argument used to be called.
fn board_key(arguments: &Value) -> ToolResult<&str> {
    text(arguments, "board")
        .or_else(|| text(arguments, "project"))
        .map(str::trim)
        .filter(|key| !key.is_empty())
        .ok_or_else(|| "'board' is required: a board key from list_boards, like WEB.".to_owned())
}

/// Lists work items from several boards, each described by its own board.
fn across(store: &Store, user: &User, base: &str, tasks: Vec<Task>) -> ToolResult<Vec<Value>> {
    let mut scopes: Vec<Scope> = Vec::new();
    let mut items = Vec::new();
    for task in tasks {
        if !scopes.iter().any(|scope| scope.project.id == task.project_id) {
            let project = store.project(task.project_id).map_err(say)?;
            scopes.push(Scope::load(store, user, base, project)?);
        }
        if let Some(scope) = scopes.iter().find(|scope| scope.project.id == task.project_id) {
            let mut item = scope.task(&task);
            if let Some(item) = item.as_object_mut() {
                item.remove("description");
            }
            items.push(item);
        }
    }
    Ok(items)
}

fn call(store: &Store, user: &User, base: &str, name: &str, arguments: &Value) -> ToolResult {
    let actor = Actor::agent(user.id);
    let name = OLD_NAMES.iter().find(|(old, _)| *old == name).map_or(name, |(_, new)| *new);
    match name {
        "list_boards" => {
            let projects = store.projects_for(user.id).map_err(say)?;
            let stats = store.board_stats(user.id).map_err(say)?;
            let mut teams = Vec::new();
            for team in store.teams_for(user.id).map_err(say)? {
                let members = store.team_members(team.id).map_err(say)?;
                let mut boards = Vec::new();
                for project in projects.iter().filter(|project| project.team_id == team.id) {
                    let lanes = store.lanes(project.id).map_err(say)?;
                    let labels = store.labels(project.id).map_err(say)?;
                    let held = store.tasks(project.id, false).map_err(say)?;
                    let views = store.views(project.id).map_err(say)?;
                    let templates = store.templates(project.id).map_err(say)?;
                    let counts = stats
                        .iter()
                        .find(|(id, _)| *id == project.id)
                        .map(|(_, counts)| *counts)
                        .unwrap_or_default();
                    boards.push(json!({
                        "key": project.key,
                        "name": project.name,
                        "url": format!("{base}{}", project.url()),
                        "lanes": lanes.iter().map(|lane| lane_json(lane, &held)).collect::<Vec<_>>(),
                        "labels": labels.iter().map(|label| label.name.as_str()).collect::<Vec<_>>(),
                        "label_colors": labels.iter().map(|label| (&label.name, &label.color)).collect::<std::collections::BTreeMap<_, _>>(),
                        "views": views.iter().map(|view| json!({
                            "name": view.name,
                            "url": format!("{base}{}?{}", project.url(), view.query),
                        })).collect::<Vec<_>>(),
                        "templates": templates.iter().map(|template| json!({
                            "name": template.name,
                            "title": template.title,
                            "type": template.kind.as_str(),
                            "priority": template.priority.as_str(),
                        })).collect::<Vec<_>>(),
                        "work_items": {
                            "backlog": counts.backlog,
                            "todo": counts.todo,
                            "doing": counts.doing,
                            "done": counts.done,
                            "overdue": counts.overdue,
                        },
                    }));
                }
                teams.push(json!({
                    "team": team.name,
                    "url": format!("{base}{}", team.url()),
                    "members": members.iter().map(|member| json!({
                        "name": member.user.name,
                        "email": member.user.email,
                        "admin": member.admin,
                    })).collect::<Vec<_>>(),
                    "boards": boards,
                }));
            }
            Ok(json!({ "you": { "name": user.name, "email": user.email }, "teams": teams }))
        }
        "list_tasks" => {
            for (one, many) in [("label", "labels"), ("assignee", "assignees"), ("priority", "priorities"), ("type", "types")] {
                if arguments.get(one).is_some() && arguments.get(many).is_some() {
                    return Err(format!("Use either '{one}' or '{many}'. Put all values in '{many}' to match any of them."));
                }
            }
            // A filter that is wrong in itself is said so before any board is looked at.
            if let Some(before) = text(arguments, "due_before").map(str::trim).filter(|date| !date.is_empty())
                && before.parse::<jiff::civil::Date>().is_err()
            {
                return Err(format!("'due_before' must be a date as YYYY-MM-DD, like 2026-01-31. Got '{before}'."));
            }
            let archived = arguments.get("archived").and_then(Value::as_bool).unwrap_or(false);
            let limit = arguments.get("limit").and_then(Value::as_u64).map_or(200, |limit| limit.clamp(1, 500)) as usize;
            let after = cursor(arguments)?.unwrap_or(0) as usize;
            // The cursor of the page after this one, or null on the last page.
            let next = |shown: usize, total: usize| (after + shown < total).then(|| (after + shown).to_string());
            let board = text(arguments, "board")
                .or_else(|| text(arguments, "project"))
                .map(str::trim)
                .filter(|key| !key.is_empty());
            // Leave descriptions out of lists to keep them short. get_task has them.
            let short = |scope: &Scope, task: &Task| {
                let mut item = scope.task(task);
                if let Some(item) = item.as_object_mut() {
                    item.remove("description");
                }
                item
            };
            let view = text(arguments, "view").map(str::trim).filter(|view| !view.is_empty());
            if view.is_some() && board.is_none() {
                return Err("'view' needs 'board': a saved view belongs to one board.".to_owned());
            }
            if let Some(key) = board {
                let scope = Scope::by_key(store, user, base, key)?;
                let mut tasks = scope.filtered(store, arguments, archived, false)?;
                if let Some(wanted) = view {
                    let views = store.views(scope.project.id).map_err(say)?;
                    let view = views.iter().find(|view| view.name.eq_ignore_ascii_case(wanted)).ok_or_else(|| {
                        let names: Vec<&str> = views.iter().map(|view| view.name.as_str()).collect();
                        if names.is_empty() {
                            format!("{} has no saved views.", scope.project.key)
                        } else {
                            format!("{} has no view named '{wanted}'. Its views are: {}.", scope.project.key, names.join(", "))
                        }
                    })?;
                    let selection = Selection::from_query(&view.query);
                    let unfinished = |task: &Task| {
                        scope.lanes.iter().any(|lane| lane.id == task.lane_id && lane.kind != LaneKind::Done)
                    };
                    tasks.retain(|task| {
                        selection.admits(task)
                            && (!selection.blocked || (scope.blocked.contains(&task.id) && unfinished(task)))
                    });
                }
                let items: Vec<Value> = tasks.iter().skip(after).take(limit).map(|task| short(&scope, task)).collect();
                return Ok(json!({
                    "board": scope.project.key,
                    "name": scope.project.name,
                    "count": items.len(),
                    "total": tasks.len(),
                    "next_cursor": next(items.len(), tasks.len()),
                    "tasks": items,
                }));
            }
            // Every board. One that lacks the lane, label, or member asked for has nothing
            // to list, and when none has it the name is probably wrong.
            let mut projects = store.projects_for(user.id).map_err(say)?;
            if let Some(wanted) = text(arguments, "team").map(str::trim).filter(|team| !team.is_empty()) {
                let teams = store.teams_for(user.id).map_err(say)?;
                let team = teams
                    .iter()
                    .find(|team| team.name.eq_ignore_ascii_case(wanted) || team.slug.eq_ignore_ascii_case(wanted))
                    .ok_or_else(|| {
                        let names: Vec<&str> = teams.iter().map(|team| team.name.as_str()).collect();
                        format!("You are not on a team named '{wanted}'. Your teams are: {}.", names.join(", "))
                    })?;
                projects.retain(|project| project.team_id == team.id);
            }
            let boards = projects.len();
            let mut items = Vec::new();
            let mut total = 0;
            let mut skip = after;
            let mut matched = boards == 0;
            let mut problem = None;
            for project in projects {
                let scope = Scope::load(store, user, base, project)?;
                match scope.filtered(store, arguments, archived, true) {
                    Ok(tasks) => {
                        matched = true;
                        total += tasks.len();
                        let room = limit.saturating_sub(items.len());
                        items.extend(tasks.iter().skip(skip).take(room).map(|task| short(&scope, task)));
                        skip = skip.saturating_sub(tasks.len());
                    }
                    Err(message) => problem = problem.or(Some(message)),
                }
            }
            if let (false, Some(message)) = (matched, problem) {
                return Err(format!(
                    "None of your {boards} boards has the lane, label, or member you asked for. For example: {message}"
                ));
            }
            Ok(json!({
                "boards": boards,
                "count": items.len(),
                "total": total,
                "next_cursor": next(items.len(), total),
                "tasks": items,
            }))
        }
        "my_tasks" => {
            let items = across(store, user, base, store.assigned_to(user.id).map_err(say)?)?;
            Ok(json!({ "count": items.len(), "tasks": items }))
        }
        "overdue_tasks" => {
            let board = text(arguments, "board").or_else(|| text(arguments, "project"));
            let only = match board.filter(|key| !key.trim().is_empty()) {
                Some(key) => Some(Scope::by_key(store, user, base, key)?.project.id),
                None => None,
            };
            let tasks = store.overdue(user.id, None, only, 500).map_err(say)?;
            let items = across(store, user, base, tasks)?;
            Ok(json!({ "today": format::today().to_string(), "count": items.len(), "tasks": items }))
        }
        "list_attention" => {
            let board = text(arguments, "board").or_else(|| text(arguments, "project"));
            if board.is_some_and(|key| key.trim().is_empty()) {
                return Err("'board' must not be empty. Leave it out for every board you can open.".into());
            }
            if text(arguments, "team").is_some_and(|team| team.trim().is_empty()) {
                return Err("'team' must not be empty. Leave it out for all your teams.".into());
            }
            let only_board = match board {
                Some(key) => Some(Scope::by_key(store, user, base, key)?.project),
                None => None,
            };
            let only_team = match text(arguments, "team").map(str::trim).filter(|team| !team.is_empty()) {
                Some(wanted) => {
                    let teams = store.teams_for(user.id).map_err(say)?;
                    let team = teams
                        .iter()
                        .find(|team| team.name.eq_ignore_ascii_case(wanted) || team.slug.eq_ignore_ascii_case(wanted))
                        .ok_or_else(|| {
                            let names: Vec<&str> = teams.iter().map(|team| team.name.as_str()).collect();
                            format!("You are not on a team named '{wanted}'. Your teams are: {}.", names.join(", "))
                        })?;
                    if let Some(board) = only_board.as_ref().filter(|board| board.team_id != team.id) {
                        return Err(format!(
                            "The board {} is not one of the team {}'s boards. Leave out 'team', or name a board of that team.",
                            board.key, team.name
                        ));
                    }
                    Some(team.id)
                }
                None => None,
            };
            let only_board = only_board.map(|board| board.id);
            let only_reason = match text(arguments, "reason").map(str::trim).filter(|reason| !reason.is_empty()) {
                Some(word) => Some(
                    Reason::parse(&word.to_ascii_lowercase())
                        .ok_or_else(|| format!("'reason' is one of: {}.", Reason::ALL.map(Reason::as_str).join(", ")))?,
                ),
                None => None,
            };
            let today = format::today().to_string();
            let moment = now();
            let mut tasks = Vec::new();
            let mut facts = Vec::new();
            let mut counts = [0usize; Reason::ALL.len()];
            let mut parked = Vec::new();
            for work in store.open_work(user.id, only_team).map_err(say)? {
                let reasons = work.reasons(&today, moment);
                // Parked work that is overdue has that one reason, and stays in the list.
                if only_board.is_none_or(|board| board == work.task.project_id)
                    && reasons.is_empty()
                    && work.task.parked.is_some()
                {
                    parked.push(work.task);
                    continue;
                }
                let wanted = only_board.is_none_or(|board| board == work.task.project_id)
                    && only_reason.map_or(!reasons.is_empty(), |reason| reasons.contains(&reason));
                if !wanted || tasks.len() >= 500 {
                    continue;
                }
                for reason in &reasons {
                    if let Some(at) = Reason::ALL.iter().position(|known| known == reason) {
                        counts[at] += 1;
                    }
                }
                facts.push((work.task.key(), reasons, work.quiet_days(moment), work.blocked_days(moment), work.blocked_by.clone()));
                tasks.push(work.task);
            }
            let mut items = across(store, user, base, tasks)?;
            for item in &mut items {
                let Some((_, reasons, quiet, blocked, blocked_by)) =
                    facts.iter().find(|(key, ..)| item.get("key").and_then(Value::as_str) == Some(key.as_str()))
                else {
                    continue;
                };
                if let Some(item) = item.as_object_mut() {
                    item.insert("reasons".to_owned(), json!(reasons.iter().map(|reason| reason.as_str()).collect::<Vec<_>>()));
                    item.insert("days_without_change".to_owned(), json!(quiet));
                    item.insert("days_blocked".to_owned(), json!(blocked));
                    item.insert("blocked_by".to_owned(), json!(blocked_by));
                }
            }
            let by_reason: serde_json::Map<String, Value> = Reason::ALL
                .iter()
                .zip(counts)
                .map(|(reason, count)| (reason.as_str().to_owned(), json!(count)))
                .collect();
            // The soonest day to look again comes first, and work with no day last.
            parked.sort_by_key(|task| {
                let until = task.parked.as_ref().and_then(|parked| parked.until.clone());
                (until.is_none(), until)
            });
            parked.truncate(200);
            Ok(json!({
                "today": format::today().to_string(),
                "count": items.len(),
                "parked": across(store, user, base, parked)?,
                "by_reason": by_reason,
                "rules": Reason::ALL.iter().map(|reason| json!({ "reason": reason.as_str(), "means": reason.rule() })).collect::<Vec<_>>(),
                "tasks": items,
            }))
        }
        "get_task" => {
            let (scope, task) = Scope::for_task(store, user, base, required(arguments, "key")?)?;
            let changes = store.history_for(user.id, task.id).map_err(say)?;
            let comments: Vec<Value> = changes
                .iter()
                .filter(|change| change.field == "comment")
                .map(|change| {
                    json!({
                        "id": change.id,
                        // An imported comment keeps its author's name where a change keeps the old value.
                        "by": change.user_name.as_ref().or(change.from.as_ref()),
                        "agent": change.agent,
                        "text": change.to,
                        "at": format::iso(change.at),
                        "edited": change.edited,
                    })
                })
                .collect();
            let history: Vec<Value> = changes
                .iter()
                .filter(|change| change.field != "comment")
                .map(|change| {
                    json!({
                        "by": change.user_name,
                        "agent": change.agent,
                        "what": said(change),
                        "from": change.from.as_ref().filter(|value| !value.is_empty()),
                        "to": change.to.as_ref().filter(|value| !value.is_empty()),
                        "at": format::iso(change.at),
                    })
                })
                .collect();
            let mut value = scope.task(&task);
            value["checklist"] = checklist_json(&task.notes);
            value["links"] = links_json(store, user, base, task.id)?;
            value["following"] = json!(store.is_following(user.id, task.id).map_err(say)?);
            value["comments"] = Value::Array(comments);
            value["history"] = Value::Array(history);
            Ok(value)
        }
        "search_tasks" => {
            let query = required(arguments, "query")?;
            let board = text(arguments, "board").or_else(|| text(arguments, "project"));
            let project_id = match board.filter(|key| !key.trim().is_empty()) {
                Some(key) => Some(Scope::by_key(store, user, base, key)?.project.id),
                None => None,
            };
            let archived = arguments.get("archived").and_then(Value::as_bool).unwrap_or(false);
            let found = store.search(user.id, query, project_id, archived, 30).map_err(say)?;
            let items = across(store, user, base, found)?;
            Ok(json!({ "count": items.len(), "tasks": items }))
        }
        "create_task" => {
            let scope = Scope::by_key(store, user, base, board_key(arguments)?)?;
            // What a template gives is what the call leaves out.
            let template = match text(arguments, "template").map(str::trim).filter(|name| !name.is_empty()) {
                Some(wanted) => Some(scope.template(store, wanted)?),
                None => None,
            };
            let title = match (&template, required(arguments, "title")) {
                (_, Ok(title)) => title.to_owned(),
                (Some(template), Err(_)) => template.title.clone(),
                (None, Err(message)) => return Err(message),
            };
            let patch = patch(store, &scope, arguments)?;
            let from = template.as_ref();
            let new = NewTask {
                title,
                notes: patch.notes.or(from.map(|template| template.notes.clone())).unwrap_or_default(),
                lane_id: patch.lane_id,
                priority: patch.priority.or(from.map(|template| template.priority)),
                kind: patch.kind.or(from.map(|template| template.kind)),
                due: patch.due.flatten(),
                assignee_id: patch.assignee_id.flatten(),
                people: patch.people.unwrap_or_default(),
                label_ids: patch.label_ids.or(from.map(|template| template.label_ids.clone())).unwrap_or_default(),
                top: place(arguments)? == Some(Place::Top),
            };
            let task = store.create_task(actor, scope.project.id, new).map_err(say)?;
            // Labels may have been created along the way, so load them again.
            Ok(scope.again(store)?.task(&task))
        }
        "update_task" => {
            let (scope, task) = Scope::for_task(store, user, base, required(arguments, "key")?)?;
            let place = place(arguments)?;
            let mut patch = patch(store, &scope, arguments)?;
            let adds = arguments.get("add_labels").filter(|names| !names.is_null());
            let removes = arguments.get("remove_labels").filter(|names| !names.is_null());
            if adds.is_some() || removes.is_some() {
                if patch.label_ids.is_some() {
                    return Err("Send either 'labels' to replace them all, or 'add_labels' and 'remove_labels', not both.".to_owned());
                }
                let create = arguments.get("create_labels").and_then(Value::as_bool).unwrap_or(false);
                let mut label_ids = task.label_ids.clone();
                if let Some(names) = adds {
                    for label_id in scope.label_ids(store, names, create)? {
                        if !label_ids.contains(&label_id) {
                            label_ids.push(label_id);
                        }
                    }
                }
                if let Some(names) = removes {
                    let gone = scope.label_ids(store, names, false)?;
                    label_ids.retain(|label_id| !gone.contains(label_id));
                }
                patch.label_ids = Some(label_ids);
            }
            let adds = arguments.get("add_people").and_then(Value::as_array);
            let removes = arguments.get("remove_people").and_then(Value::as_array);
            if adds.is_some() || removes.is_some() {
                if patch.people.is_some() {
                    return Err("Send either 'people' to replace the list, or 'add_people' and 'remove_people', not both.".to_owned());
                }
                let mut people: Vec<i64> = task.parts.iter().map(|part| part.user_id).collect();
                if let Some(names) = adds {
                    people.extend(scope.people_ids(names, "add_people")?);
                }
                if let Some(names) = removes {
                    for name in names {
                        let gone = scope.people_ids(std::slice::from_ref(name), "remove_people")?;
                        // One name that is not on the list is most likely a slip.
                        if let [one] = gone[..]
                            && !people.contains(&one)
                        {
                            let who = scope.users.iter().chain(&scope.gone).find(|user| user.id == one).map_or("That person", |user| user.name.as_str());
                            return Err(format!("{who} is not one of the people this work is for, so there is nothing to take off."));
                        }
                        people.retain(|id| !gone.contains(id));
                    }
                }
                patch.people = Some(people);
            }
            patch.parked = arguments.get("parked").and_then(Value::as_bool);
            match arguments.get("parked_until") {
                Some(Value::Null) => patch.parked_until = Some(None),
                Some(Value::String(day)) => patch.parked_until = Some((!day.trim().is_empty()).then(|| day.trim().to_owned())),
                _ => {}
            }
            if let Some(waiting_for) = arguments.get("waiting_for").and_then(Value::as_str) {
                patch.parked_note = Some(waiting_for.to_owned());
            }
            if patch.parked == Some(false) && (patch.parked_until.as_ref().is_some_and(Option::is_some) || patch.parked_note.as_deref().is_some_and(|note| !note.trim().is_empty())) {
                return Err("'parked' false unparks the work item, so it takes no 'parked_until' or 'waiting_for'.".to_owned());
            }
            let mut task = store.update_task(actor, task.id, patch).map_err(say)?;
            if let Some(place) = place {
                let first = store
                    .tasks(scope.project.id, false)
                    .map_err(say)?
                    .into_iter()
                    .find(|other| other.lane_id == task.lane_id && other.id != task.id);
                let before = match place {
                    Place::Top => first.map(|first| first.id),
                    Place::Bottom => None,
                };
                if place == Place::Bottom || before.is_some() {
                    task = store.move_task(actor, task.id, task.lane_id, before).map_err(say)?;
                }
            }
            Ok(scope.again(store)?.task(&task))
        }
        "add_comment" => {
            let (scope, task) = Scope::for_task(store, user, base, required(arguments, "key")?)?;
            let text = required(arguments, "text")?;
            let (id, text) = store.add_comment(actor, task.id, text).map_err(say)?;
            let task = store.task(task.id).map_err(say)?;
            Ok(json!({
                "id": id,
                "key": task.key(),
                "url": format!("{}{}?task={}", scope.base, scope.project.url(), task.key()),
                "by": user.name,
                "agent": true,
                "text": text,
                "comments": task.comment_count,
            }))
        }
        "edit_comment" => {
            let id = arguments.get("id").and_then(Value::as_i64).ok_or("'id' is required: a comment id from get_task.")?;
            let text = required(arguments, "text")?;
            let text = store.edit_comment(actor, id, text).map_err(say)?;
            Ok(json!({ "id": id, "text": text, "edited": true }))
        }
        "delete_comment" => {
            let id = arguments.get("id").and_then(Value::as_i64).ok_or("'id' is required: a comment id from get_task.")?;
            store.delete_comment(actor, id).map_err(say)?;
            Ok(json!({ "id": id, "deleted": true }))
        }
        "list_mentions" => {
            let mut items = Vec::new();
            for mention in store.mentions(user.id, 50).map_err(say)? {
                let project = store.project(mention.task.project_id).map_err(say)?;
                items.push(json!({
                    "comment_id": mention.change.id,
                    "key": mention.task.key(),
                    "title": mention.task.title,
                    "board": project.key,
                    "url": format!("{base}{}?task={}", project.url(), mention.task.key()),
                    "by": mention.change.user_name.as_ref().or(mention.change.from.as_ref()),
                    "agent": mention.change.agent,
                    "mentions_you": mention.named,
                    "on_your_work": mention.task.is_for(user.id),
                    "text": mention.change.to,
                    "at": format::iso(mention.change.at),
                }));
            }
            Ok(json!({ "count": items.len(), "comments": items }))
        }
        "list_activity" => {
            let board = text(arguments, "board").or_else(|| text(arguments, "project"));
            let project_id = match board.map(str::trim).filter(|key| !key.is_empty()) {
                Some(key) => Some(Scope::by_key(store, user, base, key)?.project.id),
                None => None,
            };
            let since = match text(arguments, "since").map(str::trim).filter(|since| !since.is_empty()) {
                Some(since) => {
                    let day = match since.to_ascii_lowercase().as_str() {
                        "today" => Some(format::today()),
                        "yesterday" => format::today().yesterday().ok(),
                        _ => since.parse::<jiff::civil::Date>().ok(),
                    };
                    let moment = match day {
                        Some(day) => {
                            day.to_zoned(jiff::tz::TimeZone::system()).ok().map(|start| start.timestamp().as_second())
                        }
                        None => since.parse::<jiff::Timestamp>().ok().map(|at| at.as_second()),
                    };
                    Some(moment.ok_or_else(|| {
                        format!("'since' must be a date as YYYY-MM-DD, 'today', 'yesterday', or a moment like 2026-01-31T09:00:00Z. Got '{since}'.")
                    })?)
                }
                None => None,
            };
            let limit = arguments.get("limit").and_then(Value::as_u64).map_or(100, |limit| limit.clamp(1, 500)) as usize;
            let projects = store.projects_for(user.id).map_err(say)?;
            let before = cursor(arguments)?;
            let teams = store.teams_for(user.id).map_err(say)?;
            let team_id = match text(arguments, "team").map(str::trim).filter(|team| !team.is_empty()) {
                Some(wanted) => Some(
                    teams
                        .iter()
                        .find(|team| team.name.eq_ignore_ascii_case(wanted) || team.slug.eq_ignore_ascii_case(wanted))
                        .ok_or_else(|| {
                            let names: Vec<&str> = teams.iter().map(|team| team.name.as_str()).collect();
                            format!("You are not on a team named '{wanted}'. Your teams are: {}.", names.join(", "))
                        })?
                        .id,
                ),
                None => None,
            };
            let by = match text(arguments, "person").map(str::trim).filter(|person| !person.is_empty()) {
                Some(wanted) => Some(teammate(store, user, &teams, wanted)?),
                None => None,
            };
            let mut items = Vec::new();
            // One more than asked for tells whether a page follows.
            let followed = arguments.get("followed").and_then(Value::as_bool).unwrap_or(false);
            let filter = ActivityFilter { project_id, team_id, by, since, before, followed_by: followed.then_some(user.id) };
            let mut found = store.activity(user.id, &filter, limit + 1).map_err(say)?;
            let more = found.len() > limit;
            found.truncate(limit);
            let next = found.last().filter(|_| more).map(|item| item.change.id.to_string());
            for item in found {
                let Some(project) = projects.iter().find(|project| project.id == item.project_id) else {
                    continue;
                };
                let change = &item.change;
                items.push(json!({
                    "at": format::iso(change.at),
                    "by": change.user_name.as_ref().or(change.from.as_ref().filter(|_| change.field == "comment")),
                    "agent": change.agent,
                    "what": said(change),
                    "from": change.from.as_ref().filter(|value| change.field != "comment" && !value.is_empty()),
                    "to": change.to.as_ref().filter(|value| change.field != "comment" && !value.is_empty()),
                    "text": change.to.as_ref().filter(|_| change.field == "comment"),
                    "key": item.key,
                    "title": item.title,
                    "board": project.key,
                    // A work item that was deleted for good has no page to open.
                    "url": (!item.gone).then(|| format!("{base}{}?task={}", project.url(), item.key)),
                }));
            }
            Ok(json!({ "today": format::today().to_string(), "count": items.len(), "next_cursor": next, "changes": items }))
        }
        "move_task_to_board" => {
            let (from, task) = Scope::for_task(store, user, base, required(arguments, "key")?)?;
            let to = Scope::by_key(store, user, base, board_key(arguments)?)?;
            if to.project.id == from.project.id {
                return Err(format!("{} is already on the board {}.", task.key(), to.project.key));
            }
            let lane_id = match text(arguments, "lane").map(str::trim).filter(|lane| !lane.is_empty()) {
                Some(lane) => Some(to.lane(lane)?.id),
                None => None,
            };
            let warning = store.move_warnings(user.id, &task).map_err(say)?.remove(&to.project.id);
            if arguments.get("preview").and_then(Value::as_bool) == Some(true) {
                return Ok(json!({ "preview": true, "key": task.key(), "board": to.project.key, "warning": warning }));
            }
            let old_key = task.key();
            let moved = store.move_to_board(actor, task.id, to.project.id, lane_id).map_err(say)?;
            let mut value = to.again(store)?.task(&moved);
            value["moved_from"] = json!(old_key);
            if let Some(warning) = warning {
                value["warning"] = json!(warning);
            }
            Ok(value)
        }
        "follow_task" => {
            let (_, task) = Scope::for_task(store, user, base, required(arguments, "key")?)?;
            let follow = arguments.get("follow").and_then(Value::as_bool).unwrap_or(true);
            store.set_following(user.id, task.id, follow).map_err(say)?;
            Ok(json!({ "key": task.key(), "title": task.title, "following": follow }))
        }
        "link_tasks" | "unlink_tasks" => {
            let (scope, task) = Scope::for_task(store, user, base, required(arguments, "key")?)?;
            let (_, other) = Scope::for_task(store, user, base, required(arguments, "to")?)?;
            if name == "link_tasks" {
                let relation = match text(arguments, "relation").map(str::trim).filter(|word| !word.is_empty()) {
                    Some(word) => Relation::parse(word).ok_or("'relation' is one of: blocks, blocked_by, relates_to.")?,
                    None => Relation::RelatesTo,
                };
                store.link_tasks(actor, task.id, other.id, relation).map_err(say)?;
            } else if store.unlink_tasks(actor, task.id, other.id).map_err(say)? == 0 {
                return Err(format!("{} and {} are not linked.", task.key(), other.key()));
            }
            let blocked = scope.again(store)?.task(&task)["blocked"].clone();
            Ok(json!({ "key": task.key(), "title": task.title, "blocked": blocked, "links": links_json(store, user, base, task.id)? }))
        }
        "mark_part" => {
            let (scope, task) = Scope::for_task(store, user, base, required(arguments, "key")?)?;
            let person = match text(arguments, "person").map(str::trim).filter(|name| !name.is_empty()) {
                Some(name) => scope.member(name)?.id,
                None => user.id,
            };
            let done = arguments.get("done").and_then(Value::as_bool).unwrap_or(true);
            let task = store.set_part(actor, task.id, person, done).map_err(say)?;
            Ok(scope.task(&task))
        }
        "check_item" => {
            let (scope, task) = Scope::for_task(store, user, base, required(arguments, "key")?)?;
            let items = crate::store::checklist_items(&task.notes);
            if items.is_empty() {
                return Err(format!("{} has no checklist. A checklist is lines like '- [ ] step' in the description.", task.key()));
            }
            let wanted = match arguments.get("item") {
                Some(Value::Number(number)) => number.to_string(),
                Some(Value::String(text)) => text.trim().to_owned(),
                _ => return Err("'item' is required: the item's number or its text.".to_owned()),
            };
            let listed = || {
                let lines: Vec<String> =
                    items.iter().enumerate().map(|(index, (_, text))| format!("{}. {text}", index + 1)).collect();
                lines.join("; ")
            };
            let lower = wanted.to_lowercase();
            let index = match wanted.parse::<usize>() {
                Ok(number) if (1..=items.len()).contains(&number) => number - 1,
                Ok(number) => {
                    return Err(format!("{} has {} checklist items, so there is no item {number}. They are: {}.", task.key(), items.len(), listed()));
                }
                Err(_) => {
                    let exact: Vec<usize> = (0..items.len()).filter(|index| items[*index].1.eq_ignore_ascii_case(&wanted)).collect();
                    let close: Vec<usize> = (0..items.len()).filter(|index| items[*index].1.to_lowercase().contains(&lower)).collect();
                    match (exact.as_slice(), close.as_slice()) {
                        ([index, ..], _) | ([], [index]) => *index,
                        ([], []) => return Err(format!("No checklist item of {} says '{wanted}'. They are: {}.", task.key(), listed())),
                        _ => return Err(format!("Several checklist items of {} say '{wanted}'. Give the number. They are: {}.", task.key(), listed())),
                    }
                }
            };
            let done = arguments.get("done").and_then(Value::as_bool).unwrap_or(true);
            let task = if items[index].0 == done {
                task
            } else {
                store.toggle_check(actor, task.id, index).map_err(say)?
            };
            let mut value = scope.task(&task);
            if let Some(value) = value.as_object_mut() {
                value.remove("description");
            }
            value["checklist"] = checklist_json(&task.notes);
            Ok(value)
        }
        "archive_task" | "restore_task" => {
            let (scope, task) = Scope::for_task(store, user, base, required(arguments, "key")?)?;
            let patch = TaskPatch { archived: Some(name == "archive_task"), ..TaskPatch::default() };
            let task = store.update_task(actor, task.id, patch).map_err(say)?;
            Ok(scope.task(&task))
        }
        "create_board" => {
            let wanted = required(arguments, "team")?;
            let teams = store.teams_for(user.id).map_err(say)?;
            let team = teams
                .iter()
                .find(|team| team.name.eq_ignore_ascii_case(wanted) || team.slug.eq_ignore_ascii_case(wanted))
                .ok_or_else(|| {
                    let names: Vec<&str> = teams.iter().map(|team| team.name.as_str()).collect();
                    format!("You are not on a team named '{wanted}'. Your teams are: {}.", names.join(", "))
                })?;
            let board_name = required(arguments, "name")?;
            let wanted_key = text(arguments, "key").map(str::trim).filter(|key| !key.is_empty()).map(str::to_ascii_uppercase);
            let key = match &wanted_key {
                // A key some board already has gets a number added, as on the web. Saying
                // "taken" would tell the caller about boards of teams they are not on.
                Some(key) if store.project_by_key(key).is_ok() => {
                    let stem: String = key.chars().take(5).collect();
                    (2..100)
                        .map(|number| format!("{stem}{number}"))
                        .find(|candidate| store.project_by_key(candidate).is_err())
                        .unwrap_or_else(|| key.clone())
                }
                Some(key) => key.clone(),
                None => store.free_key(board_name).map_err(say)?,
            };
            let count = store.projects_for(user.id).map_err(say)?.len();
            let theme = Theme {
                colors: vec![PALETTE[(count * 5 + 7) % PALETTE.len()].1.to_owned()],
                ..Theme::default()
            };
            let project = store.create_project(team.id, board_name, &key, "kanban", &theme).map_err(say)?;
            let lanes = store.lanes(project.id).map_err(say)?;
            let mut value = json!({
                "key": project.key,
                "name": project.name,
                "team": team.name,
                "url": format!("{base}{}", project.url()),
                "lanes": lanes.iter().map(|lane| json!({ "name": lane.name, "status": lane.kind.as_str() })).collect::<Vec<_>>(),
            });
            if let Some(wanted) = wanted_key.filter(|wanted| *wanted != project.key) {
                value["note"] = json!(format!("The key {wanted} was not free, so this board got {}.", project.key));
            }
            Ok(value)
        }
        "rename_board" => {
            let scope = Scope::by_key(store, user, base, board_key(arguments)?)?;
            let new_name = required(arguments, "name")?;
            store.update_project(scope.project.id, Some(new_name), None, None).map_err(say)?;
            let project = store.project(scope.project.id).map_err(say)?;
            Ok(json!({
                "key": project.key,
                "name": project.name,
                "was": scope.project.name,
                "url": format!("{base}{}", project.url()),
            }))
        }
        "save_view" => {
            let scope = Scope::by_key(store, user, base, board_key(arguments)?)?;
            let name = required(arguments, "name")?;
            let selection = scope.view_filters(arguments, false)?;
            let query = selection.filter_query();
            if query.is_empty() {
                return Err("Give at least one filter: labels, assignees, priorities, types, due, blocked, parked, or for_each_person.".to_owned());
            }
            let view = store.save_view(scope.project.id, name, &query).map_err(say)?;
            Ok(json!({
                "board": scope.project.key,
                "view": { "name": view.name, "url": format!("{base}{}?{}", scope.project.url(), view.query) },
            }))
        }
        "delete_view" => {
            let scope = Scope::by_key(store, user, base, board_key(arguments)?)?;
            let wanted = required(arguments, "name")?;
            let views = store.views(scope.project.id).map_err(say)?;
            let view = views.iter().find(|view| view.name.eq_ignore_ascii_case(wanted)).ok_or_else(|| {
                let names: Vec<String> = views.iter().map(|view| format!("'{}'", view.name)).collect();
                if names.is_empty() {
                    format!("{} has no saved views.", scope.project.key)
                } else {
                    format!("{} has no view named '{wanted}'. Its views are: {}.", scope.project.key, names.join(", "))
                }
            })?;
            store.delete_view(view.id).map_err(say)?;
            Ok(json!({ "board": scope.project.key, "deleted": view.name }))
        }
        "save_template" => {
            let (scope, task) = Scope::for_task(store, user, base, required(arguments, "key")?)?;
            let template = store.save_template(task.id, text(arguments, "name")).map_err(say)?;
            Ok(json!({ "board": scope.project.key, "template": scope.template_json(&template) }))
        }
        "delete_template" => {
            let scope = Scope::by_key(store, user, base, board_key(arguments)?)?;
            let template = scope.template(store, required(arguments, "name")?)?;
            store.delete_template(template.id).map_err(say)?;
            Ok(json!({ "board": scope.project.key, "deleted": template.name }))
        }
        "create_lane" => {
            let scope = Scope::by_key(store, user, base, board_key(arguments)?)?;
            let lane_name = required(arguments, "name")?;
            let kind = LaneKind::parse(&required(arguments, "status")?.to_ascii_lowercase())
                .ok_or("'status' is one of: backlog, todo, doing, done.")?;
            if scope.lanes.iter().any(|lane| lane.name.eq_ignore_ascii_case(lane_name)) {
                return Err(format!("{} already has a lane named '{lane_name}'.", scope.project.key));
            }
            store.create_lane(actor, scope.project.id, lane_name, kind).map_err(say)?;
            let scope = scope.again(store)?;
            Ok(json!({ "board": scope.project.key, "lanes": scope.lanes_json(store)? }))
        }
        "update_lane" => {
            let scope = Scope::by_key(store, user, base, board_key(arguments)?)?;
            let lane = scope.lane(required(arguments, "lane")?)?;
            let new_name = text(arguments, "name").map(str::trim).filter(|name| !name.is_empty());
            if let Some(new_name) = new_name
                && scope.lanes.iter().any(|other| other.id != lane.id && other.name.eq_ignore_ascii_case(new_name))
            {
                return Err(format!("{} already has a lane named '{new_name}'.", scope.project.key));
            }
            let kind = match text(arguments, "status") {
                Some(status) => Some(
                    LaneKind::parse(&status.trim().to_ascii_lowercase())
                        .ok_or("'status' is one of: backlog, todo, doing, done.")?,
                ),
                None => None,
            };
            let position = arguments.get("position").and_then(Value::as_u64);
            // A limit that is sent as null takes the limit off; one left out keeps it.
            let limit = arguments.get("limit").map(Value::as_i64);
            if new_name.is_none() && kind.is_none() && position.is_none() && limit.is_none() {
                return Err("Send at least one of: name, status, position, limit.".to_owned());
            }
            store.update_lane(actor, lane.id, new_name, kind).map_err(say)?;
            if let Some(limit) = limit {
                store.set_lane_limit(lane.id, limit).map_err(say)?;
            }
            if let Some(position) = position {
                store.place_lane(lane.id, position.saturating_sub(1) as usize).map_err(say)?;
            }
            let scope = scope.again(store)?;
            Ok(json!({ "board": scope.project.key, "lanes": scope.lanes_json(store)? }))
        }
        "delete_lane" => {
            let scope = Scope::by_key(store, user, base, board_key(arguments)?)?;
            let lane = scope.lane(required(arguments, "lane")?)?;
            let moved = store
                .tasks(scope.project.id, false)
                .map_err(say)?
                .iter()
                .filter(|task| task.lane_id == lane.id)
                .count();
            let heir = store.delete_lane(actor, lane.id).map_err(say)?;
            let scope = scope.again(store)?;
            Ok(json!({
                "board": scope.project.key,
                "lanes": scope.lanes_json(store)?,
                "moved_work_items": moved,
                "moved_to": heir.name,
            }))
        }
        "create_label" => {
            let scope = Scope::by_key(store, user, base, board_key(arguments)?)?;
            let label_name = required(arguments, "name")?;
            match text(arguments, "color").map(str::trim).filter(|color| !color.is_empty()) {
                Some(color) => store.create_label(scope.project.id, label_name, color).map_err(say)?,
                None if scope.label(label_name).is_ok() => {
                    return Err(format!("{} already has a label named '{label_name}'.", scope.project.key));
                }
                None => store.ensure_label(scope.project.id, label_name).map_err(say)?,
            };
            let scope = scope.again(store)?;
            Ok(json!({ "board": scope.project.key, "labels": scope.labels_json() }))
        }
        "update_label" => {
            let scope = Scope::by_key(store, user, base, board_key(arguments)?)?;
            let label = scope.label(required(arguments, "label")?)?;
            let new_name = text(arguments, "name").map(str::trim).filter(|name| !name.is_empty());
            let color = text(arguments, "color").map(str::trim).filter(|color| !color.is_empty());
            if new_name.is_none() && color.is_none() {
                return Err("Send at least one of: name, color.".to_owned());
            }
            if let Some(new_name) = new_name
                && scope.labels.iter().any(|other| other.id != label.id && other.name.eq_ignore_ascii_case(new_name))
            {
                return Err(format!("{} already has a label named '{new_name}'.", scope.project.key));
            }
            store.update_label(label.id, new_name, color).map_err(say)?;
            let scope = scope.again(store)?;
            Ok(json!({ "board": scope.project.key, "labels": scope.labels_json() }))
        }
        "delete_label" => {
            let scope = Scope::by_key(store, user, base, board_key(arguments)?)?;
            let label = scope.label(required(arguments, "label")?)?;
            let carried = store
                .tasks(scope.project.id, false)
                .map_err(say)?
                .iter()
                .filter(|task| task.label_ids.contains(&label.id))
                .count();
            store.delete_label(label.id).map_err(say)?;
            let scope = scope.again(store)?;
            Ok(json!({ "board": scope.project.key, "labels": scope.labels_json(), "removed_from_work_items": carried }))
        }
        other => Err(format!("There is no tool named '{other}'.")),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Place {
    Top,
    Bottom,
}

/// Where in its lane a tool wants a work item.
fn place(arguments: &Value) -> ToolResult<Option<Place>> {
    match text(arguments, "position").map(|value| value.trim().to_ascii_lowercase()).as_deref() {
        None | Some("") => Ok(None),
        Some("top") => Ok(Some(Place::Top)),
        Some("bottom") => Ok(Some(Place::Bottom)),
        Some(_) => Err("'position' is 'top' or 'bottom'.".to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_and_saved_views_agree_on_shared_parked_and_multi_value_filters() {
        let store = Store::in_memory();
        let user = store.create_user("Ada", "ada@example.com", "hash").unwrap();
        let team = store.create_team("Core", user.id).unwrap();
        let project = store.create_project(team.id, "Web", "WEB", "globe", &Theme::default()).unwrap();
        let tool = |name: &str, args: Value| {
            check_arguments(name, &args)?;
            call(&store, &user, "http://localhost", name, &args)
        };
        for (title, priority, shared) in [
            ("Training", Priority::Urgent, true),
            ("Policy", Priority::High, true),
            ("Report", Priority::High, false),
            ("Research", Priority::Low, true),
        ] {
            let new = NewTask {
                title: title.to_owned(),
                priority: Some(priority),
                people: if shared { vec![user.id] } else { Vec::new() },
                ..NewTask::default()
            };
            store.create_task(Actor::user(user.id), project.id, new).unwrap();
        }
        let mut args = json!({
            "board": "WEB", "priorities": ["high", "urgent"], "for_each_person": true, "parked": false
        });
        let before = tool("list_tasks", args.clone()).unwrap();
        assert_eq!(before["total"], 2);
        args["name"] = json!("Active training");
        tool("save_view", args).unwrap();
        let view = json!({ "board": "WEB", "view": "Active training" });
        assert_eq!(tool("list_tasks", view.clone()).unwrap(), before);
        let key = &before["tasks"][0]["key"];
        tool("update_task", json!({ "key": key, "parked": true, "waiting_for": "Review" })).unwrap();
        let after = tool("list_tasks", view).unwrap();
        assert_eq!(after["total"], 1);
        assert_ne!(after["tasks"][0]["key"], *key);
        assert!(tool("list_tasks", json!({ "priority": "high", "priorities": ["low"] })).is_err());
        let error = tool("list_tasks", json!({ "types": ["bug", "typo"] })).unwrap_err();
        assert!(error.starts_with("Unknown value 'typo' in 'types'"));
    }
}
