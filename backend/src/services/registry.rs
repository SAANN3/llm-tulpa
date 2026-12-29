use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Weak};
use std::sync::atomic::{AtomicU64, Ordering};

use tokio::sync::RwLock;

pub trait Registrable {
    fn registration_name(&self) -> &str;
    fn validate_registration(&self) -> Result<(), String>;
}

static NEXT_LEASE: AtomicU64 = AtomicU64::new(1);

/// Stores builtins and plugin registrations by scope and name.
///
/// Builtins and plugin items share one map. A plugin's rows are tagged with its lease:
/// disabling the plugin drops them, and a publish that started before that drop is rejected.
/// A second counter on the same lease is the external process. Bumping it drops only that
/// plugin's per-user items and rejects a publish from the process that just exited, while
/// the plugin's global items stay until the plugin itself is disabled.
///
/// Entries are stored as `Arc<T>` so a caller can hold one past an `.await` without
/// keeping this lock.
pub struct Registry<T: ?Sized> {
    items: RwLock<HashMap<(Option<i64>, String), Registered<T>>>,
}

struct Registered<T: ?Sized> {
    item: Arc<T>,
    lease: Option<u64>,
}

/// Generations at the start of a publish. Compared again under the same lock that bumps them.
#[derive(Clone, Copy)]
struct Ticket {
    lease: u64,
    instance: u64,
    process: u64,
}

/// One plugin's handle on [`Registry`]. Cloned into every `PluginEnv` for that plugin.
pub struct RegistryControl<T: ?Sized> {
    service: Weak<Registry<T>>,
    lease: Arc<Lease>,
}

impl<T: ?Sized> Clone for RegistryControl<T> {
    fn clone(&self) -> Self {
        Self { service: self.service.clone(), lease: self.lease.clone() }
    }
}

struct Lease {
    id: u64,
    instance: AtomicU64,
    process: AtomicU64,
}

impl<T: Registrable + ?Sized> Registry<T> {
    /// Panics if two static items share a `registration_name()`.
    pub fn new(items: Vec<Box<T>>) -> Self {
        let mut map = HashMap::with_capacity(items.len());
        for item in items {
            let name = item.registration_name().to_string();
            let arc: Arc<T> = Arc::from(item);
            if map.insert((None, name.clone()), Registered { item: arc, lease: None }).is_some() {
                panic!("Name collision: multiple static items registered with name '{name}'");
            }
        }
        Self { items: RwLock::new(map) }
    }

    pub fn control(self: &Arc<Self>) -> RegistryControl<T> {
        RegistryControl {
            service: Arc::downgrade(self),
            lease: Arc::new(Lease {
                id: NEXT_LEASE.fetch_add(1, Ordering::Relaxed),
                instance: AtomicU64::new(1),
                process: AtomicU64::new(1),
            }),
        }
    }

    pub(super) async fn get(&self, user_id: i64, registration_name: &str) -> Option<Arc<T>> {
        let map = self.items.read().await;
        map.get(&(Some(user_id), registration_name.to_string()))
            .or_else(|| map.get(&(None, registration_name.to_string())))
            .map(|entry| entry.item.clone())
    }

    pub(super) async fn snapshot(&self, user_id: i64) -> Vec<Arc<T>> {
        let map = self.items.read().await;
        let mut items: Vec<_> = map.iter()
            .filter(|(key, _)| key.0.is_none() || key.0 == Some(user_id))
            .map(|(_, entry)| entry.item.clone())
            .collect();
        items.sort_by(|a, b| a.registration_name().cmp(b.registration_name()));
        items
    }

    pub async fn user_deleted(&self, user_id: i64) {
        self.items.write().await.retain(|key, _| key.0 != Some(user_id));
    }

    /// Global scope (`None`) meets every user. Two user scopes meet only when they are the same user.
    fn scopes_overlap(existing: Option<i64>, publishing: Option<i64>) -> bool {
        existing.is_none() || publishing.is_none() || existing == publishing
    }

