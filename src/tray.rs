use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use calloop::channel::Sender;
use zbus::blocking::Connection;
use zbus::zvariant::{OwnedValue, Value};

use crate::images::{DecodedImage, ImageStore};
use crate::AppEvent;

const MAX_TRAY_ITEMS: usize = 64;
const MAX_LABEL_CHARS: usize = 512;

fn truncate_chars(text: &str, max_chars: usize) -> String {
    match text.char_indices().nth(max_chars) {
        Some((end, _)) => text[..end].to_string(),
        None => text.to_string(),
    }
}

#[derive(Clone, Debug)]
pub struct TrayItem {
    pub service: String,
    pub path: String,
    pub id: String,
    pub title: String,
    pub icon_name: String,
    pub pixmap: Option<Arc<DecodedImage>>,
    pub menu_path: String,
    pub is_menu: bool,
}

#[derive(Clone, Debug)]
pub struct TrayMenuEntry {
    pub id: i32,
    pub label: String,
    pub enabled: bool,
    pub separator: bool,
    pub checkable: bool,
    pub radio: bool,
    pub checked: bool,
    pub partial: bool,
    /// App-provided children-display="submenu"; children stay inline in the
    /// flattened DBusMenu order, indented by depth.
    pub submenu: bool,
    pub depth: u8,
    pub icon: String,
}

pub enum TrayEvent {
    Upsert(TrayItem),
    Remove(String),
    Menu { service: String, path: String, id: i32, entries: Vec<TrayMenuEntry> },
}

enum Wake {
    Registered(String),
    ItemSignal(String),
    OwnerGone(String),
}

#[derive(Clone, Debug)]
struct TrackedItem {
    bus: String,
    path: String,
    owner: String,
}

struct WatcherShared {
    items: Mutex<Vec<TrackedItem>>,
    host: Mutex<bool>,
    conn: OnceLock<Connection>,
    wake: std::sync::mpsc::Sender<Wake>,
}

impl WatcherShared {
    fn emit_registered(&self, service: &str) {
        if let Some(conn) = self.conn.get() {
            let _ = conn.emit_signal(
                None::<&str>,
                "/StatusNotifierWatcher",
                "org.kde.StatusNotifierWatcher",
                "StatusNotifierItemRegistered",
                &(service,),
            );
        }
    }

    fn emit_unregistered(&self, service: &str) {
        if let Some(conn) = self.conn.get() {
            let _ = conn.emit_signal(
                None::<&str>,
                "/StatusNotifierWatcher",
                "org.kde.StatusNotifierWatcher",
                "StatusNotifierItemUnregistered",
                &(service,),
            );
        }
    }

    fn register(&self, bus: String, path: String, owner: String) {
        if bus.is_empty() || bus.len() > 255 {
            return;
        }
        {
            let mut items = self.items.lock().unwrap();
            if let Some(existing) = items
                .iter_mut()
                .find(|item| item.bus == bus && item.path == path)
            {
                // Re-registration may come from a new connection while the
                // old owner's NameOwnerChanged is still in flight.
                existing.owner = owner;
                drop(items);
                let _ = self.wake.send(Wake::Registered(bus));
                return;
            }
            if items.len() >= MAX_TRAY_ITEMS {
                return;
            }
            items.push(TrackedItem {
                bus: bus.clone(),
                path,
                owner,
            });
        }
        self.emit_registered(&bus);
        self.emit_host_changed();
        // Fetch the item immediately instead of waiting for the next poll.
        let _ = self.wake.send(Wake::Registered(bus));
    }

    fn remove_where<F>(&self, matches: F) -> Vec<TrackedItem>
    where
        F: Fn(&TrackedItem) -> bool,
    {
        let removed = {
            let mut items = self.items.lock().unwrap();
            let mut removed = Vec::new();
            let mut kept = Vec::with_capacity(items.len());
            for item in items.drain(..) {
                if matches(&item) {
                    removed.push(item);
                } else {
                    kept.push(item);
                }
            }
            *items = kept;
            removed
        };
        for item in &removed {
            self.emit_unregistered(&item.bus);
        }
        removed
    }

