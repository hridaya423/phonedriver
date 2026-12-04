//! The devices of `--on` for `store-shots`, `diff-builds` (decision D1131) and `matrix` (decision D1179).
//! `store-shots` and `diff-builds` work each by a session of its own, so that their leases never collide.

use std::collections::VecDeque;
use std::sync::Mutex;

use serde_json::{Value, json};

use crate::client::{Client, Failure};

/// Work that devices take from the front as each becomes free.
pub(crate) struct Queue<T>(Mutex<VecDeque<T>>);

impl<T> Queue<T> {
    pub fn new(work: impl IntoIterator<Item = T>) -> Queue<T> {
        Queue(Mutex::new(work.into_iter().collect()))
    }

    pub fn take(&self) -> Option<T> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).pop_front()
    }
}

#[derive(Clone)]
pub(crate) struct Listed {
    pub name: String,
    pub id: String,
}

impl Listed {
    pub fn local(&self) -> &str {
        local(&self.id)
    }
}

pub(crate) fn local(id: &str) -> &str {
    id.rsplit_once('/').map_or(id, |(_, local)| local)
}

pub(crate) async fn resolve(main: &mut Client, names: &[String]) -> Result<Vec<Listed>, Failure> {
    let mut found: Vec<Listed> = Vec::new();
    for name in names {
        let reply = main.call("device", json!({"device": name})).await?;
        let id = reply["device"].as_str().unwrap_or_default().to_string();
        if found.iter().any(|d| d.id == id) {
            return Err(Failure::Local(format!(
                "`--on` names {id} twice: list each device once"
            )));
        }
        found.push(Listed {
            name: name.clone(),
            id,
        });
    }
    Ok(found)
}

pub(crate) struct Worker {
    pub device: Listed,
    pub client: Client,
}

impl Worker {
    pub fn with(&self) -> impl Fn(Value) -> Value + Send + Sync + use<> {
        let name = self.device.name.clone();
        move |mut p: Value| {
            p["device"] = json!(name);
            p
        }
    }

    /// Gives up the device, so that the caller's next command does not wait for this session's lease to lapse.
    pub async fn release(&mut self) {
        let with = self.with();
        let _ = self.client.call("release", with(json!({}))).await;
    }
}

pub(crate) async fn release(workers: &mut [Worker]) {
    for worker in workers {
        worker.release().await;
    }
}

/// A connection for each device under the session `<caller's>:on:<id>`, with the caller's standing orders. A lease
/// the caller's own session holds on a listed device is given up first.
pub(crate) async fn open(main: &mut Client, devices: &[Listed]) -> Result<Vec<Worker>, Failure> {
    let orders = main.call("expect", json!({})).await?["orders"].clone();
    let mut workers = Vec::new();
    for device in devices {
        let step: Result<Worker, Failure> = async {
            main.call("release", json!({"device": device.name})).await?;
            let mut client =
                Client::connect(format!("{}:on:{}", main.session(), device.id)).await?;
            client.call("expect", json!({"set": orders})).await?;
            Ok(Worker {
                device: device.clone(),
                client,
            })
        }
        .await;
        match step {
            Ok(w) => workers.push(w),
            Err(e) => {
                release(&mut workers).await;
                return Err(e);
            }
        }
    }
    Ok(workers)
}
