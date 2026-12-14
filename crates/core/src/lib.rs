pub mod budget;
pub mod canonical;
pub mod journal;
pub mod loop_state;
pub mod policy;
pub mod provider;
pub mod session;
pub mod tools;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub enum Event {
    User(String),
    Assistant(String),
    Status(String),
    Usage { context: u64, budget: u8 },
    Stopped(String),
}