    fn items_matching_owner(&self, owner: &str) -> Vec<TrackedItem> {
        self.items
            .lock()
            .unwrap()
            .iter()
            .filter(|item| item.owner == owner || item.bus == owner)
            .cloned()
            .collect()
    }

    fn items_snapshot(&self) -> Vec<TrackedItem> {
        self.items.lock().unwrap().clone()
    }

    fn emit_host_changed(&self) {
        if let Some(conn) = self.conn.get() {
            let _ = conn.emit_signal(
                None::<&str>,
                "/StatusNotifierWatcher",
                "org.kde.StatusNotifierWatcher",
                "StatusNotifierHostRegistered",
                &(),
            );
        }
    }
}

struct Watcher {
    shared: Arc<WatcherShared>,
}

#[zbus::interface(name = "org.kde.StatusNotifierWatcher")]
impl Watcher {
    fn register_status_notifier_item(
        &self,
        service: String,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) {
        let owner = header.sender().map(|s| s.to_string());
        if service.starts_with('/') {
            // Object-path form: the item lives on the caller's connection.
            if let Some(owner) = owner {
                self.shared.register(owner.clone(), service, owner);
            }
        } else {
            self.shared.register(
                service,
                "/StatusNotifierItem".to_string(),
                owner.unwrap_or_default(),
            );
        }
    }

    fn register_status_notifier_host(
        &self,
        _service: String,
        #[zbus(header)] _header: zbus::message::Header<'_>,
    ) {
        *self.shared.host.lock().unwrap() = true;
        self.shared.emit_host_changed();
    }

    #[zbus(property)]
    fn registered_status_notifier_items(&self) -> Vec<String> {
        self.shared
            .items
            .lock()
            .unwrap()
            .iter()
            .map(|item| item.bus.clone())
            .collect()
    }

    #[zbus(property)]
    fn is_status_notifier_host_registered(&self) -> bool {
        *self.shared.host.lock().unwrap()
    }

    #[zbus(property)]
    fn protocol_version(&self) -> i32 {
        0
    }
}