    fn replace(
        map: &mut HashMap<(Option<i64>, String), Registered<T>>,
        ticket: Ticket,
        instance: u64,
        process: u64,
        user_id: Option<i64>,
        items: Vec<Box<T>>,
    ) -> Result<(), RegistryError> {
        if ticket.instance != instance || ticket.process != process {
            return Err(RegistryError::Inactive);
        }
        let mut incoming = HashSet::new();
        for item in &items {
            let name = item.registration_name();
            item.validate_registration().map_err(RegistryError::InvalidSchema)?;
            if !incoming.insert(name) {
                return Err(RegistryError::Collision(name.to_string()));
            }
            // A global name is taken for every user. A per-user name is taken for that user
            // and also blocks a new global of the same name. This plugin's own rows in the
            // scope being replaced do not count: they are about to be removed.
            let taken = map.iter().any(|(key, entry)| {
                let same_scope = key.0 == user_id && entry.lease == Some(ticket.lease);
                key.1 == name && Self::scopes_overlap(key.0, user_id) && !same_scope
            });
            if taken {
                return Err(RegistryError::Collision(name.to_string()));
            }
        }
        map.retain(|key, entry| !(key.0 == user_id && entry.lease == Some(ticket.lease)));
        for item in items {
            map.insert((user_id, item.registration_name().to_string()), Registered {
                item: Arc::from(item),
                lease: Some(ticket.lease),
            });
        }
        Ok(())
    }
}

impl<T: Registrable + ?Sized> RegistryControl<T> {
    fn ticket(&self) -> Ticket {
        Ticket {
            lease: self.lease.id,
            instance: self.lease.instance.load(Ordering::Relaxed),
            process: self.lease.process.load(Ordering::Relaxed),
        }
    }

    /// Replaces this plugin's global items. An empty list clears them. Per-user items stay.
    pub async fn replace_global(&self, items: Vec<Box<T>>) -> Result<(), RegistryError> {
        self.publish(None, items).await
    }

    /// Replaces this plugin's items for one user. An empty list clears that user's list.
    pub async fn replace_user(&self, user_id: i64, items: Vec<Box<T>>) -> Result<(), RegistryError> {
        self.publish(Some(user_id), items).await
    }

    async fn publish(&self, user_id: Option<i64>, items: Vec<Box<T>>) -> Result<(), RegistryError> {
        // Taken before the lock, so a disable or a dead process that lands while we wait cannot be written over.
        let ticket = self.ticket();
        let service = self.service.upgrade().ok_or(RegistryError::Inactive)?;
        let mut map = service.items.write().await;
        // Bumps happen under this same lock, so a disable or a dead process cannot land in the middle of the check.
        Registry::replace(
            &mut map,
            ticket,
            self.lease.instance.load(Ordering::Relaxed),
            self.lease.process.load(Ordering::Relaxed),
            user_id,
            items,
        )
    }

    /// Plugin switched off or unloaded. Drops every item it published.
    pub(crate) async fn end_instance(&self) {
        let Some(service) = self.service.upgrade() else { return };
        let mut map = service.items.write().await;
        // Under the same lock as publish, so a ticket taken earlier fails the generation check.
        self.lease.instance.fetch_add(1, Ordering::Relaxed);
        map.retain(|_, entry| entry.lease != Some(self.lease.id));
    }

    /// External process exited. Drops per-user items and rejects that process's in-flight publish.
    /// Global items stay; the next process republishes them on the same lease.
    pub(crate) async fn end_process(&self) {
        let Some(service) = self.service.upgrade() else { return };
        let mut map = service.items.write().await;
        self.lease.process.fetch_add(1, Ordering::Relaxed);
        map.retain(|key, entry| key.0.is_none() || entry.lease != Some(self.lease.id));
    }
}

#[derive(Debug)]
pub enum RegistryError {
    InvalidSchema(String),
    Collision(String),
    Inactive,
}

impl std::fmt::Display for RegistryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RegistryError::Inactive => write!(f, "the plugin is no longer enabled, or its process has exited"),
            RegistryError::InvalidSchema(reason) => f.write_str(reason),
            RegistryError::Collision(name) => write!(f, "name '{name}' is already registered"),
        }
    }
}
