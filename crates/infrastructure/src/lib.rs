//! tblr's adapters: they implement the application's ports with the real world. PostgreSQL, MySQL and SQLite
//! (db), the ssh tunnel (ssh), the Keychain (keychain), ~/.tblr (files) and the desktop (clipboard, dark mode).

pub mod db;
pub mod desktop;
pub mod files;
pub mod keychain;
pub mod ssh;