pub fn start(tx: Sender<AppEvent>) {
    let (wake_tx, wake_rx) = std::sync::mpsc::channel::<Wake>();
    let shared = Arc::new(WatcherShared {
        items: Mutex::new(Vec::new()),
        host: Mutex::new(true),
        conn: OnceLock::new(),
        wake: wake_tx.clone(),
    });
    let watcher = Watcher {
        shared: shared.clone(),
    };
    let shared_thread = shared.clone();
    let tx_thread = tx.clone();
    std::thread::Builder::new()
        .name("tray-watcher".into())
        .spawn(move || {
            let pid = std::process::id();
            let host_name = format!("org.kde.StatusNotifierHost-{pid}");
            let result = zbus::blocking::connection::Builder::session()
                .map(|b| b.method_timeout(Duration::from_millis(1000)))
                .and_then(|b| b.name("org.kde.StatusNotifierWatcher"))
                .and_then(|b| b.serve_at("/StatusNotifierWatcher", watcher))
                .and_then(|b| b.build());
            match result {
                Ok(conn) => {
                    let _ = shared_thread.conn.set(conn.clone());
                    let _ = conn.request_name(host_name.as_str());

                    // React to tray item changes and disappearances as they
                    // happen instead of polling slowly for them.
                    let owner_rule = (|| -> zbus::Result<zbus::MatchRule<'static>> {
                        Ok(zbus::MatchRule::builder()
                            .msg_type(zbus::message::Type::Signal)
                            .sender("org.freedesktop.DBus")?
                            .interface("org.freedesktop.DBus")?
                            .member("NameOwnerChanged")?
                            .build())
                    })();
                    spawn_signal_listener(
                        conn.clone(),
                        wake_tx.clone(),
                        owner_rule,
                        "tray-name-watch",
                        |msg| {
                            let body = msg.body();
                            let Ok((name, _old, new_owner)) =
                                body.deserialize::<(String, String, String)>()
                            else {
                                return None;
                            };
                            new_owner.is_empty().then_some(Wake::OwnerGone(name))
                        },
                    );
                    let item_rule = (|| -> zbus::Result<zbus::MatchRule<'static>> {
                        Ok(zbus::MatchRule::builder()
                            .msg_type(zbus::message::Type::Signal)
                            .interface("org.kde.StatusNotifierItem")?
                            .build())
                    })();
                    spawn_signal_listener(
                        conn.clone(),
                        wake_tx.clone(),
                        item_rule,
                        "tray-item-watch",
                        |msg| {
                            msg.header()
                                .sender()
                                .map(|sender| Wake::ItemSignal(sender.to_string()))
                        },
                    );
                    let prop_rule = (|| -> zbus::Result<zbus::MatchRule<'static>> {
                        Ok(zbus::MatchRule::builder()
                            .msg_type(zbus::message::Type::Signal)
                            .interface("org.freedesktop.DBus.Properties")?
                            .member("PropertiesChanged")?
                            .add_arg("org.kde.StatusNotifierItem")?
                            .build())
                    })();
                    spawn_signal_listener(
                        conn.clone(),
                        wake_tx.clone(),
                        prop_rule,
                        "tray-prop-watch",
                        |msg| {
                            msg.header()
                                .sender()
                                .map(|sender| Wake::ItemSignal(sender.to_string()))
                        },
                    );

                    // Fast retries cover items that export their object just
                    // after registering; the 5s fallback catches updates from
                    // items that do not emit change signals.
                    let mut retries: Vec<(Instant, TrackedItem, u8)> = Vec::new();
                    let mut last_poll = Instant::now();
                    loop {
                        let now = Instant::now();
                        let next_poll = last_poll + Duration::from_secs(5);
                        let next_retry = retries.iter().map(|(at, _, _)| *at).min();
                        let deadline = next_retry.map_or(next_poll, |r| r.min(next_poll));
                        let timeout = deadline.saturating_duration_since(now);
                        match wake_rx.recv_timeout(timeout) {
                            Ok(Wake::Registered(bus)) => {
                                if let Some(item) = shared_thread
                                    .items_snapshot()
                                    .into_iter()
                                    .find(|item| item.bus == bus)
                                {
                                    if !fetch_item(&conn, &item, &tx_thread) {
                                        retries.push((
                                            Instant::now() + Duration::from_millis(80),
                                            item,
                                            1,
                                        ));
                                    }
                                }
                            }
                            Ok(Wake::ItemSignal(owner)) => {
                                for item in shared_thread.items_matching_owner(&owner) {
                                    let _ = fetch_item(&conn, &item, &tx_thread);
                                }
                            }
                            Ok(Wake::OwnerGone(name)) => {
                                let removed = shared_thread
                                    .remove_where(|item| item.bus == name || item.owner == name);
                                for item in removed {
                                    let _ = tx_thread
                                        .send(AppEvent::Tray(TrayEvent::Remove(item.bus)));
                                }
                            }
                            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                        }
                        let now = Instant::now();
                        if now >= last_poll + Duration::from_secs(5) {
                            last_poll = now;
                            for item in shared_thread.items_snapshot() {
                                if !bus_alive(&conn, &item.bus) {
                                    let removed = shared_thread.remove_where(|tracked| {
                                        tracked.bus == item.bus && tracked.path == item.path
                                    });
                                    for item in removed {
                                        let _ = tx_thread
                                            .send(AppEvent::Tray(TrayEvent::Remove(item.bus)));
                                    }
                                } else {
                                    let _ = fetch_item(&conn, &item, &tx_thread);
                                }
                            }
                        }
                        let mut i = 0;
                        while i < retries.len() {
                            if retries[i].0 <= now {
                                let (_, item, attempt) = retries.swap_remove(i);
                                if !fetch_item(&conn, &item, &tx_thread) && attempt < 3 {
                                    let delay = 80u64 << attempt;
                                    retries.push((
                                        now + Duration::from_millis(delay),
                                        item,
                                        attempt + 1,
                                    ));
                                }
                            } else {
                                i += 1;
                            }
                        }
                    }
                }
                Err(err) => {
                    crate::notifications::log(&format!("tray watcher unavailable: {err}"));
                }
            }
        })
        .ok();
}

