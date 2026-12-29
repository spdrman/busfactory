use std::sync::Arc;
use std::time::Instant;

use busfactory_core::live::{Ask, LiveCap};
use busfactory_core::Redactor;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
    JsonObject, ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
    ToolAnnotations,
};
use rmcp::service::{RequestContext, RoleServer};
use rmcp::{ErrorData, ServerHandler};
use serde_json::{json, Value};

use crate::{arguments, schema, text, Server, DRAFT_2020_12};

pub trait JourneyAsk: Send + Sync {
    fn ask(&self, ask: Value) -> Result<Value, String>;
}

struct Core {
    link: Arc<dyn JourneyAsk>,
    caps: Vec<LiveCap>,
    depot: Option<Server>,
    redactor: Redactor,
}

#[derive(Clone)]
pub struct JourneyServer {
    core: Arc<Core>,
}

fn tool(name: &'static str, about: &'static str, properties: Value, required: &[&str]) -> Tool {
    Tool::new(
        name,
        about,
        schema(json!({
            "$schema": DRAFT_2020_12,
            "type": "object",
            "properties": properties,
            "required": required,
            "additionalProperties": false,
        })),
    )
    .with_raw_output_schema(schema(
        json!({ "$schema": DRAFT_2020_12, "type": "object" }),
    ))
    .with_annotations(
        ToolAnnotations::new()
            .read_only(name == "journey_status")
            .destructive(false)
            .open_world(false),
    )
}

fn own_tools() -> Vec<Tool> {
    vec![
        tool(
            "journey_status",
            "The stops of this journey and their states, and your own stop.",
            json!({}),
            &[],
        ),
        tool(
            "next_stop",
            "The task of this CLI again, for instance after a compaction. After the result it says there is nothing more.",
            json!({}),
            &[],
        ),
        tool(
            "stop_note",
            "One line of at most 200 characters for the tab of this journey.",
            json!({ "text": { "type": "string", "maxLength": 200 } }),
            &["text"],
        ),
        tool(
            "gate_request",
            "Ask the person a question. The answer is this tool's result, or, if it takes more than 60 seconds, your next prompt.",
            json!({ "question": { "type": "string", "maxLength": 4096 } }),
            &["question"],
        ),
        tool(
            "stop_result",
            "Finish this stop: completed or not, and a summary of at most 64 KiB. The first call counts.",
            json!({
                "completed": { "type": "boolean" },
                "summary": { "type": "string" },
            }),
            &["completed", "summary"],
        ),
    ]
}

fn depot_tools(caps: &[LiveCap]) -> Vec<Tool> {
    let all: Vec<Tool> = crate::depot::tools().collect();
    let mut out = Vec::new();
    if caps.contains(&LiveCap::DepotRead) {
        out.extend(
            all.iter()
                .filter(|t| t.annotations.as_ref().and_then(|a| a.read_only_hint) == Some(true))
                .cloned(),
        );
    }
    if caps.contains(&LiveCap::DepotSubmit) {
        out.extend(all.iter().filter(|t| t.name == "depot_submit").cloned());
    }
    out
}

pub fn journey_tool_names(caps: &[LiveCap]) -> Vec<String> {
    [own_tools(), depot_tools(caps)]
        .concat()
        .iter()
        .map(|t| format!("mcp__busfactory__{}", t.name))
        .collect()
}

impl JourneyServer {
    pub fn new(link: Arc<dyn JourneyAsk>, caps: &[LiveCap], redactor: Redactor) -> Self {
        Self {
            core: Arc::new(Core {
                link,
                caps: caps.to_vec(),
                depot: None,
                redactor,
            }),
        }
    }

    pub fn with_depot(mut self, depot: Server) -> Self {
        if let Some(core) = Arc::get_mut(&mut self.core) {
            core.depot = Some(depot);
        }
        self
    }

    pub fn capabilities(&self) -> ServerCapabilities {
        ServerCapabilities::builder().enable_tools().build()
    }

    pub fn tools(&self) -> Vec<Tool> {
        [own_tools(), depot_tools(&self.core.caps)].concat()
    }

    fn fail(&self, message: &str) -> CallToolResult {
        let text = self.core.redactor.redact(message).into_owned();
        CallToolResult::error(vec![ContentBlock::text(text)])
    }

    fn ask(&self, name: &str, args: Option<JsonObject>) -> Result<Ask, ErrorData> {
        let args = args.map_or(Value::Null, Value::Object);
        Ok(match name {
            "journey_status" => {
                arguments(name, &args, &[], &[])?;
                Ask::Status {}
            }
            "next_stop" => {
                arguments(name, &args, &[], &[])?;
                Ask::NextStop {}
            }
            "stop_note" => Ask::Note {
                text: text(name, arguments(name, &args, &["text"], &[])?, "text")?.to_owned(),
            },
            "gate_request" => Ask::Gate {
                question: text(
                    name,
                    arguments(name, &args, &["question"], &[])?,
                    "question",
                )?
                .to_owned(),
            },
            _ => {
                let map = arguments(name, &args, &["completed", "summary"], &[])?;
                Ask::Result {
                    completed: map["completed"].as_bool().ok_or_else(|| {
                        ErrorData::invalid_params(
                            format!("{name}: completed must be a boolean"),
                            None,
                        )
                    })?,
                    summary: text(name, map, "summary")?.to_owned(),
                }
            }
        })
    }

    pub async fn call(
        &self,
        name: &str,
        args: Option<JsonObject>,
    ) -> Result<CallToolResult, ErrorData> {
        if own_tools().iter().any(|t| t.name == name) {
            let ask = self.ask(name, args)?;
            let sent = serde_json::to_value(&ask)
                .map_err(|e| ErrorData::internal_error(e.to_string(), None))?;
            let core = self.core.clone();
            let answered = tokio::task::spawn_blocking(move || core.link.ask(sent))
                .await
                .map_err(|e| ErrorData::internal_error(e.to_string(), None))?;
            return Ok(match answered {
                Ok(mut body) => {
                    if !body.is_object() {
                        body = json!({ "result": body });
                    }
                    self.core.redactor.redact_json(&mut body);
                    CallToolResult::structured(body)
                }
                Err(why) => self.fail(&why),
            });
        }
        if !depot_tools(&self.core.caps).iter().any(|t| t.name == name) {
            return Err(ErrorData::invalid_params(
                format!("no tool named {name:.40} in this journey"),
                None,
            ));
        }
        match &self.core.depot {
            Some(depot) => {
                depot
                    .call_async(None, None, name, args, Instant::now())
                    .await
            }
            None => Ok(self.fail(
                "the depot tools are off: this CLI's server found no depot fleet (busfactory doctor --depot says why)",
            )),
        }
    }
}

impl ServerHandler for JourneyServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(self.capabilities())
            .with_server_info(Implementation::new("busfactory", env!("CARGO_PKG_VERSION")))
            .with_instructions(
                "This server belongs to one stop of one journey. Finish the stop with stop_result; ask the person with gate_request; nothing here starts, stops or approves a journey.",
            )
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(self.tools()))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        self.call(&request.name, request.arguments)
            .await
            .map(CallToolResponse::from)
    }
}
