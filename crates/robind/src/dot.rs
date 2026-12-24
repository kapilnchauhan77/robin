//! Work handed to the user's dot.

/// What was said or typed about the dot.
#[derive(Debug, Clone, PartialEq)]
pub enum Hook {
    /// Hand `words` over. `rule`: the row of the router that chose the dot. `named`: the user asked for the dot by name.
    Ask { words: String, rule: u8, named: bool },
    Cancel,
    Status,
}