fn spawn_signal_listener<F>(
    conn: Connection,
    wake_tx: std::sync::mpsc::Sender<Wake>,
    rule: zbus::Result<zbus::MatchRule<'static>>,
    thread_name: &'static str,
    map: F,
) where
    F: Fn(&zbus::Message) -> Option<Wake> + Send + 'static,
{
    let rule = match rule {
        Ok(rule) => rule,
        Err(err) => {
            crate::notifications::log(&format!("tray {thread_name} rule: {err}"));
            return;
        }
    };
    let _ = std::thread::Builder::new()
        .name(thread_name.into())
        .spawn(move || {
            let Ok(iter) =
                zbus::blocking::MessageIterator::for_match_rule(rule, &conn, Some(256))
            else {
                return;
            };
            for msg in iter {
                let Ok(msg) = msg else { break };
                if let Some(event) = map(&msg) {
                    if wake_tx.send(event).is_err() {
                        break;
                    }
                }
            }
        });
}

fn bus_alive(conn: &Connection, service: &str) -> bool {
    if service.starts_with('/') {
        return true;
    }
    conn.call_method(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        Some("org.freedesktop.DBus"),
        "NameHasOwner",
        &(service,),
    )
    .ok()
    .and_then(|reply| reply.body().deserialize::<bool>().ok())
    .unwrap_or(false)
}

