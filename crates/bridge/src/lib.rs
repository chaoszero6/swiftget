//! Connects the browser plugin to the app.
//!
//! The browser starts `swiftget-host`, which relays messages to the running app over a loopback
//! connection. A random token in a file only this user can read keeps web pages and other users out.
pub mod register;
pub mod server;

/// Fixed by the "key" in the extension's manifest.
pub const EXTENSION_ID: &str = "aopojgcmgmldckoncdolianpnpaekiee";
/// Named in the Firefox build of the plugin.
pub const FIREFOX_ID: &str = "plugin@swiftget.app";
pub const HOST_NAME: &str = "app.swiftget.host";
/// Largest message a browser sends us that we accept.
pub const MAX_MESSAGE: usize = 4 * 1024 * 1024;

#[derive(serde::Serialize, serde::Deserialize)]
pub struct Address {
    pub port: u16,
    pub token: String,
}
