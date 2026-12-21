//! Sets of desktops, and how desktops renumber when Windows' list changes.

/// A sorted set of desktop indices.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DesktopSet(Vec<u32>);

impl DesktopSet {
    pub fn one(desktop: u32) -> Self {
        Self(vec![desktop])
    }

    pub fn contains(&self, desktop: u32) -> bool {
        self.0.binary_search(&desktop).is_ok()
    }

    /// Returns false if it was already there.
    pub fn insert(&mut self, desktop: u32) -> bool {
        match self.0.binary_search(&desktop) {
            Ok(_) => false,
            Err(at) => {
                self.0.insert(at, desktop);
                true
            }
        }
    }

    pub fn remove(&mut self, desktop: u32) -> bool {
        match self.0.binary_search(&desktop) {
            Ok(at) => {
                self.0.remove(at);
                true
            }
            Err(_) => false,
        }
    }

    pub fn as_slice(&self) -> &[u32] {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl FromIterator<u32> for DesktopSet {
    fn from_iter<I: IntoIterator<Item = u32>>(iter: I) -> Self {
        let mut v: Vec<u32> = iter.into_iter().collect();
        v.sort_unstable();
        v.dedup();
        Self(v)
    }
}

/// Where a window shows up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Presence {
    /// Pinned to all desktops.
    Pinned,
    On(DesktopSet),
}

impl Presence {
    pub fn includes(&self, desktop: u32) -> bool {
        match self {
            Self::Pinned => true,
            Self::On(set) => set.contains(desktop),
        }
    }
}

/// Maps old desktop indices to new ones after desktops were closed, created or reordered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopMap(Vec<Option<u32>>);

impl DesktopMap {
    /// Compares the desktop list before and after a change, by the desktops' own ids (GUIDs).
    pub fn between<T: PartialEq>(old: &[T], new: &[T]) -> Self {
        Self(
            old.iter()
                .map(|id| new.iter().position(|n| n == id).map(|i| i as u32))
                .collect(),
        )
    }

    /// The new index, or `None` if that desktop is gone.
    pub fn get(&self, old: u32) -> Option<u32> {
        self.0.get(old as usize).copied().flatten()
    }
}