fn fetch_item(conn: &Connection, tracked: &TrackedItem, tx: &Sender<AppEvent>) -> bool {
    if tracked.bus.is_empty() {
        return false;
    }
    let Ok(reply) = conn.call_method(
        Some(tracked.bus.as_str()),
        tracked.path.as_str(),
        Some("org.freedesktop.DBus.Properties"),
        "GetAll",
        &("org.kde.StatusNotifierItem",),
    ) else {
        return false;
    };
    let Ok(props) = reply.body().deserialize::<HashMap<String, OwnedValue>>() else {
        return false;
    };
    let get_string = |key: &str| {
        props
            .get(key)
            .and_then(|v| v.downcast_ref::<String>().ok())
            .unwrap_or_default()
    };
    let id = truncate_chars(&get_string("Id"), 256);
    let title = {
        let title = get_string("Title");
        if title.is_empty() {
            get_string("ToolTip")
        } else {
            title
        }
    };
    let title = truncate_chars(&title, MAX_LABEL_CHARS);
    let icon_name = truncate_chars(&get_string("IconName"), 256);
    let pixmap = props
        .get("IconPixmap")
        .and_then(|v| zbus::zvariant::Value::try_from(v).ok())
        .and_then(|v| v.downcast::<Vec<(i32, i32, Vec<u8>)>>().ok())
        .and_then(|list| {
            list.iter()
                .max_by_key(|(w, h, _)| (*w as i64) * (*h as i64))
                .and_then(|(w, h, data)| ImageStore::from_argb32(*w, *h, data))
                .map(Arc::new)
        });
    let menu_path = props
        .get("Menu")
        .and_then(|v| v.downcast_ref::<zbus::zvariant::ObjectPath<'_>>().ok())
        .map(|p| truncate_chars(&p.to_string(), 2048))
        .unwrap_or_default();
    let is_menu = props
        .get("ItemIsMenu")
        .and_then(|v| v.downcast_ref::<bool>().ok())
        .unwrap_or(false);
    let item = TrayItem {
        service: tracked.bus.clone(),
        path: tracked.path.clone(),
        id,
        title,
        icon_name,
        pixmap,
        menu_path,
        is_menu,
    };
    let _ = tx.send(AppEvent::Tray(TrayEvent::Upsert(item)));
    true
}

pub fn activate(item: &TrayItem, x: i32, y: i32) {
    if let Ok(conn) = Connection::session() {
        let _ = conn.call_method(
            Some(item.service.as_str()),
            item.path.as_str(),
            Some("org.kde.StatusNotifierItem"),
            "Activate",
            &(x, y),
        );
    }
}

pub fn fetch_menu(item: TrayItem, tx: Sender<AppEvent>) {
    std::thread::spawn(move || {
        let Ok(conn) = Connection::session() else {
            return;
        };
        if item.menu_path.is_empty() {
            return;
        }
        let _ = conn.call_method(
            Some(item.service.as_str()),
            item.menu_path.as_str(),
            Some("com.canonical.dbusmenu"),
            "AboutToShow",
            &(0i32,),
        );
        let reply = conn.call_method(
            Some(item.service.as_str()),
            item.menu_path.as_str(),
            Some("com.canonical.dbusmenu"),
            "GetLayout",
            &(0i32, -1i32, Vec::<String>::new()),
        );
        let Ok(reply) = reply else {
            return;
        };
        let parsed: Result<(u32, (i32, HashMap<String, OwnedValue>, Vec<OwnedValue>)), _> =
            reply.body().deserialize();
        let Ok((_revision, layout)) = parsed else {
            return;
        };
        let mut entries = Vec::new();
        flatten_layout(&layout, &mut entries, 0);
        entries.truncate(120);
        let _ = tx.send(AppEvent::Tray(TrayEvent::Menu {
            service: item.service,
            path: item.menu_path,
            id: 0,
            entries,
        }));
    });
}

fn prop_str(map: &HashMap<String, OwnedValue>, key: &str) -> Option<String> {
    map.get(key).and_then(|v| {
        v.downcast_ref::<String>()
            .ok()
            .or_else(|| v.downcast_ref::<&str>().ok().map(|s| s.to_string()))
    })
}

fn prop_bool(map: &HashMap<String, OwnedValue>, key: &str, default: bool) -> bool {
    map.get(key)
        .and_then(|v| v.downcast_ref::<bool>().ok())
        .unwrap_or(default)
}

fn prop_i32(map: &HashMap<String, OwnedValue>, key: &str, default: i32) -> i32 {
    map.get(key)
        .and_then(|v| v.downcast_ref::<i32>().ok())
        .unwrap_or(default)
}

fn flatten_layout(
    node: &(i32, HashMap<String, OwnedValue>, Vec<OwnedValue>),
    out: &mut Vec<TrayMenuEntry>,
    depth: usize,
) {
    if depth > 6 || out.len() > 200 {
        return;
    }
    let (id, props, children) = node;
    if !prop_bool(props, "visible", true) {
        return;
    }
    let kind = prop_str(props, "type").unwrap_or_default();
    let separator = kind == "separator";
    let label = truncate_chars(&prop_str(props, "label").unwrap_or_default(), MAX_LABEL_CHARS);
    let icon = truncate_chars(&prop_str(props, "icon-name").unwrap_or_default(), 256);
    let toggle_type = prop_str(props, "toggle-type").unwrap_or_default();
    let toggle_state = prop_i32(props, "toggle-state", 0);
    let submenu = prop_str(props, "children-display").as_deref() == Some("submenu");
    if *id != 0 || separator || !label.is_empty() {
        out.push(TrayMenuEntry {
            id: *id,
            label,
            enabled: prop_bool(props, "enabled", true),
            separator,
            checkable: !toggle_type.is_empty(),
            radio: toggle_type == "radio",
            checked: !toggle_type.is_empty() && toggle_state == 1,
            partial: toggle_state == 2,
            submenu,
            depth: depth.saturating_sub(1).min(8) as u8,
            icon,
        });
    }
    for child in children {
        if let Ok(child) = child.downcast_ref::<(i32, HashMap<String, OwnedValue>, Vec<OwnedValue>)>() {
            flatten_layout(&child, out, depth + 1);
        }
    }
}

pub fn menu_event(service: &str, menu_path: &str, id: i32) {
    if let Ok(conn) = Connection::session() {
        let value = Value::from(0i32);
        let timestamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as u32)
            .unwrap_or(0);
        let _ = conn.call_method(
            Some(service),
            menu_path,
            Some("com.canonical.dbusmenu"),
            "Event",
            &(id, "clicked", value, timestamp),
        );
    }
}
