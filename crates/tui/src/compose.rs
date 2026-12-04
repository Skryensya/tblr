//! The composition root: the only place that knows every layer. It puts the infrastructure's adapters behind the
//! application's ports and hands them to the app. main.rs and the tests start from here.

use std::rc::Rc;

use tblr_application::connections::Connections;
use tblr_application::workspace::Stores;
use tblr_infrastructure::db::TokioConnector;
use tblr_infrastructure::files::{FileStores, TomlProfiles};
use tblr_infrastructure::keychain::Keychain;
use tokio::runtime::Handle;

use crate::app::App;

pub fn app(rt: Handle, demo: bool, resume: Option<Vec<u8>>) -> App {
    let (tx, rx) = std::sync::mpsc::channel();
    let connector = Rc::new(TokioConnector::new(rt, tx));
    let secrets = Rc::new(Keychain);
    let files = Rc::new(FileStores);
    let stores = Stores { history: files.clone(), drafts: files.clone(), saved: files.clone(), log: files };
    let conns = Connections::new(Box::new(TomlProfiles), secrets.clone(), connector);
    App::new(conns, secrets, stores, rx, demo, resume)
}
