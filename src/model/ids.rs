//! Opaque identifiers. 32 lowercase hex characters on the wire.

use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum IdError {
    #[error("id must be 32 lowercase hex characters")]
    Invalid,
}

/// 16 random bytes rendered as 32 lowercase hex chars.
pub fn new_hex_id() -> String {
    use rand::RngCore;
    let mut buf = [0u8; 16];
    rand::rng().fill_bytes(&mut buf);
    let mut out = String::with_capacity(32);
    for b in buf {
        out.push(char::from_digit((b >> 4) as u32, 16).unwrap_or('0'));
        out.push(char::from_digit((b & 0x0f) as u32, 16).unwrap_or('0'));
    }
    out
}

pub fn is_hex_id(s: &str) -> bool {
    s.len() == 32
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

macro_rules! id_type {
    ($name:ident, $what:literal) => {
        #[derive(
            Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
        )]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            /// Generate a fresh random id.
            pub fn new() -> Self {
                Self(new_hex_id())
            }

            pub fn from_hex(s: impl Into<String>) -> Result<Self, IdError> {
                let s = s.into();
                if is_hex_id(&s) {
                    Ok(Self(s))
                } else {
                    Err(IdError::Invalid)
                }
            }

            /// Trusted constructor for ids that come from the database.
            pub fn from_db(s: String) -> Self {
                Self(s)
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }

            pub fn into_string(self) -> String {
                self.0
            }
        }

        impl Default for $name {
            fn default() -> Self {
                Self::new()
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl AsRef<str> for $name {
            fn as_ref(&self) -> &str {
                &self.0
            }
        }

        impl From<$name> for String {
            fn from(v: $name) -> String {
                v.0
            }
        }

        impl std::str::FromStr for $name {
            type Err = IdError;
            fn from_str(s: &str) -> Result<Self, Self::Err> {
                Self::from_hex(s)
            }
        }

        impl $name {
            pub const WHAT: &'static str = $what;
        }
    };
}

id_type!(SessionId, "session");
id_type!(MessageId, "message");
id_type!(CallId, "call");
id_type!(RunId, "run");
id_type!(ProxyId, "proxy");
id_type!(ServerId, "server");
id_type!(ProjectId, "project");
id_type!(SegmentId, "segment");
id_type!(LlmCallId, "llm call");
id_type!(SkillId, "skill");
id_type!(ScheduleId, "schedule");
id_type!(ScheduleRunId, "schedule run");

/// Project ids are `hex(sha256(root))[0..16]`, computed server side.
pub fn project_id_for_root(root: &str) -> ProjectId {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(root.as_bytes());
    let digest = h.finalize();
    let mut out = String::with_capacity(16);
    for b in &digest[..8] {
        out.push(char::from_digit((b >> 4) as u32, 16).unwrap_or('0'));
        out.push(char::from_digit((b & 0x0f) as u32, 16).unwrap_or('0'));
    }
    ProjectId::from_db(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_ids_are_valid() {
        let id = SessionId::new();
        assert!(is_hex_id(id.as_str()));
        assert!(SessionId::from_hex(id.as_str()).is_ok());
    }

    #[test]
    fn rejects_bad_ids() {
        assert!(SessionId::from_hex("ABC").is_err());
        assert!(SessionId::from_hex("A".repeat(32)).is_err());
        assert!(SessionId::from_hex("g".repeat(32)).is_err());
    }

    #[test]
    fn project_id_is_stable() {
        assert_eq!(project_id_for_root("/tmp/a"), project_id_for_root("/tmp/a"));
        assert_eq!(project_id_for_root("/tmp/a").as_str().len(), 16);
    }
}
