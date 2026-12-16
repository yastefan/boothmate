use std::collections::hash_map::RandomState;
use std::fmt;
use std::hash::{BuildHasher, Hasher};

/// 8 random bytes identifying a node. Transmitted verbatim; ordering is
/// lexicographic byte comparison (the derived `Ord` on `[u8; 8]`).
#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NodeId(pub [u8; 8]);

/// A session is identified by the NodeId of its founding peer.
pub type SessionId = NodeId;

impl NodeId {
    pub fn random() -> Self {
        let mut hasher = RandomState::new().build_hasher();
        hasher.write_i64(crate::link::proto::clock::host_now().micros());
        hasher.write_u32(std::process::id());
        NodeId(hasher.finish().to_be_bytes())
    }
}

impl fmt::Display for NodeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for b in self.0 {
            write!(f, "{b:02x}")?;
        }
        Ok(())
    }
}

impl fmt::Debug for NodeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "NodeId({self})")
    }
}
