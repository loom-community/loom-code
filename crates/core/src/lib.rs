pub mod budget;
pub mod canonical;
pub mod checkpoint;
pub mod fork;
pub mod journal;
pub mod loop_state;
pub mod mcp;
pub mod plan;
pub mod policy;
pub mod provider;
pub mod session;
pub mod skills;
pub mod subagent;
pub mod tools;
pub mod write_definitions;
pub mod write_tools;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub enum Event {
    User(String),
    Assistant(String),
    Status(String),
    Usage {
        context: u64,
        budget: u8,
    },
    ApprovalRequested {
        id: String,
        name: String,
        args_hash: String,
        summary: String,
    },
    Stopped(String),
}
