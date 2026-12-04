//! tblr's use cases: managing connections, and a workspace for each open one (its catalog, tabs, SQL, changes,
//! exports, history and drafts). They talk to the world only through the ports, which the infrastructure crate
//! implements; nothing here knows a database driver, a file or the terminal.

pub mod completion;
pub mod connections;
pub mod dumps;
pub mod ports;
pub mod workspace;

#[cfg(test)]
mod tests;
