//! Deterministic fixtures, never a network client.
use rust_agent_cli_dev::{
    protocol::Failure,
    runner::Provider,
    stream::{Reply, decode},
};
use serde_json::{Value, json};
use std::fs::File;
use std::io::{BufReader, Cursor};

pub enum Offline {
    Echo,
    Demo,
    Replay(BufReader<File>),
}

fn chunk(wire: &mut String, delta: Value, finish: Option<&str>) {
    let v = json!({"object":"chat.completion.chunk","choices":[{"index":0,"delta":delta,"finish_reason":finish}],"usage":null});
    wire.push_str(&format!("data: {v}\n\n"));
}

fn function(wire: &mut String, index: usize, name: &str, args: Value) {
    let s = args.to_string();
    chunk(
        wire,
        json!({"tool_calls":[{"index":index,"id":format!("demo-{name}"),"type":"function",
        "function":{"name":name,"arguments":&s[..1]}}]}),
        None,
    );
    chunk(
        wire,
        json!({"tool_calls":[{"index":index,"function":{"arguments":&s[1..]}}]}),
        None,
    );
}

impl Provider for Offline {
    fn complete(
        &mut self,
        req: &Value,
        emit: &mut dyn FnMut(&str) -> Result<(), Failure>,
    ) -> Result<Reply, Failure> {
        if let Offline::Replay(reader) = self {
            return decode(reader, emit);
        }
        let mut wire = String::new();
        let messages = req["messages"].as_array().ok_or(Failure::InvalidPlan)?;
        let goal = messages[1]["content"]
            .as_str()
            .ok_or(Failure::InvalidPlan)?;
        let mut finish = "stop";
        match self {
            Offline::Echo => {
                chunk(&mut wire, json!({"content":"[mock] "}), None);
                chunk(&mut wire, json!({"content":goal}), None);
            }
            Offline::Demo if messages.len() == 2 => {
                function(
                    &mut wire,
                    0,
                    "create",
                    json!({"path":"demo.txt","content":goal}),
                );
                function(&mut wire, 1, "read", json!({"path":"demo.txt"}));
                function(&mut wire, 2, "command", json!({"program":"uname"}));
                finish = "tool_calls";
            }
            Offline::Demo => {
                if messages.len() != 6
                    || messages[4]["content"] != goal
                    || messages[5]["tool_call_id"] != "demo-command"
                {
                    return Err(Failure::Stream);
                }
                chunk(
                    &mut wire,
                    json!({"content":"[mock] demo.txt verified on "}),
                    None,
                );
                let platform = messages[5]["content"]
                    .as_str()
                    .ok_or(Failure::Stream)?
                    .trim();
                chunk(&mut wire, json!({"content":platform}), None);
            }
            Offline::Replay(_) => unreachable!(),
        }
        chunk(&mut wire, json!({}), Some(finish));
        let usage = json!({"choices":[],"usage":{"prompt_tokens":12,"completion_tokens":4,"total_tokens":16}});
        wire.push_str(&format!("data: {usage}\n\ndata: [DONE]\n\n"));
        decode(&mut Cursor::new(wire), emit)
    }
}
