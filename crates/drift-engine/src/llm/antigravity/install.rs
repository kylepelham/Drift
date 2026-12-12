//! The release and build of an Antigravity installed on this machine, so requests name the newest pair seen.

use std::io::Read;
use std::path::{Path, PathBuf};

use tokio::sync::OnceCell;

/// The pair sent when no installed Antigravity is newer; read from Antigravity 2.38's own files.
const PINNED: Version = Version {
    release: std::borrow::Cow::Borrowed("2.38.0"),
    build: 1_035_709_027,
};
/// The language server says which source change it was built from as `changelist {build} with baseline`.
const CHANGELIST: &[u8] = b"changelist ";
const BASELINE: &[u8] = b" with baseline";
/// How much of the binary is held at once while looking for its changelist.
const CHUNK: usize = 8 * 1024 * 1024;

/// An Antigravity release and the build its language server reports with it.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Version {
    pub release: std::borrow::Cow<'static, str>,
    pub build: u64,
}

/// The newest of the pinned pair and the installed one, read once per run off the async workers.
pub(super) async fn current() -> &'static Version {
    static CURRENT: OnceCell<Version> = OnceCell::const_new();
    CURRENT
        .get_or_init(|| async {
            let installed = tokio::task::spawn_blocking(|| roots().iter().find_map(|root| read(root)))
                .await
                .ok()
                .flatten();
            newest(installed)
        })
        .await
}

fn newest(installed: Option<Version>) -> Version {
    installed.filter(|found| found.build > PINNED.build).unwrap_or(PINNED)
}

/// Where Antigravity keeps its `resources` folder.
fn roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if cfg!(windows)
        && let Some(local) = std::env::var_os("LOCALAPPDATA")
    {
        roots.push(PathBuf::from(local).join("Programs/Antigravity/resources"));
    }
    if cfg!(target_os = "macos") {
        roots.push(PathBuf::from("/Applications/Antigravity.app/Contents/Resources"));
    }
    if cfg!(target_os = "linux") {
        roots.extend(["/usr/share/antigravity/resources", "/opt/Antigravity/resources"].map(PathBuf::from));
    }

    roots
}

/// The release from the app's `package.json` and the build from its language server, only as a pair.
pub(super) fn read(resources: &Path) -> Option<Version> {
    let release = asar_version(&resources.join("app.asar"))?;
    let server = std::fs::read_dir(resources.join("bin"))
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .find(|path| {
            path.file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with("language_server"))
        })?;
    let build = changelist(std::fs::File::open(server).ok()?)?;

    Some(Version {
        release: release.into(),
        build,
    })
}

/// `version` in the archive's `package.json`: an asar is a size-prefixed JSON index, then the files.
fn asar_version(asar: &Path) -> Option<String> {
    let mut file = std::fs::File::open(asar).ok()?;
    let mut head = [0u8; 16];
    file.read_exact(&mut head).ok()?;
    let word = |at: usize| u32::from_le_bytes(head[at..at + 4].try_into().unwrap()) as usize;
    let mut index = vec![0u8; word(12)];
    file.read_exact(&mut index).ok()?;
    let index: serde_json::Value = serde_json::from_slice(&index).ok()?;
    let entry = &index["files"]["package.json"];
    let offset: u64 = entry["offset"].as_str()?.parse().ok()?;
    let size = usize::try_from(entry["size"].as_u64()?).ok()?;

    let mut package = vec![0u8; size];
    std::io::Seek::seek(&mut file, std::io::SeekFrom::Start(8 + word(4) as u64 + offset)).ok()?;
    file.read_exact(&mut package).ok()?;
    let package: serde_json::Value = serde_json::from_slice(&package).ok()?;

    package["version"].as_str().map(str::to_string)
}

/// The build named by the first `changelist {digits} with baseline` in `binary`.
pub(super) fn changelist(mut binary: impl Read) -> Option<u64> {
    let mut window: Vec<u8> = Vec::with_capacity(CHUNK + 64);
    let mut chunk = vec![0u8; CHUNK];
    loop {
        let read = binary.read(&mut chunk).ok()?;
        window.extend_from_slice(&chunk[..read]);
        if let Some(build) = find_changelist(&window) {
            return Some(build);
        }
        if read == 0 {
            return None;
        }
        // Keeps a tail long enough for a match cut at the chunk's end.
        let keep = window.len().min(64);
        window.drain(..window.len() - keep);
    }
}

fn find_changelist(bytes: &[u8]) -> Option<u64> {
    let finder = aho_corasick::AhoCorasick::new([CHANGELIST]).ok()?;
    finder.find_iter(bytes).find_map(|found| {
        let rest = &bytes[found.end()..];
        let digits = rest.iter().take_while(|byte| byte.is_ascii_digit()).count();
        rest[digits..]
            .starts_with(BASELINE)
            .then(|| std::str::from_utf8(&rest[..digits]).ok()?.parse().ok())
            .flatten()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_changelist_is_found_even_across_a_chunk_boundary() {
        let mut binary = vec![0u8; CHUNK - 20];
        binary.extend_from_slice(b"changelist 1099999999 with baseline 1098 in a mint client");
        binary.extend(vec![0u8; 100]);

        assert_eq!(changelist(binary.as_slice()), Some(1_099_999_999));
        assert_eq!(changelist(&b"changelist 12 without"[..]), None);
    }

    #[test]
    fn an_older_install_keeps_the_pinned_pair_and_a_newer_one_wins() {
        let older = Version {
            release: "2.30.0".into(),
            build: 1,
        };
        let newer = Version {
            release: "2.40.1".into(),
            build: PINNED.build + 1,
        };

        assert_eq!(newest(Some(older)), PINNED);
        assert_eq!(newest(Some(newer.clone())), newer);
        assert_eq!(newest(None), PINNED);
    }

    #[test]
    fn an_install_is_read_from_its_archive_and_language_server() {
        let root = std::env::temp_dir().join(format!("drift-antigravity-install-{}", std::process::id()));
        std::fs::create_dir_all(root.join("bin")).unwrap();
        let package = br#"{"name":"antigravity","version":"2.41.0"}"#;
        let index = format!(
            r#"{{"files":{{"package.json":{{"size":{},"offset":"0"}}}}}}"#,
            package.len()
        );
        let mut asar = Vec::new();
        for word in [4, index.len() as u32 + 8, index.len() as u32 + 4, index.len() as u32] {
            asar.extend_from_slice(&word.to_le_bytes());
        }
        asar.extend_from_slice(index.as_bytes());
        asar.extend_from_slice(package);
        std::fs::write(root.join("app.asar"), asar).unwrap();
        std::fs::write(
            root.join("bin/language_server.exe"),
            b"\0\0changelist 1200000000 with baseline 1199\0",
        )
        .unwrap();

        let found = read(&root);
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(
            found,
            Some(Version {
                release: "2.41.0".into(),
                build: 1_200_000_000
            })
        );
    }
}
