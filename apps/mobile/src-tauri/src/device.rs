//! Calls into the Android side (DevicePlugin.kt). Other systems get harmless stand-ins for testing.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Link {
    pub url: Option<String>,
    pub referer: Option<String>,
    pub user_agent: Option<String>,
    pub cookie: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Folder {
    pub uri: Option<String>,
    pub name: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct Info {
    pub name: String,
    pub unmetered: bool,
}

type Res<T> = Result<T, String>;

#[cfg(target_os = "android")]
mod imp {
    use super::*;
    use serde::de::DeserializeOwned;
    use serde_json::{json, Value};
    use tauri::{plugin::PluginHandle, Wry};

    pub struct Device(pub PluginHandle<Wry>);

    impl Device {
        async fn call<T: DeserializeOwned + Send + 'static>(&self, name: &str, args: Value) -> Res<T> {
            self.0.run_mobile_plugin_async(name, args).await.map_err(|e| e.to_string())
        }
        pub async fn shared(&self) -> Res<Link> {
            self.call("shared", json!({})).await
        }
        pub async fn info(&self) -> Res<Info> {
            self.call("device", json!({})).await
        }
        pub async fn multicast(&self, on: bool) -> Res<()> {
            self.call::<Value>("multicast", json!({ "on": on })).await.map(|_| ())
        }
        pub async fn active(&self, count: usize, text: &str) -> Res<()> {
            self.call::<Value>("active", json!({ "count": count, "text": text })).await.map(|_| ())
        }
        pub async fn pick_folder(&self) -> Res<Folder> {
            self.call("pickFolder", json!({})).await
        }
        pub async fn export(&self, path: &str, name: &str, folder: Option<&str>) -> Res<String> {
            let v: Value = self.call("export", json!({ "path": path, "name": name, "folder": folder })).await?;
            v["uri"].as_str().map(str::to_string).ok_or_else(|| "The file could not be saved".into())
        }
        pub async fn open_file(&self, uri: &str, name: &str) -> Res<()> {
            self.call::<Value>("openFile", json!({ "uri": uri, "name": name })).await.map(|_| ())
        }
        pub async fn browse(&self) -> Res<()> {
            self.call::<Value>("browse", json!({})).await.map(|_| ())
        }
    }
}

#[cfg(not(target_os = "android"))]
mod imp {
    use super::*;

    pub struct Device;

    impl Device {
        pub async fn shared(&self) -> Res<Link> {
            Ok(Link::default())
        }
        pub async fn info(&self) -> Res<Info> {
            Ok(Info { name: "Test phone".into(), unmetered: true })
        }
        pub async fn multicast(&self, _: bool) -> Res<()> {
            Ok(())
        }
        pub async fn active(&self, _: usize, _: &str) -> Res<()> {
            Ok(())
        }
        pub async fn pick_folder(&self) -> Res<Folder> {
            Ok(Folder::default())
        }
        pub async fn export(&self, path: &str, _: &str, _: Option<&str>) -> Res<String> {
            Ok(format!("file://{path}"))
        }
        pub async fn open_file(&self, _: &str, _: &str) -> Res<()> {
            Ok(())
        }
        pub async fn browse(&self) -> Res<()> {
            Ok(())
        }
    }
}

pub use imp::Device;
