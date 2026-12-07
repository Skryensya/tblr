//! tblr's model. Nothing here reads files, opens connections or draws: it says what things are and the rules they
//! follow, so the rest of tblr (application, infrastructure, the terminal) is built on it and never the other way.

pub mod address;
pub mod catalog;
pub mod changes;
pub mod connection;
pub mod dialect;
pub mod diagram;
pub mod error;
pub mod dump;
pub mod export;
pub mod history;
pub mod results;
pub mod sql;
pub mod text;

/// The rule that makes this domain-driven: the model depends on nothing of tblr, the use cases only on the model,
/// the adapters on both, the terminal on everything. Cargo already refuses a crate that uses what it doesn't list;
/// this keeps anyone from listing it.
#[cfg(test)]
mod layers {
    fn deps(manifest: &str) -> Vec<String> {
        let text = std::fs::read_to_string(manifest).unwrap();
        let deps = text.split("[dependencies]").nth(1).unwrap_or("");
        deps.lines().filter_map(|l| l.split('=').next()).map(|n| n.trim().to_string()).filter(|n| n.starts_with("tblr")).collect()
    }

    #[test]
    fn dependencies_point_inward() {
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/..");
        assert_eq!(deps(&format!("{root}/domain/Cargo.toml")), Vec::<String>::new(), "the domain depends on nothing of tblr");
        assert_eq!(deps(&format!("{root}/application/Cargo.toml")), ["tblr-domain"], "the use cases depend only on the domain");
        assert_eq!(deps(&format!("{root}/infrastructure/Cargo.toml")), ["tblr-domain", "tblr-application"]);
    }
}
