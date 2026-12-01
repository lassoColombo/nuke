//! What discovery, the CRD printer columns and the schemas share on disk:
//! the files of one cluster live under a name made from its URL, are
//! written atomically, and serve for kubectl's discovery TTL; an answer
//! that is "none" or "forbidden" is stored as such ([`Stored`]).

use std::path::Path;
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result};
use http::Uri;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value as Json;

/// How long a stored answer serves before it is fetched anew: kubectl's
/// discovery TTL, so nuke and kubectl go stale together, and a CRD's
/// columns with its resource.
pub const TTL: Duration = Duration::from_secs(6 * 60 * 60);

/// How long a forbidden read is remembered: short, since a role may be
/// granted at any time, and a role that is not costs a request per period.
pub const FORBIDDEN_TTL: Duration = Duration::from_secs(5 * 60);

/// The file's form of [`Stored::Forbidden`].
const FORBIDDEN: &str = "forbidden";

/// What the cluster answered when asked for something nuke keeps per
/// resource (a CRD's printer columns, a group-version's schema), as its
/// file holds it: the value, `null`, or `"forbidden"`.
#[derive(Debug, Clone, PartialEq)]
pub enum Stored<T> {
    Value(T),
    /// The cluster has none (a 404). Stored, so the miss is paid once.
    Absent,
    /// nuke may not read it (a 403). Stored for [`FORBIDDEN_TTL`].
    Forbidden,
}

/// The answer stored at `path`, when there is one younger than its TTL:
/// [`FORBIDDEN_TTL`] for a forbidden read, [`TTL`] otherwise. A file that
/// holds anything else is no answer.
pub fn read<T: DeserializeOwned>(path: &Path) -> Option<Stored<T>> {
    let modified = path.metadata().and_then(|m| m.modified()).ok()?;
    let bytes = std::fs::read(path).ok()?;
    let answer = match serde_json::from_slice::<Json>(&bytes).ok()? {
        Json::Null => Stored::Absent,
        Json::String(s) if s == FORBIDDEN => Stored::Forbidden,
        value => Stored::Value(serde_json::from_value(value).ok()?),
    };
    let ttl = match answer {
        Stored::Forbidden => FORBIDDEN_TTL,
        _ => TTL,
    };
    (age(modified) < ttl).then_some(answer)
}

/// Store `answer` at `path`, atomically, replacing what is there.
pub fn write<T: Serialize>(path: &Path, answer: &Stored<T>) -> Result<()> {
    let stored = match answer {
        Stored::Value(value) => serde_json::to_value(value)?,
        Stored::Absent => Json::Null,
        Stored::Forbidden => Json::String(FORBIDDEN.into()),
    };
    write_atomic(path, &serde_json::to_vec(&stored)?)
}

/// The cluster at `url` as one path segment: the URL percent-encoded, so
/// that it is reversible whatever the URL holds (a port, a proxy path).
pub fn cluster_name(url: &Uri) -> String {
    const ESCAPE: &AsciiSet = &NON_ALPHANUMERIC.remove(b'.').remove(b'-').remove(b'_');
    let url = url.to_string();
    utf8_percent_encode(url.trim_end_matches('/'), ESCAPE).to_string()
}

/// How long ago `modified` was; zero for an mtime in the future, so a
/// skewed clock does not fetch on every command.
pub fn age(modified: SystemTime) -> Duration {
    SystemTime::now()
        .duration_since(modified)
        .unwrap_or_default()
}

/// Store `bytes` at `path`, atomically: a sibling temporary file renamed
/// into place, so a reader (another nuke process, a completion
/// mid-keystroke) never sees half a file.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
        anyhow::bail!("not a file path: {}", path.display());
    };
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let tmp = dir.join(format!(
        ".{}.{}.tmp",
        name.to_string_lossy(),
        std::process::id()
    ));
    std::fs::write(&tmp, bytes)
        .and_then(|()| std::fs::rename(&tmp, path))
        .with_context(|| format!("writing {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One cluster has one name, whatever is stored under it.
    #[test]
    fn discovery_and_columns_share_the_cluster_name() {
        let root = Path::new("/c");
        let url: Uri = "https://10.0.0.1:6443/k8s/clusters/c-1/".parse().unwrap();
        let name = cluster_name(&url);
        assert_eq!(name, "https%3A%2F%2F10.0.0.1%3A6443%2Fk8s%2Fclusters%2Fc-1");
        assert_eq!(
            crate::discovery::file(root, &url),
            root.join("discovery").join(format!("{name}.json"))
        );
        assert_eq!(
            crate::columns::crd::file(root, &url, "cilium.io", "ciliumnodes"),
            root.join("columns")
                .join(&name)
                .join("ciliumnodes.cilium.io.json")
        );
    }

    #[test]
    fn a_future_mtime_is_no_age() {
        let future = SystemTime::now() + Duration::from_secs(60);
        assert_eq!(age(future), Duration::ZERO);
    }
}
