#![allow(dead_code)]

use std::path::PathBuf;
use std::sync::Arc;

use crate::fakes::{OneDevice, Pixels};
use async_trait::async_trait;
use phonedriver::client::{Client, Failure};
use phonedriver::daemon::{Config, Daemon, DeviceSource, Listed, socket};
use phonedriver::mcp::Mcp;
use phonedriver_core::device::{Capabilities, Device, DeviceCore, Gesture};
use phonedriver_core::error::Error;
use phonedriver_core::geometry::Scale;
use phonedriver_core::raw::RawTree;
use phonedriver_core::testing::{Call, FakeDevice};
use serde_json::{Value, json};

pub const PLACE_ORDER: &str = "Place order · $34.10";

pub fn checkout() -> RawTree {
    let node = |cls: &str, text: &str, top: i32, flags: &str, acts: &str| {
        format!(
            r#"{{"p":0,"w":1,"cls":"{cls}","text":"{text}","b":[0,{top},360,{}],"f":"{flags}","a":[{acts}]}}"#,
            top + 50
        )
    };
    let nodes = [
        r#"{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}"#
            .to_string(),
        node("android.widget.TextView", "2 x Pad thai", 100, "vVe", ""),
        node(
            "android.widget.TextView",
            "Deliver to 12 Elm St",
            150,
            "vVe",
            "",
        ),
        node("android.widget.TextView", "Total $34.10", 200, "vVe", ""),
        node("android.widget.Button", "Back", 300, "vVe", r#""tap""#),
        node("android.widget.Button", PLACE_ORDER, 400, "vVe", r#""tap""#),
        node("android.widget.Button", "Send", 0, "vVe", r#""tap""#),
        node(
            "android.widget.Button",
            "Delete photo",
            50,
            "vVe",
            r#""tap""#,
        ),
        node("android.widget.Button", "Install", 550, "vVe", r#""tap""#),
        node(
            "android.widget.EditText",
            "",
            500,
            "vVeEF",
            r#""tap","set_text""#,
        ),
    ];
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.example.shop","bounds":[0,0,360,800]}}],"nodes":[{}]}}"#,
        nodes.join(",")
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

pub fn composer() -> RawTree {
    let json = r#"{"windows":[{"id":1,"type":"application","package":"com.example.chat","bounds":[0,0,360,800]}],"nodes":[
        {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"},
        {"p":0,"w":1,"cls":"android.widget.EditText","text":"","b":[0,500,300,550],"f":"vVeEF","a":["tap","set_text"]},
        {"p":0,"w":1,"cls":"android.widget.Button","text":"Send","b":[300,500,360,550],"f":"vVe","a":["tap"]}]}"#;
    RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap()
}

pub struct Rig {
    pub fake: Arc<FakeDevice>,
    pub socket: PathBuf,
    pub _home: tempfile::TempDir,
    pub _local: Option<tempfile::TempDir>,
}

pub async fn rig() -> Rig {
    rig_showing(checkout()).await
}

pub async fn rig_showing(tree: RawTree) -> Rig {
    rig_of(Arc::new(FakeDevice::new(vec![tree]))).await
}

/// [`OneDevice`] listed under the device's own id, which `replay` reads to tell a Simulator.
struct AsItself(OneDevice);

#[async_trait]
impl DeviceSource for AsItself {
    async fn list(&self) -> Result<Vec<Listed>, Error> {
        let mut listed = self.0.list().await?;
        listed[0].id = self.0.0.info().id.clone();
        Ok(listed)
    }

    async fn connect(&self, id: &str) -> Result<Arc<dyn Device>, Error> {
        self.0.connect(id).await
    }
}

pub async fn rig_of(fake: Arc<FakeDevice>) -> Rig {
    let mut info = fake.info().clone();
    info.capabilities |= Capabilities::SCREENSHOT;
    let device: Arc<dyn Device> = Arc::new(Pixels(fake.clone(), info));
    let home = tempfile::tempdir().unwrap();
    let daemon = Daemon::new(
        Arc::new(AsItself(OneDevice(device))),
        Config {
            home: home.path().to_path_buf(),
        },
    );
    let socket = test_socket(home.path(), "daemon.sock");
    let listener = socket::listen(&socket).await.unwrap();
    tokio::spawn(daemon.serve_on(listener));
    if !through_the_farm_requested() {
        return Rig {
            fake,
            socket,
            _home: home,
            _local: None,
        };
    }
    through_the_farm(fake, socket, home).await
}

/// The same rig with the daemon on another machine: the clients talk to a daemon with no device, which reaches this one
/// over the farm's link, so every guard test runs through `phonedriver farm up`'s path when `PHONEDRIVER_TEST_THROUGH_FARM` is set.
async fn through_the_farm(
    fake: Arc<FakeDevice>,
    host: PathBuf,
    host_home: tempfile::TempDir,
) -> Rig {
    let local_home = tempfile::tempdir().unwrap();
    let socket = farm_front(host, host_home.path().to_path_buf(), local_home.path()).await;
    Rig {
        fake,
        socket,
        _home: host_home,
        _local: Some(local_home),
    }
}

pub fn through_the_farm_requested() -> bool {
    std::env::var_os("PHONEDRIVER_TEST_THROUGH_FARM").is_some()
}

/// A daemon with no device whose one farm host is the daemon listening on `host`; its socket.
pub async fn farm_front(
    host: PathBuf,
    host_home: PathBuf,
    local_home: &std::path::Path,
) -> PathBuf {
    use phonedriver::farm::bridge;
    use phonedriver::farm::link::Transport;
    let local = Daemon::new(
        Arc::new(NoDevices),
        Config {
            home: local_home.to_path_buf(),
        },
    );
    let connect: phonedriver::farm::link::Connect = Arc::new(move || {
        let (host, host_home) = (host.clone(), host_home.clone());
        Box::pin(async move {
            let (agent, far) = tokio::io::duplex(1 << 20);
            let (agent_read, agent_write) = tokio::io::split(agent);
            let (far_read, far_write) = tokio::io::split(far);
            tokio::spawn(bridge::serve(far_read, far_write, host, host_home));
            Ok(Transport {
                read: Box::new(agent_read),
                write: Box::new(agent_write),
                stderr: Default::default(),
                keep: Box::new(()),
            })
        })
    });
    local.farm_add("farmbox", "farmbox", connect).await.unwrap();
    let socket = test_socket(local_home, "daemon.sock");
    let listener = socket::listen(&socket).await.unwrap();
    tokio::spawn(local.serve_on(listener));
    socket
}

struct NoDevices;

#[async_trait::async_trait]
impl phonedriver::daemon::DeviceSource for NoDevices {
    async fn list(
        &self,
    ) -> Result<Vec<phonedriver::daemon::Listed>, phonedriver_core::error::Error> {
        Ok(vec![])
    }

    async fn connect(&self, id: &str) -> Result<Arc<dyn Device>, phonedriver_core::error::Error> {
        Err(phonedriver_core::error::Error::DeviceGone { id: id.into() })
    }
}

impl Rig {
    pub async fn act(&self, action: Value, approval: Option<&str>) -> Result<Value, Failure> {
        self.act_asking(action, approval, &[]).await
    }

    pub async fn act_asking(
        &self,
        action: Value,
        approval: Option<&str>,
        ask: &[&str],
    ) -> Result<Value, Failure> {
        let mut c = Client::connect_to(&self.socket, "guard-test")
            .await
            .unwrap();
        let mut p = json!({"action": action, "settle": false, "ask": ask});
        if let Some(a) = approval {
            p["approval"] = json!(a);
        }
        c.call("act", p).await
    }

    /// An MCP server for this rig's device alone, so a `PHONEDRIVER_DEVICE` in the environment cannot send it elsewhere.
    pub fn mcp(&self) -> Mcp {
        Mcp::new(Some(self.socket.clone()), "mcp-guard".into())
            .pinned(Some(self.fake.info().id.clone()))
    }

    /// The human token of the daemon the clients talk to, which the live page presents (decision D1160).
    pub fn human(&self) -> String {
        let home = self._local.as_ref().unwrap_or(&self._home);
        std::fs::read_to_string(phonedriver::daemon::human::file(home.path())).unwrap()
    }

    pub fn named(&self, id: &str) -> String {
        match self._local {
            Some(_) => format!("farmbox/{id}"),
            None => id.to_string(),
        }
    }

    pub fn gestures(&self) -> usize {
        self.fake
            .calls()
            .iter()
            .filter(|c| matches!(c, Call::Gesture(Gesture { .. })))
            .count()
    }
}

pub fn test_socket(home: &std::path::Path, name: &str) -> std::path::PathBuf {
    if cfg!(windows) {
        let scope = home.file_name().unwrap().to_string_lossy();
        std::path::PathBuf::from(format!(
            r"\\.\pipe\phonedriver-test-{}-{scope}-{name}",
            std::process::id()
        ))
    } else {
        home.join("run").join(name)
    }
}
