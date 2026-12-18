pub mod apps;
pub mod interfaces;
pub mod ping;
pub mod tcp;

use std::sync::atomic::Ordering;
use std::thread::JoinHandle;

use crate::config::Config;
use crate::state::{lock_shared, SharedRef};

pub fn spawn_all(shared: &SharedRef, cfg: &Config) -> Vec<JoinHandle<()>> {
    let mut handles = Vec::new();
    handles.push(interfaces::spawn(shared.clone(), cfg));
    handles.extend(ping::spawn(shared.clone(), cfg));
    handles.push(tcp::spawn(shared.clone()));
    if let Some(h) = apps::spawn(shared.clone(), cfg) {
        handles.push(h);
    }
    handles
}

pub fn shutdown(shared: &SharedRef, handles: Vec<JoinHandle<()>>) {
    {
        let s = lock_shared(shared);
        s.running.store(false, Ordering::Relaxed);
    }
    lock_shared(shared).kill_children();
    for h in handles {
        let _ = h.join();
    }
}
